import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

// Load the mod's ESM as-is on Node 20, without a package.json in the mod folder.
const source = await readFile(new URL("../../herdr/hj-team/model.js", import.meta.url));
const teamModel = await import(`data:text/javascript;base64,${source.toString("base64")}`);
const {
  FLOW_PO, availableParents, buildLaunchArgs, buildLaunchNotice, buildMachineSetupPrompt, buildModelSyncPrompt, buildOnboardingPrompt, buildPresetEditPrompt, deriveSliceBoard, describeFlow, describeRoleCommand, describeRoleFlowSentence, describeTerminalHarness, extractTerminalUrl, findAfterCycle, formatCommandInput, formatValidationError, formDraftToPreset, groupRuns, groupRunsByParent, newPresetSkeleton,
  defaultEditScope, nextScaledRoleId, normalizePresetFromEdit, overlayBadge, overlayDocChips, overlayOf, overlayRemoveArgs, overlaySummaryChips, overlayVersionChip, parentRunsToFlowGraph, parseCommandInput, parseTerminalFooterModel, pickDefaultParent, pickFocusedParent, preparePresetForEdit, presetSaveArgs, presetToFlowGraph, presetToFormDraft, projectFormPreset, removedOverlayRoles, resolveSpaceCwd, roleActivity, roleCardinality, roleLaunchUnits, roleLiveInstances, roleOverlayMark, sortPresets, splitModelEffort, updateProjectNoticeLines, wouldCreateAfterCycle,
} = teamModel;

const terminal = (address, fields = {}) => ({ address, state: "live", ...fields });
const teamLabels = (runId, fields = {}) => ({
  "hc.team.run": runId, "hc.team.preset": "web-squad", "hc.team.cwd": "/work/web", ...fields,
});

test("groups live role and server terminals by run and parses the sender's last message", () => {
  const withParent = { "hc.team.parent": "t114" };
  const runs = groupRuns([
    terminal("t01"),
    terminal("t03", { labels: teamLabels("run001", { ...withParent, "hc.team.server": "web" }) }),
    terminal("t04", { status: "working", labels: teamLabels("run001", { ...withParent,
      "hc.team.role": "dev", "hc.team.last": "handoff|web-qa|Ready on port 3000" }) }),
    terminal("t05", { status: "blocked", labels: teamLabels("run001", { ...withParent, "hc.team.role": "reviewer" }) }),
    terminal("t06", { labels: teamLabels("run002", { "hc.team.role": "dev", "hc.team.last": "malformed" }) }),
    terminal("t07", { state: "exited", labels: teamLabels("stale1", { "hc.team.role": "dev" }) }),
    terminal("t08", { state: "exited", labels: teamLabels("run001", { "hc.team.role": "old-dev" }) }),
    terminal("vps/t04", { labels: teamLabels("run001", { "hc.team.role": "remote-dev" }) }),
    terminal("vps/t09", { labels: teamLabels("remote", { "hc.team.server": "remote-web" }) }),
  ]);
  assert.deepEqual(runs, [
    { runId: "run001", presetId: "web-squad", cwd: "/work/web", parent: "t114",
      roles: [
        { id: "dev", address: "t04", status: "working", last: { kind: "handoff", to: "web-qa", summary: "Ready on port 3000" } },
        { id: "reviewer", address: "t05", status: "blocked", last: null },
      ], servers: [{ id: "web", address: "t03", status: null, last: null }] },
    { runId: "run002", presetId: "web-squad", cwd: "/work/web", parent: null,
      roles: [{ id: "dev", address: "t06", status: null, last: null }], servers: [] },
  ]);
});

test("roleActivity prefers incoming task or live title while working/blocked, and last outgoing message when idle/done", () => {
  const [run] = groupRuns([
    terminal("t04", {
      status: "working", cwd: "/work/app", title: "π - app",
      labels: teamLabels("run001", {
        "hc.team.role": "dev",
        "hc.team.last": "handoff|web-qa|Old handoff",
        "hc.team.task": "parent|handoff|Implement PSR-1307 checkbox",
      }),
    }),
    terminal("t05", {
      status: "working", cwd: "/work/app", title: "✦ Auditing auth flow",
      program: { key: "claude", name: "Claude" },
      labels: teamLabels("run001", { "hc.team.role": "reviewer" }),
    }),
    terminal("t06", {
      status: "done", cwd: "/work/app", title: "π - app",
      labels: teamLabels("run001", {
        "hc.team.role": "web-qa",
        "hc.team.last": "result|parent|QA passed",
        "hc.team.task": "dev|handoff|Verify login",
      }),
    }),
  ]);
  assert.equal(run.roles[0].title, undefined);
  assert.equal(roleActivity(run.roles[0]), "← parent: Implement PSR-1307 checkbox");
  assert.equal(roleActivity(run.roles[1]), "Auditing auth flow");
  assert.equal(roleActivity(run.roles[2]), "result → parent: QA passed");
  // When done with no outgoing send yet, falls back to the last received task.
  assert.equal(roleActivity({ ...run.roles[0], status: "done", last: null }), "← parent: Implement PSR-1307 checkbox");
});

test("roleCardinality and scaled instance helpers map 1 고정 / 1~N / 0~1 / 0~N and next IDs", () => {
  assert.equal(roleCardinality({ default: true, scalable: false }).label, "1 고정");
  assert.equal(roleCardinality({ default: true, scalable: true }).label, "1~N");
  assert.equal(roleCardinality({ default: false, scalable: false }).label, "0~1");
  assert.equal(roleCardinality({ default: false, scalable: true }).label, "0~N");

  const dev = { id: "dev", scalable: true };
  const qa = { id: "web-qa", scalable: false };
  assert.equal(nextScaledRoleId(dev, new Set()), "dev");
  assert.equal(nextScaledRoleId(dev, new Set(["dev"])), "dev-2");
  assert.equal(nextScaledRoleId(dev, new Set(["dev-1", "dev-2"])), "dev-3");
  assert.deepEqual(roleLiveInstances(dev, new Set(["dev-2", "dev"])).map(x => x.id), ["dev", "dev-2"]);
  assert.equal(nextScaledRoleId(qa, new Set(["web-qa"])), null);
});

const local = { id: "web", tabs: [{ id: "main" }, { id: "qa" }] };
const elsewhere = { id: "native", tabs: [{ id: "other" }] };
const remote = { id: "vps/web", tabs: [{ id: "vps/other" }] };
const pane = (address, tab) => ({ pane: `p-${address}`, terminal: address, tab });
const agent = (address, fields = {}) => terminal(address, { program: { agent: true }, ...fields });
const fish = terminal("tfish", { program: { key: "shell", name: "fish", agent: false, shell: true } });
const zsh = terminal("tzsh", { program: { key: "shell", name: "zsh", agent: false, shell: true } });
const allPanes = [pane("tfish", "main"), pane("tzsh", "other"), pane("t11", "main"), pane("t12", "qa"), pane("t13", "qa"), pane("t14", "qa"), pane("vps/t11", "vps/other")];
const allTerminals = [fish, zsh, agent("t11"), agent("t12"), agent("t13", { state: "exited" }),
  agent("t14", { program: { agent: true, shell: true } }), agent("t15", { parent: "t11" }),
  agent("vps/t11"), agent("vps/t12", { labels: { "herdr.space": "web" } }),
  agent("t16", { labels: { "herdr.space": "web" } }), agent("t17", { parent: "t18" }), agent("t18", { parent: "t17" })];

test("defaults to the focused agent in the active space, otherwise the first eligible agent", () => {
  const pick = (focus, fallback) => pickDefaultParent(local, allPanes, allTerminals, focus, fallback);
  assert.equal(pick({ space: "web", terminal: "t12" }), "t12");
  assert.equal(pick({ space: "web", terminal: "t15" }), "t15");
  assert.equal(pick({ space: "web", shown: "t15", terminal: "t11" }), "t15");
  assert.equal(pick({ space: "web", agent: "t12", terminal: null }), "t12");
  assert.equal(pick({ space: "web", pane: "p-t12", terminal: null }), "t12");
  assert.equal(pick({ space: "web", terminal: null }, "t12"), "t12");
  assert.equal(pick({ space: "web", terminal: "tfish" }), "t11");
  assert.equal(pick({ space: "web", terminal: "t14" }), "t11");
  assert.equal(pick({ space: "vps/web", terminal: "vps/t11" }), "t11");
  assert.equal(pick(null), "t11");
  const activeSpace = { ...local, tabs: [{ id: "main" }, { id: "qa", active: true }] };
  const focusedPanes = allPanes.map(p => p.terminal === "t12" ? { ...p, focused: true } : p);
  assert.equal(pickFocusedParent(activeSpace, focusedPanes, allTerminals, { space: "web", terminal: null }), "t12");
  assert.equal(pickFocusedParent(local, allPanes, allTerminals, { space: "web", terminal: "tfish" }), null);
});

test("shell-only and absent spaces yield no parent even if another space has agents", () => {
  assert.equal(pickDefaultParent(elsewhere, allPanes, allTerminals, { space: "native", terminal: "tzsh" }), null);
  assert.equal(pickDefaultParent(null, allPanes, allTerminals, { terminal: "t12" }), null);
});

test("lists only live agents belonging to the active space, including parked descendants", () => {
  assert.deepEqual(availableParents(local, allPanes, allTerminals).map(t => t.address), ["t11", "t12", "t15", "t16"]);
  assert.deepEqual(availableParents(remote, allPanes, allTerminals).map(t => t.address), ["vps/t11", "vps/t12"]);
  assert.deepEqual(availableParents(elsewhere, allPanes, allTerminals), []);
});

test("resolves cwd only from the active local tab, then the space folder", () => {
  const space = { ...local, folder: "/space-root", tabs: [{ id: "main" }, { id: "qa", active: true }] };
  const projectPanes = [
    { ...pane("t11", "main"), cwd: "/wrong-repo" },
    { ...pane("t12", "qa"), cwd: "/active-first" },
    { ...pane("t13", "qa"), cwd: "/active-focused" },
    { ...pane("t14", "qa"), cwd: null },
  ];
  const focus = (address, tab = "qa", id = "web") => ({ ...pane(address, tab), space: id });
  assert.equal(resolveSpaceCwd(space, projectPanes, focus("t13")), "/active-focused");
  assert.equal(resolveSpaceCwd(space, projectPanes, focus("t14")), "/active-first");
  assert.equal(resolveSpaceCwd(space, projectPanes, focus("t11", "main")), "/active-first");
  assert.equal(resolveSpaceCwd(space, projectPanes, focus("t13", "qa", "elsewhere")), "/active-first");
  assert.equal(resolveSpaceCwd(space, projectPanes.slice(0, 1), null), "/space-root");
  assert.equal(resolveSpaceCwd(local, projectPanes, focus("t11", "main")), null);
  assert.equal(resolveSpaceCwd({ ...space, folder: "" }, [], null), null);
  assert.equal(resolveSpaceCwd({ ...space, machine: "vps" }, projectPanes, focus("t13")), null);
  assert.equal(resolveSpaceCwd(null, projectPanes, focus("t13")), null);
});

test("overlayOf and overlayBadge support all states and older CLI results", () => {
  assert.deepEqual(overlayOf({ hasOverlay: true, overlayDir: "/p/docs" }),
    { state: "docs", dir: "/p/docs", summary: null, docs: null, error: null });
  assert.equal(overlayOf({}).state, "none");
  const overlay = { state: "config", summary: { count: 3 } };
  assert.equal(overlayOf({ overlay }), overlay);
  assert.equal(overlayBadge({ state: "none" }), null);
  assert.deepEqual(overlayBadge({ state: "docs" }), { label: "docs", tone: "muted" });
  assert.deepEqual(overlayBadge(overlay), { label: "override 3", tone: "accent" });
  assert.deepEqual(overlayBadge({ state: "broken" }), { label: "override ⚠", tone: "danger" });
  assert.deepEqual(overlayBadge({ state: "docs", outdated: true }), { label: "docs ↑", tone: "muted" });
  assert.deepEqual(overlayBadge({ ...overlay, outdated: true }), { label: "override 3 ↑", tone: "accent" });
});

