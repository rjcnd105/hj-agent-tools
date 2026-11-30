import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const source = await readFile(new URL("../../herdr/hj-close-tab/model.js", import.meta.url));
const { activeAgentsInTab, planTabClose, resolveTargetTab } = await import(
  `data:text/javascript;base64,${source.toString("base64")}`
);

const makeSpaces = () => [
  {
    id: "sp1",
    name: "app",
    active: true,
    tabs: [
      { id: "tb1", index: 1, name: "1", named: false, active: true, status: null },
      { id: "tb2", index: 2, name: "review", named: true, active: false, status: "working" },
    ],
  },
  {
    id: "sp2",
    name: "solo",
    active: false,
    tabs: [
      { id: "tb3", index: 1, name: "1", named: false, active: true, status: "blocked" },
    ],
  },
];

test("resolveTargetTab prefers focused.tab and falls back to active space/tab", () => {
  const spaces = makeSpaces();
  assert.equal(resolveTargetTab(spaces, { tab: "tb2" })?.tab.id, "tb2");
  assert.equal(resolveTargetTab(spaces, null)?.tab.id, "tb1");
  assert.equal(resolveTargetTab([], null), null);
});

test("closes immediately when no agent is in working/blocked/done", () => {
  const spaces = makeSpaces();
  const plan = planTabClose({
    spaces,
    focused: { tab: "tb1" },
    agents: [
      { address: "t1", tab: "tb1", status: "idle", program: { name: "Claude Code" }, title: "idle" },
      { address: "t2", tab: "tb2", status: "working", program: { name: "Codex" }, title: "other tab" },
    ],
    panes: [
      { pane: "p1", terminal: "t1", tab: "tb1", status: "idle", program: { name: "Claude Code" } },
      { pane: "p2", terminal: "t9", tab: "tb1", status: null, program: { name: "zsh" } },
    ],
  });
  assert.deepEqual(plan, { action: "close", tabId: "tb1" });
});

for (const status of ["working", "blocked", "done"]) {
  test(`asks for confirmation when an agent in the tab is ${status}`, () => {
    const spaces = makeSpaces();
    const plan = planTabClose({
      spaces,
      focused: { tab: "tb2" },
      agents: [
        { address: "t2", tab: "tb2", status, program: { name: "Claude Code" }, title: "⠋ Fix auth" },
      ],
      panes: [
        { pane: "p2", terminal: "t2", tab: "tb2", status, program: { name: "Claude Code" }, title: "⠋ Fix auth" },
      ],
    });
    assert.equal(plan.action, "confirm");
    assert.equal(plan.props.title, 'Close "review"?');
    assert.match(plan.props.detail, new RegExp(`Claude Code \\(${status}\\) — Fix auth`));
    assert.deepEqual(plan.props.command, {
      name: "tab.close",
      args: { id: "tb2", confirmed: true },
    });
  });
}

test("deduplicates agent entries shared between agents() and panes() and falls back to tab.status", () => {
  const dedup = activeAgentsInTab({
    tab: { id: "tb2", status: "working" },
    agents: [{ address: "t2", pane: "p2", tab: "tb2", status: "working", program: { name: "Pi" }, title: "Pi" }],
    panes: [
      { pane: "p2", terminal: "t2", tab: "tb2", status: "working", program: { name: "Pi" }, title: "Pi" },
      { pane: "p3", terminal: "t3", tab: "tb2", status: "done", program: { name: "Codex" }, title: "Review PR" },
    ],
  });
  assert.equal(dedup.length, 2);
  assert.deepEqual(dedup.map((a) => `${a.name}:${a.status}`), ["Pi:working", "Codex:done"]);

  const fallback = activeAgentsInTab({
    tab: { id: "tb2", status: "blocked" },
    agents: [],
    panes: [],
  });
  assert.deepEqual(fallback, [{ address: null, name: "Agent", status: "blocked", title: "" }]);
});

test("notes space closure when confirming the last tab of a space", () => {
  const spaces = makeSpaces();
  const plan = planTabClose({
    spaces,
    focused: { tab: "tb3" },
    agents: [
      { address: "t3", tab: "tb3", status: "blocked", program: { name: "Claude Code" }, title: "Needs approval" },
    ],
  });
  assert.equal(plan.action, "confirm");
  assert.equal(plan.props.title, "Close solo?");
  assert.match(plan.props.detail, /last tab in solo/);
  assert.deepEqual(plan.props.command, {
    name: "tab.close",
    args: { id: "tb3", confirmed: true },
  });
});
