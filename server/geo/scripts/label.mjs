import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { execFileSync } from "node:child_process";

const table = JSON.parse(readFileSync(new URL("../datacenters.json", import.meta.url), "utf8"));
const known = new Set(table.entries.flatMap((e) => e.ids));
const trace = process.argv.includes("--trace");
const remote = process.argv.includes("--remote");

const seen = new Map();
const note = (id, prefix, count = 1) => {
  const s = seen.get(id) ?? { count: 0, prefixes: new Map() };
  s.count += count;
  if (prefix) s.prefixes.set(prefix, (s.prefixes.get(prefix) ?? 0) + count);
  seen.set(id, s);
};

const logs = join(process.env.LOCALAPPDATA ?? "", "Roblox", "logs");
for (const name of readdirSync(logs).filter((n) => n.endsWith(".log"))) {
  let id = null;
  for (const m of readFileSync(join(logs, name), "utf8").matchAll(/DatacenterId=(\d+)|UDMUX Address = (\d+\.\d+\.\d+)\.\d+/g)) {
    if (m[1]) id = Number(m[1]);
    else if (id !== null) {
      note(id, `${m[2]}.0/24`);
      id = null;
    }
  }
}

if (remote) {
  const out = execFileSync("npx", ["wrangler", "d1", "execute", "aerozine-geo", "--remote", "--json", "--command", "SELECT id, prefix, count FROM seen ORDER BY count DESC"], { encoding: "utf8", shell: true });
  for (const row of JSON.parse(out)[0].results) note(row.id, row.prefix, row.count);
}

function lastHop(prefix) {
  const ip = prefix.replace(/\.0\/24$/, ".1");
  const out = execFileSync(process.platform === "win32" ? "tracert" : "traceroute", process.platform === "win32" ? ["-h", "18", "-w", "400", ip] : ["-m", "18", "-w", "1", ip], { encoding: "utf8" });
  return [...out.matchAll(/([a-z0-9.-]+\.[a-z]{2,})\s*[[(]\d+\.\d+\.\d+\.\d+[\])]/gi)].map((m) => m[1]).at(-1) ?? "-";
}

for (const [id, s] of [...seen].sort((a, b) => b[1].count - a[1].count)) {
  const prefixes = [...s.prefixes].sort((a, b) => b[1] - a[1]).map(([p]) => p);
  const hop = trace && prefixes[0] ? `  last hop ${lastHop(prefixes[0])}` : "";
  console.log(`${known.has(id) ? "known  " : "UNKNOWN"} ${id}  seen ${s.count}  ${prefixes.join(" ") || "-"}${hop}`);
}