test("overlayVersionChip and updateProjectNoticeLines keep the override and global versions apart", () => {
  assert.equal(overlayVersionChip({ state: "none" }, 2), null);
  assert.equal(overlayVersionChip(null), null);
  assert.equal(overlayVersionChip({ state: "broken", version: null, baseVersion: null, outdated: true }, 2), null);
  assert.deepEqual(overlayVersionChip({ state: "config", version: 4, baseVersion: 2, outdated: false }, 2),
    { label: "v2.4", tone: "muted", tip: "전역 v2 기준 · 이 프로젝트 override 4번째 수정" });
  const behind = overlayVersionChip({ state: "docs", version: 4, baseVersion: 2, outdated: true }, 3);
  assert.deepEqual([behind.label, behind.tone], ["v2.4", "warn"]);
  assert.match(behind.tip, /v3\.1/);
  assert.equal(overlayVersionChip({ state: "docs", version: null, baseVersion: null, outdated: true }, 3).label, "v—");
  assert.equal(overlayVersionChip({ state: "docs", version: 2, baseVersion: null, outdated: true }, 3).label, "v—.2");
  const result = { id: "web", changed: true, previousVersion: 2, version: 1, previousBaseVersion: 1, globalVersion: 3,
    created: ["roles/qa.md"], stale: { roles: ["reviewer"], servers: ["mock"] }, orphanDocs: ["roles/reviewer.md"] };
  assert.deepEqual(updateProjectNoticeLines(result), [
    "v1.2 → v3.1",
    "추가: roles/qa.md",
    "전역에 없는 override: role reviewer, server mock · 정리하려면 hc-team update-project web --prune",
    "역할이 없는 문서(유지): roles/reviewer.md",
  ]);
  assert.deepEqual(updateProjectNoticeLines({ ...result, changed: false, created: [], stale: { roles: [], servers: [] }, orphanDocs: [] }),
    ["v3.1 · 최신"]);
});

test("overlaySummaryChips, overlayDocChips, and roleOverlayMark describe project changes", () => {
  const summary = { fields: ["description", "preview"], roles: {
    removed: ["reviewer"], added: ["qa"], changed: [{ id: "dev", fields: ["default", "route", "tools", "title"] }],
  }, servers: { changed: ["web"], added: ["mock"], removed: ["api"] }, count: 7 };
  const overlay = { state: "config", summary };
  assert.deepEqual(overlaySummaryChips(summary), ["−reviewer", "+qa", "~dev default,route,tools,…", "servers ~web +mock −api", "description", "preview"]);
  assert.deepEqual(overlaySummaryChips(summary, 3), ["−reviewer", "+qa", "+4"]);
  assert.deepEqual(overlaySummaryChips(summary, 0), []);
  assert.deepEqual(overlayDocChips({ shared: true, roles: ["dev", "qa"], tools: ["seed.sh"], other: 2 }), ["shared.md", "roles 2", "tools 1", "+2 other"]);
  assert.deepEqual(overlayDocChips(null), []);
  assert.deepEqual(roleOverlayMark(overlay, { id: "qa" }), { glyph: "+" });
  assert.deepEqual(roleOverlayMark(overlay, { id: "dev", default: false }), { glyph: "~", fields: summary.roles.changed[0].fields, defaultOff: true });
  assert.equal(roleOverlayMark(overlay, { id: "dev", default: true }).defaultOff, false);
  assert.equal(roleOverlayMark(overlay, { id: "other" }), null);
  assert.equal(roleOverlayMark({ ...overlay, state: "broken" }, { id: "qa" }), null);
  assert.deepEqual(removedOverlayRoles(overlay), ["reviewer"]);
  assert.deepEqual(removedOverlayRoles({ ...overlay, state: "broken" }), []);
});

test("sortPresets ranks config and broken ahead of docs and none before recency and name", () => {
  const presets = [
    { id: "zebra", name: "Zebra" }, { id: "alpha", name: "Alpha" }, { id: "recent", name: "Recent" },
    { id: "docs", name: "Docs", hasOverlay: true },
    { id: "config", name: "Config", overlay: { state: "config" } },
    { id: "broken", name: "Broken", overlay: { state: "broken" } },
  ];
  const sorted = sortPresets(presets, { recent: 9000, broken: 2000 });
  assert.deepEqual(sorted.map(entry => entry.id), ["broken", "config", "docs", "recent", "alpha", "zebra"]);
  assert.deepEqual(presets.map(entry => entry.id), ["zebra", "alpha", "recent", "docs", "config", "broken"]);
  assert.deepEqual(sortPresets([{ id: "constructor", name: "A" }, presets[2]], { recent: 9000 }).map(entry => entry.id), ["recent", "constructor"]);
});

test("defaultEditScope, presetSaveArgs, and overlayRemoveArgs honor scope and reviewed fingerprints", () => {
  for (const state of ["none", "docs", "config", "broken"]) {
    assert.equal(defaultEditScope({ state, hasProject: false }), "global");
    assert.equal(defaultEditScope({ state, hasProject: true }), state === "none" ? "global" : "project");
  }
  assert.deepEqual(presetSaveArgs({ scope: "global", text: "{}", isNew: true }), ["preset", "save", "--json", "{}"]);
  assert.deepEqual(presetSaveArgs({ scope: "global", text: "{}", origId: "a", origSha: "g" }),
    ["preset", "save", "--json", "{}", "--update", "--expected-id", "a", "--expected-sha", "g"]);
  assert.deepEqual(presetSaveArgs({ scope: "project", text: "{}", origId: "a", origSha: "g", cwd: "/p" }),
    ["overlay", "save", "a", "--merged", "--json", "{}", "--cwd", "/p", "--expected-global-sha", "g"]);
  assert.deepEqual(presetSaveArgs({ scope: "project", text: "{}", origId: "a", origSha: "g", overlaySha: "o", cwd: "/p" }),
    ["overlay", "save", "a", "--merged", "--json", "{}", "--cwd", "/p", "--expected-global-sha", "g", "--update", "--expected-sha", "o"]);
  assert.deepEqual(overlayRemoveArgs({ id: "a", cwd: "/p" }), ["overlay", "remove", "a", "--cwd", "/p", "--json"]);
  assert.deepEqual(overlayRemoveArgs({ id: "a", cwd: "/p", mode: "all", planSha: "all-sha" }),
    ["overlay", "remove", "a", "--cwd", "/p", "--yes", "--expected-plan", "all-sha", "--json"]);
  assert.deepEqual(overlayRemoveArgs({ id: "a", cwd: "/p", mode: "config", planSha: "config-sha" }),
    ["overlay", "remove", "a", "--cwd", "/p", "--config-only", "--yes", "--expected-plan", "config-sha", "--json"]);
});

test("builds exact launch argv with explicit parent choice and no shell escaping", () => {
  assert.deepEqual(buildLaunchArgs({
    presetId: "web-squad", cwd: "/work/my repo", parent: "t114", selectedRoles: ["qa", "dev"],
    task: 'Verify "search" & confirm', withServers: true,
  }), ["launch", "web-squad", "--json", "--cwd", "/work/my repo", "--parent", "t114", "--roles", "qa,dev", '--task=Verify "search" & confirm', "--with-servers"]);
  assert.deepEqual(buildLaunchArgs({ presetId: "web-squad", cwd: "/work/web", task: "--help" }),
    ["launch", "web-squad", "--json", "--cwd", "/work/web", "--no-parent", "--task=--help"]);
  assert.deepEqual(buildLaunchArgs({ presetId: "web-squad", cwd: "/work/web", parent: null, selectedRoles: ["dev"], task: "", withServers: false }),
    ["launch", "web-squad", "--json", "--cwd", "/work/web", "--no-parent", "--roles", "dev"]);
  assert.deepEqual(buildLaunchArgs({ presetId: "web-squad", cwd: "/work/web", parent: null }),
    ["launch", "web-squad", "--json", "--cwd", "/work/web", "--no-parent"]);
  assert.deepEqual(buildLaunchArgs({ presetId: "web-squad", cwd: "/work/web", runId: "abc123", selectedRoles: ["qa"], notifyParent: true }),
    ["launch", "web-squad", "--json", "--cwd", "/work/web", "--run", "abc123", "--roles", "qa", "--notify-parent"]);
  assert.deepEqual(buildLaunchArgs({ presetId: "web-squad", cwd: "/work/web", parent: "t11", selectedRoles: ["worker", "qa"], roleCounts: { worker: 5, qa: 1 }, withServers: true }),
    ["launch", "web-squad", "--json", "--cwd", "/work/web", "--parent", "t11", "--roles", "worker=5,qa", "--with-servers"]);
});

test("describes mixed harness commands without treating unknown executables as a known agent", () => {
  assert.deepEqual(describeRoleCommand(["/opt/bin/claude", "--model=opus", "--effort", "high"]),
    { executable: "/opt/bin/claude", name: "Claude", icon: "claude", model: "opus · high" });
  assert.deepEqual(describeRoleCommand(["codex", "-m", "gpt-5", "-c", 'model_reasoning_effort="xhigh"']),
    { executable: "codex", name: "Codex", icon: "codex", model: "gpt-5 · xhigh" });
  assert.deepEqual(describeRoleCommand(["pi", "--provider", "openai", "--model", "gpt-6.2-sol", "--thinking=high"]),
    { executable: "pi", name: "Pi", icon: "pi", model: "openai · gpt-6.2-sol · high" });
  assert.deepEqual(describeRoleCommand(["agy"]), { executable: "agy", name: "Antigravity", icon: "antigravity", model: "" });
  assert.deepEqual(describeRoleCommand(["C:\\bin\\custom-cli"]),
    { executable: "C:\\bin\\custom-cli", name: "custom-cli", icon: null, model: "" });
});

test("describes an unresolved route without requiring a command", () => {
  assert.deepEqual(describeRoleCommand(undefined, "unknown route: deep-review"),
    { executable: "", name: "Unresolved", icon: null, model: "", error: "unknown route: deep-review" });
  assert.equal(describeRoleCommand([]).error, "Role command is unavailable.");
});

test("creates a fresh, schema-v1 preset with a runnable default role", () => {
  const first = newPresetSkeleton();
  assert.deepEqual(JSON.parse(JSON.stringify(first)), first);
  assert.equal(first.schemaVersion, 1);
  assert.match(first.id, /^[a-z0-9][a-z0-9-]{0,31}$/);
  assert.ok(first.name.length > 0 && first.name.length <= 80);
  assert.equal(first.roles.length, 1);
  const [role] = first.roles;
  assert.match(role.id, /^(?!parent$)[a-z0-9][a-z0-9_-]{0,23}$/);
  assert.ok(role.title.length > 0 && role.title.length <= 60);
  assert.deepEqual(role.command, ["pi"]);
  assert.equal(role.default, true);
  assert.ok(role.instructions.trim());
  assert.deepEqual(role.talksTo, []);
  role.command.push("--test");
  assert.deepEqual(newPresetSkeleton().roles[0].command, ["pi"]);
});

test("extracts stderr or stdout validation issues by JSON Pointer and keeps plain diagnostics", () => {
  const validation = JSON.stringify({ error: { message: "Invalid preset", issues: [
    { path: "/roles/0/command", message: "must contain an executable" }, { path: "", message: "unexpected key" },
  ] } });
  const expected = "Invalid preset\n/roles/0/command: must contain an executable\n/: unexpected key";
  assert.equal(formatValidationError(validation, ""), expected);
  assert.equal(formatValidationError("warning from stderr", validation), expected);
  assert.equal(formatValidationError("", '{"error":{"message":"Already exists"}}'), "Already exists");
  assert.equal(formatValidationError(" not installed\n", ""), "not installed");
  assert.equal(formatValidationError("", " missing overlay \n"), "missing overlay");
  assert.equal(formatValidationError("", ""), "hc-team failed without diagnostics.");
});

test("builds a model sync prompt for the focused agent and ignores empty input", () => {
  assert.equal(buildModelSyncPrompt({ request: "   ", modelsPath: "/p/_models.md", routesPath: "/p/_routes.json" }), null);
  const prompt = buildModelSyncPrompt({
    request: "pi - deepseek 4.1 추가해줘",
    modelsPath: "/Users/hj/.herdr/hj-team/_models.md",
    routesPath: "/Users/hj/.herdr/hj-team/_routes.json",
  });
  assert.match(prompt, /pi - deepseek 4\.1 추가해줘/);
  assert.match(prompt, /\/Users\/hj\/\.herdr\/hj-team\/_models\.md/);
  assert.match(prompt, /\/Users\/hj\/\.herdr\/hj-team\/_routes\.json/);
});

test("buildPresetEditPrompt confines global edits and ignores empty input", () => {
  assert.equal(buildPresetEditPrompt({ presetId: "bugfix-triage", request: "  " }), null);
  assert.equal(buildPresetEditPrompt({ request: "change", scope: "global" }), null);
  const params = { presetId: "bugfix-triage", presetName: "Bugfix Triage", presetsDir: "/tmp/hj-team",
    projectRoot: "/work/my app", overlayDir: "/work/my app/docs/agent-presets/bugfix-triage",
    request: "verifier 역할을 선택 역할로 바꿔줘", scope: "global" };
  const prompt = buildPresetEditPrompt({ ...params, overlayState: "config" });
  assert.match(prompt, /Bugfix Triage \(bugfix-triage\)/);
  assert.match(prompt, /\/tmp\/hj-team\/bugfix-triage\.json/);
  assert.match(prompt, /\/work\/my app\/docs\/agent-presets\/bugfix-triage/);
  assert.match(prompt, /hc-team preset save --stdin --update --expected-id bugfix-triage --expected-sha <globalSha>/);
  assert.match(prompt, /--cwd '\/work\/my app'/);
  assert.doesNotMatch(prompt, /overlay save/);
  assert.doesNotMatch(buildPresetEditPrompt({ ...params, overlayState: "none" }), /overlay show/);
});

