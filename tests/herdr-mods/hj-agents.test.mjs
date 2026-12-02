import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { runInNewContext } from "node:vm";
import { HJ_CONFIG, modifiersMatch, openInApp } from "../../herdr/lib/hj-config.js";
import { createModConfig, SETTINGS_REV } from "../../herdr/lib/mod-config.js";
import { projectLocation } from "../../herdr/lib/mod-project.js";
import { defaultsOf } from "../../herdr/lib/mod-settings.js";
import declaration from "../../herdr/hj-agents/settings.js";

// Load the mod's ESM as-is on Node 20, without a package.json in the mod folder.
const source = await readFile(new URL("../../herdr/hj-agents/model.js", import.meta.url));
const {
  buildAgentMenuItems,
  buildAgentRows,
  buildClosePlan,
  buildShellServerGroups,
  collectDescendantAddresses,
  countServerRows,
  liveChildren,
  openUrlCommand,
  shortUrl,
  worktreeName,
} = await import(`data:text/javascript;base64,${source.toString("base64")}`);

const terminal = (address, fields = {}) => ({ address, state: "live", ...fields });
const server = (port, fields = {}) => ({ port, url: `http://localhost:${port}`, ...fields });
const space = (id, folder, fields = {}) => ({ id, folder, ...fields });

test("Agents server clicks follow the active Project's Links fields, but use the Global browser", async () => {
  const source = await readFile(new URL("../../herdr/hj-agents/main.js", import.meta.url), "utf8");
  const url = "http://localhost:8080", globalPath = "/home/user/.herdr/hj-config/config.json";
  const projectPath = "/repo/.herdr/hj-config/config.json";
  const calls = [], reads = [];
  let cwd = "/repo", onClick, projectLinks = { agentsClick: false };
  const ui = new Proxy({}, { get(_obj, method) {
    if (method === "on_click") return fn => { onClick = fn; return ui; };
    return () => ui;
  } });
  const Agents = runInNewContext(source.replace(/^import [^;]*;\n/gm, "").replace("export default class", "class") + "\nAgents", {
    HJ_CONFIG, modifiersMatch, openInApp, createModConfig, SETTINGS_REV, projectLocation, defaultsOf, declaration,
    openUrlCommand, shortUrl, View: class {}, h_flex: () => ui, v_flex: () => ui, div: () => ui, Scrollbar: { vertical: () => ui },
    home: () => "/home/user", checking: () => false, window: () => ({ platform: "macos" }),
    spaces: () => [{ id: "space", active: true, folder: "/fallback" }],
    focused: () => ({ space: "space", pane: "pane", cwd }),
    async readTextFile(path) {
      reads.push(path);
      if (path === globalPath) return JSON.stringify({ links: { agentsClick: true, agentsModifiers: ["alt"], browser: "Global Browser" } });
      if (path === projectPath) return JSON.stringify({ links: projectLinks });
      assert.fail(`unexpected config path: ${path}`);
    },
    async exec(cmd, args) {
      if (cmd.endsWith("printenv")) return { code: 1, stdout: "" };
      if (cmd === "git") {
        if (args[1] !== "/repo") return { code: 128, stdout: "" };
        return { code: 0, stdout: args[2] === "ls-files" ? "" : ["/repo", "", "0"].join("\0") };
      }
      calls.push([cmd, ...args]);
      return { code: 0, stdout: "" };
    },
  });
  new Agents().serverRow({}, { ownerKey: "server", srv: { port: 8080, url }, lines: [] });
  assert.deepEqual(reads, [], "constructing the row does not read Links settings");
  const click = async modifiers => { await onClick({ modifiers }, { stop_propagation() {} }); return calls.at(-1); };
  assert.deepEqual(await click({ alt: true }), ["open", url]);
  assert.deepEqual(reads, [globalPath, projectPath]);

  projectLinks = { agentsModifiers: ["shift"], browser: "Ignored Project Browser" };
  assert.deepEqual(await click({ alt: true }), ["open", url]);
  assert.deepEqual(await click({ shift: true }), ["/usr/bin/open", "-a", "Global Browser", url]);

  cwd = "/outside";
  assert.deepEqual(await click({ alt: true }), ["/usr/bin/open", "-a", "Global Browser", url]);
});

