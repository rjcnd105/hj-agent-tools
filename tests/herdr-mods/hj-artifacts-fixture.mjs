#!/usr/bin/env node
import { readFileSync, appendFileSync, existsSync, unlinkSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const spec = JSON.parse(readFileSync(new URL("./hj-artifacts-fixture.json", import.meta.url)));
const key = ({ address, created_ms }) => `${address}@${created_ms}`;
const cursor = (row) => `${row.published_ms},${row.id}`;

// Fixture transport, not production state. Optional live authors make the same data useful
// in a real Herdr window and in unit tests with deterministic identities.
export function fixtureRows({ cwd = "/fixture/ade", authors = [], now = 1796700000000 } = {}) {
  return Array.from({ length: spec.count }, (_, i) => {
    const { name, model, app, status_label, ...template } = spec.templates[i % spec.templates.length];
    const author = { name, model, app, cwd, address: `t${10000 + i}`, created_ms: 1, machine: null,
      ...(i < spec.liveCandidates ? authors[i % authors.length] : {}) };
    return { ...template, id: `ade-${String(spec.count - i).padStart(3, "0")}`,
      face: { face: 2, status_label, title: template.title, verdict: template.verdict, ask: template.ask,
        block: null, as: null, lead: null },
      published_ms: now - Math.floor(i / 2) * 900000,
      version: 1 + i % 3, unseen: i % 10 === 0, author };
  });
}

export function fixtureList(all, { live = [], scope = "", filter = "", myTurn = false, after = null,
  limit = after === null ? spec.firstEnded : spec.nextEnded } = {}) {
  const liveSet = new Set(live);
  const q = filter.toLowerCase();
  const selected = all.filter((row) => (!scope || row.author.cwd.startsWith(scope)) &&
    (!myTurn || row.status === "needs-decision" || Boolean(row.ask?.trim())) &&
    [row.title, row.author.name, row.author.model].some((value) => value.toLowerCase().includes(q)));
  const running = selected.filter((row) => liveSet.has(key(row.author)));
  const ended = selected.filter((row) => !liveSet.has(key(row.author)));
  const [time, id] = after?.split(",", 2) ?? [];
  const eligible = after === null ? ended : ended.filter((row) => row.published_ms < Number(time) ||
    (row.published_ms === Number(time) && row.id < id));
  const rows = eligible.slice(0, limit);
  const page = { rows, total: ended.length, next: eligible.length > limit ? cursor(rows.at(-1)) : null };
  return after === null ? { live: running, ended: page } : page;
}

function command([storeFlag, store, cmd, ...args]) {
  if (storeFlag !== "--store" || !store || !existsSync(store)) throw new Error("fixture: expected --store <folder>");
  const data = JSON.parse(readFileSync(`${store}/fixture.json`));
  appendFileSync(`${store}.requests.jsonl`, `${JSON.stringify([cmd, ...args])}\n`);
  if (cmd === "count" && args[0] === "--unseen") return data.filter((row) => row.unseen).length;
  if (cmd !== "list" || !args.includes("--json") || args.includes("--cache")) throw new Error("fixture: expected list --json without --cache");
  const value = (flag) => args.includes(flag) ? args[args.indexOf(flag) + 1] : undefined;
  const after = value("--after") ?? null;
  if (after && existsSync(`${store}.fail-next-page`)) {
    unlinkSync(`${store}.fail-next-page`);
    throw new Error("fixture: one-shot page failure");
  }
  return fixtureList(data, { live: value("--live")?.split(",").filter(Boolean), scope: value("--scope"),
    filter: value("--filter"), myTurn: args.includes("--my-turn"), after, limit: Number(value("--limit")) });
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const result = process.argv[2] === "generate"
      ? fixtureRows(JSON.parse(process.argv[3] ?? "{}")) : command(process.argv.slice(2));
    console.log(JSON.stringify(result));
  } catch (error) { console.error(error.message); process.exitCode = 1; }
}