test("buildPresetEditPrompt preserves existing project overrides, including broken config recovery", () => {
  const params = { presetId: "a", request: "change", scope: "project", projectRoot: "/work/app", presetsDir: "/tmp/hj-team" };
  assert.equal(buildPresetEditPrompt({ ...params, projectRoot: null }), null);
  for (const overlayState of ["none", "docs", "config"]) {
    const prompt = buildPresetEditPrompt({ ...params, overlayState });
    assert.match(prompt, /\/work\/app\/docs\/agent-presets\/a/);
    for (const expected of ["overlay save", "--merged", "--expected-global-sha", "--expected-sha", "mergedPreset"]) assert.ok(prompt.includes(expected));
    assert.doesNotMatch(prompt, /preset save|바꿀 부분만/);
    assert.equal(prompt.includes("새로 생성"), overlayState === "none");
  }
  const broken = buildPresetEditPrompt({ ...params, overlayState: "broken", overlayError: { message: "bad JSON" } });
  assert.match(broken, /bad JSON/);
  assert.match(broken, /overlayPreset 전체/);
  assert.match(broken, /--update --expected-sha/);
  assert.doesNotMatch(broken, /--merged|preset save|바꿀 부분만/);
  assert.match(buildPresetEditPrompt({ ...params, projectRoot: "/tmp/it's mine" }), /--cwd '\/tmp\/it'\\''s mine'/);
});

test("agent edit commands bind the panel store even when the receiving shell has a different store", async t => {
  const bin = await mkdtemp(join(tmpdir(), "team-prompt-"));
  t.after(() => rm(bin, { recursive: true, force: true }));
  await writeFile(join(bin, "hc-team"), "#!/bin/sh\nprintf '%s\\n' \"$HERDR_MOD_HJ_TEAM_DIR\" \"$@\"\n", { mode: 0o700 });
  const presetsDir = "/tmp/panel's custom presets", projectRoot = "/work/Dev's project";
  const env = { ...process.env, PATH: bin, HERDR_MOD_HJ_TEAM_DIR: "/tmp/agent-presets", HC_TEAM_PRESETS_DIR: "/tmp/legacy-presets" };
  for (const [scope, overlayState] of [["global", "config"], ["project", "none"], ["project", "broken"]]) {
    const params = { presetId: "example", scope, request: "rename", presetsDir, projectRoot, overlayState };
    assert.equal(buildPresetEditPrompt({ ...params, presetsDir: null }), null);
    const prompt = buildPresetEditPrompt(params);
    // Run each generated CLI snippet in a new POSIX shell, like independent agent tool calls.
    const commands = [...prompt.matchAll(/`([^`]*?\bhc-team [^`]+)`/g)].map(m => m[1]);
    assert.ok(commands.length >= 3);
    for (const command of commands) {
      const output = execFileSync("/bin/sh", ["-c", command.replace(/<(globalSha|overlaySha)>/g, "reviewed-sha")], { env, encoding: "utf8" });
      const [dir, ...args] = output.trimEnd().split("\n");
      assert.equal(dir, presetsDir, command);
      if (args.includes("--cwd")) assert.equal(args[args.indexOf("--cwd") + 1], projectRoot);
    }
  }
});

test("builds a machine setup prompt pointing to machine.json", () => {
  const prompt = buildMachineSetupPrompt({ machinePath: "/tmp/machine.json", presetsDir: "/tmp/presets" });
  assert.match(prompt, /\/tmp\/machine\.json/);
  assert.match(prompt, /hc-team machine show --json/);
  assert.match(prompt, /hc-team machine save --stdin/);
});

test("builds an onboarding prompt pointing to user presets dir and machine.json", () => {
  const prompt = buildOnboardingPrompt({ presetsDir: "/tmp/hj-team", machinePath: "/tmp/machine.json" });
  assert.match(prompt, /\/tmp\/hj-team/);
  assert.match(prompt, /\/tmp\/machine\.json/);
  assert.match(prompt, /_tools\.md/);
  assert.match(prompt, /hc-team routes save --stdin/);
});

test("expands route commands for Edit JSON and normalizes untouched vs customized roles on save", () => {
  const routes = {
    implement: { command: ["pi", "--provider", "openai", "--model", "gpt-6.2-sol", "--thinking", "high"] },
    plan: { command: ["claude", "--model", "claude-fable-5-2", "--effort", "xhigh"] },
  };
  const globalPreset = {
    schemaVersion: 1, id: "team", name: "Team",
    roles: [
      { id: "dev", title: "Dev", route: "implement", instructions: "Build." },
      { id: "qa", title: "QA", route: "implement", instructions: "Test." },
      { id: "custom", title: "Custom", command: ["agy", "--model", "gemini-4-neon-high"], instructions: "Check." },
      { id: "broken", title: "Broken", route: "missing", instructions: "Fix." },
    ],
  };
  const { doc, autoCommands } = preparePresetForEdit(globalPreset, routes);
  assert.deepEqual(Object.keys(doc.roles[0]), ["id", "title", "route", "command", "instructions"]);
  assert.deepEqual(doc.roles[0].command, routes.implement.command);
  assert.deepEqual(doc.roles[2].command, ["agy", "--model", "gemini-4-neon-high"]);
  assert.equal(Object.hasOwn(doc.roles[3], "command"), false);

  // User customizes dev's model, switches qa's route without touching command, and leaves custom alone.
  const edited = structuredClone(doc);
  edited.roles[0].command = ["claude", "--model", "claude-fable-5-2", "--effort", "high"];
  edited.roles[1].route = "plan";
  const normalized = JSON.parse(normalizePresetFromEdit(JSON.stringify(edited), routes, autoCommands));
  assert.deepEqual(normalized.roles[0], {
    id: "dev", title: "Dev", command: ["claude", "--model", "claude-fable-5-2", "--effort", "high"], instructions: "Build.",
  });
  assert.deepEqual(normalized.roles[1], {
    id: "qa", title: "QA", route: "plan", instructions: "Test.",
  });
  assert.deepEqual(normalized.roles[2], globalPreset.roles[2]);

  // Untouched command keeps shared route link; malformed JSON passes through untouched.
  const unchanged = JSON.parse(normalizePresetFromEdit(JSON.stringify(doc), routes, autoCommands));
  assert.deepEqual(unchanged.roles[0], globalPreset.roles[0]);
  assert.equal(normalizePresetFromEdit("{invalid", routes, autoCommands), "{invalid");
});

test("projectFormPreset retains untouched project fields and empty values despite form normalization", () => {
  const original = { schemaVersion: 1, id: "a", name: "A", preview: {}, servers: [], roles: [
    { id: "dev", title: "Dev", route: "implement", instructions: "Build", after: [], default: false, paired: "batch" },
    { id: "qa", title: "QA", command: ["pi"], instructions: "Check" },
  ] };
  const baseline = { schemaVersion: 1, id: "a", name: "A", preview: {}, roles: [
    { id: "dev", title: "Dev", route: "implement", instructions: "Build", default: false, paired: true },
    { id: "qa", title: "QA", command: ["pi"], instructions: "Check", default: true },
  ] };
  assert.deepEqual(projectFormPreset(original, baseline, structuredClone(baseline)), original);
  const edited = structuredClone(baseline);
  edited.description = "New description";
  edited.roles[0].route = "review";
  edited.roles[1].title = "Quality";
  assert.deepEqual(projectFormPreset(original, baseline, edited), { ...original, description: "New description", roles: [
    { ...original.roles[0], route: "review" }, { ...original.roles[1], title: "Quality" },
  ] });
  edited.roles[0].default = true;
  edited.roles.splice(1, 1);
  edited.roles.push({ id: "new", title: "New", command: ["pi"], default: true, instructions: "New" });
  const changed = projectFormPreset(original, baseline, edited);
  assert.equal(changed.roles[0].default, true);
  assert.deepEqual(changed.roles.map(role => role.id), ["dev", "new"]);
  assert.equal(Object.hasOwn(original, "description"), false, "does not mutate the source");
});

test("round-trips form draft with boolean options, servers, multiline commands, and comma tools", () => {
  assert.deepEqual(parseCommandInput(`codex -m gpt-6.2-astra -c 'model_reasoning_effort="xhigh"'`),
    ["codex", "-m", "gpt-6.2-astra", "-c", 'model_reasoning_effort="xhigh"']);
  assert.deepEqual(parseCommandInput('["bun", "dev", "--port", "{port}"]'), ["bun", "dev", "--port", "{port}"]);
  assert.equal(formatCommandInput(["bun", "dev", "--port", "{port}"]), "bun dev --port {port}");
  const multilineCmd = ["sh", "-c", "echo first\necho second"];
  assert.deepEqual(parseCommandInput(formatCommandInput(multilineCmd)), multilineCmd);

  const routes = { implement: { command: ["pi", "--model", "gpt-6.2-sol"] } };
  const input = {
    schemaVersion: 1,
    id: "parallel-squad",
    name: "Parallel Squad",
    description: "Run isolated workers",
    po: "Relay user questions to worker.",
    servers: [{ id: "web", command: ["bun", "dev", "--port", "{port}"], cwd: "apps/web" }],
    roles: [
      {
        id: "worker", title: "Worker", route: "implement",
        default: true, readOnly: false, scalable: true, worktree: true, ownServer: true,
        skills: ["ego-browser"], tools: ["rg --glob=*.{js,ts}", "simple-pr"], owns: ["src/**"], talksTo: ["qa"], checkpoints: ["tests pass"],
        instructions: "Build in isolated worktree.",
      },
      {
        id: "qa", title: "QA", command: ["agy", "--model", "gemini-4-neon-medium"],
        default: false, readOnly: true, verify: true,
        instructions: "Verify.",
      },
    ],
  };
  const draft = presetToFormDraft(input, routes);
  assert.equal(draft.roles[0].scalable, true);
  assert.equal(draft.roles[0].worktree, true);
  assert.equal(draft.roles[0].ownServer, true);
  assert.equal(draft.roles[1].verify, true);
  assert.equal(draft.roles[1].mode, "command");
  const rebuilt = formDraftToPreset(draft);
  assert.deepEqual(rebuilt, {
    schemaVersion: 1,
    id: "parallel-squad",
    name: "Parallel Squad",
    description: "Run isolated workers",
    po: "Relay user questions to worker.",
    servers: [{ id: "web", command: ["bun", "dev", "--port", "{port}"], cwd: "apps/web" }],
    roles: [
      {
        id: "worker", title: "Worker", route: "implement",
        default: true, scalable: true, worktree: true, ownServer: true,
        skills: ["ego-browser"], tools: ["rg --glob=*.{js,ts}", "simple-pr"], owns: ["src/**"], talksTo: ["qa"], checkpoints: ["tests pass"],
        instructions: "Build in isolated worktree.",
      },
      {
        id: "qa", title: "QA", command: ["agy", "--model", "gemini-4-neon-medium"],
        default: false, readOnly: true, verify: true,
        instructions: "Verify.",
      },
    ],
  });
});

test("deriveSliceBoard summarizes open slices up to cap, collapses settled slices, and exposes latest preview URL", () => {
  const jsonl = [
    { from: "parent", to: "dev", kind: "handoff", slice: "S1", summary: "One" },
    { from: "dev", to: "qa", kind: "ready", slice: "S1", round: 1, url: "http://localhost:3000" },
    { from: "qa", to: "dev", kind: "review", slice: "S1", round: 1, verdict: "pass" },
    { from: "system", to: "parent", kind: "result", slice: "S1", round: 1, settled: true },
    { from: "parent", to: "dev", kind: "handoff", slice: "S2", summary: "Two" },
    { from: "dev", to: "qa", kind: "ready", slice: "S2", round: 1, url: "http://localhost:3000/v2" },
    { from: "dev", to: "reviewer", kind: "ready", slice: "S2", round: 1, url: "http://localhost:3000/v2" },
    { from: "qa", to: "dev", kind: "review", slice: "S2", round: 1, verdict: "fail" },
    { from: "parent", to: "dev", kind: "handoff", slice: "S3", summary: "Three", queued: true },
  ].map(x => JSON.stringify(x)).join("\n");
  const board = deriveSliceBoard(jsonl, 3);
  assert.equal(board.previewUrl, "http://localhost:3000/v2");
  assert.equal(board.settledCount, 1);
  assert.equal(board.hiddenOpenCount, 0);
  assert.deepEqual(board.visible, [
    {
      id: "S2", owner: "dev", state: "ready", round: 1, url: "http://localhost:3000/v2", large: false,
      checks: [{ id: "qa", verdict: "fail" }, { id: "reviewer", verdict: null }],
    },
    {
      id: "S3", owner: "dev", state: "queued", round: 0, url: null, large: false, checks: [],
    },
  ]);
});

test("groupRunsByParent groups runs under each parent with live/working/blocked counts and orders live parents first", () => {
  const runs = [
    { runId: "r1", parent: null, roles: [{ id: "dev", status: "idle" }], servers: [] },
    { runId: "r2", parent: "tdead", roles: [{ id: "dev", status: "blocked" }], servers: [] },
    { runId: "r3", parent: "tpo1", roles: [{ id: "dev", status: "working" }, { id: "qa", status: "idle" }], servers: [] },
    { runId: "r4", parent: "tpo1", roles: [{ id: "rev", status: "working" }], servers: [] },
  ];
  const liveByAddr = new Map([["tpo1", { address: "tpo1", status: "idle" }]]);
  const grouped = groupRunsByParent(runs, liveByAddr);
  assert.deepEqual(grouped.map(g => ({ key: g.key, parent: g.parent, runIds: g.runs.map(r => r.runId), roleCount: g.roleCount, workingCount: g.workingCount, blockedCount: g.blockedCount })), [
    { key: "tpo1", parent: "tpo1", runIds: ["r3", "r4"], roleCount: 3, workingCount: 2, blockedCount: 0 },
    { key: "tdead", parent: "tdead", runIds: ["r2"], roleCount: 1, workingCount: 0, blockedCount: 1 },
    { key: "__none__", parent: null, runIds: ["r1"], roleCount: 1, workingCount: 0, blockedCount: 0 },
  ]);
});

test("buildLaunchNotice returns null on clean launch and surfaces only real failures", () => {
  assert.equal(buildLaunchNotice({
    success: true,
    output: { runId: "abc123", roles: [{ id: "dev", sent: true }, { id: "qa", sent: true }], servers: [{ id: "web", ready: true }] },
  }), null);
  assert.deepEqual(buildLaunchNotice({
    success: true,
    output: { runId: "abc123", roles: [{ id: "dev", sent: true }, { id: "qa", sent: false, reason: "blocked" }], servers: [] },
  }), { title: "Launch · #abc123", lines: ["qa: blocked"], error: null });
  const failed = buildLaunchNotice({
    success: false,
    output: { runId: "abc123", roles: [{ id: "dev", sent: false, reason: "spawn failed" }], servers: [] },
  });
  assert.equal(failed.error, "No roles were launched successfully.");
  assert.deepEqual(failed.lines, ["dev: spawn failed"]);
});

test("describeFlow, cycle detection, role flow sentence, and after form round-trip match CLI rules", () => {
  const roles = [
    { id: "architect", default: true, readOnly: true, verify: false, after: [] },
    { id: "builder", default: true, readOnly: false, verify: false, after: ["architect"] },
    { id: "critic", default: true, readOnly: true, verify: true, after: ["architect", "builder"] },
    { id: "advisor", default: false, readOnly: true, verify: false, after: [] },
  ];
  const flow = describeFlow(roles);
  assert.deepEqual(flow.errors, []);
  assert.deepEqual(flow.chains.map(c => c.text), ["architect [critic] ✓→ builder [critic]"]);
  assert.deepEqual(flow.loose, []);
  assert.deepEqual(flow.intake, { head: null, leads: ["architect"], steps: [{ id: "advisor", default: false, reviewers: [], arrow: null }] });
  assert.equal(findAfterCycle(roles), null);
  assert.equal(wouldCreateAfterCycle(roles, "architect", "builder"), true);
  assert.equal(wouldCreateAfterCycle(roles, "advisor", "builder"), false);
  assert.match(describeRoleFlowSentence(roles[0], roles), /critic 검토 → builder 이어받기/);
  assert.match(describeRoleFlowSentence(roles[2], roles), /architect, builder가 ready하면/);
  assert.equal(describeRoleFlowSentence(roles[3], roles), "분석 단계: architect ready → advisor → PO에게 결과 전달");

  const draft = presetToFormDraft({
    schemaVersion: 1, id: "pipe", name: "Pipe",
    roles: [
      { id: "architect", title: "Arch", command: ["pi"], default: true, readOnly: true, instructions: "Plan." },
      { id: "builder", title: "Build", command: ["pi"], default: true, after: ["architect"], instructions: "Code." },
      { id: "critic", title: "Critic", command: ["pi"], default: true, readOnly: true, verify: true, after: ["architect", "builder"], instructions: "Review." },
    ],
  }, {});
  assert.deepEqual(draft.roles[1].after, ["architect"]);
  assert.deepEqual(draft.roles[2].after, ["architect", "builder"]);
  const rebuilt = formDraftToPreset(draft);
  assert.equal(Object.hasOwn(rebuilt.roles[0], "after"), false);
  assert.deepEqual(rebuilt.roles[1].after, ["architect"]);
  assert.deepEqual(rebuilt.roles[2].after, ["architect", "builder"]);
});

test("deriveSliceBoard matches CLI parity fixture and groupRunsByParent aggregates exception-first counts", async () => {
  const fixture = await readFile(new URL("../fixtures/pipeline-events.jsonl", import.meta.url), "utf8");
  const board = deriveSliceBoard(fixture, 3);
  const byId = Object.fromEntries(board.slices.map(s => [s.id, { phase: s.phase, upstream: s.upstream, verdicts: s.verdicts }]));
  assert.deepEqual(byId, {
    S1: { phase: "done", upstream: null, verdicts: { critic: "pass" } },
    S2: { phase: "active", upstream: null, verdicts: {} },
    S3: { phase: "done", upstream: "S1", verdicts: { critic: "pass" } },
    S4: { phase: "needs-human", upstream: null, verdicts: { critic: "fail" } },
    S5: { phase: "needs-human", upstream: null, verdicts: {} },
    S6: { phase: "fixing", upstream: null, verdicts: { critic: "fail" } },
    S7: { phase: "queued", upstream: null, verdicts: {} },
    S8: { phase: "reviewing", upstream: null, verdicts: {} },
  });
  assert.equal(board.slices.find(s => s.id === "S3").lineage, "S1 ✓ › S3");
  assert.deepEqual(board.needsHuman.map(s => s.id), ["S4", "S5"]);
  assert.deepEqual(board.inProgress.map(s => s.id), ["S6", "S8", "S2"]);
  assert.equal(board.hiddenInProgressCount, 1);
  assert.deepEqual(board.counts, { needsHuman: 2, fixing: 1, active: 3, done: 2 });

  const grouped = groupRunsByParent(
    [{ runId: "r1", parent: "tpo", roles: [{ id: "builder", status: "blocked" }], servers: [] }],
    new Map([["tpo", { address: "tpo", status: "idle" }]]),
    new Map([["r1", board]]),
  );
  assert.equal(grouped[0].needsHumanCount, 3);
  assert.equal(grouped[0].fixingCount, 1);
  assert.equal(grouped[0].activeSliceCount, 3);
});

const layoutSource = await readFile(new URL("../../herdr/lib/flow-layout.js", import.meta.url));
const { layoutFlow } = await import(`data:text/javascript;base64,${layoutSource.toString("base64")}`);
const pipelineRoles = [
  { id: "architect", title: "Architect", command: ["claude"], default: true, readOnly: true, verify: false, after: [] },
  { id: "builder", title: "Builder", command: ["codex"], default: true, readOnly: false, verify: false, after: ["architect"], scalable: true },
  { id: "critic", title: "Critic", command: ["pi"], default: true, readOnly: true, verify: true, after: ["architect", "builder"] },
  { id: "advisor", title: "Advisor", command: ["agy"], default: false, readOnly: true, verify: false, after: [] },
];

test("presetToFlowGraph lays a preset out as PO → work columns, reviewers below, analysis after its lead", () => {
  const graph = presetToFlowGraph({ id: "pipe", roles: pipelineRoles });
  assert.deepEqual(graph.errors, []);
  assert.deepEqual(graph.groups, []);
  assert.deepEqual(graph.nodes.map(n => [n.id, n.band ?? 0, n.data.kind]), [
    [FLOW_PO, 0, "po"], ["architect", 0, "artifact"], ["builder", 0, "work"], ["advisor", 0, "intake"], ["critic", 1, "verify"],
  ]);
  assert.deepEqual(graph.nodes.find(n => n.id === "critic").alignTo, ["architect", "builder"]);
  assert.deepEqual(graph.edges.map(e => [e.id, e.data.kind]), [
    ["po>architect", "dispatch"], ["take>architect>builder", "gated"], ["rev>architect>critic", "review"],
    ["rev>builder>critic", "review"], ["take>architect>advisor", "intake"],
  ]);
  assert.equal(graph.edges.find(e => e.id === "take>architect>advisor").data.label, "검토 통과 ✓");
  assert.ok(!graph.nodes.some(n => /done/.test(n.id)), "no Done pseudo-node");
  assert.ok(!graph.edges.some(e => /fail/.test(e.id)), "fail is a state of the review edge, not its own edge");
  const layout = layoutFlow(graph);
  assert.deepEqual(layout.dropped, []);
  assert.ok(layout.node(FLOW_PO).x < layout.node("architect").x && layout.node("architect").x < layout.node("builder").x);
  assert.ok(layout.node("critic").y > layout.node("builder").y + layout.node("builder").h);
  assert.ok(layout.node("advisor").x > layout.node("architect").x);

  const cyclic = presetToFlowGraph({ roles: [{ id: "a", after: ["b"] }, { id: "b", after: ["a"] }, { id: "v", verify: true }, { id: "c", after: ["v"] }] });
  assert.ok(cyclic.errors.some(e => e.startsWith("순환 연결:")));
  assert.ok(cyclic.errors.some(e => e.includes("검토 역할(v)")));
  assert.deepEqual(layoutFlow(cyclic).dropped, []);
});

test("a report role is an automatic sink in describeFlow and the flow graph, not a PO-direct role", () => {
  const roles = [
    ...pipelineRoles,
    { id: "reporter", title: "Reporter", route: "report", default: false, readOnly: true, verify: false, after: ["builder"] },
  ];
  const flow = describeFlow(roles);
  assert.deepEqual(flow.chains.map(c => c.text), ["architect [critic] ✓→ builder [N:1 critic]"], "after on a reporter does not extend the chain");
  assert.deepEqual(flow.intake.steps.map(s => s.id), ["advisor"]);
  assert.deepEqual(flow.reporters, [{ id: "reporter", default: false }]);
  assert.match(describeRoleFlowSentence(roles.at(-1), roles), /끝난 슬라이스.*자동으로 받아/);
  assert.doesNotMatch(describeRoleFlowSentence(roles[1], roles), /reporter/);

  const graph = presetToFlowGraph({ id: "pipe", roles });
  assert.deepEqual(graph.nodes.find(n => n.id === "reporter").data.kind, "report");
  assert.equal(graph.edges.some(e => e.to === "reporter" && e.data.kind !== "report"), false);
  const reportEdge = graph.edges.find(e => e.id === "report>reporter");
  assert.equal(reportEdge.from, FLOW_PO);
  assert.equal(reportEdge.data.label, "끝난 슬라이스 자동 보고");
  assert.deepEqual(layoutFlow(graph).dropped, []);
});

test("every role has a workflow stage: unconnected analysis roles take new work first and the PO splits the last result", () => {
  const roles = [
    { id: "triage", title: "Triage", command: ["pi"], default: true, readOnly: true },
    { id: "fixer", title: "Fixer", command: ["codex"], default: true, scalable: true },
    { id: "reviewer", title: "Reviewer", command: ["pi"], default: true, readOnly: true, verify: true, paired: true, scalable: true, after: ["fixer"] },
    { id: "advisor", title: "Advisor", command: ["pi"], default: false, readOnly: true },
    { id: "docs", title: "Docs", command: ["pi"], default: true },
    { id: "reporter", title: "Reporter", command: ["pi"], route: "report", default: false, readOnly: true },
  ];
  const flow = describeFlow(roles);
  assert.equal(flow.intake.head, "triage");
  assert.deepEqual(flow.intake.steps.map(s => [s.id, s.arrow]), [["triage", "→"], ["advisor", null]]);
  assert.deepEqual(flow.loose.map(r => r.id), ["docs"]);
  assert.equal(describeRoleFlowSentence(roles[0], roles), "분석 단계: 새 작업 → triage (가장 먼저) → advisor 이어받기");
  assert.equal(describeRoleFlowSentence(roles[3], roles), "분석 단계: triage ready → advisor → PO가 결과를 슬라이스로 나눠 작업 역할에 보냄");
  assert.match(describeRoleFlowSentence(roles[1], roles), /^triage → advisor 분석 → PO 분할 → fixer/);
  assert.equal(describeRoleFlowSentence(roles[4], roles), "triage → advisor 분석 뒤 PO가 나눈 슬라이스를 받아 일합니다");

  const graph = presetToFlowGraph({ id: "sentry", roles });
  assert.deepEqual(graph.errors, []);
  const kinds = Object.fromEntries(graph.nodes.map(n => [n.id, n.data.kind]));
  assert.equal(kinds.triage, "intake");
  assert.equal(kinds.advisor, "intake");
  assert.equal(kinds.docs, "loose");
  const edges = Object.fromEntries(graph.edges.map(e => [e.id, [e.data.kind, e.data.label ?? null]]));
  assert.deepEqual(edges["po>triage"], ["intake", "새 작업 먼저"]);
  assert.deepEqual(edges["take>triage>advisor"], ["intake", "ready 즉시"]);
  assert.deepEqual(edges["split>advisor>fixer"], ["split", "PO가 나눠 보냄"]);
  assert.deepEqual(edges["split>advisor>docs"], ["split", "PO가 나눠 보냄"]);
  assert.equal(graph.edges.some(e => e.data.kind === "manual" || e.id === "po>fixer"), false, "no role is left to PO-direct dispatch");
  const layout = layoutFlow(graph);
  assert.deepEqual(layout.dropped, []);
  assert.ok(layout.node("triage").x < layout.node("advisor").x && layout.node("advisor").x < layout.node("fixer").x);
});

test("deriveSliceBoard keeps each slice's accept text and the time of its latest event", async () => {
  const fixture = await readFile(new URL("../fixtures/pipeline-events.jsonl", import.meta.url), "utf8");
  const byId = new Map(deriveSliceBoard(fixture).slices.map(s => [s.id, s]));
  assert.equal(byId.get("S1").accept, "Plan covers auth flow");
  assert.equal(byId.get("S1").updatedAt, Date.parse("2026-11-27T00:00:07.000Z"));
  assert.equal(byId.get("S3").accept, "npm test login passes");
  assert.equal(deriveSliceBoard('{"from":"parent","to":"dev","kind":"handoff","slice":"S1"}').slices[0].updatedAt, null);
});

test("parentRunsToFlowGraph maps runs, inferred runs and direct sub-agents onto one live flow", async () => {
  const fixture = await readFile(new URL("../fixtures/pipeline-events.jsonl", import.meta.url), "utf8");
  const board = deriveSliceBoard(fixture);
  const runs = [
    { runId: "r9", presetId: "adhoc", cwd: "/w", parent: "t114", servers: [],
      roles: [{ id: "dev", address: "t5", status: "working", task: { from: "parent", kind: "handoff", summary: "Fix API" } }, { id: "qa", address: "t6", status: "idle" }] },
    { runId: "r1", presetId: "pipe", cwd: "/w", parent: "t114", servers: [],
      roles: [
        { id: "critic", address: "t4", status: "idle" }, { id: "builder-2", address: "t3", status: "idle" },
        { id: "architect", address: "t1", status: "working" }, { id: "builder", address: "t2", status: "idle" },
      ] },
  ];
  const subAgents = [{ address: "t200", status: "working", name: "explorer", title: "✳ Searching auth", cwd: "/w", program: { name: "Claude", key: "claude" } }];
  const graph = parentRunsToFlowGraph({
    parent: "t114", parentTerm: { address: "t114", status: "idle", name: "po", program: { name: "Claude" } }, runs, subAgents,
    presetsById: { pipe: { roles: pipelineRoles } }, sliceBoards: new Map([["r1", board]]), now: Date.parse("2026-11-27T00:10:00Z"),
  });
  // Regions: the run that needs a person first, the inferred run, then direct sub-agents.
  assert.deepEqual(graph.groups.map(g => [g.id, g.label]), [
    ["run:r1", "PIPE · #R1"], ["run:r9", "ADHOC · #R9 · INFERRED"], ["sub:direct", "SUB-AGENTS · DIRECT"],
  ]);
  assert.deepEqual(graph.edges.filter(e => e.data.kind === "stem").map(e => [e.from, e.to]), [
    [FLOW_PO, "run:r1"], [FLOW_PO, "run:r9"], [FLOW_PO, "sub:direct"],
  ]);
  const node = id => graph.nodes.find(n => n.id === id);
  // Instances follow preset order and ordinal; scaled builder instances use unified #k lanes plus a live scale stub below #2.
  assert.deepEqual(graph.nodes.filter(n => n.group === "run:r1" && n.data.kind !== "slot").map(n => n.id), ["r1/architect", "r1/builder", "r1/builder-2", "r1/critic"]);
  assert.equal(node("r1/builder").lane, "r1/builder#1");
  assert.equal(node("r1/builder-2").lane, "r1/builder#2");
  assert.equal(node("r1/slot:builder").attachBelow, "r1/builder#2");
  assert.equal(node("r1/critic").band, 1);
  assert.deepEqual(node("r1/critic").alignTo, ["r1/architect", "r1/builder", "r1/builder-2"]);
  assert.equal(node("r1/builder-2").data.template.id, "builder");
  // Inferred run: one column of roles and no structural edges inside it.
  assert.ok(graph.nodes.filter(n => n.group === "run:r9").every(n => (n.band ?? 0) === 0));
  assert.ok(!graph.edges.some(e => e.id.startsWith("r9:") && e.data.kind !== "stem"));
  assert.equal(node("r9/dev").data.activity, "← parent: Fix API");
  // Sub-agents: their own region, no internal edges, live title and program.
  assert.deepEqual(graph.nodes.filter(n => n.group === "sub:direct").map(n => [n.id, n.data.status, n.data.title, n.data.program]),
    [["sub/t200", "working", "Searching auth", "Claude"]]);
  assert.ok(!graph.edges.some(e => e.from.startsWith("sub/") || e.to.startsWith("sub/")));

  // Slice traffic: S2 active from the PO, S6 fixing on the builder → critic curve (reversed), S8 under review behind it.
  const edge = id => graph.edges.find(e => e.id === id);
  assert.deepEqual(edge("r1:po>architect").data, { kind: "event", emphasis: "live", arrow: "to", priority: 2, label: "S2" });
  assert.equal(edge("r1:po>architect").rank, false);
  assert.deepEqual(edge("r1:rev:builder>critic").data, { kind: "rev", emphasis: "fail", arrow: "from", priority: 0, label: "S6 ✗ r1 +1" });
  assert.equal(edge("r1:take:architect>builder").rank, true);
  assert.equal(edge("r1:take:architect>builder").data.emphasis, undefined);
  // Cards: needs-human wins over fixing; the idle reviewer of a 7-minute-old review reads as stalled.
  assert.equal(node("r1/builder").data.status, "blocked");
  assert.equal(node("r1/builder").data.metric, "⏸ 확인 필요");
  assert.deepEqual(node("r1/builder").data.segments, ["done", "need", "need", "fail", "todo", "live"]);
  assert.equal(node("r1/critic").data.stalled, true);
  assert.equal(node("r1/critic").data.metric, "S8 r1");
  assert.equal(node("r1/architect").data.phase, "작업 중");
  assert.equal(node(FLOW_PO).data.needs, 1);
  assert.deepEqual(graph.dock.map(row => [row.id, row.status]), [
    ["r1/builder", "blocked"], ["r1/critic", "blocked"], ["r1/architect", "working"], ["r9/dev", "working"], ["sub/t200", "working"],
  ]);
  assert.deepEqual(graph.summary, { working: 3, need: 1, fixing: 0, idle: 3, done: 0, runs: 2, subAgents: 1, roles: 7 });
  assert.deepEqual(layoutFlow(graph).dropped, []);

  const fresh = parentRunsToFlowGraph({ parent: "t114", runs: runs.slice(1), presetsById: { pipe: { roles: pipelineRoles } },
    sliceBoards: new Map([["r1", board]]), now: Date.parse("2026-11-27T00:00:30Z") });
  assert.equal(fresh.nodes.find(n => n.id === "r1/critic").data.stalled, false, "not stalled within two minutes");
  assert.equal(fresh.nodes[0].data.alive, false);
  assert.equal(fresh.groups.some(g => g.id === "sub:direct"), false);
});

test("passively parses PO/sub-session harness, splits model & effort, includes plain sub-sessions, servers, orphaned needs, and per-run presets", () => {
  assert.deepEqual(splitModelEffort(describeRoleCommand(["pi", "--provider", "openai", "--model", "gpt-6.2-astra", "--thinking", "xhigh"])),
    { model: "gpt-6.2-astra", effort: "xhigh" });
  assert.deepEqual(splitModelEffort(describeRoleCommand(["claude", "--model", "claude-opus-5-5", "--effort", "high"])),
    { model: "claude-opus-5-5", effort: "high" });

  const poTerm = terminal("t10", {
    status: "idle", name: "main-po", turn: 14, program: { key: "claude", name: "Claude", agent: true },
    argv: ["/bin/zsh", "-ilc", 'exec "$@"', "_", "/opt/bin/claude", "--model", "claude-fable-5-2", "--effort", "xhigh"],
  });
  const poH = describeTerminalHarness(poTerm);
  assert.equal(poH.name, "Claude");
  assert.equal(poH.icon, "claude");
  assert.deepEqual(splitModelEffort(poH), { model: "claude-fable-5-2", effort: "xhigh" });

  const subScript = terminal("t12", {
    parent: "t10", status: "idle", name: "vite", title: "Local: http://localhost:5173",
    argv: ["bun", "dev", "--port", "5173"],
  });
  assert.equal(extractTerminalUrl(subScript), "http://localhost:5173");

  // Parent with ONLY plain hc sub-sessions (0 hc-team runs) still appears in groupRunsByParent!
  const plainSub = terminal("t11", {
    parent: "t10", status: "working", name: "researcher",
    program: { key: "pi", name: "Pi", agent: true },
    foreground: { argv: ["node", "/usr/local/bin/pi", "--provider", "openai", "--model", "gpt-6.2-sol", "--thinking=high"] },
  });
  const liveByAddr = new Map([[poTerm.address, poTerm], [plainSub.address, plainSub], [subScript.address, subScript]]);
  const parentGroups = groupRunsByParent([], liveByAddr, null, [poTerm, plainSub, subScript]);
  assert.equal(parentGroups.length, 1);
  assert.equal(parentGroups[0].parent, "t10");
  assert.equal(parentGroups[0].subCount, 2);
  assert.equal(parentGroups[0].workingCount, 1);

  // Per-run preset snapshot overrides stale global preset; servers get distinct URLs & listening status; orphaned needs-human is counted.
  const orphanBoard = deriveSliceBoard([
    { ts: "2026-11-27T01:00:00Z", from: "parent", to: "ghost", kind: "handoff", slice: "S1", summary: "Fix" },
    { ts: "2026-11-27T01:00:05Z", from: "ghost", to: "rev1", kind: "ready", slice: "S1", round: 1, stat: "2 files, +10 -3" },
    { ts: "2026-11-27T01:00:05Z", from: "ghost", to: "rev2", kind: "ready", slice: "S1", round: 1, stat: "2 files, +10 -3" },
    { ts: "2026-11-27T01:00:10Z", from: "system", to: "parent", kind: "blocked", slice: "S1", reason: "round-cap" },
  ].map(x => JSON.stringify(x)).join("\n"));
  assert.equal(orphanBoard.recentEvents.length, 3, "fan-out ready events at same timestamp collapse into one");
  assert.equal(orphanBoard.slices[0].stat, "2 files, +10 -3");

  const srv1 = terminal("ts1", { labels: { "hj.url": "http://localhost:3001" } });
  const srv2 = terminal("ts2", { argv: ["bun", "run", "api", "--port", "4000"] });
  const liveMap = new Map([...liveByAddr, ["ts1", srv1], ["ts2", srv2]]);
  const graph = parentRunsToFlowGraph({
    parent: "t10", parentTerm: poTerm,
    runs: [{
      runId: "r1", presetId: "web", cwd: "/w", parent: "t10",
      roles: [{ id: "dev", address: "td1", status: "working" }],
      servers: [{ id: "web", address: "ts1", status: "idle" }, { id: "api", address: "ts2", status: "idle" }],
    }],
    subAgents: [plainSub, subScript],
    presetsById: { web: { roles: [] } },
    presetsByRun: new Map([["r1", { roles: [{ id: "dev", title: "Dev", command: ["claude", "--model", "opus"] }] }]]),
    liveByAddr: liveMap,
    sliceBoards: new Map([["r1", orphanBoard]]),
  });
  const poNode = graph.nodes.find(n => n.id === FLOW_PO);
  assert.equal(poNode.data.harness.name, "Claude");
  assert.equal(poNode.data.orphanedNeeds.length, 1);
  assert.equal(poNode.data.needs, 1);
  assert.equal(graph.nodes.find(n => n.id === "r1/server:web").data.status, "listening");
  assert.equal(graph.nodes.find(n => n.id === "r1/server:web").data.url, "http://localhost:3001");
  assert.equal(graph.nodes.find(n => n.id === "r1/server:api").data.url, "http://localhost:4000");
  assert.equal(graph.nodes.find(n => n.id === "sub/t12").data.status, "listening");
  assert.equal(graph.nodes.find(n => n.id === "sub/t12").data.title, "localhost:5173");
  assert.equal(graph.nodes.find(n => n.id === "sub/t11").data.harness.model, "openai · gpt-6.2-sol · high");

  // Node foreground.argv stripped to empty strings falls back to root term.argv with model/effort.
  const piSub = terminal("tbp", {
    program: { key: "pi", name: "Pi", agent: true },
    foreground: { argv: ["pi", "", "", ""] },
    argv: ["/bin/zsh", "-ilc", 'exec "$@"', "hc-team", "/opt/bin/pi", "--provider", "openai", "--model", "gpt-6.2-astra", "--thinking", "xhigh"],
  });
  assert.deepEqual(splitModelEffort(describeTerminalHarness(piSub)), { model: "gpt-6.2-astra", effort: "xhigh" });

  // Footer parser extracts model and effort for interactive Claude, Antigravity, and Pi terminals.
  assert.deepEqual(parseTerminalFooterModel("  Opus 5.5 · ps-frontend-admin · IE-ticket\n  ⏵⏵ auto mode on"), { model: "Opus 5.5", effort: "" });
  assert.deepEqual(parseTerminalFooterModel("? for shortcuts     auto · Gemini 4 Neon · high"), { model: "Gemini 4 Neon", effort: "high" });
  assert.deepEqual(parseTerminalFooterModel("↑48k (openai) gpt-6.2-astra • xhigh"), { model: "gpt-6.2-astra", effort: "xhigh" });

  // Listening servers from hj-agents.servers (e.g. background PTY server on PO) & worktrees appear on flow cards and Runs.
  const srvGraph = parentRunsToFlowGraph({
    parent: "t10", parentTerm: poTerm,
    runs: [], subAgents: [plainSub],
    serversByTerminal: { t10: [{ url: "https://productservice-local.systemilc.com", port: 443, process: "node" }] },
    worktreesByCwd: { "/work/app.feat-x": "feat-x" },
    liveByAddr: new Map([[poTerm.address, poTerm], [plainSub.address, { ...plainSub, cwd: "/work/app.feat-x" }]]),
  });
  const poSrv = srvGraph.nodes.find(n => n.data.kind === "server");
  assert.equal(poSrv.data.url, "https://productservice-local.systemilc.com");
  assert.equal(poSrv.data.port, 443);
  const subWtGraph = parentRunsToFlowGraph({
    parent: "t10", parentTerm: poTerm,
    runs: [], subAgents: [{ ...plainSub, cwd: "/work/app.feat-x" }],
    worktreesByCwd: { "/work/app.feat-x": "feat-x" },
  });
  assert.equal(subWtGraph.nodes.find(n => n.id === "sub/t11").data.worktree, "feat-x");
  const pgWithSrv = groupRunsByParent([], liveByAddr, null, [poTerm], {
    t10: [{ url: "https://productservice-local.systemilc.com", port: 443, process: "node" }],
  });
  assert.equal(pgWithSrv[0].serverCount, 1);
  assert.equal(pgWithSrv[0].servers[0].url, "https://productservice-local.systemilc.com");
});

test("1:1 paired roles distinguish 1:1 vs N:1 in flow labels, form round-trip, and live ordinal edges/alignment", () => {
  const pairedPreset = {
    schemaVersion: 1, id: "sentry-batch-fix", name: "Sentry",
    roles: [
      { id: "fixer", title: "Fixer", command: ["pi"], default: true, scalable: true, worktree: true, instructions: "Fix." },
      { id: "reviewer", title: "Reviewer", command: ["pi"], default: true, readOnly: true, verify: true, scalable: true, paired: true, after: ["fixer"], instructions: "Review." },
      { id: "qa", title: "QA", command: ["pi"], default: true, readOnly: true, verify: true, after: ["fixer"], instructions: "QA." },
    ],
  };
  const draft = presetToFormDraft(pairedPreset, {});
  assert.equal(draft.roles[1].paired, true);
  assert.equal(formDraftToPreset(draft).roles[1].paired, true);
  assert.equal(Object.hasOwn(formDraftToPreset(draft).roles[2], "paired"), false);

  const flowDesc = describeFlow(pairedPreset.roles);
  assert.deepEqual(flowDesc.errors, []);
  assert.equal(flowDesc.chains[0].text, "fixer [1:1 reviewer · N:1 qa]");
  assert.match(describeRoleFlowSentence(pairedPreset.roles[1], pairedPreset.roles), /1:1 짝/);
  assert.match(describeRoleFlowSentence(pairedPreset.roles[2], pairedPreset.roles), /N:1/);

  const staticGraph = presetToFlowGraph(pairedPreset);
  assert.equal(staticGraph.lanes.length, 1);
  assert.equal(staticGraph.lanes[0].id, "fixer");
  assert.equal(staticGraph.lanes[0].label, "1~N");
  assert.equal(staticGraph.nodes.find(n => n.id === "fixer").lane, "fixer");
  assert.equal(staticGraph.nodes.find(n => n.id === "reviewer").lane, "fixer");
  assert.equal(staticGraph.nodes.find(n => n.id === "reviewer").band, 0, "paired reviewer moves into band 0 direct-coupled lane");
  assert.equal(staticGraph.nodes.find(n => n.id === "qa").band, 1, "shared N:1 reviewer stays detached in band 1");
  assert.equal(staticGraph.nodes.find(n => n.id === "qa").data.sharedN1, true);
  assert.equal(staticGraph.edges.find(e => e.id === "rev>fixer>reviewer").route, undefined, "a same-lane review edge is an ordinary arrow");
  assert.equal(staticGraph.edges.find(e => e.id === "rev>fixer>reviewer").data.label, "1:1 검토");
  assert.equal(staticGraph.edges.find(e => e.id === "rev>fixer>qa").data.label, "N:1 검토");

  // Live run with 3 fixers, 2 paired reviewers (#3 missing -> vacant slot), and 1 shared N:1 QA (collector rail):
  const liveGraph = parentRunsToFlowGraph({
    parent: "t1",
    runs: [{
      runId: "r1", presetId: "sentry-batch-fix", cwd: "/w", parent: "t1", servers: [],
      roles: [
        { id: "fixer-1", address: "tf1", status: "idle" },
        { id: "fixer-2", address: "tf2", status: "working" },
        { id: "fixer-3", address: "tf3", status: "idle" },
        { id: "reviewer-1", address: "tr1", status: "idle" },
        { id: "reviewer-2", address: "tr2", status: "working" },
        { id: "qa", address: "tq1", status: "idle" },
      ],
    }],
    presetsById: { "sentry-batch-fix": pairedPreset },
  });
  assert.deepEqual(liveGraph.lanes.map(l => [l.id, l.label]), [
    ["r1/fixer#1", "#1"], ["r1/fixer#2", "#2"], ["r1/fixer#3", "#3"],
  ]);
  assert.equal(liveGraph.nodes.find(n => n.id === "r1/reviewer-1").lane, "r1/fixer#1");
  assert.equal(liveGraph.nodes.find(n => n.id === "r1/reviewer-2").lane, "r1/fixer#2");
  const vacant = liveGraph.nodes.find(n => n.id === "r1/vacant:reviewer-3");
  assert.ok(vacant, "missing paired partner renders as a dashed vacant slot in lane #3");
  assert.equal(vacant.lane, "r1/fixer#3");
  assert.equal(vacant.data.kind, "vacant");
  assert.equal(vacant.data.roleId, "reviewer-3");
  const stub = liveGraph.nodes.find(n => n.id === "r1/slot:fixer");
  assert.ok(stub, "live run renders scale-out stub directly below last lane");
  assert.equal(stub.attachBelow, "r1/fixer#3");
  assert.equal(stub.data.label, "＋ #4  fixer-4 · reviewer-4");
  assert.equal(stub.data.metric, "3/8");
  assert.equal(liveGraph.summary.roles, 6, "vacant slot and scale stub are excluded from summary.roles");

  const revEdges = liveGraph.edges.filter(e => e.data.kind === "rev");
  assert.deepEqual(revEdges.map(e => `${e.from}>${e.to}:${e.route ?? "auto"}`).sort(), [
    "r1/fixer-1>r1/qa:rail",
    "r1/fixer-1>r1/reviewer-1:auto",
    "r1/fixer-2>r1/qa:rail",
    "r1/fixer-2>r1/reviewer-2:auto",
    "r1/fixer-3>r1/qa:rail",
  ]);
  assert.deepEqual(liveGraph.nodes.find(n => n.id === "r1/qa").alignTo, ["r1/fixer-1", "r1/fixer-2", "r1/fixer-3"]);
  const liveL = layoutFlow(liveGraph);
  assert.deepEqual(liveL.dropped, []);
  assert.equal(liveL.node("r1/reviewer-1").y, liveL.node("r1/fixer-1").y, "reviewer-1 sits right beside fixer-1");
  assert.equal(liveL.node("r1/vacant:reviewer-3").y, liveL.node("r1/fixer-3").y, "vacant reviewer-3 sits right beside fixer-3");
  assert.ok(liveL.node("r1/qa").y > liveL.node("r1/slot:fixer").y, "shared N:1 QA stays cleanly below lanes and stub");

  // Missing ordinal #1 when #2 is live sends explicit `<tid>-1` launchRoleId so CLI never scales out to #3.
  const repairOrd1 = parentRunsToFlowGraph({
    parent: "t1",
    runs: [{
      runId: "r2", presetId: "sentry-batch-fix", cwd: "/w", parent: "t1", servers: [],
      roles: [
        { id: "fixer", address: "tf1", status: "idle" },
        { id: "fixer-2", address: "tf2", status: "idle" },
        { id: "reviewer-2", address: "tr2", status: "idle" },
      ],
    }],
    presetsById: { "sentry-batch-fix": pairedPreset },
  });
  const vacantOrd1 = repairOrd1.nodes.find(n => n.data.kind === "vacant");
  assert.equal(vacantOrd1.data.roleId, "reviewer");
  assert.equal(vacantOrd1.data.launchRoleId, "reviewer-1", "ord #1 repair when #2 exists must send reviewer-1");

  // Unified 1~N grammar: standalone scalable role gets left 1~N tab + live #1 tab + n=1 rail (never piercing stub).
  const standaloneN1 = {
    schemaVersion: 1, id: "web", name: "Web",
    roles: [
      { id: "dev", title: "Dev", command: ["pi"], default: true, scalable: true, instructions: "Dev." },
      { id: "web-qa", title: "QA", command: ["pi"], default: true, readOnly: true, verify: true, instructions: "QA." },
    ],
  };
  const webStatic = presetToFlowGraph(standaloneN1);
  assert.deepEqual(webStatic.lanes.map(l => [l.id, l.label]), [["dev", "1~N"]]);
  assert.equal(webStatic.nodes.find(n => n.id === "dev").lane, "dev");
  const webLive1 = parentRunsToFlowGraph({
    parent: "t1",
    runs: [{ runId: "r3", presetId: "web", cwd: "/w", parent: "t1", servers: [], roles: [{ id: "dev", address: "td1", status: "idle" }, { id: "web-qa", address: "tq1", status: "idle" }] }],
    presetsById: { web: standaloneN1 },
  });
  assert.equal(webLive1.nodes.find(n => n.id === "r3/dev").lane, "r3/dev#1");
  assert.equal(webLive1.edges.find(e => e.id === "r3:rev:dev>web-qa").route, "rail", "n=1 scalable worker routes via rail to clear scale stub");

  // R9: Multiple parallel 1:1 paired reviewers on one anchor share laneCol 1 (vertical parallel stack, not serial row).
  const parallelPaired = presetToFlowGraph({
    schemaVersion: 1, id: "par", name: "Par",
    roles: [
      { id: "fixer", title: "Fixer", command: ["pi"], default: true, scalable: true, instructions: "Fix." },
      { id: "rev-a", title: "Rev A", command: ["pi"], default: true, readOnly: true, verify: true, scalable: true, paired: true, after: ["fixer"], instructions: "A." },
      { id: "rev-b", title: "Rev B", command: ["pi"], default: true, readOnly: true, verify: true, scalable: true, paired: true, after: ["fixer"], instructions: "B." },
      { id: "rev-c", title: "Rev C", command: ["pi"], default: true, readOnly: true, verify: true, scalable: true, paired: true, after: ["fixer"], instructions: "C." },
    ],
  });
  assert.equal(parallelPaired.nodes.find(n => n.id === "fixer").laneCol, 0);
  assert.deepEqual(["rev-a", "rev-b", "rev-c"].map(id => parallelPaired.nodes.find(n => n.id === id).laneCol), [1, 1, 1]);

  // Peer bundle without `after` (`paired: "pod"`): form preserves string, preset & live emit kind:"bundle" lanes.
  const bundlePreset = {
    schemaVersion: 1, id: "pod-team", name: "Pod",
    roles: [
      { id: "pod-fe", title: "FE", command: ["pi"], default: true, scalable: true, paired: "pod", instructions: "FE." },
      { id: "pod-be", title: "BE", command: ["pi"], default: true, scalable: true, paired: "pod", instructions: "BE." },
      { id: "pod-qa", title: "QA", command: ["pi"], default: false, scalable: true, paired: "pod", instructions: "QA." },
    ],
  };
  assert.equal(formDraftToPreset(presetToFormDraft(bundlePreset, {})).roles[0].paired, "pod");
  const bpStatic = presetToFlowGraph(bundlePreset);
  assert.deepEqual(bpStatic.errors, []);
  assert.equal(bpStatic.lanes.length, 1);
  assert.equal(bpStatic.lanes[0].kind, "bundle");
  assert.equal(bpStatic.lanes[0].label, "1~N");
  assert.deepEqual(bpStatic.nodes.filter(n => n.lane === "bundle:pod").map(n => n.id), ["pod-fe", "pod-be", "pod-qa"]);
  const bpLive = parentRunsToFlowGraph({
    parent: "t1",
    runs: [{
      runId: "r4", presetId: "pod-team", cwd: "/w", parent: "t1", servers: [],
      roles: [{ id: "pod-fe-1", address: "t1", status: "working" }, { id: "pod-be-1", address: "t2", status: "idle" }, { id: "pod-fe-2", address: "t3", status: "idle" }],
    }],
    presetsById: { "pod-team": bundlePreset },
  });
  assert.deepEqual(bpLive.lanes.map(l => [l.id, l.kind, l.label]), [
    ["r4/bundle:pod#1", "bundle", "#1"], ["r4/bundle:pod#2", "bundle", "#2"],
  ]);
  assert.ok(bpLive.nodes.some(n => n.id === "r4/vacant:pod-be-2" && n.lane === "r4/bundle:pod#2"), "missing default peer renders as vacant");
  assert.ok(!bpLive.nodes.some(n => /pod-qa/.test(n.id)), "never-launched optional peer stays hidden in live run");
  assert.equal(bpLive.nodes.find(n => n.id === "r4/slot:bundle:pod").attachBelow, "r4/bundle:pod#2");
});

async function mockTeamView() {
  const main = String(await readFile(new URL("../../herdr/hj-team/main.js", import.meta.url)));
  const nodes = [], calls = [], opened = [], closed = [], store = new Map(), pending = [];
  let currentProps = {}, responder = () => { throw new Error("unexpected exec"); }, watcher = () => Promise.resolve([]);
  const node = id => {
    const state = { id, children: [], disabled: false, click: null };
    nodes.push(state);
    const proxy = new Proxy(state, { get(_target, key) {
      if (key === "when") return (condition, callback) => { if (condition) callback(proxy); return proxy; };
      if (key === "child") return value => { state.children.push(value); return proxy; };
      if (key === "children") return values => { state.children.push(...values); return proxy; };
      if (key === "disabled") return value => { state.disabled = value; return proxy; };
      if (key === "on_click") return callback => { state.click = callback; return proxy; };
      return () => proxy;
    } });
    return proxy;
  };
  const inputState = class {
    static new({ value = "" } = {}) { return new this(value); }
    constructor(value) { this.text = value; }
    value() { return this.text; }
    set_value(value) { this.text = value; }
    on() {}
    release() {}
  };
  const themeValue = new Proxy({}, { get: () => "#aaa" });
  const cx = { notify() {}, spawn(fn) { const job = Promise.resolve().then(() => fn(cx)); pending.push(job); return job; } };
  const mocks = {
    kit: { View: class {}, div: () => node(), image: () => node(), svg: () => node() },
    base: { h_flex: () => node(), v_flex: () => node(), Button: { new: id => node(id) },
      HoverCard: { new: id => node(id) }, InputState: inputState, EditorState: inputState,
      Input: { new: () => node() }, Editor: { new: () => node() }, Scrollbar: { vertical: () => node() } },
    herdr: { checking: () => false, closeOverlay: id => closed.push(id),
      exec: async (bin, args) => { calls.push({ bin, args }); return responder(args); },
      focused: () => null, hc: async () => ({ code: 0 }), home: () => "/Users/test", layout: () => ({}),
      openOverlay: value => opened.push(value), panes: () => [], props: () => currentProps,
      readTextFile: async () => null, run() {}, setShared: (key, value) => store.set(key, value),
      settings: () => ({ font_family: "mono" }), shared: key => store.get(key), spaces: () => [], terminals: () => [],
      theme: () => themeValue, watchFolder: dir => watcher(dir), window: () => ({ visible: true }) },
    model: teamModel,
    config: { createModConfig: ({ defaults }) => ({ loadSafe: async () => ({ dir: "/presets", config: { ...defaults, hcTeamBin: "/hc-team" } }) }),
      expandHome: value => value, posInt: (value, fallback) => value ?? fallback },
    shown: { shownIn: () => true }, flow: { createFlowCanvas: () => ({}), flowGlyph() {}, flowTheme: () => ({}) },
  };
  const modules = { "gpui-kit": "kit", "gpui-base": "base", herdr: "herdr", "./model.js": "model",
    "./mod-config.js": "config", "./shown.js": "shown", "./flow-canvas.js": "flow" };
  const transformed = main.replace(/import\s*\{([^}]+)\}\s*from\s*"([^"]+)";/g, (_match, names, path) => {
    assert.ok(modules[path], `unknown import ${path}`);
    return `const {${names.replace(/\s+as\s+/g, ": ")}} = globalThis.__teamTestMocks.${modules[path]};`;
  });
  globalThis.__teamTestMocks = mocks;
  const { default: Team } = await import(`data:text/javascript;base64,${Buffer.from(transformed).toString("base64")}#${Math.random()}`);
  return { Team, nodes, calls, opened, closed, store, cx, theme: themeValue,
    setProps(value) { currentProps = value; }, setResponder(value) { responder = value; }, setWatcher(value) { watcher = value; },
    async flushNext() { if (pending.length) await pending.shift(); },
    async flush() { while (pending.length) await pending.shift(); } };
}