test("parent, sibling and deeper sub-session servers share the same tree", () => {
  const all = [
    terminal("t114"),
    terminal("t21", { name: "xyz-2094", parent: "t114" }),
    terminal("t22", { name: "xyz-2004", parent: "t114" }),
    terminal("t23", { parent: "t21" }),
    terminal("t24", { parent: "t114", state: "exited" }),
  ];
  const servers = {
    t114: [server(4431), server(4437, { url: "https://local.gentlemonster.com:4437" })],
    t21: [server(8000)],
    t22: [server(8001)],
    t23: [server(8002)],
    t24: [server(8003)],
  };
  const rows = buildAgentRows("t114", liveChildren(all), servers, new Set());
  assert.deepEqual(rows.map((r) => [r.kind, r.t?.address ?? r.ownerAddr, r.srv?.port ?? null, r.lines]), [
    ["server", "t114", 4431, ["├"]],
    ["server", "t114", 4437, ["├"]],
    ["sub", "t21", null, ["├"]],
    ["server", "t21", 8000, ["│", "├"]],
    ["sub", "t23", null, ["│", "└"]],
    ["server", "t23", 8002, ["│", "", "└"]],
    ["sub", "t22", null, ["└"]],
    ["server", "t22", 8001, ["", "└"]],
  ]);
  assert.equal(rows[1].srv.url, "https://local.gentlemonster.com:4437");
  assert.equal(rows.filter((r) => r.kind === "sub").length, 3);
});

test("the default cap is three per owner; expanding one leaves the others capped", () => {
  const all = [terminal("t21", { parent: "t114" })];
  const servers = {
    t114: [server(3000), server(3001), server(3002), server(3003), server(3004)],
    t21: [server(4000), server(4001), server(4002), server(4003)],
  };
  const collapsed = buildAgentRows("t114", liveChildren(all), servers, new Set());
  assert.deepEqual(collapsed.filter((r) => r.kind === "more"), [
    { kind: "more", ownerKey: "t114", remaining: 2, lines: ["├"] },
    { kind: "more", ownerKey: "t21", remaining: 1, lines: ["", "└"] },
  ]);
  const expanded = buildAgentRows("t114", liveChildren(all), servers, new Set(["t21"]));
  assert.deepEqual(expanded.filter((r) => r.kind === "more").map((r) => r.ownerKey), ["t114"]);
  assert.deepEqual(expanded.filter((r) => r.ownerAddr === "t21").map((r) => r.srv.port), [4000, 4001, 4002, 4003]);
  assert.deepEqual(expanded.at(-1).lines, ["", "└"]);
  assert.equal(expanded.filter((r) => r.kind === "sub").length, 1);
});

test("live shells not rendered in the agent tree are grouped by label or cwd", () => {
  const spaces = [space("gm", "/work/gm"), space("app", "/work/gm/app/")];
  const all = [
    terminal("parent"),
    terminal("child", { parent: "parent" }),
    terminal("grandchild", { parent: "child" }),
    terminal("t4z", { name: "fish", cwd: "/work/gm/app", labels: { "herdr.space": "gm" } }),
    terminal("cwd-shell", { cwd: "/work/gm/app/pkg" }),
    terminal("outside", { cwd: "/work/gm-old" }),
    terminal("exited", { state: "exited", cwd: "/work/gm" }),
    terminal("no-server", { cwd: "/work/gm" }),
  ];
  const servers = Object.fromEntries(all.slice(0, -1).map((t) => [t.address, [server(4437), server(4438)]]));
  const groups = buildShellServerGroups(all, new Set(["parent"]), spaces, servers, [], new Set(["t4z"]), 1);
  assert.deepEqual(groups.map((g) => [g.space?.id ?? null, g.owners.map((o) => o.ownerKey)]), [
    ["gm", ["t4z"]],
    ["app", ["cwd-shell"]],
    [null, ["outside"]],
  ]);
  assert.equal(groups[0].owners[0].label, "fish · t4z");
  assert.deepEqual(groups[0].owners[0].rows.map((r) => [r.kind, r.ownerAddr, r.lines]), [
    ["server", "t4z", ["├"]],
    ["server", "t4z", ["└"]],
  ]);
  assert.deepEqual(groups[1].owners[0].rows.at(-1), { kind: "more", ownerKey: "cwd-shell", remaining: 1, lines: ["└"] });
});

