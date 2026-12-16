import { test, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { readFileSync } from "node:fs";
import { handle, parseSeen, MAX_BODY } from "../worker.js";

const SCHEMA = readFileSync(new URL("../schema.sql", import.meta.url), "utf8");
const TABLE = JSON.parse(readFileSync(new URL("../datacenters.json", import.meta.url), "utf8"));
const T0 = Date.UTC(2026, 11, 16, 12);

function d1() {
  const db = new DatabaseSync(":memory:");
  db.exec(SCHEMA);
  const statement = (query, params = []) => ({
    bind: (...next) => statement(query, next),
    run: async () => db.prepare(query).run(...params),
  });
  return { raw: db, prepare: (query) => statement(query) };
}

function limiter(max) {
  const used = new Map();
  return {
    limit: async ({ key }) => {
      used.set(key, (used.get(key) ?? 0) + 1);
      return { success: used.get(key) <= max };
    },
  };
}

let env;
beforeEach(() => {
  env = { DB: d1(), SEEN_LIMIT: limiter(10) };
});

const get = (headers = {}) => handle(new Request("https://geo.test/v1/datacenters", { headers }), env, T0);
const report = (body, ip = "1.2.3.4", now = T0) =>
  handle(new Request("https://geo.test/v1/datacenters/seen", { method: "POST", body: typeof body === "string" ? body : JSON.stringify(body), headers: { "cf-connecting-ip": ip } }), env, now);
const rows = () => env.DB.raw.prepare("SELECT id, prefix, count, first_at, last_at FROM seen ORDER BY id").all().map((r) => ({ ...r }));

test("the table is served with a version ETag and a day of caching", async () => {
  const r = await get();
  assert.equal(r.status, 200);
  assert.deepEqual(await r.json(), TABLE);
  assert.equal(r.headers.get("etag"), `"${TABLE.version}"`);
  assert.equal(r.headers.get("cache-control"), "public, max-age=86400");
  const again = await get({ "if-none-match": r.headers.get("etag") });
  assert.equal(again.status, 304);
});

test("every id is labelled once and the table is well formed", () => {
  const ids = TABLE.entries.flatMap((e) => e.ids);
  assert.equal(new Set(ids).size, ids.length);
  for (const e of TABLE.entries) {
    assert.ok(e.city && e.region && /^[A-Z]{2}$/.test(e.country), JSON.stringify(e));
    assert.ok(e.ids.every((id) => Number.isInteger(id) && id > 0));
  }
});

test("an unknown id lands in D1 once and is counted after", async () => {
  assert.equal((await report({ id: 99001, prefix: "128.116.99.0/24" })).status, 204);
  assert.equal((await report({ id: 99001 }, "5.6.7.8", T0 + 1000)).status, 204);
  assert.deepEqual(rows(), [{ id: 99001, prefix: "128.116.99.0/24", count: 2, first_at: T0, last_at: T0 + 1000 }]);
});

test("a known id writes nothing", async () => {
  assert.equal((await report({ id: 25960, prefix: "128.116.31.0/24" })).status, 204);
  assert.deepEqual(rows(), []);
});

test("bad reports are refused before D1", async () => {
  for (const [i, bad] of ["{", "[]", { id: 0 }, { id: -1 }, { id: 1.5 }, { id: "25960" }, { id: 2 ** 31 }, { id: 1, prefix: "128.116.1.7/24" }, { id: 1, prefix: "300.1.1.0/24" }, { id: 1, prefix: 5 }].entries()) {
    assert.equal((await report(bad, `10.0.0.${i}`)).status, 400, JSON.stringify(bad));
  }
  assert.equal((await report(JSON.stringify({ id: 1, prefix: "1.1.1.0/24", pad: "x".repeat(MAX_BODY) }), "10.0.1.1")).status, 400);
  assert.deepEqual(rows(), []);
});

test("reports are rate limited per address", async () => {
  for (let i = 0; i < 10; i++) assert.equal((await report({ id: 70000 + i })).status, 204);
  assert.equal((await report({ id: 1 })).status, 429);
  assert.equal((await report({ id: 1 }, "9.9.9.9")).status, 204);
});

test("other paths and methods are refused", async () => {
  assert.equal((await handle(new Request("https://geo.test/"), env, T0)).status, 404);
  assert.equal((await handle(new Request("https://geo.test/v1/datacenters", { method: "POST" }), env, T0)).status, 405);
  assert.equal((await handle(new Request("https://geo.test/v1/datacenters/seen"), env, T0)).status, 405);
});

test("parseSeen keeps only id and prefix", () => {
  assert.deepEqual(parseSeen('{"id":5,"prefix":"10.0.0.0/24","ip":"10.0.0.7"}'), { id: 5, prefix: "10.0.0.0/24" });
  assert.deepEqual(parseSeen('{"id":5}'), { id: 5, prefix: null });
});