test("Team removeOverlayInDialog refreshes a conflicting plan and uses its captured configPlanSha even when entries are truncated", async () => {
  const ui = await mockTeamView();
  const first = { id: "a", dir: "/p/docs/agent-presets/a", exists: true, fileCount: 201, bytes: 201,
    entries: Array.from({ length: 200 }, (_, i) => ({ path: `docs/${i}.md`, type: "file", bytes: 1 })),
    truncated: true, planSha: "all-1", configPlanSha: "config-1", summary: { count: 1 } };
  const second = { ...first, entries: [{ path: "docs/new.md", type: "file", bytes: 1 }],
    planSha: "all-2", configPlanSha: "config-2", summary: { count: 2 } };
  let previews = 0;
  ui.setResponder(args => {
    assert.deepEqual(args.slice(0, 3), ["overlay", "remove", "a"]);
    if (!args.includes("--yes")) return { code: 0, stdout: JSON.stringify(++previews === 1 ? first : second) };
    if (!args.includes("--config-only")) return { code: 1, stderr: JSON.stringify({ error: { message: "changed since it was reviewed" } }) };
    assert.equal(args[args.indexOf("--expected-plan") + 1], "config-2");
    return { code: 0, stdout: "{}" };
  });
  const panel = new ui.Team();
  panel.context = { cwd: "/p" };
  panel.removeOverlay({ id: "a", name: "A" }, ui.cx);
  await ui.flush();
  assert.equal(ui.calls.length, 1, "one all-mode dry run, no config dry run or overlay show");
  assert.equal(ui.opened[0].props.plan.configPlanSha, "config-1");
  const props = { ...ui.opened[0].props, overlay: "dialog" };
  ui.setProps(props);
  const dialog = new ui.Team();
  dialog.init(null, ui.cx);
  dialog.dialog(ui.theme, props, ui.cx);
  assert.ok(ui.nodes.find(n => n.id === "reset-overlay-config" && !n.disabled), "truncated entries do not hide reset");
  dialog.removeOverlayInDialog("all", ui.cx);
  assert.equal(dialog.confirmRemoveOverlay, true);
  assert.equal(ui.calls.length, 1, "first click only arms confirmation");
  dialog.removeOverlayInDialog("all", ui.cx);
  await ui.flush();
  assert.equal(ui.calls[1].args[ui.calls[1].args.indexOf("--expected-plan") + 1], "all-1");
  assert.equal(previews, 2);
  assert.equal(dialog.confirmRemoveOverlay, false);
  assert.equal(dialog.removePlan.planSha, "all-2");
  assert.match(dialog.error, /changed since it was reviewed/);
  assert.deepEqual(ui.closed, []);
  dialog.removeOverlayInDialog("config", ui.cx);
  await ui.flush();
  assert.equal(ui.calls.length, 4);
  assert.equal(ui.store.get("hj-team.presets-revision").notice, "Project config reset · a");
  assert.deepEqual(ui.closed, ["dialog"]);
  delete globalThis.__teamTestMocks;
});