test("detached listeners use the longest local space folder, including equal paths", () => {
  const spaces = [
    space("gm", "/work/gm"),
    space("app", "/work/gm/app/"),
    space("remote", "/work/gm/app/sub", { machine: "vps" }),
  ];
  const detached = [
    server(3000, { cwd: "/work/gm", pid: 4 }),
    server(3001, { cwd: "/work/gm/app", pid: 5 }),
    server(3002, { cwd: "/work/gm/app/sub/pkg", pid: 6 }),
    server(3003, { cwd: "/work/gm-old", pid: 7 }),
    server(3004, { pid: 8 }),
  ];
  const groups = buildShellServerGroups([], [], spaces, {}, detached, new Set(), 1);
  assert.deepEqual(groups.map((g) => [g.space.id, g.owners[0].label]), [["gm", "Detached"], ["app", "Detached"]]);
  assert.deepEqual(groups.map((g) => g.owners[0].rows[0].ownerAddr), [null, null]);
  assert.deepEqual(groups.map((g) => g.owners[0].rows[0].srv.port), [3000, 3001]);
  assert.deepEqual(groups[1].owners[0].rows.at(-1), {
    kind: "more", ownerKey: "detached-app", remaining: 1, lines: ["└"],
  });
  const expanded = buildShellServerGroups([], [], spaces, {}, detached, new Set(["detached-app"]), 1);
  assert.deepEqual(expanded[1].owners[0].rows.map((r) => r.srv.port), [3001, 3002]);
});

test("detached listeners can match a labeled live terminal's cwd without a space folder", () => {
  const labels = { "herdr.space": "app" };
  const terminals = [
    terminal("agent", { cwd: "/repo", labels }),
    terminal("shell", { cwd: "/other", labels }),
    terminal("old", { cwd: "/old", labels, state: "exited" }),
    terminal("vps/t1", { cwd: "/remote", labels }),
    terminal("unlabeled", { cwd: "/elsewhere" }),
  ];
  const detached = ["/repo", "/repo/pkg", "/other/pkg", "/repo-old", "/old", "/remote", "/elsewhere"]
    .map((cwd, i) => server(3000 + i, { cwd }));
  const groups = buildShellServerGroups(terminals, ["agent"], [space("app", "")], {}, detached, new Set());
  assert.deepEqual(groups.map((g) => [g.space.id, g.owners[0].label]), [["app", "Detached"]]);
  assert.deepEqual(groups[0].owners[0].rows.map((r) => r.srv.port), [3000, 3001, 3002]);
});

test("the Servers block counts space and owner headings plus visible rows", () => {
  const terminals = [terminal("shell", { cwd: "/app" }), terminal("other", { cwd: "/other" })];
  const spaces = [space("app", "/app"), space("other", "/other")];
  const servers = { shell: [server(3000)], other: [server(3001)] };
  const detached = [4000, 4001, 4002, 4003, 4004].map((port) => server(port, { cwd: "/app" }));
  assert.equal(countServerRows([]), 0);
  const capped = buildShellServerGroups(terminals, [], spaces, servers, detached, new Set());
  assert.equal(countServerRows(capped), 11); // 2 spaces, 3 owners, 5 URLs, 1 "more".
  const all = buildShellServerGroups(terminals, [], spaces, servers, detached, new Set(), Infinity);
  assert.equal(countServerRows(all), 12); // 2 spaces, 3 owners, 7 URLs.
});

test("platform commands keep the full URL, including scheme and port", () => {
  const url = "https://example.test:4437";
  assert.deepEqual(openUrlCommand("macos", url), { cmd: "open", args: [url] });
  assert.deepEqual(openUrlCommand("linux", url), { cmd: "xdg-open", args: [url] });
  assert.deepEqual(openUrlCommand("windows", url), { cmd: "cmd", args: ["/c", "start", "", url] });
  assert.equal(shortUrl(` ${url} `), url);
});

