import table from "./datacenters.json" with { type: "json" };

export const MAX_BODY = 128;
const PREFIX = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.0\/24$/;
const KNOWN = new Set(table.entries.flatMap((e) => e.ids));
const ETAG = `"${table.version}"`;
const BODY = JSON.stringify(table);

const json = (status, body, headers = {}) =>
  new Response(body === undefined ? null : JSON.stringify(body), { status, headers: { "content-type": "application/json", ...headers } });

export function parseSeen(text) {
  if (text.length > MAX_BODY) return null;
  let body;
  try {
    body = JSON.parse(text);
  } catch {
    return null;
  }
  const id = body?.id;
  if (!Number.isInteger(id) || id < 1 || id > 0x7fffffff) return null;
  const prefix = body.prefix ?? null;
  if (prefix !== null && !(typeof prefix === "string" && PREFIX.test(prefix) && prefix.split(".").slice(0, 3).every((o) => Number(o) <= 255))) return null;
  return { id, prefix };
}

async function seen(request, env, now) {
  const { success } = await env.SEEN_LIMIT.limit({ key: request.headers.get("cf-connecting-ip") ?? "unknown" });
  if (!success) return json(429, { code: "rate_limited" });
  const report = parseSeen(await request.text());
  if (!report) return json(400, { code: "invalid" });
  if (KNOWN.has(report.id)) return json(204);
  await env.DB.prepare(
    "INSERT INTO seen (id, prefix, count, first_at, last_at) VALUES (?1, ?2, 1, ?3, ?3) ON CONFLICT(id) DO UPDATE SET count = count + 1, last_at = ?3, prefix = COALESCE(?2, prefix)",
  )
    .bind(report.id, report.prefix, now)
    .run();
  return json(204);
}

export async function handle(request, env, now) {
  const { pathname } = new URL(request.url);
  if (pathname === "/v1/datacenters") {
    if (request.method !== "GET") return json(405, { code: "method" });
    const cache = { etag: ETAG, "cache-control": "public, max-age=86400" };
    if (request.headers.get("if-none-match") === ETAG) return new Response(null, { status: 304, headers: cache });
    return new Response(BODY, { status: 200, headers: { "content-type": "application/json", ...cache } });
  }
  if (pathname === "/v1/datacenters/seen") {
    if (request.method !== "POST") return json(405, { code: "method" });
    return seen(request, env, now);
  }
  return json(404, { code: "not_found" });
}

export default {
  fetch(request, env) {
    return handle(request, env, Date.now());
  },
};