test("Team project edit preserves untouched fields, shows validation errors, and sends both expected SHAs", async t => {
  t.mock.method(globalThis, "structuredClone", () => { throw new Error("structuredClone is unavailable in Herdr"); });
  const ui = await mockTeamView();
  const preset = { schemaVersion: 1, id: "a", name: "A", preview: {}, servers: [], roles: [
    { id: "dev", title: "Dev", route: "implement", instructions: "Build", default: false, after: [] },
  ] };
  let saves = 0;
  ui.setResponder(args => {
    if (args[1] === "show") return { code: 0, stdout: JSON.stringify({ state: "config", mergedPreset: preset, globalSha: "g", overlaySha: "o" }) };
    assert.deepEqual(args.slice(0, 3), ["overlay", "save", "a"]);
    assert.equal(args[args.indexOf("--expected-global-sha") + 1], "g");
    assert.equal(args[args.indexOf("--expected-sha") + 1], "o");
    const body = JSON.parse(args[args.indexOf("--json") + 1]);
    assert.deepEqual(body, { ...preset, description: "Updated" });
    if (++saves === 1) return { code: 1, stderr: JSON.stringify({ error: { message: "Invalid project override", issues: [{ path: "/roles/0", message: "bad role" }] } }) };
    return { code: 0, stdout: JSON.stringify({ id: "a", written: true, summary: { count: 2 } }) };
  });
  const panel = new ui.Team();
  panel.editProject("a", "/p", { implement: { command: ["pi"] } }, ui.cx);
  await ui.flush();
  const props = { ...ui.opened[0].props, overlay: "edit-dialog" };
  assert.equal(props.scope, "project");
  ui.setProps(props);
  const dialog = new ui.Team();
  dialog.init(null, ui.cx);
  dialog.formMeta.description.set_value("Updated");
  dialog.applyDialog(ui.cx);
  await ui.flush();
  assert.match(dialog.error, /Invalid project override\n\/roles\/0: bad role/);
  assert.deepEqual(ui.closed, []);
  dialog.applyDialog(ui.cx);
  await ui.flush();
  assert.equal(ui.store.get("hj-team.select"), "a");
  assert.equal(ui.store.get("hj-team.presets-revision").notice, "Project override saved · 2 changes");
  assert.deepEqual(ui.closed, ["edit-dialog"]);
  delete globalThis.__teamTestMocks;
});