test("a linked worktree is named by its folder without the repository's name", () => {
  const parse = (...lines) => worktreeName(`${lines.join("\n")}\n`);
  // A linked worktree's git dir is under the repository's `worktrees`.
  assert.equal(parse("/w/repo/.git/worktrees/repo.feature-x", "/w/repo/.git", "/w/repo.feature-x"), "feature-x");
  assert.equal(parse("/w/repo/.git/worktrees/agent-a1", "/w/repo/.git", "/w/repo/.claude/worktrees/agent-a1"), "agent-a1");
  // "repository" only starts with "repo": nothing to drop.
  assert.equal(parse("/w/repo/.git/worktrees/repository", "/w/repo/.git", "/w/repository"), "repository");
  assert.equal(parse("/w/repo.git/worktrees/main", "/w/repo.git", "/w/repo-main"), "main");
  // The repository's own checkout, a submodule, and no repository at all.
  assert.equal(parse("/w/repo/.git", "/w/repo/.git", "/w/repo"), null);
  assert.equal(parse("/w/repo/.git/modules/lib", "/w/repo/.git/modules/lib", "/w/repo/lib"), null);
  assert.equal(worktreeName(""), null);
});

test("collectDescendantAddresses walks nested live/paned descendants in post-order without looping", () => {
  const all = [
    terminal("p1"),
    terminal("c1", { parent: "p1" }),
    terminal("g1", { parent: "c1" }),
    terminal("c2", { parent: "p1" }),
    terminal("dead-mid", { parent: "p1", state: "exited" }),
    terminal("g2", { parent: "dead-mid" }),
    terminal("dead-leaf", { parent: "p1", state: "exited" }),
    terminal("dead-paned", { parent: "p1", state: "exited" }),
  ];
  const panes = [{ pane: "pane-dead", terminal: "dead-paned" }];
  assert.deepEqual(collectDescendantAddresses("p1", all, panes), ["g1", "c1", "c2", "g2", "dead-paned"]);

  // Cycle guard
  const cyclic = [terminal("a", { parent: "b" }), terminal("b", { parent: "a" })];
  assert.deepEqual(collectDescendantAddresses("a", cyclic, []), ["b"]);
});

test("buildClosePlan closes paned and parked sub-sessions bottom-up before the parent", () => {
  const all = [
    terminal("parent"),
    terminal("sub-paned", { parent: "parent", die_with_parent: false }),
    terminal("grand-parked", { parent: "sub-paned", die_with_parent: false }),
    terminal("sub-parked", { parent: "parent" }),
    terminal("unrelated"),
  ];
  const panes = [
    { pane: "pn-parent", terminal: "parent" },
    { pane: "pn-sub", terminal: "sub-paned" },
    { pane: "pn-other", terminal: "unrelated" },
  ];
  const plan = buildClosePlan("parent", all, panes);
  assert.deepEqual(plan.descendants, ["grand-parked", "sub-paned", "sub-parked"]);
  assert.deepEqual(plan.commands, [
    { name: "terminal.kill", args: { terminal: "grand-parked" } },
    { name: "pane.close", args: { pane: "pn-sub" } },
    { name: "terminal.kill", args: { terminal: "sub-parked" } },
    { name: "pane.close", args: { pane: "pn-parent" } },
  ]);

  // Closing a single sub-session only closes its own subtree, never its parent or siblings.
  const subPlan = buildClosePlan("sub-paned", all, panes);
  assert.deepEqual(subPlan.commands, [
    { name: "terminal.kill", args: { terminal: "grand-parked" } },
    { name: "pane.close", args: { pane: "pn-sub" } },
  ]);

  // Already-exited terminal with no pane is a safe no-op.
  assert.deepEqual(buildClosePlan("gone", [terminal("gone", { state: "exited" })], []), {
    descendants: [],
    commands: [],
  });
});

