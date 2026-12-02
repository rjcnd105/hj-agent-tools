import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { runInNewContext } from "node:vm";

const source = await readFile(new URL("../../herdr/hj-tabs/main.js", import.meta.url), "utf8");
const { families, placements } = runInNewContext(
  source.replace(/^import [^;]*;\n/gm, "").replace("export default class", "class") + "\n({ families, placements })",
  { View: class {}, div: () => ({}), svg: () => ({}), image: () => ({}), h_flex: () => ({}), ScrollHandle: { new: () => ({}) } },
);

test("hj-tabs families and placements prefer a live hc.team.parent over process parent", () => {
  const spaceOf = new Map([
    ["tb-old", "sp1"],
    ["tb-new", "sp1"],
    ["tb-sub", "sp1"],
    ["tb-other", "sp1"],
  ]);
  const all = [
    { tab: "tb-old", terminal: "t26r" },
    { tab: "tb-new", terminal: "t33t" },
    { tab: "tb-sub", terminal: "role1" },
    { tab: "tb-other", terminal: "other1" },
  ];
  const terms = [
    { address: "t26r", state: "live" },
    { address: "t33t", state: "live" },
    { address: "role1", state: "live", parent: "t26r", labels: { "hc.team.parent": "t33t" } },
    { address: "role2", state: "live", parent: "t26r", labels: { "hc.team.parent": "t33t" } },
    { address: "other1", state: "live", parent: "t26r", labels: { "hc.team.parent": "t26r" } },
  ];
  const fam = families(all, terms, spaceOf);
  assert.equal(fam.top.get("tb-sub"), "tb-new");
  assert.equal(fam.boss.get("tb-sub"), "t33t");
  assert.equal(fam.top.get("tb-other"), "tb-old");
  assert.equal(fam.boss.get("tb-other"), "t26r");

  const sps = [{ id: "sp1", tabs: [{ id: "tb-old" }, { id: "tb-new" }, { id: "tb-sub" }, { id: "tb-other" }] }];
  const jobs = placements(all, terms, sps, fam);
  assert.equal(jobs.length, 1);
  assert.equal(jobs[0][1], "role2");
  assert.ok(jobs[0].includes("herdr.tab=tb-sub"), `expected role2 paired into tb-sub under t33t, got ${JSON.stringify(jobs[0])}`);
  assert.ok(jobs[0].includes("hj.sub=tb-new"), `expected hj.sub=tb-new, got ${JSON.stringify(jobs[0])}`);
});