test("Team resets overlay watch on initDocs and dialog revision before refresh", async () => {
  const ui = await mockTeamView();
  ui.setProps({});
  ui.setResponder(args => {
    assert.equal(args[0], "init-project");
    return { code: 0, stdout: JSON.stringify({ overlayDir: "/p/docs/agent-presets/a" }) };
  });
  const panel = new ui.Team();
  panel.context = { key: JSON.stringify(["space", "/p"]), cwd: "/p" };
  panel.selectSignal = null;
  panel.revision = { count: 0 };
  let canceled = 0, refreshed = 0;
  panel.overlayWatch = { dir: "/p/docs/agent-presets", pending: { cancel() { canceled++; } } };
  panel.refresh = () => { refreshed++; assert.equal(panel.overlayWatch, null); };
  panel.initDocs({ id: "a" }, ui.cx);
  await ui.flush();
  assert.equal(canceled, 1);
  assert.equal(refreshed, 1);
  panel.overlayWatch = { dir: "/p/docs/agent-presets", pending: { cancel() { canceled++; } } };
  ui.store.set("hj-team.presets-revision", { count: 1, saved: false, cwd: "/p", notice: "Project override removed · a" });
  panel.syncPresets({ id: "space", folder: "/p", tabs: [] }, [], [], ui.cx);
  assert.equal(canceled, 2);
  assert.equal(refreshed, 2);
  assert.deepEqual(panel.notice, { lines: ["Project override removed · a"] });
  delete globalThis.__teamTestMocks;
});