test("buildAgentMenuItems builds copy-id/pin/close for parents and copy-id/park/keep/close for sub-sessions", () => {
  const all = [
    terminal("parent", { name: "main-agent" }),
    terminal("sub1", { name: "reviewer", parent: "parent" }),
    terminal("sub2", { name: "qa", parent: "sub1" }),
    terminal("parked", { name: "bg-worker", parent: "parent" }),
  ];
  const panes = [
    { pane: "pn-parent", terminal: "parent" },
    { pane: "pn-sub1", terminal: "sub1" },
  ];
  const agents = [{ address: "parent", pane: "pn-parent", pinned: false }];

  const parentItems = buildAgentMenuItems({ address: "parent", isSub: false }, { agents, terminals: all, panes });
  assert.deepEqual(parentItems.map((i) => [i.id, i.label, i.hint ?? "", Boolean(i.separator)]), [
    ["copy-id", "Copy ID", "parent", false],
    ["pin", "Pin to top", "", false],
    ["close", "Close", "+3 sub", true],
  ]);
  assert.equal(parentItems[0].value, "parent");
  assert.deepEqual(parentItems[1].command, { name: "terminal.pin", args: { terminal: "parent", pinned: true } });

  const pinnedItems = buildAgentMenuItems(
    { address: "parent", isSub: false },
    { agents: [{ address: "parent", pane: "pn-parent", pinned: true }], terminals: [terminal("parent")], panes: [{ pane: "pn-parent", terminal: "parent" }] },
  );
  assert.deepEqual(pinnedItems.map((i) => [i.id, i.label, i.hint ?? ""]), [
    ["copy-id", "Copy ID", "parent"],
    ["pin", "Unpin", ""],
    ["close", "Close", ""],
  ]);

  const panedSubItems = buildAgentMenuItems({ address: "sub1", isSub: true }, { agents, terminals: all, panes });
  assert.deepEqual(panedSubItems.map((i) => [i.id, i.label, i.hint ?? "", Boolean(i.separator)]), [
    ["copy-id", "Copy ID", "sub1", false],
    ["park", "Send back to main-agent", "", false],
    ["close", "Close", "+1 sub", true],
  ]);
  assert.deepEqual(panedSubItems[1].command, { name: "terminal.park", args: { terminal: "sub1" } });

  const parkedSubItems = buildAgentMenuItems({ address: "parked", isSub: true }, { agents, terminals: all, panes });
  assert.deepEqual(parkedSubItems.map((i) => [i.id, i.label, i.hint ?? "", Boolean(i.separator)]), [
    ["copy-id", "Copy ID", "parked", false],
    ["keep", "Keep as tab", "", false],
    ["close", "Close", "", true],
  ]);
  assert.deepEqual(parkedSubItems[1].command, { name: "terminal.keep", args: { terminal: "parked" } });
});

test("liveChildren groups reparented hc.team.parent terminals under the new live parent while close plan keeps process parent", () => {
  const all = [
    terminal("t26r", { name: "old-po" }),
    terminal("t33t", { name: "new-po" }),
    terminal("t-dead", { state: "finished" }),
    terminal("role1", { name: "c7ff6c-dev", parent: "t26r", labels: { "hc.team.parent": "t33t" } }),
    terminal("build1", { name: "cargo", parent: "role1" }),
    terminal("stale-role", { name: "old-run", parent: "t26r", labels: { "hc.team.parent": "t-dead" } }),
    terminal("other", { name: "other-run", parent: "t26r", labels: { "hc.team.parent": "t26r" } }),
    terminal("cyc-a", { parent: "t33t", labels: { "hc.team.parent": "cyc-b" } }),
    terminal("cyc-b", { parent: "t33t", labels: { "hc.team.parent": "cyc-a" } }),
  ];
  const kids = liveChildren(all);
  assert.deepEqual(buildAgentRows("t33t", kids, {}, new Set()).map((r) => [r.t.address, r.lines]), [
    ["role1", ["└"]],
    ["build1", ["", "└"]],
  ]);
  assert.deepEqual(buildAgentRows("t26r", kids, {}, new Set()).map((r) => r.t.address), ["stale-role", "other"]);
  assert.deepEqual(buildAgentRows("cyc-a", kids, {}, new Set()).map((r) => r.t.address), ["cyc-b"]);

  const panes = [{ pane: "p-role1", terminal: "role1" }];
  const menu = buildAgentMenuItems({ address: "role1", isSub: true }, { agents: [], terminals: all, panes });
  assert.equal(menu.find((i) => i.id === "park")?.label, "Send back to new-po");

  // Process-lifetime close plan still follows t.parent (herdr-core die_with_parent ownership).
  assert.deepEqual(collectDescendantAddresses("t26r", all, panes), ["build1", "role1", "stale-role", "other"]);
});