test("Team renderPresets shows project states and prevents every broken-overlay launch", async () => {
  const ui = await mockTeamView();
  ui.setProps({});
  const preset = { id: "a", name: "A", roles: [{ id: "dev", title: "Dev", command: ["pi"] }] };
  const panel = new ui.Team();
  Object.assign(panel, { context: { cwd: "/p" }, projectRoot: "/p", selectedId: "a", lastUsed: {}, presetErrors: [],
    routesDoc: { routes: {} }, roles: new Set(["dev"]), roleCounts: new Map(), lastRoleCounts: new Map() });
  const summary = { count: 1, fields: [], roles: { added: ["dev"], removed: [], changed: [] }, servers: {} };
  for (const state of ["none", "docs", "config", "broken"]) {
    ui.nodes.length = 0;
    panel.presets = [{ id: "a", name: "A", roleCount: 1, preset, globalPreset: preset, globalSha: "g", overlay: {
      state, dir: "/p/docs/agent-presets/a", summary: state === "config" ? summary : null,
      docs: state === "none" ? null : { shared: false, roles: [], tools: [], other: 0 },
      error: state === "broken" ? { message: "bad JSON" } : null,
    } }];
    panel.renderPresets(ui.theme, null, [], []);
    const button = id => ui.nodes.find(node => node.id === id);
    const strings = ui.nodes.flatMap(node => node.children.filter(child => typeof child === "string"));
    assert.equal(Boolean(button("init-docs")), state === "none" || state === "config");
    assert.equal(Boolean(button("open-overlay")), state === "docs" || state === "config");
    assert.equal(Boolean(button("open-overlay-config")), state === "config" || state === "broken");
    assert.equal(Boolean(button("remove-overlay")), state !== "none");
    assert.equal(button("launch").disabled, state === "broken");
    assert.equal(button("run-solo-dev").disabled, state === "broken");
    assert.equal(button("edit-project").disabled, state === "broken");
    assert.equal(Boolean(strings.includes("override ⚠")), state === "broken");
    assert.equal(Boolean(strings.includes("override 1")), state === "config");
  }
  panel.launch(panel.presets[0], null, ui.cx, { roles: ["dev"] });
  await ui.flush();
  assert.deepEqual(ui.calls, [], "programmatic and solo launch are also blocked for broken overrides");
  delete globalThis.__teamTestMocks;
});

test("Team shows the global and override versions and syncs an outdated override with Update", async () => {
  const ui = await mockTeamView();
  ui.setProps({});
  const preset = { id: "a", name: "A", roles: [{ id: "dev", title: "Dev", command: ["pi"] }] };
  const result = { id: "a", changed: true, previousVersion: 1, version: 1, previousBaseVersion: 1, globalVersion: 2,
    created: ["roles/dev.md"], stale: { roles: [], servers: [] }, orphanDocs: [] };
  ui.setResponder(args => {
    if (args[0] === "update-project") return { code: 0, stdout: JSON.stringify(result) };
    if (args[0] === "preset") return { code: 0, stdout: JSON.stringify({ presets: [], projectRoot: "/p", errors: [] }) };
    return { code: 0, stdout: "{}" };
  });
  const panel = new ui.Team();
  Object.assign(panel, { context: { cwd: "/p" }, projectRoot: "/p", selectedId: "a", lastUsed: {}, presetErrors: [],
    routesDoc: { routes: {} }, roles: new Set(["dev"]), roleCounts: new Map(), lastRoleCounts: new Map() });
  const render = outdated => {
    ui.nodes.length = 0;
    panel.presets = [{ id: "a", name: "A", roleCount: 1, preset, globalPreset: preset, globalSha: "g", globalVersion: 2, overlay: {
      state: "docs", dir: "/p/docs/agent-presets/a", summary: null, docs: { shared: true, roles: ["dev"], tools: [], other: 0 },
      error: null, version: 1, baseVersion: outdated ? 1 : 2, outdated } }];
    panel.renderPresets(ui.theme, null, [], []);
    return {
      button: id => ui.nodes.find(node => node.id === id),
      strings: ui.nodes.flatMap(node => node.children.filter(child => typeof child === "string")),
    };
  };
  const current = render(false);
  assert.ok(current.strings.includes("global v2"));
  assert.ok(current.strings.includes("project v2.1"));
  assert.ok(current.strings.includes("docs"));
  assert.equal(current.button("update-docs"), undefined);
  assert.ok(current.button("open-role-doc-dev"));
  const behind = render(true);
  assert.ok(behind.strings.includes("global v2"));
  assert.ok(behind.strings.includes("project v1.1"));
  assert.ok(behind.strings.includes("docs ↑"));
  assert.equal(behind.button("update-docs").disabled, false);
  behind.button("update-docs").click(null, ui.cx);
  await ui.flush();
  assert.deepEqual(ui.calls[0].args.slice(-5), ["update-project", "a", "--cwd", "/p", "--json"]);
  assert.deepEqual(panel.notice, { lines: ["v1.1 → v2.1", "추가: roles/dev.md"] });
  assert.equal(panel.updatingDocs, false);
  delete globalThis.__teamTestMocks;
});

test("Team refresh rearms a canceled overlay watch after init, parks after removal, and rearms after re-init", async () => {
  const ui = await mockTeamView();
  ui.setProps({});
  const preset = { id: "a", name: "A", roles: [{ id: "dev", title: "Dev", command: ["pi"] }] };
  ui.setResponder(args => {
    if (args[0] === "init-project") return { code: 0, stdout: JSON.stringify({ overlayDir: "/p/docs/agent-presets/a" }) };
    if (args[0] === "preset") return { code: 0, stdout: JSON.stringify({ presets: [{ id: "a", name: "A", preset }], projectRoot: "/p", errors: [] }) };
    return { code: 0, stdout: "{}" };
  });
  let exists = true, cancels = 0;
  ui.setWatcher(() => {
    if (!exists) return Promise.reject(new Error("missing directory"));
    let resolve;
    const watch = new Promise(done => { resolve = done; });
    watch.cancel = () => { cancels++; resolve([]); };
    return watch;
  });
  const panel = new ui.Team();
  Object.assign(panel, { context: { key: JSON.stringify(["space", "/p"]), cwd: "/p" }, lastUsed: {},
    selectSignal: null, revision: { count: 0 }, roles: new Set(), roleCounts: new Map(), lastRoleCounts: new Map(), presets: [] });
  panel.overlayWatch = { dir: "/p/docs/agent-presets", parked: Date.now(), failed: true };
  panel.initDocs({ id: "a" }, ui.cx);
  await ui.flushNext(); // init
  await ui.flushNext(); // first refresh
  assert.ok(panel.overlayWatch.pending, "existing folder has a pending watch on first refresh");
  exists = false;
  ui.store.set("hj-team.presets-revision", { count: 1, saved: false });
  panel.syncPresets({ id: "space", folder: "/p", tabs: [] }, [], [], ui.cx);
  await ui.flushNext(); // canceled old watch
  await ui.flushNext(); // refresh after removal
  await ui.flushNext(); // failed watch parks
  assert.equal(cancels, 1);
  assert.equal(panel.overlayWatch.failed, true);
  assert.ok(panel.overlayWatch.parked);
  exists = true;
  panel.initDocs({ id: "a" }, ui.cx);
  await ui.flushNext();
  await ui.flushNext();
  assert.ok(panel.overlayWatch.pending, "re-created folder is watched without waiting 30 seconds");
  panel.watchDirectory("overlayWatch", null, ui.cx);
  await ui.flush();
  delete globalThis.__teamTestMocks;
});

test("Team config-only conflict does not close or silently adopt a new fingerprint", async () => {
  const ui = await mockTeamView();
  const plan = { dir: "/p/docs/agent-presets/a", exists: true, entries: [], fileCount: 1, bytes: 3,
    planSha: "all-old", configPlanSha: "config-old", summary: { count: 1 } };
  ui.setProps({ dialog: "confirm-remove-overlay", id: "a", cwd: "/p", plan, overlay: "dialog" });
  const dialog = new ui.Team();
  dialog.init(null, ui.cx);
  let writes = 0;
  ui.setResponder(args => {
    if (!args.includes("--yes")) return { code: 0, stdout: JSON.stringify({ ...plan, planSha: "all-new", configPlanSha: "config-new" }) };
    writes++;
    assert.equal(args[args.indexOf("--expected-plan") + 1], writes === 1 ? "config-old" : "config-new");
    return writes === 1 ? { code: 1, stderr: "Conflict: changed since it was reviewed" } : { code: 0, stdout: "{}" };
  });
  dialog.removeOverlayInDialog("config", ui.cx);
  await ui.flush();
  assert.equal(writes, 1);
  assert.equal(dialog.removePlan.configPlanSha, "config-new");
  assert.match(dialog.error, /Conflict/);
  assert.deepEqual(ui.closed, []);
  assert.deepEqual(ui.calls[1].args, ["overlay", "remove", "a", "--cwd", "/p", "--json"]);
  dialog.removeOverlayInDialog("config", ui.cx);
  await ui.flush();
  assert.equal(writes, 2);
  assert.deepEqual(ui.closed, ["dialog"]);
  delete globalThis.__teamTestMocks;
});

test("roleLaunchUnits launches each flow 1:1 group as one unit and leaves other roles single", async () => {
  const { parseRoleSelection } = await import("../../skills/hc-team/scripts/hc-team.mjs");
  const role = (id, fields = {}) => ({ id, title: id.toUpperCase(), command: ["pi"], instructions: id, ...fields });
  const preset = { schemaVersion: 1, id: "mixed", name: "Mixed", roles: [
    role("planner"),
    role("fixer", { scalable: true, worktree: true }),
    role("reviewer", { readOnly: true, verify: true, scalable: true, paired: true, after: ["fixer"], default: false }),
    role("qa", { readOnly: true, verify: true, after: ["fixer"] }),
    role("fe", { scalable: true, paired: "pod" }),
    role("be", { scalable: true, paired: "pod", default: false }),
    role("docs", { scalable: true, paired: true, after: ["be"], default: false }),
  ] };
  const units = roleLaunchUnits(preset.roles);
  assert.deepEqual(units.map(unit => unit.ids), [["planner"], ["fixer", "reviewer"], ["qa"], ["fe", "be", "docs"]],
    "a paired chain hanging off a bundle member merges into the bundle's unit");
  assert.equal(units[1].roles[1], preset.roles[2]);
  // Every unit's ids launch exactly those roles, including non-default 1:1 partners.
  for (const unit of units) {
    assert.deepEqual(parseRoleSelection(unit.ids.join(","), preset, preset.id).map(r => r.id), unit.ids);
  }
});

test("Team single-member launches (Runs list and Role preview Run) launch a flow 1:1 group together", async () => {
  const ui = await mockTeamView();
  ui.setProps({});
  ui.setResponder(() => ({ code: 0, stdout: JSON.stringify({ runId: "r1", roles: [] }) }));
  const preset = { id: "a", name: "A", roles: [
    { id: "fixer", title: "Fixer", command: ["pi"], scalable: true },
    { id: "reviewer", title: "Reviewer", command: ["codex"], readOnly: true, verify: true, scalable: true, paired: true, after: ["fixer"] },
    { id: "qa", title: "QA", command: ["pi"], readOnly: true, verify: true, after: ["fixer"] },
  ] };
  const panel = new ui.Team();
  Object.assign(panel, { context: { cwd: "/p" }, lastUsed: {}, sliceBoards: new Map(),
    presets: [{ id: "a", name: "A", roleCount: 3, preset, globalPreset: preset, overlay: { state: "none" } }] });
  panel.renderRuns(ui.theme, [], null, [], []);
  const ids = ui.nodes.map(node => node.id).filter(id => id?.startsWith("summon-role-"));
  assert.deepEqual(ids, ["summon-role-a-fixer+reviewer", "summon-role-a-qa"]);
  ui.nodes.find(node => node.id === "summon-role-a-fixer+reviewer").click(null, ui.cx);
  await ui.flush();
  const args = ui.calls[0].args;
  assert.equal(args[args.indexOf("--roles") + 1], "fixer,reviewer");

  // The Presets tab's Role preview Run uses the same unit: a paired partner brings its anchor along.
  Object.assign(panel, { projectRoot: "/p", selectedId: "a", presetErrors: [], routesDoc: { routes: {} },
    roles: new Set(), roleCounts: new Map(), lastRoleCounts: new Map() });
  ui.nodes.length = 0;
  panel.renderPresets(ui.theme, null, [], []);
  await ui.flush();
  ui.calls.length = 0;
  for (const [roleId, expected] of [["reviewer", "fixer,reviewer"], ["qa", "qa"]]) {
    ui.nodes.find(node => node.id === `run-solo-${roleId}`).click(null, ui.cx);
    await ui.flush();
    const launch = ui.calls.at(-1).args;
    assert.equal(launch[launch.indexOf("--roles") + 1], expected);
  }
  delete globalThis.__teamTestMocks;
});
