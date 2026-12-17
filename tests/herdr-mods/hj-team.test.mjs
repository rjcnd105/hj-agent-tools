import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import declaration from "../../herdr/hj-team/settings.js";
import { SETTINGS_REV } from "../../herdr/lib/mod-config.js";
import { projectLocation } from "../../herdr/lib/mod-project.js";
import { defaultsOf } from "../../herdr/lib/mod-settings.js";
import { runInNewContext } from "node:vm";
import * as decisions from "../../herdr/lib/decision-card.js";
import * as deliveryModel from "../../herdr/lib/agent-delivery.js";
import * as artifactLinks from "../../herdr/hj-artifacts/links.js";
const { recipientKey } = deliveryModel;
import { resolveHjTeam } from "../../herdr/lib/decision-inbox.js";

const { cards: [reportCard, question, action] } = JSON.parse(await readFile(new URL("../fixtures/decision-cards.json", import.meta.url)));
function runCard(base, id, run = "run001", parent = "tpo") {
  return { ...base, key: `hc:${run}:${id}`, state: "open", answer: null,
    source: { run, parent, from: "web-qa" } };
}

import * as teamModel from "../../herdr/hj-team/model.js";
const modelPool = await import("../../skills/hj-team/scripts/model-pool.mjs");
const { buildLaunchModalCatalog, previewLaunchModels } = modelPool;
const {
  FLOW_PO, availableParents, buildLaunchArgs, buildLaunchNotice, buildMachineSetupPrompt, buildModelSyncPrompt, buildOnboardingPrompt, buildPresetEditPrompt, buildTabLookup, deriveSliceBoard, describeFlow, describeRoleCommand, describeRoleFlowSentence, describeTerminalHarness, extractTerminalUrl, findAfterCycle, formatCommandInput, formatValidationError, formDraftToPreset, groupRuns, groupRunsByParent, isLooperRole, newPresetSkeleton,
  defaultEditScope, nextScaledRoleId, normalizePresetFromEdit, overlayBadge, overlayDocChips, overlayOf, overlayRemoveArgs, overlaySummaryChips, overlayVersionChip, parentRunsToFlowGraph, parseCommandInput, parseTerminalFooterModel, pickDefaultParent, pickFocusedParent, preparePresetForEdit, presetSaveArgs, presetToFlowGraph, presetToFormDraft, projectFormPreset, removedOverlayRoles, resolveSpaceCwd, roleActivity, roleCardinality, roleLaunchUnits, roleLiveInstances, roleOverlayMark, sortPresets, splitModelEffort, terminalDisplayName, updateProjectNoticeLines, wouldCreateAfterCycle,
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
        "hc.team.task": "parent|handoff|Implement ABC-1307 checkbox",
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
  assert.equal(roleActivity(run.roles[0]), "← parent: Implement ABC-1307 checkbox");
  assert.equal(roleActivity(run.roles[1]), "Auditing auth flow");
  assert.equal(roleActivity(run.roles[2]), "result → parent: QA passed");
  // When done with no outgoing send yet, falls back to the last received task.
  assert.equal(roleActivity({ ...run.roles[0], status: "done", last: null }), "← parent: Implement ABC-1307 checkbox");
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
    stale: { roles: ["reviewer"], servers: ["mock"] }, orphanDocs: ["roles/reviewer.md"] };
  assert.deepEqual(updateProjectNoticeLines(result), [
    "v1.2 → v3.1",
    "전역에 없는 override: role reviewer, server mock · 정리하려면 hj-team update-project web --prune",
    "역할이 없는 문서(유지): roles/reviewer.md",
  ]);
  assert.deepEqual(updateProjectNoticeLines({ ...result, changed: false, stale: { roles: [], servers: [] }, orphanDocs: [] }),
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
  assert.equal(formatValidationError("", ""), "hj-team failed without diagnostics.");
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
  assert.match(prompt, /hj-team preset save --stdin --update --expected-id bugfix-triage --expected-sha <globalSha>/);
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
  await writeFile(join(bin, "hj-team"), "#!/bin/sh\nprintf '%s\\n' \"$HERDR_MOD_HJ_TEAM_DIR\" \"$@\"\n", { mode: 0o700 });
  const presetsDir = "/tmp/panel's custom presets", projectRoot = "/work/Dev's project";
  const env = { ...process.env, PATH: bin, HERDR_MOD_HJ_TEAM_DIR: "/tmp/agent-presets", HJ_TEAM_PRESETS_DIR: "/tmp/legacy-presets" };
  for (const [scope, overlayState] of [["global", "config"], ["project", "none"], ["project", "broken"]]) {
    const params = { presetId: "example", scope, request: "rename", presetsDir, projectRoot, overlayState };
    assert.equal(buildPresetEditPrompt({ ...params, presetsDir: null }), null);
    const prompt = buildPresetEditPrompt(params);
    // Run each generated CLI snippet in a new POSIX shell, like independent agent tool calls.
    const commands = [...prompt.matchAll(/`([^`]*?\bhj-team [^`]+)`/g)].map(m => m[1]);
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
  assert.match(prompt, /hj-team machine show --json/);
  assert.match(prompt, /hj-team machine save --stdin/);
});

test("builds an onboarding prompt pointing to user presets dir and machine.json", () => {
  const prompt = buildOnboardingPrompt({ presetsDir: "/tmp/hj-team", machinePath: "/tmp/machine.json" });
  assert.match(prompt, /\/tmp\/hj-team/);
  assert.match(prompt, /\/tmp\/machine\.json/);
  assert.match(prompt, /_tools\.md/);
  assert.match(prompt, /hj-team routes save --stdin/);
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

test("role events match each merged ready recipient, not a scaled sibling", () => {
  const board = deriveSliceBoard(["qa", "rev"].map(to => JSON.stringify({
    ts: "2026-11-27T01:00:05Z", from: "dev", to, kind: "ready", slice: "S1", round: 1,
  })).join("\n"));
  assert.equal(board.recentEvents.length, 1);
  const [ready] = board.recentEvents;
  for (const role of ["dev", "qa", "rev"]) {
    assert.ok(teamModel.eventMatchesRole(ready, role));
    assert.ok(teamModel.eventMatchesRole({ ...ready, to: ["qa", "rev"] }, role));
  }
  assert.equal(teamModel.eventMatchesRole({ ...ready, to: "qa-2" }, "qa"), false);
});

test("failure summaries count expanded checks without merging opposite votes at the same location", () => {
  for (const count of [2, 1, 3]) {
    const roles = ["qa", "rev", "ops"].slice(0, count).concat("audit");
    const events = [
      ...roles.map(to => ({ kind: "ready", from: "dev", to })),
      ...roles.map(from => ({ kind: "review", from, to: "dev", verdict: from === "audit" ? "pass" : "fail", summary: "app.js:42" })),
    ];
    const board = deriveSliceBoard(events.map(e => JSON.stringify({ slice: "S1", round: 1, ...e })).join("\n"));
    const { checks, failNote } = board.slices[0];
    assert.deepEqual(checks.map(c => [c.id, c.verdict, c.summary]),
      roles.map(id => [id, id === "audit" ? "pass" : "fail", "app.js:42"]));
    assert.equal(failNote.failCount, checks.filter(c => c.verdict === "fail").length);
    const graph = parentRunsToFlowGraph({
      parent: "tpo", runs: [{ runId: "r1", roles: [{ id: "dev", address: "td", status: "working" }] }],
      sliceBoards: new Map([["r1", board]]),
    });
    const label = count === 1 ? "✗ qa" : `✗ qa +${count - 1}`;
    assert.equal(graph.nodes.find(n => n.data.roleId === "dev").data.metric, label);
    assert.equal(graph.dock.find(row => row.title === "dev").text, `${label} "app.js:42"`);
  }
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
  assert.deepEqual(board.needsHuman.map(s => s.id), ["S5", "S4"]);
  assert.deepEqual(board.inProgress.map(s => s.id), ["S6", "S8", "S2"]);
  assert.equal(board.hiddenInProgressCount, 1);
  assert.deepEqual(board.counts, { needsHuman: 2, humanItems: 0, fixing: 1, active: 3, done: 2 });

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

  // Slice traffic: S2 active from the PO, S6 fixing on builder-2 → critic curve (reversed), S8 under review behind it.
  const edge = id => graph.edges.find(e => e.id === id);
  assert.deepEqual(edge("r1:po>architect").data, { kind: "event", emphasis: "live", arrow: "to", priority: 2, label: "S2" });
  assert.equal(edge("r1:po>architect").rank, false);
  assert.deepEqual(edge("r1:rev:builder-2>critic").data, { kind: "rev", emphasis: "fail", arrow: "from", priority: 0, label: "S6 ✗ r1 +1" });
  assert.equal(edge("r1:take:architect>builder").rank, true);
  assert.equal(edge("r1:take:architect>builder").data.emphasis, undefined);
  // Cards: builder shows needs-human, builder-2 shows fixing; the idle reviewer of a 7-minute-old review reads as stalled.
  assert.equal(node("r1/builder").data.status, "blocked");
  assert.equal(node("r1/builder").data.metric, "⏸ 확인 필요");
  assert.deepEqual(node("r1/builder").data.segments, ["done", "need", "need"]);
  assert.equal(node("r1/builder-2").data.fixing, true);
  assert.equal(node("r1/builder-2").data.metric, "✗ critic");
  assert.deepEqual(node("r1/builder-2").data.segments, ["live", "fail", "todo"]);
  assert.equal(node("r1/critic").data.stalled, true);
  assert.equal(node("r1/critic").data.metric, "S8 r1");
  assert.equal(node("r1/architect").data.phase, "작업 중");
  assert.equal(node(FLOW_PO).data.needs, 1);
  assert.deepEqual(graph.dock.map(row => [row.id, row.status]), [
    ["r1/builder", "blocked"], ["r1/builder-2", "blocked"], ["r1/critic", "blocked"], ["r1/architect", "working"], ["r9/dev", "working"], ["sub/t200", "working"],
  ]);
  assert.deepEqual(graph.summary, { working: 3, need: 1, humanItems: 0, fixing: 1, idle: 2, done: 0, runs: 2, subAgents: 1, roles: 7 });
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

  // Parent with ONLY plain hc sub-sessions (0 hj-team runs) still appears in groupRunsByParent!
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
    argv: ["/bin/zsh", "-ilc", 'exec "$@"', "hj-team", "/opt/bin/pi", "--provider", "openai", "--model", "gpt-6.2-astra", "--thinking", "xhigh"],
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
      if (key === "nodeState") return state;
      if (key === "id") return value => { state.id = value; return proxy; };
      if (key === "when") return (condition, callback) => { if (condition) callback(proxy); return proxy; };
      if (key === "child") return value => { state.children.push(value); return proxy; };
      if (key === "children") return values => { state.children.push(...values); return proxy; };
      if (key === "w") return value => { state.width = value; return proxy; };
      if (["h", "min_h", "size", "gap", "text_size"].includes(key)) return value => { state[key] = value; return proxy; };
      if (["overflow_y_scroll", "flex_none", "flex_wrap"].includes(key)) return () => { state[key] = true; return proxy; };
      if (key === "on_mouse_down") return (button, fn) => { state[button] = fn; return proxy; };
      if (key === "on_window_mouse_move") return fn => { state.windowMouseMove = fn; return proxy; };
      if (key === "on_window_mouse_up") return (button, fn) => { state[`windowMouseUp_${button}`] = fn; return proxy; };
      if (key === "border_1") return () => { state.border = true; return proxy; };
      if (key === "disabled") return value => { state.disabled = value; return proxy; };
      if (key === "on_click") return callback => { state.click = callback; return proxy; };
      if (key === "on_key_down") return callback => { state.keyDown = callback; return proxy; };
      if (key === "on_open_change") return callback => { state.openChange = callback; return proxy; };
      if (key === "open") return value => { state.open = value; return proxy; };
      if (key === "trigger") return value => { state.trigger = value; return proxy; };
      if (key === "content") return value => { state.content = value; return proxy; };
      return () => proxy;
    } });
    return proxy;
  };
  const sliderState = class {
    static new({ min = 0, max = 100, step = 1, value = min } = {}) { return new this({ min, max, step, value }); }
    constructor({ min, max, step, value }) {
      this.min = min; this.max = max; this.step = step; this.current = value; this.handlers = {}; this.released = false;
    }
    value() { return this.current; }
    set_value(next) { this.current = next; }
    min_value() { return this.min; }
    max_value() { return this.max; }
    step_value() { return this.step; }
    on(event, fn) { this.handlers[event] = fn; return true; }
    emitChange(next, cx) { this.current = next; this.handlers.change?.(next, cx); }
    release() { this.released = true; return true; }
  };
  const inputState = class {
    static new({ value = "" } = {}) { return new this(value); }
    constructor(value) { this.text = value; }
    value() { return this.text; }
    set_value(value) { this.text = value; }
    on() {}
    focus() {}
    release() {}
  };
  const themeValue = new Proxy({}, { get: () => "#aaa" });
  const cx = { open_url: url => calls.push({ url }), notify() {}, stop_propagation() {}, timer: { after(_ms, fn) { fn(); } }, spawn(fn) { const job = Promise.resolve().then(() => fn(cx)); pending.push(job); return job; } };
  let currentTerminals = [];
  const mocks = {
    kit: { View: class {}, div: () => node(), image: () => node(), svg: () => node() },
    base: { h_flex: () => node(), v_flex: () => node(), Button: { new: id => node(id) },
      HoverCard: { new: id => node(id) }, Popover: { new: id => node(id) }, Popup: { new: id => node(id) },
      SliderState: sliderState, Slider: { new: () => node() }, SliderTrack: { new: () => node() },
      SliderIndicator: { new: () => node() }, SliderThumb: { new: () => node() },
      InputState: inputState, EditorState: inputState,
      Input: { new: () => node() }, Editor: { new: () => node() }, Scrollbar: { vertical: () => node() } },
    herdr: { checking: () => false, closeOverlay: id => closed.push(id),
      exec: async (bin, args) => {
        if (bin === "which" && args[0] === "hj-team") return { code: 0, stdout: "/hj-team\n" };
        calls.push({ bin, args });
        return responder(args);
      },
      focused: () => null, hc: async () => ({ code: 0 }), home: () => "/Users/test", layout: () => ({}), machines: () => [],
      openOverlay: value => opened.push(value), panes: () => [], props: () => currentProps,
      readTextFile: async () => null, run: (command, args) => calls.push({ command, args }), setShared: (key, value) => store.set(key, value),
      settings: () => ({ font_family: "mono" }), shared: key => store.get(key), spaces: () => [], terminals: () => currentTerminals,
      theme: () => themeValue, watchFolder: dir => watcher(dir), window: () => ({ visible: true }) },
    decisions, model: teamModel,
    modelPool,
    config: { createModConfig: ({ settings }) => {
      const result = { dir: "/presets", config: defaultsOf(settings) };
      return { isCurrent: () => true, mount(_view, _cx, options) { options.onConfig(result); }, wake() {}, unmount() {} };
    }, expandHome: value => value, SETTINGS_REV },
    project: { projectLocation }, engine: { defaultsOf }, declaration,
    shown: { shownIn: () => true },
    flow: { createFlowCanvas: () => ({ render: () => node("flow-canvas"), selected: () => null, select() {}, centerOn() {}, dispose() {} }), flowGlyph() {}, flowTheme: () => ({}) },
  };
  const load = async (file, name, extra = {}) => {
    const source = await readFile(new URL(`../../herdr/${file}.js`, import.meta.url), "utf8");
    return runInNewContext(source.replace(/^import [^;]*;\n/gm, "").replace(/^export /gm, "") + "\n" + name,
      { ...mocks.kit, ...mocks.base, ...mocks.herdr, ...decisions, ...deliveryModel, ...artifactLinks, ...extra });
  };
  const renderDecisionCard = await load("lib/decision-view", "renderDecisionCard");
  mocks.modelPicker = await load("hj-team/model-picker", "({ STEP_TRACK_INSET, splitCatalogModelLabel, stepIndexFromPointer, stepEffortFromPointer, resolveEffortStepState, renderSteppedEffortSlider, renderModelEffortPicker })", modelPool);
  mocks.inbox = { resolveHjTeam, InboxView: await load("hj-inbox/view", "InboxView", {
    createModConfig: () => ({}), declaration: {}, renderDecisionCard,
  }) };
  const modules = { "gpui-kit": "kit", "gpui-base": "base", herdr: "herdr", "./model.js": "model", "./model-pool.js": "modelPool", "./model-picker.js": "modelPicker",
    "./decision-card.js": "decisions", "./inbox-view.js": "inbox", "./decision-inbox.js": "inbox", "./mod-config.js": "config", "./mod-project.js": "project", "./mod-settings.js": "engine", "./shown.js": "shown", "./flow-canvas.js": "flow" };
  const transformed = main.replace(/import\s*\{([^}]+)\}\s*from\s*"([^"]+)";/g, (_match, names, path) => {
    assert.ok(modules[path], `unknown import ${path}`);
    return `const {${names.replace(/\s+as\s+/g, ": ")}} = globalThis.__teamTestMocks.${modules[path]};`;
  }).replace('import declaration from "./settings.js";', 'const declaration = globalThis.__teamTestMocks.declaration;');
  globalThis.__teamTestMocks = mocks;
  const { default: Team } = await import(`data:text/javascript;base64,${Buffer.from(transformed).toString("base64")}#${Math.random()}`);
  // Calls opened from the real Team panel already share its mounted settings snapshot.
  new Team().init(null, cx);
  return { Team, nodes, calls, opened, closed, store, cx, theme: themeValue,
    setCards(view, cards) {
      function save(card, input) {
        calls.push(decisions.answerCommand(card, input));
        cards = cards.filter(row => row.key !== card.key);
        return { already: false };
      }
      view.inbox.client = { deliveryItem: () => null, snapshot: () => ({ cards, groups: decisions.groupCards(cards), errors: [] }),
        markSeen() {}, answer: save, dismiss: card => save(card, { dismiss: true }) };
    },
    setProps(value) { currentProps = value; }, setResponder(value) { responder = value; }, setWatcher(value) { watcher = value; },
    setTerminals(value) { currentTerminals = value; },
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

test("Team resets overlay watch on a dialog revision before refresh", async () => {
  const ui = await mockTeamView();
  ui.setProps({});
  const panel = new ui.Team();
  panel.context = { key: JSON.stringify(["space", "/p"]), cwd: "/p" };
  panel.selectSignal = null;
  panel.revision = { count: 0 };
  let canceled = 0, refreshed = 0;
  panel.refresh = () => { refreshed++; assert.equal(panel.overlayWatch, null); };
  panel.overlayWatch = { dir: "/p/docs/agent-presets", pending: { cancel() { canceled++; } } };
  ui.store.set("hj-team.presets-revision", { count: 1, saved: false, cwd: "/p", notice: "Project override removed · a" });
  panel.syncPresets({ id: "space", folder: "/p", tabs: [] }, [], [], ui.cx);
  assert.equal(canceled, 1);
  assert.equal(refreshed, 1);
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
    assert.equal(button("init-docs"), undefined, "a project override is written by a project edit, never scaffolded");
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
    stale: { roles: [], servers: [] }, orphanDocs: [] };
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
  assert.deepEqual(panel.notice, { lines: ["v1.1 → v2.1"] });
  assert.equal(panel.updatingDocs, false);
  delete globalThis.__teamTestMocks;
});

test("Team refresh rearms a canceled overlay watch after a project save, parks after removal, and rearms after the next save", async () => {
  const ui = await mockTeamView();
  ui.setProps({});
  const preset = { id: "a", name: "A", roles: [{ id: "dev", title: "Dev", command: ["pi"] }] };
  ui.setResponder(args => {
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
  const saved = count => {
    ui.store.set("hj-team.presets-revision", { count, saved: true, cwd: "/p" });
    panel.syncPresets({ id: "space", folder: "/p", tabs: [] }, [], [], ui.cx);
  };
  saved(1); // the edit dialog wrote the project's first override file
  await ui.flushNext(); // first refresh
  assert.ok(panel.overlayWatch.pending, "existing folder has a pending watch on first refresh");
  exists = false;
  ui.store.set("hj-team.presets-revision", { count: 2, saved: false });
  panel.syncPresets({ id: "space", folder: "/p", tabs: [] }, [], [], ui.cx);
  await ui.flushNext(); // canceled old watch
  await ui.flushNext(); // refresh after removal
  await ui.flushNext(); // failed watch parks
  assert.equal(cancels, 1);
  assert.equal(panel.overlayWatch.failed, true);
  assert.ok(panel.overlayWatch.parked);
  exists = true;
  saved(3);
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
  const { parseRoleSelection } = await import("../../skills/hj-team/scripts/hj-team.mjs");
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

test("Runs right-click picks a start model only for the clicked role, without narrowing dynamic fallback", async () => {
  const ui = await mockTeamView();
  const panel = new ui.Team();
  panel.init(null, ui.cx);
  const preset = { id: "squad", name: "Squad", roles: [
    { id: "dev", command: ["pi", "--model", "sol"] },
    { id: "optimizer", command: ["pi", "--provider", "google", "--model", "neon", "--thinking", "xhigh"] },
  ] };
  const routesDoc = { models: { "agy:neon": { harness: "agy", command: ["agy", "--model", "neon-{effort}"] } } };
  Object.assign(panel, { context: { cwd: "/p" }, routesDoc, lastUsed: {}, sliceBoards: new Map(),
    roles: new Set(["dev"]), roleCounts: new Map([["optimizer", 3]]), withServers: true,
    presets: [{ id: "squad", name: "Squad", preset, overlay: { state: "none" } }] });
  const find = id => ui.nodes.find(n => n.id === id);
  const click = id => find(id).click(null, ui.cx);
  panel.renderRuns(ui.theme, [], null, [], []);
  find("summon-role-squad-optimizer").right({}, ui.cx);
  assert.equal(ui.calls.length, 0);
  const p = { ...ui.opened[0].props, overlay: "pick" };
  assert.deepEqual(p.selectedRoles, ["optimizer"]);
  assert.equal(p.withServers, false);
  ui.setProps(p);
  const modal = new ui.Team();
  modal.init(null, ui.cx);
  const draw = () => { ui.nodes.length = 0; modal.dialog(ui.theme, p, ui.cx); };
  draw();
  click("launch-harness-agy");
  draw();
  click("launch-model-agy-neon");
  draw();
  assert.equal(find("launch-confirm").disabled, false);
  assert.equal(ui.calls.length, 0);
  ui.setResponder(() => ({ code: 0, stdout: JSON.stringify({ runId: "abc123", roles: [] }) }));
  click("launch-confirm");
  await ui.flush();
  const args = ui.calls.at(-1).args;
  assert.equal(args[args.indexOf("--roles") + 1], "optimizer");
  assert.equal(args[args.indexOf("--initial-model") + 1], "agy:neon");
  assert.ok(args.includes("--dynamic-models"));
  assert.ok(!args.some(a => a.startsWith("--allow-") || a === "--with-servers"));
  assert.deepEqual(ui.closed, ["pick"]);
  delete globalThis.__teamTestMocks;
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
  panel.init(null, ui.cx);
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

test("terminalDisplayName matches Herdr tab task titles instead of bare claudeCode or antigravity names", async () => {
  const space = {
    id: "sp1", active: true,
    tabs: [
      { id: "tab1", name: "Claude Code", named: false, active: true },
      { id: "tab2", name: "Antigravity", named: false },
      { id: "tab3", name: "결제 리팩터링", named: true },
      { id: "tab4", name: "Claude Code", named: false },
      { id: "tab5", name: "123", named: true },
    ],
  };
  const allPanes = [
    { pane: "p1", tab: "tab1", terminal: "t1", title: "✳ hj-team 모달 구현", program: { key: "claude", name: "Claude Code", agent: true } },
    { pane: "p2", tab: "tab2", terminal: "t2", title: "✦ Fix carousel scroll", program: { key: "antigravity", name: "Antigravity", agent: true } },
    { pane: "p3", tab: "tab3", terminal: "t3", title: "✳ Something else", program: { key: "claude", name: "Claude Code", agent: true } },
    { pane: "p4", tab: "tab4", terminal: "t4", title: "✳ Claude Code", program: { key: "claude", name: "Claude Code", agent: true } },
    { pane: "p5", tab: "tab5", terminal: "t5", title: "✳ PR 123", program: { key: "claude", name: "Claude Code", agent: true } },
  ];
  const terms = [
    terminal("t1", { name: "claudeCode", title: "✳ hj-team 모달 구현", program: { key: "claude", name: "Claude Code", agent: true } }),
    terminal("t2", { name: "antigravity", title: "✦ Fix carousel scroll", program: { key: "antigravity", name: "Antigravity", agent: true } }),
    terminal("t3", { name: "claudeCode", title: "✳ Something else", program: { key: "claude", name: "Claude Code", agent: true } }),
    terminal("t4", { name: "claudeCode", title: "✳ Claude Code", program: { key: "claude", name: "Claude Code", agent: true } }),
    terminal("t5", { name: "explorer", title: "✳ Searching auth", program: { key: "claude", name: "Claude Code", agent: true } }),
    terminal("t6", { name: "claudeCode", title: "✳ PR 123", program: { key: "claude", name: "Claude Code", agent: true } }),
  ];
  const lookup = buildTabLookup([space], [...allPanes.slice(0, 4), { ...allPanes[4], terminal: "t6" }]);
  assert.equal(terminalDisplayName(terms[0], lookup), "hj-team 모달 구현");
  assert.equal(terminalDisplayName(terms[1], lookup), "Fix carousel scroll");
  assert.equal(terminalDisplayName(terms[2], lookup), "결제 리팩터링");
  assert.equal(terminalDisplayName(terms[3], lookup), "claudeCode");
  assert.equal(terminalDisplayName(terms[4], lookup), "explorer");
  assert.equal(terminalDisplayName(terms[5], lookup), "123", "numeric tab name matches hj-tabs without stripping");

  // Runs tab parent card and Presets LaunchBar parent label show task names rather than claudeCode/antigravity.
  const ui = await mockTeamView();
  ui.setProps({});
  const panel = new ui.Team();
  panel.init(null, ui.cx);
  const runTerms = [
    terms[0], terms[1],
    terminal("t10", { labels: teamLabels("run001", { "hc.team.parent": "t1", "hc.team.role": "dev" }) }),
    terminal("t11", { labels: teamLabels("run002", { "hc.team.parent": "t2", "hc.team.role": "qa" }) }),
  ];
  Object.assign(panel, { context: { cwd: "/p" }, lastUsed: {}, sliceBoards: new Map(), presets: [] });
  panel.renderRuns(ui.theme, groupRuns(runTerms), space, allPanes, runTerms);
  const runStrings = ui.nodes.flatMap(n => n.children.filter(c => typeof c === "string"));
  assert.ok(runStrings.includes("hj-team 모달 구현 · t1"));
  assert.ok(runStrings.includes("Fix carousel scroll · t2"));
  assert.ok(!runStrings.some(s => s.startsWith("claudeCode ·") || s.startsWith("antigravity ·")));
  delete globalThis.__teamTestMocks;
});

test("Launch modal filters models by checked providers, previews role fallbacks, and launches with allow flags + dynamic models", async () => {
  const routesDoc = {
    reviewed: "2026-12-03",
    models: {
      "claude-fable-5-2": { harness: "claude", command: ["claude", "--model", "claude-fable-5-2"], effortFlag: "--effort", efforts: ["low", "medium", "high", "xhigh"], tier: 3 },
      "claude-opus-5-5": { harness: "claude", command: ["claude", "--model", "claude-opus-5-5"], effortFlag: "--effort", efforts: ["low", "medium", "high", "xhigh"], tier: 2 },
      "gpt-6.2-astra": { harness: "pi", command: ["pi", "--provider", "openai", "--model", "gpt-6.2-astra"], effortFlag: "--thinking", efforts: ["low", "medium", "high", "xhigh"], readOnlyArgs: ["--exclude-tools", "edit,write"], tier: 3 },
      "gpt-6.2-sol": { harness: "pi", command: ["pi", "--provider", "openai", "--model", "gpt-6.2-sol"], effortFlag: "--thinking", efforts: ["low", "medium", "high", "xhigh"], readOnlyArgs: ["--exclude-tools", "edit,write"], tier: 2 },
      "gemini-4-neon": { harness: "agy", command: ["agy", "--model", "gemini-4-neon-{effort}"], efforts: ["low", "medium", "high", "xhigh"], tier: 3 },
    },
    routes: {
      plan: { command: ["claude", "--model", "claude-fable-5-2", "--effort", "xhigh"], fallbacks: [{ model: "claude-opus-5-5", effort: "xhigh" }, { model: "gemini-4-neon", effort: "xhigh" }, { model: "gpt-6.2-astra", effort: "xhigh" }, { model: "gpt-6.2-sol", effort: "xhigh" }] },
      implement: { command: ["pi", "--provider", "openai", "--model", "gpt-6.2-sol", "--thinking", "high"], fallbacks: [{ model: "gpt-6.2-astra", effort: "medium" }] },
      "browser-qa": { command: ["agy", "--model", "gemini-4-neon-medium"], fallbacks: [{ model: "gpt-6.2-sol", effort: "medium" }] },
      report: { command: ["claude", "--model", "claude-opus-5-5", "--effort", "medium"], fallbacks: [{ model: "gpt-6.2-sol", effort: "medium", note: "Claude Artifact 미지원 · 마크다운 보고" }] },
    },
  };
  const preset = {
    id: "squad", name: "Squad",
    roles: [
      { id: "advisor", title: "Advisor", route: "plan", readOnly: true, command: routesDoc.routes.plan.command },
      { id: "dev", title: "Dev", route: "implement", command: routesDoc.routes.implement.command },
      { id: "web-qa", title: "QA", route: "browser-qa", readOnly: true, verify: true, command: routesDoc.routes["browser-qa"].command },
      { id: "reporter", title: "Reporter", route: "report", readOnly: true, command: routesDoc.routes.report.command },
    ],
  };

  // Pure model preview: keeping only Pi + Astra/Sol maps high-reasoning advisor to gpt-6.2-astra xhigh and leaves dev intact.
  const { catalog, harnesses } = buildLaunchModalCatalog({ routesDoc, preset });
  assert.deepEqual(harnesses.map(h => h.id), ["claude", "pi", "agy"]);
  const piOnly = previewLaunchModels({
    roles: preset.roles, allRoles: preset.roles, routesDoc, catalog,
    enabledHarnesses: new Set(["pi"]),
    enabledModels: new Set(Object.keys(catalog)),
    describeCommand: describeRoleCommand,
  });
  assert.deepEqual(piOnly.allowHarnesses, ["pi"]);
  assert.deepEqual(piOnly.allowModels, ["pi:openai/gpt-6.2-astra", "pi:openai/gpt-6.2-sol"]);
  assert.equal(piOnly.changedCount, 3);
  const byId = Object.fromEntries(piOnly.entries.map(e => [e.role.id, e.result]));
  assert.deepEqual(byId.advisor.command, ["pi", "--provider", "openai", "--model", "gpt-6.2-astra", "--thinking", "xhigh"]);
  assert.equal(byId.dev.replaced, false);
  assert.deepEqual(byId["web-qa"].command, ["pi", "--provider", "openai", "--model", "gpt-6.2-sol", "--thinking", "medium", "--exclude-tools", "edit,write"]);
  assert.equal(byId.reporter.note, "Claude Artifact 미지원 · 마크다운 보고");

  // UI flow: Presets Launch opens modal -> uncheck Claude & Antigravity -> non-Pi models disabled -> Launch sends flags.
  const ui = await mockTeamView();
  ui.setProps({});
  ui.setResponder(() => ({ code: 0, stdout: JSON.stringify({ runId: "abc123", roles: [{ id: "advisor", sent: true }], servers: [] }) }));
  const poTerm = terminal("tpo", { program: { key: "claude", name: "Claude", agent: true } });
  const space = { id: "sp1", active: true, tabs: [{ id: "tab1", active: true }] };
  const spacePanes = [{ pane: "p1", tab: "tab1", terminal: "tpo", cwd: "/p" }];
  ui.setTerminals([poTerm]);
  const panel = new ui.Team();
  Object.assign(panel, {
    context: { cwd: "/p" }, projectRoot: "/p", selectedId: "squad", lastUsed: {}, presetErrors: [],
    routesDoc, roles: new Set(["advisor", "dev", "web-qa", "reporter"]), roleCounts: new Map(), lastRoleCounts: new Map(),
    presets: [{ id: "squad", name: "Squad", roleCount: 4, preset, globalPreset: preset, overlay: { state: "none" } }],
  });
  panel.renderPresets(ui.theme, space, spacePanes, [poTerm]);
  ui.nodes.find(n => n.id === "launch").click(null, ui.cx);
  assert.equal(ui.opened.length, 1);
  assert.equal(ui.opened[0].props.dialog, "launch");

  assert.ok(ui.opened[0].height >= 660);
  const noParentProps = { ...ui.opened[0].props, parent: null, overlay: "no-parent-ov" };
  ui.setProps(noParentProps);
  const noParentModal = new ui.Team();
  noParentModal.init(null, ui.cx);
  ui.nodes.length = 0;
  noParentModal.dialog(ui.theme, noParentProps, ui.cx);
  assert.equal(noParentModal.launchDynamicModels, true);
  for (const id of ["launch-models-list", "launch-role-preview"]) {
    const list = ui.nodes.find(n => n.id === id);
    assert.equal(list.overflow_y_scroll, true);
    assert.ok(list.children.every(row => row.nodeState.flex_none), "overflow rows must not shrink to fit the viewport");
  }
  const rows = ui.nodes.find(n => n.id === "launch-models-list").children;
  for (const [i, row] of rows.entries()) {
    const [label, choices] = row.nodeState.children.map(child => child.nodeState);
    assert.equal(label.children[0], ["Claude", "Pi", "agy"][i]);
    assert.ok(label.width <= 40 && label.text_size < 10);
    assert.ok(label.flex_none && choices.flex_wrap && !row.nodeState.flex_wrap, "only choices wrap, not the harness column");
    for (const { nodeState: button } of choices.children) {
      const [box, name] = button.children.map(child => child.nodeState);
      assert.ok(button.h >= 28 && box.size >= 15 && box.flex_none && button.gap >= 8);
      assert.equal(name.text_size, 11.5);
    }
  }
  assert.ok(ui.nodes.find(n => n.id === "launch-role-area").min_h >= 150);
  assert.equal(ui.nodes.find(n => n.id === "launch-dynamic-models").disabled, false);

  // Dynamic models defaults on and can be disabled for this launch.
  const dialogProps = { ...ui.opened[0].props, parent: "tpo", overlay: "launch-ov" };
  ui.setProps(dialogProps);
  const modal = new ui.Team();
  modal.init(null, ui.cx);
  assert.equal(modal.launchDynamicModels, true);
  ui.nodes.length = 0;
  modal.dialog(ui.theme, dialogProps, ui.cx);
  assert.equal(ui.nodes.find(n => n.id === "launch-model-claude-claude-fable-5-2").disabled, false);

  // Uncheck claude and agy -> only pi remains checked; claude & agy models become disabled.
  ui.nodes.find(n => n.id === "launch-harness-claude").click(null, ui.cx);
  ui.nodes.find(n => n.id === "launch-harness-agy").click(null, ui.cx);
  ui.nodes.length = 0;
  modal.dialog(ui.theme, dialogProps, ui.cx);
  assert.equal(ui.nodes.find(n => n.id === "launch-model-claude-claude-fable-5-2").disabled, true);
  assert.equal(ui.nodes.find(n => n.id === "launch-model-agy-gemini-4-neon").disabled, true);
  assert.equal(ui.nodes.find(n => n.id === "launch-model-pi-openai/gpt-6.2-astra").disabled, false);
  assert.equal(ui.nodes.find(n => n.id === "launch-model-pi-openai/gpt-6.2-sol").disabled, false);

  // Unchecking every Pi model disables Launch confirmation until a model is checked again.
  ui.nodes.find(n => n.id === "launch-model-pi-openai/gpt-6.2-astra").click(null, ui.cx);
  ui.nodes.find(n => n.id === "launch-model-pi-openai/gpt-6.2-sol").click(null, ui.cx);
  ui.nodes.length = 0;
  modal.dialog(ui.theme, dialogProps, ui.cx);
  assert.equal(ui.nodes.find(n => n.id === "launch-confirm").disabled, true);

  // Re-check Astra and Sol, opt out of Dynamic models, and confirm Launch.
  ui.nodes.find(n => n.id === "launch-model-pi-openai/gpt-6.2-astra").click(null, ui.cx);
  ui.nodes.find(n => n.id === "launch-model-pi-openai/gpt-6.2-sol").click(null, ui.cx);
  ui.nodes.find(n => n.id === "launch-dynamic-models").click(null, ui.cx);
  ui.nodes.length = 0;
  // Pass parent:null for confirmLaunchInDialog space check (mockTeamView spaces() is empty); verify dynamicModels via direct state + args.
  assert.equal(modal.launchDynamicModels, false);
  const confirmProps = { ...dialogProps, parent: "tpo" };
  // Stub available parent in active space by verifying buildLaunchArgs via preview + confirm when parent is null vs present.
  modal.dialog(ui.theme, { ...confirmProps, parent: null }, ui.cx);
  assert.equal(ui.nodes.find(n => n.id === "launch-confirm").disabled, false);
  ui.nodes.find(n => n.id === "launch-confirm").click(null, ui.cx);
  await ui.flush();

  const launchCall = ui.calls.at(-1).args;
  assert.equal(launchCall[launchCall.indexOf("--allow-harnesses") + 1], "pi");
  assert.equal(launchCall[launchCall.indexOf("--allow-models") + 1], "pi:openai/gpt-6.2-astra,pi:openai/gpt-6.2-sol");
  assert.ok(launchCall.includes("--no-dynamic-models"));
  assert.deepEqual(ui.closed, ["launch-ov"]);
  assert.equal(ui.store.get("hj-team.launch-result").success, true);
  assert.ok(buildLaunchArgs({ presetId: "squad", cwd: "/p", parent: "tpo", dynamicModels: true }).includes("--dynamic-models"));
  assert.deepEqual(
    buildLaunchArgs({
      presetId: "squad", cwd: "/p", parent: "tpo",
      roleModels: { "web-qa": { key: "agy:gemini-4-neon", effort: "high" }, dev: { key: "claude:claude-fable-5-2", effort: "xhigh" } },
    }).slice(-2),
    ["--role-models", "dev=claude:claude-fable-5-2@xhigh,web-qa=agy:gemini-4-neon@high"],
  );
  delete globalThis.__teamTestMocks;
});

test("Launch modal per-role harness/model dropdown + effort slider overrides individual roles cleanly", async () => {
  const routesDoc = {
    models: {
      "claude-fable-5-2": { harness: "claude", command: ["claude", "--model", "claude-fable-5-2"], effortFlag: "--effort", efforts: ["low", "medium", "high", "xhigh"], tier: 3 },
      "claude-opus-5-6": { harness: "claude", command: ["claude", "--model", "claude-opus-5-6"], effortFlag: "--effort", efforts: ["low", "medium", "high", "xhigh"], tier: 3 },
      "claude-haiku-5-5": { harness: "claude", command: ["claude", "--model", "claude-haiku-5-5"], effortFlag: "--effort", efforts: ["low", "medium", "high"], tier: 1 },
      "openai/gpt-6.3-astra": { harness: "pi", command: ["pi", "--provider", "openai", "--model", "gpt-6.3-astra"], effortFlag: "--thinking", efforts: ["low", "medium", "high", "xhigh", "max"], tier: 3 },
      "openai/gpt-6.2-sol": { harness: "pi", command: ["pi", "--provider", "openai", "--model", "gpt-6.2-sol"], effortFlag: "--thinking", efforts: ["low", "medium", "high", "xhigh"], tier: 2 },
      "gemini-4-neon": { harness: "agy", command: ["agy", "--model", "gemini-4-neon-{effort}"], efforts: ["low", "medium", "high", "xhigh"], readOnlyArgs: [], tier: 3 },
    },
    routes: {
      implement: { command: ["pi", "--provider", "openai", "--model", "gpt-6.3-astra", "--thinking", "medium"] },
      review: { command: ["pi", "--provider", "openai", "--model", "gpt-6.2-sol", "--thinking", "high", "--exclude-tools", "edit,write"], readOnly: true },
      "browser-qa": { command: ["agy", "--model", "gemini-4-neon-medium"] },
    },
  };
  const preset = {
    id: "squad", name: "Squad",
    roles: [
      { id: "dev", title: "Developer", route: "implement", command: routesDoc.routes.implement.command },
      { id: "reviewer", title: "Reviewer", route: "review", readOnly: true, verify: true, command: routesDoc.routes.review.command },
      { id: "web-qa", title: "Web QA", route: "browser-qa", readOnly: true, verify: true, command: routesDoc.routes["browser-qa"].command },
    ],
  };

  // Pure parse/format + previewLaunchModels checks.
  const formatted = modelPool.formatRoleModelOverrides({ "web-qa": { key: "agy:gemini-4-neon", effort: "xhigh" }, dev: { key: "pi:openai/gpt-6.3-astra", effort: "max" } });
  assert.equal(formatted, "dev=pi:openai/gpt-6.3-astra@max,web-qa=agy:gemini-4-neon@xhigh");
  assert.deepEqual(modelPool.parseRoleModelOverrides(formatted), {
    dev: { key: "pi:openai/gpt-6.3-astra", effort: "max" },
    "web-qa": { key: "agy:gemini-4-neon", effort: "xhigh" },
  });
  assert.throws(() => modelPool.parseRoleModelOverrides("dev=pi:openai/gpt-6.3-astra@ultra"), /Invalid effort/);
  assert.throws(() => modelPool.parseRoleModelOverrides("dev=claude:claude-opus-5-6,dev=pi:openai/gpt-6.2-sol"), /Duplicate role/);

  const { catalog } = buildLaunchModalCatalog({ routesDoc, preset });
  const overridden = previewLaunchModels({
    roles: preset.roles, allRoles: preset.roles, routesDoc, catalog,
    enabledHarnesses: new Set(["pi"]),
    enabledModels: new Set(Object.keys(catalog)),
    roleOverrides: {
      dev: { key: "claude:claude-opus-5-6", effort: "xhigh" },
      "web-qa": { key: "agy:gemini-4-neon", effort: "xhigh" },
    },
    describeCommand: describeRoleCommand,
  });
  assert.equal(overridden.manualOverrideCount, 2);
  assert.equal(overridden.fallbackCount, 0);
  const byId = Object.fromEntries(overridden.entries.map(e => [e.role.id, e]));
  assert.deepEqual(byId.dev.result.command, ["claude", "--model", "claude-opus-5-6", "--effort", "xhigh"]);
  assert.equal(byId.dev.result.reason, "manual-override");
  assert.deepEqual(byId["web-qa"].result.command, ["agy", "--model", "gemini-4-neon-xhigh"]);
  assert.equal(byId["web-qa"].result.replaced, true);
  assert.equal(byId.reviewer.enforceReadOnly, true);

  // Effort-only override on default model counts as replaced manual-override.
  const effortOnly = previewLaunchModels({
    roles: [preset.roles[0]], allRoles: preset.roles, routesDoc, catalog,
    enabledHarnesses: new Set(["claude", "pi", "agy"]),
    enabledModels: new Set(Object.keys(catalog)),
    roleOverrides: { dev: { key: "pi:openai/gpt-6.3-astra", effort: "max" } },
  });
  assert.equal(effortOnly.entries[0].result.replaced, true);
  assert.equal(effortOnly.entries[0].result.manualOverride, true);
  assert.deepEqual(effortOnly.entries[0].result.command, ["pi", "--provider", "openai", "--model", "gpt-6.3-astra", "--thinking", "max"]);

  // UI interaction: open dev popover -> drag astra slider to max -> switch to Claude Opus 5.6 (clamps to xhigh) -> check RO block on reviewer -> launch.
  const ui = await mockTeamView();
  ui.setResponder(() => ({ code: 0, stdout: JSON.stringify({ runId: "r99", roles: [{ id: "dev", sent: true }], servers: [] }) }));
  const dialogProps = {
    dialog: "launch", solo: false, presetId: "squad", presetName: "Squad", preset,
    cwd: "/p", parent: null, parentLabel: "None", selectedRoles: ["dev", "reviewer", "web-qa"],
    roleCounts: {}, withServers: false, noPair: false, routesDoc, overlay: "launch-ov-2",
  };
  ui.setProps(dialogProps);
  const modal = new ui.Team();
  modal.init(null, ui.cx);
  ui.nodes.length = 0;
  modal.dialog(ui.theme, dialogProps, ui.cx);

  // Open dev popover via Popover.on_open_change (starts on pi:openai/gpt-6.3-astra with 5 efforts low..max).
  ui.nodes.find(n => n.id === "launch-role-picker-dev").openChange(true, ui.cx);
  assert.equal(modal.launchRolePickerId, "dev");
  assert.equal(modal.launchRolePickerHarness, "pi");
  ui.nodes.length = 0;
  modal.dialog(ui.theme, dialogProps, ui.cx);
  // All 5 discrete steps (low..max) render as effort buttons and step markers on the stepped track.
  for (const eff of ["low", "medium", "high", "xhigh", "max"]) {
    assert.ok(ui.nodes.some(n => n.id === `launch-role-effort-dev-${eff}`), `missing effort stop ${eff}`);
  }
  const devTrack = ui.nodes.find(n => n.id === "launch-role-effort-slider-dev");
  assert.ok(devTrack, "stepped effort track renders");
  // Dragging across the stepped track snaps discretely by step (e.g. near end -> max, mid -> high) and stops on mouse up.
  devTrack.left({ local_position: { x: 107 }, bounds: { x: 0, y: 0, width: 214, height: 24 } }, ui.cx);
  assert.equal(modal.launchEffortDragId, "role:dev");
  assert.deepEqual(modal.launchRoleOverrides.dev, { key: "pi:openai/gpt-6.3-astra", effort: "high" });
  devTrack.windowMouseMove({ pressed_button: "left", local_position: { x: 207 }, bounds: { x: 0, y: 0, width: 214, height: 24 } }, ui.cx);
  assert.deepEqual(modal.launchRoleOverrides.dev, { key: "pi:openai/gpt-6.3-astra", effort: "max" });
  devTrack.windowMouseUp_left({}, ui.cx);
  assert.equal(modal.launchEffortDragId, null);

  // Switch harness tab to Claude and select claude-opus-5-6 (efforts: low..xhigh) — max clamps cleanly to xhigh.
  ui.nodes.length = 0;
  modal.dialog(ui.theme, dialogProps, ui.cx);
  ui.nodes.find(n => n.id === "launch-role-tab-dev-claude").click(null, ui.cx);
  ui.nodes.length = 0;
  modal.dialog(ui.theme, dialogProps, ui.cx);
  ui.nodes.find(n => n.id === "launch-role-opt-dev-claude:claude-opus-5-6").click(null, ui.cx);
  assert.deepEqual(modal.launchRoleOverrides.dev, { key: "claude:claude-opus-5-6", effort: "xhigh" });

  // Clicking an effort stop button jumps override to that exact step (and max is absent for opus-5-6).
  ui.nodes.length = 0;
  modal.dialog(ui.theme, dialogProps, ui.cx);
  assert.equal(ui.nodes.some(n => n.id === "launch-role-effort-dev-max"), false);
  ui.nodes.find(n => n.id === "launch-role-effort-dev-high").click(null, ui.cx);
  assert.deepEqual(modal.launchRoleOverrides.dev, { key: "claude:claude-opus-5-6", effort: "high" });

  // Escape while popover is open closes ONLY the popover, not the Launch modal.
  ui.nodes.find(n => n.id === "launch-modal").keyDown({ key: "escape" }, ui.cx);
  assert.equal(modal.launchRolePickerId, null);
  assert.equal(modal.launchEffortDragId, null);
  assert.deepEqual(ui.closed, []);

  // Open reviewer popover (enforceReadOnly=true) -> agy model is disabled!
  ui.nodes.length = 0;
  modal.dialog(ui.theme, dialogProps, ui.cx);
  ui.nodes.find(n => n.id === "launch-role-picker-reviewer").openChange(true, ui.cx);
  ui.nodes.length = 0;
  modal.dialog(ui.theme, dialogProps, ui.cx);
  ui.nodes.find(n => n.id === "launch-role-tab-reviewer-agy").click(null, ui.cx);
  ui.nodes.length = 0;
  modal.dialog(ui.theme, dialogProps, ui.cx);
  assert.equal(ui.nodes.find(n => n.id === "launch-role-opt-reviewer-agy:gemini-4-neon").disabled, true);
  // Close reviewer popover and open web-qa -> drag effort track to xhigh without changing model.
  ui.nodes.find(n => n.id === "launch-role-picker-web-qa").openChange(true, ui.cx);
  ui.nodes.length = 0;
  modal.dialog(ui.theme, dialogProps, ui.cx);
  ui.nodes.find(n => n.id === "launch-role-effort-slider-web-qa")
    .left({ local_position: { x: 207 }, bounds: { x: 0, y: 0, width: 214, height: 24 } }, ui.cx);
  assert.deepEqual(modal.launchRoleOverrides["web-qa"], { key: "agy:gemini-4-neon", effort: "xhigh" });

  // Restrict global pool to Pi only; dev (Claude) & web-qa (agy) manual overrides still win on Launch!
  ui.nodes.length = 0;
  modal.dialog(ui.theme, dialogProps, ui.cx);
  ui.nodes.find(n => n.id === "launch-harness-claude").click(null, ui.cx);
  ui.nodes.find(n => n.id === "launch-harness-agy").click(null, ui.cx);
  ui.nodes.length = 0;
  modal.dialog(ui.theme, dialogProps, ui.cx);
  ui.nodes.find(n => n.id === "launch-confirm").click(null, ui.cx);
  await ui.flush();

  const launchCall = ui.calls.at(-1).args;
  assert.equal(launchCall[launchCall.indexOf("--allow-harnesses") + 1], "pi");
  assert.equal(launchCall[launchCall.indexOf("--role-models") + 1], "dev=claude:claude-opus-5-6@high,web-qa=agy:gemini-4-neon@xhigh");
  assert.deepEqual(ui.closed, ["launch-ov-2"]);

  // Solo right-click mode uses the exact same shared model+stepped-effort picker inline!
  const soloProps = { ...dialogProps, solo: true, selectedRoles: ["dev"], overlay: "solo-ov" };
  ui.setProps(soloProps);
  const soloModal = new ui.Team();
  soloModal.init(null, ui.cx);
  ui.nodes.length = 0;
  soloModal.dialog(ui.theme, soloProps, ui.cx);
  // Inline stepped effort slider renders immediately in solo mode with all 5 steps including max.
  assert.ok(ui.nodes.some(n => n.id === "launch-solo-effort-max"), "solo inline picker exposes max for gpt-6.3-astra");
  const soloTrack = ui.nodes.find(n => n.id === "launch-solo-effort-slider");
  assert.ok(soloTrack, "solo inline stepped track renders");
  soloTrack.left({ local_position: { x: 207 }, bounds: { x: 0, y: 0, width: 214, height: 24 } }, ui.cx);
  assert.equal(soloModal.launchEffortDragId, "solo");
  assert.deepEqual(soloModal.launchRoleOverrides.dev, { key: "pi:openai/gpt-6.3-astra", effort: "max" });
  soloTrack.windowMouseUp_left({}, ui.cx);
  assert.equal(soloModal.launchEffortDragId, null);
  // Switching solo model after effort override preserves & clamps effort cleanly, and emits --role-models (no --initial-model).
  ui.nodes.length = 0;
  soloModal.dialog(ui.theme, soloProps, ui.cx);
  ui.nodes.find(n => n.id === "launch-model-pi-openai/gpt-6.2-sol").click(null, ui.cx);
  assert.equal(soloModal.launchInitialModel, null);
  assert.deepEqual(soloModal.launchRoleOverrides.dev, { key: "pi:openai/gpt-6.2-sol", effort: "xhigh" });
  ui.nodes.length = 0;
  soloModal.dialog(ui.theme, soloProps, ui.cx);
  ui.nodes.find(n => n.id === "launch-confirm").click(null, ui.cx);
  await ui.flush();
  const soloCall = ui.calls.at(-1).args;
  assert.equal(soloCall.includes("--initial-model"), false);
  assert.equal(soloCall[soloCall.indexOf("--role-models") + 1], "dev=pi:openai/gpt-6.2-sol@xhigh");

  // Solo right-click on a readOnly role enforces RO blocking on the shared inline picker too.
  const soloRoProps = { ...dialogProps, solo: true, selectedRoles: ["reviewer"], overlay: "solo-ro-ov" };
  ui.setProps(soloRoProps);
  const soloRoModal = new ui.Team();
  soloRoModal.init(null, ui.cx);
  ui.nodes.length = 0;
  soloRoModal.dialog(ui.theme, soloRoProps, ui.cx);
  ui.nodes.find(n => n.id === "launch-harness-agy").click(null, ui.cx);
  ui.nodes.length = 0;
  soloRoModal.dialog(ui.theme, soloRoProps, ui.cx);
  assert.equal(ui.nodes.find(n => n.id === "launch-model-agy-gemini-4-neon").disabled, true);
  delete globalThis.__teamTestMocks;
});

test("syncedModelsFrom derives max and exact Pi efforts from models-store.json and Claude defaults, while honoring declared overrides", () => {
  const pi = {
    enabledModels: [
      "openai-codex/gpt-6.1-terra",
      "openai-codex/gpt-6.3-astra",
      "google-ai-ultra/gemini-helium",
      "google-ai-ultra/gemini-4-neon",
      "openrouter/deepseek/deepseek-v4.1-flash-1214",
    ],
  };
  const piModelsStore = {
    "openai-codex": {
      models: [
        { id: "gpt-6.1-terra", reasoning: true, thinkingLevelMap: { off: "none", minimal: "low", low: "low", medium: "medium", high: "high", xhigh: "xhigh", max: "max" } },
        { id: "gpt-6.3-astra", reasoning: true, thinkingLevelMap: { off: null, minimal: "low", low: "low", medium: "medium", high: "high", xhigh: "xhigh", max: "max" } },
      ],
    },
    "google-ai-ultra": {
      models: [
        { id: "gemini-helium", reasoning: true, thinkingLevelMap: { off: null, minimal: "minimal", low: "low", medium: "medium", high: "high", xhigh: "xhigh", max: null } },
        { id: "gemini-4-neon", reasoning: true, thinkingLevelMap: { off: null, minimal: null, low: "low", medium: "medium", high: "high", xhigh: "xhigh", max: null } },
      ],
    },
    openrouter: {
      models: [
        { id: "deepseek/deepseek-v4.1-flash-1214", reasoning: true, thinkingLevelMap: { off: "none", minimal: null, low: "low", medium: null, high: "high", xhigh: null, max: "max" } },
      ],
    },
  };
  const claude = {
    modelSettings: { "claude-fable-5-2": {}, "claude-opus-5-6": {} },
    fallbackModel: ["claude-haiku-5-5"],
  };
  const syncedModels = modelPool.syncedModelsFrom({ pi, claude, piModelsStore });
  assert.deepEqual(syncedModels["openai-codex/gpt-6.1-terra"].efforts, ["low", "medium", "high", "xhigh", "max"]);
  assert.deepEqual(syncedModels["openai-codex/gpt-6.3-astra"].efforts, ["low", "medium", "high", "xhigh", "max"]);
  assert.deepEqual(syncedModels["google-ai-ultra/gemini-helium"].efforts, ["minimal", "low", "medium", "high", "xhigh"]);
  assert.deepEqual(syncedModels["google-ai-ultra/gemini-4-neon"].efforts, ["low", "medium", "high", "xhigh"]);
  assert.deepEqual(syncedModels["openrouter/deepseek/deepseek-v4.1-flash-1214"].efforts, ["low", "high", "max"]);
  assert.deepEqual(syncedModels["claude-fable-5-2"].efforts, ["low", "medium", "high", "xhigh", "max"]);
  assert.deepEqual(syncedModels["claude-opus-5-6"].efforts, ["low", "medium", "high", "xhigh", "max"]);
  assert.deepEqual(syncedModels["claude-haiku-5-5"].efforts, ["low", "medium", "high"]);

  // Explicit _routes.json models override can still intentionally cap a model (e.g. opus-5-6 at xhigh).
  const { catalog } = buildLaunchModalCatalog({
    routesDoc: {
      syncedModels,
      models: {
        "claude-opus-5-6": { harness: "claude", command: ["claude", "--model", "claude-opus-5-6"], effortFlag: "--effort", efforts: ["low", "medium", "high", "xhigh"], tier: 3 },
      },
      routes: {},
    },
  });
  assert.deepEqual(catalog["claude:claude-fable-5-2"].efforts, ["low", "medium", "high", "xhigh", "max"]);
  assert.deepEqual(catalog["claude:claude-opus-5-6"].efforts, ["low", "medium", "high", "xhigh"]);
  assert.deepEqual(catalog["pi:openai-codex/gpt-6.1-terra"].efforts, ["low", "medium", "high", "xhigh", "max"]);
  assert.deepEqual(catalog["pi:openrouter/deepseek/deepseek-v4.1-flash-1214"].efforts, ["low", "high", "max"]);
});

test("stepIndexFromPointer snaps clicks and drags to exact discrete effort stops across track widths", async () => {
  const ui = await mockTeamView();
  const { stepIndexFromPointer, stepEffortFromPointer } = globalThis.__teamTestMocks.modelPicker;
  // Width 214 with inset 7 -> usable 200px, 5 stops at x = 7, 57, 107, 157, 207 (midpoints 32, 82, 132, 182).
  assert.equal(stepIndexFromPointer(-10, 214, 5, 7), 0);
  assert.equal(stepIndexFromPointer(7, 214, 5, 7), 0);
  assert.equal(stepIndexFromPointer(31, 214, 5, 7), 0);
  assert.equal(stepIndexFromPointer(33, 214, 5, 7), 1);
  assert.equal(stepIndexFromPointer(107, 214, 5, 7), 2);
  assert.equal(stepIndexFromPointer(183, 214, 5, 7), 4);
  assert.equal(stepIndexFromPointer(300, 214, 5, 7), 4);
  const hit = stepEffortFromPointer(157, 214, ["low", "medium", "high", "xhigh", "max"]);
  assert.deepEqual({ ...hit }, { index: 3, effort: "xhigh" });
  assert.equal(stepIndexFromPointer(10, 0, 5, 7), null);
  assert.equal(stepIndexFromPointer(10, 200, 1, 7), 0);
  delete globalThis.__teamTestMocks;
  void ui;
});

test("deriveSliceBoard preserves parallel rework, handles awaiting-po & explicit close, and Flow right sidebar + Runs UI show live & ended human items", async () => {
  const events = [
    // S1: Curator ready to parent without needsOperator -> done.
    { ts: "2026-12-03T01:00:00Z", from: "parent", to: "curator", kind: "handoff", slice: "S1", summary: "Curate" },
    { ts: "2026-12-03T01:00:10Z", from: "curator", to: "parent", kind: "ready", slice: "S1", round: 1, summary: "Done" },
    // S2 fails reviewer, PO dispatches S3 -> S2 STAYS fixing (no auto-superseding!).
    { ts: "2026-12-03T01:01:00Z", from: "parent", to: "dev", kind: "handoff", slice: "S2", summary: "Parallel rework" },
    { ts: "2026-12-03T01:01:10Z", from: "dev", to: "reviewer", kind: "ready", slice: "S2", round: 1 },
    { ts: "2026-12-03T01:01:20Z", from: "reviewer", to: "dev", kind: "review", slice: "S2", round: 1, verdict: "fail", summary: "Failed" },
    { ts: "2026-12-03T01:02:00Z", from: "parent", to: "dev", kind: "handoff", slice: "S3", summary: "Next slice" },
    // S4 fails web-qa, plain parent `result` does NOT close S4, then explicit `kind:"close"` closes S4 (counts.closed, not counts.done!).
    { ts: "2026-12-03T01:03:00Z", from: "parent", to: "dev-2", kind: "handoff", slice: "S4", summary: "Withdrawn" },
    { ts: "2026-12-03T01:03:10Z", from: "dev-2", to: "web-qa", kind: "ready", slice: "S4", round: 1 },
    { ts: "2026-12-03T01:03:20Z", from: "web-qa", to: "dev-2", kind: "review", slice: "S4", round: 1, verdict: "fail", summary: "Login required" },
    { ts: "2026-12-03T01:03:25Z", from: "web-qa", to: "parent", kind: "human-need", humanId: "H1", category: "auth", slice: "S4", summary: "어드민 SSO 로그인 필요", action: "브라우저에서 로그인", impact: "결제 화면 QA 보류", url: "https://admin.example.com/login" },
    { ts: "2026-12-03T01:03:30Z", from: "parent", to: "dev-2", kind: "result", slice: "S4", summary: "Technical answer only" },
    { ts: "2026-12-03T01:03:35Z", from: "parent", to: "dev-2", kind: "close", slice: "S4", summary: "PO withdrew S4" },
    // S5 ready with offline configured reviewer -> awaiting-po (neither done nor needs-human).
    { ts: "2026-12-03T01:04:00Z", from: "parent", to: "dev-2", kind: "handoff", slice: "S5", summary: "Offline reviewer" },
    { ts: "2026-12-03T01:04:10Z", from: "dev-2", to: "parent", kind: "ready", slice: "S5", round: 1, missingReviewers: ["reviewer"] },
  ].map(x => JSON.stringify(x)).join("\n");

  const board = deriveSliceBoard(events, { hasParent: true });
  assert.deepEqual(board.needsHuman, []);
  assert.equal(board.slices.find(s => s.id === "S2").phase, "fixing");
  assert.equal(board.slices.find(s => s.id === "S4").phase, "done");
  assert.equal(board.slices.find(s => s.id === "S4").outcome, "closed");
  assert.equal(board.slices.find(s => s.id === "S5").phase, "awaiting-po");
  assert.equal(board.counts.fixing, 1);
  assert.equal(board.counts.done, 1, "closed S4 does not inflate passed/delivered done count");
  assert.equal(board.counts.closed, 1);
  assert.equal(board.counts.humanItems, 1);
  assert.equal(board.previewUrl, null, "human-need login URL does not override slice previewUrl");

  // Legacy --no-parent ready without needsOperator still stays needs-human when hasParent is false.
  const noParentBoard = deriveSliceBoard(
    JSON.stringify({ ts: "2026-12-03T01:00:10Z", from: "dev", to: "parent", kind: "ready", slice: "S1", round: 1 }),
    { hasParent: false },
  );
  assert.equal(noParentBoard.needsHuman.length, 1);
  assert.equal(noParentBoard.needsHuman[0].phase, "needs-human");

  // human-need on a round-cap blocked slice never clears blocked state.
  const capBoard = deriveSliceBoard([
    { ts: "2026-12-03T01:00:00Z", from: "parent", to: "dev", kind: "handoff", slice: "S1", summary: "Cap" },
    { ts: "2026-12-03T01:00:10Z", from: "system", to: "parent", kind: "blocked", slice: "S1", reason: "round-cap" },
    { ts: "2026-12-03T01:00:15Z", from: "parent", to: "parent", kind: "human-need", humanId: "H1", category: "other", slice: "S1", summary: "Need input" },
  ].map(x => JSON.stringify(x)).join("\n"), { hasParent: true });
  assert.equal(capBoard.slices[0].phase, "needs-human");

  const poTerm = terminal("tpo", { status: "idle", name: "PO", program: { key: "claude", name: "Claude", agent: true } });
  const devTerm = terminal("tdev", { status: "working", labels: teamLabels("run001", { "hc.team.parent": "tpo", "hc.team.role": "dev" }) });
  const dev2Term = terminal("tdev2", { status: "idle", labels: teamLabels("run001", { "hc.team.parent": "tpo", "hc.team.role": "dev-2" }) });
  const qaTerm = terminal("tqa", { status: "idle", labels: teamLabels("run001", { "hc.team.parent": "tpo", "hc.team.role": "web-qa" }) });
  const allTerms = [poTerm, devTerm, dev2Term, qaTerm];
  const runs = groupRuns(allTerms);
  const live = runCard(action, "H1");
  const ended = { ...runCard(action, "H9", "old999"), category: "secret" };
  const cards = [live, ended, runCard(action, "H3", "foreign", "other")];
  const grouped = groupRunsByParent(runs, new Map(allTerms.map(x => [x.address, x])), new Map([["run001", board]]),
    allTerms, null, { cards, cardsForParent: decisions.cardsForParent, recipientKey });
  assert.equal(grouped[0].humanItemsCount, 2);
  assert.deepEqual(grouped[0].cards, [live, ended]);

  // Per-instance command override in metasByRun updates only dev-2 node harness, leaving dev on template command.
  const graph = parentRunsToFlowGraph({
    parent: "tpo", parentTerm: poTerm, runs, sliceBoards: new Map([["run001", board]]),
    presetsById: { "web-squad": { roles: [{ id: "dev", scalable: true, command: ["pi", "--model", "gpt-6.2-sol"] }] } },
    metasByRun: new Map([["run001", { parent: "tpo", instanceCommands: { "dev-2": ["claude", "--model", "claude-fable-5-2"] } }]]),
    cards: grouped[0].cards,
  });
  assert.equal(graph.nodes.find(n => n.id === "run001/dev").data.harness.model, "gpt-6.2-sol");
  assert.equal(graph.nodes.find(n => n.id === "run001/dev-2").data.harness.model, "claude-fable-5-2");
  assert.equal(graph.summary.humanItems, graph.cards.length);
  assert.deepEqual(graph.cards, [live, ended]);

  const ui = await mockTeamView();
  ui.setTerminals(allTerms);
  const flowProps = { dialog: "run-flow", parent: "tpo", presets: {}, overlay: "flow-ov" };
  ui.setProps(flowProps);
  const flowWin = new ui.Team();
  flowWin.init(null, ui.cx);
  flowWin.runFlowKey = "tpo|run001";
  flowWin.runFlowIds = ["run001"];
  flowWin.sliceBoards = new Map([["run001", board]]);
  ui.setCards(flowWin, cards);
  const moves = [];
  Object.assign(flowWin.flow, { layout: { node: id => id === "run001/web-qa" },
    select: id => moves.push(["select", id]), centerOn: id => moves.push(["center", id]) });
  try {
    ui.nodes.length = 0;
    flowWin.renderRunFlowWindow(ui.theme, flowProps, ui.cx);
    assert.ok(!ui.nodes.some(n => n.id === "run-flow-human-panel"), "starts closed even with pending decisions");
    const toggle = ui.nodes.find(n => n.id === "run-flow-human-toggle");
    assert.ok(toggle.children.includes("요청함 2"));
    toggle.click(null, ui.cx);
    ui.nodes.length = 0;
    flowWin.renderRunFlowWindow(ui.theme, flowProps, ui.cx);
    assert.equal(ui.nodes.find(n => n.id === "run-flow-human-panel").width, 408);
    assert.equal(ui.nodes.some(n => n.id === "run-flow-human-collapse"), false, "no inner dropdown-like collapse button inside sidebar");
    assert.equal(ui.nodes.filter(n => n.id?.startsWith("compact-") && n.id.endsWith("-row")).length, 2);
    assert.ok(ui.nodes.some(n => n.id === "compact-hc:old999:H9-card"));
    assert.ok(ui.nodes.find(n => n.id === "run-flow-human-toggle").children.includes("요청함 2"));
    ui.nodes.find(n => n.id === "run-flow-inbox").click(null, ui.cx);
    assert.deepEqual(ui.calls.at(-1), { command: "mod.open", args: { name: "hj-inbox" } });
    ui.nodes.find(n => n.id === "compact-hc:run001:H1-node").click(null, ui.cx);
    assert.deepEqual(moves, [["select", "run001/web-qa"], ["center", "run001/web-qa"]]);
    ui.nodes.find(n => n.id === "compact-hc:run001:H1-url").click(null, ui.cx);
    assert.equal(ui.calls.at(-1).url, action.url);

    // Top header button toggles right sidebar closed and open.
    ui.nodes.find(n => n.id === "run-flow-human-toggle").click(null, ui.cx);
    ui.nodes.length = 0;
    flowWin.renderRunFlowWindow(ui.theme, flowProps, ui.cx);
    assert.equal(ui.nodes.some(n => n.id === "run-flow-human-panel"), false);
    ui.nodes.find(n => n.id === "run-flow-human-toggle").click(null, ui.cx);
    ui.nodes.length = 0;
    flowWin.renderRunFlowWindow(ui.theme, flowProps, ui.cx);
    assert.equal(ui.nodes.some(n => n.id === "run-flow-human-panel"), true);

    for (const card of [live, ended]) {
      ui.nodes.find(n => n.id === `compact-${card.key}-done`).click(null, ui.cx);
      await ui.flush();
      assert.deepEqual(ui.calls.at(-1), decisions.answerCommand(card, {}));
    }
    ui.nodes.length = 0;
    flowWin.renderRunFlowWindow(ui.theme, flowProps, ui.cx);
    assert.ok(!ui.nodes.some(n => n.id?.startsWith("compact-")), "the old board cannot restore a resolved card");

    ui.setProps({});
    const panel = new ui.Team();
    panel.init(null, ui.cx);
    panel.expandedRunParents.add("tpo");
    panel.sliceBoards = new Map([["run001", board]]);
    ui.setCards(panel, cards);
    ui.nodes.length = 0;
    panel.renderRuns(ui.theme, runs, null, [], allTerms);
    assert.ok(ui.nodes.some(n => n.id === "compact-hc:run001:H1-card"));
    assert.ok(ui.nodes.some(n => n.id === "compact-hc:old999:H9-card"));
    const flowLabel = () => ui.nodes.find(n => n.id === "run-parent-flow-tpo").children;
    assert.deepEqual(flowLabel(), ["흐름도 2"]);
    ui.nodes.find(n => n.id === "compact-hc:run001:H1-dismiss").click(null, ui.cx);
    panel.inbox.confirm(ui.cx);
    await ui.flush();
    assert.deepEqual(ui.calls.at(-1), decisions.answerCommand(live, { dismiss: true }));
    panel.expandedRunParents.clear();
    ui.nodes.length = 0;
    panel.renderRuns(ui.theme, runs, null, [], allTerms);
    assert.deepEqual(flowLabel(), ["흐름도 1"]);
    panel.sliceBoards.set("run001", noParentBoard);
    ui.nodes.length = 0;
    panel.renderRuns(ui.theme, [{ ...runs[0], parent: null }], null, [], allTerms);
    assert.deepEqual(ui.nodes.find(n => n.id === "run-parent-flow-__none__").children, ["흐름도 1"]);
  } finally {
    delete globalThis.__teamTestMocks;
  }
});

test("renderRuns keeps run roles collapsed by default (with and without slices), surfaces blocked roles, and toggles on click", async () => {
  const poTerm = terminal("tpo", { status: "idle", name: "PO", program: { key: "claude", name: "Claude", agent: true } });
  const devTerm = terminal("tdev", { status: "idle", labels: teamLabels("run001", { "hc.team.parent": "tpo", "hc.team.role": "dev" }) });
  const qaBlockedTerm = terminal("tqa", { status: "blocked", labels: teamLabels("run001", { "hc.team.parent": "tpo", "hc.team.role": "web-qa" }) });
  const curTerm = terminal("tcur", { status: "idle", labels: teamLabels("run002", { "hc.team.parent": "tpo", "hc.team.role": "curator" }) });
  const srvTerm = terminal("tsrv", {
    status: "idle",
    labels: teamLabels("run002", { "hc.team.parent": "tpo", "hc.team.server": "preview" }),
  });
  const allTerms = [poTerm, devTerm, qaBlockedTerm, curTerm, srvTerm];
  const runs = groupRuns(allTerms);
  const board = deriveSliceBoard(
    JSON.stringify({ ts: "2026-12-03T01:00:00Z", from: "parent", to: "dev", kind: "handoff", slice: "S1", summary: "Work" }),
    { hasParent: true },
  );

  const ui = await mockTeamView();
  ui.setTerminals(allTerms);
  ui.setProps({});
  const panel = new ui.Team();
  panel.init(null, ui.cx);
  panel.expandedRunParents.add("tpo");
  panel.sliceBoards = new Map([["run001", board]]);
  try {
    // Default state: both runs start collapsed; only blocked roles are shown immediately.
    ui.nodes.length = 0;
    panel.renderRuns(ui.theme, runs, null, [], allTerms);
    assert.deepEqual(ui.nodes.find(n => n.id === "run-parent-flow-tpo").children, ["흐름도"], "blocked roles alone are not requests");
    const toggle1 = ui.nodes.find(n => n.id === "run-roles-toggle-run001");
    const toggle2 = ui.nodes.find(n => n.id === "run-roles-toggle-run002");
    assert.deepEqual(toggle1.children, ["역할 2 ▸"]);
    assert.deepEqual(toggle2.children, ["역할 1 ▸"]);
    assert.equal(ui.nodes.some(n => n.id === "run-terminal-tdev"), false, "non-blocked role hidden by default");
    assert.equal(ui.nodes.some(n => n.id === "run-terminal-tqa"), true, "blocked role surfaced while collapsed");
    assert.equal(ui.nodes.some(n => n.id === "run-terminal-tcur"), false, "no-slice run role hidden by default");
    assert.equal(ui.nodes.some(n => n.id === "run-terminal-tsrv"), false, "no-slice run server hidden by default");

    // Clicking toggle expands run001 and run002 roles/servers.
    toggle1.click(null, ui.cx);
    toggle2.click(null, ui.cx);
    ui.nodes.length = 0;
    panel.renderRuns(ui.theme, runs, null, [], allTerms);
    assert.deepEqual(ui.nodes.find(n => n.id === "run-roles-toggle-run001").children, ["역할 2 ▾"]);
    assert.deepEqual(ui.nodes.find(n => n.id === "run-roles-toggle-run002").children, ["역할 1 ▾"]);
    assert.equal(ui.nodes.some(n => n.id === "run-terminal-tdev"), true);
    assert.equal(ui.nodes.some(n => n.id === "run-terminal-tqa"), true);
    assert.equal(ui.nodes.some(n => n.id === "run-terminal-tcur"), true);
    assert.equal(ui.nodes.some(n => n.id === "run-terminal-tsrv"), true);

    // Clicking toggle again collapses run001 back to blocked-only.
    ui.nodes.find(n => n.id === "run-roles-toggle-run001").click(null, ui.cx);
    ui.nodes.length = 0;
    panel.renderRuns(ui.theme, runs, null, [], allTerms);
    assert.deepEqual(ui.nodes.find(n => n.id === "run-roles-toggle-run001").children, ["역할 2 ▸"]);
    assert.equal(ui.nodes.some(n => n.id === "run-terminal-tdev"), false);
    assert.equal(ui.nodes.some(n => n.id === "run-terminal-tqa"), true);
  } finally {
    delete globalThis.__teamTestMocks;
  }
});

test("both flow windows grow and team cards show every comparison before and after preview, without an outer box", async () => {
  const ui = await mockTeamView();
  const team = new ui.Team();
  team.init(null, ui.cx);
  team.openFlowDiagram({ id: "test", roles: [] });
  team.openRunFlowWindow("tpo");
  assert.deepEqual(ui.opened.map(w => [w.props.dialog, w.width, w.height]), [["flow", 1200, 872], ["run-flow", 1360, 872]]);
  const card = { ...reportCard, state: "open", answer: null };
  ui.setCards(team, [card]);
  for (const option of [null, ...card.options]) {
    if (option) ui.nodes.find(n => n.id === `compact-${card.key}-option-${option.id}`).click(null, ui.cx);
    ui.nodes.length = 0;
    team.decisionCard(card, [], { nodes: [] });
    assert.ok(!ui.nodes.find(n => n.id === `compact-${card.key}-card`).border);
    for (const opt of card.options) assert.ok(ui.nodes.find(n => n.id === `compact-${card.key}-option-${opt.id}`).border);
    for (const field of ["gain", "cost", "next", "revert"]) {
      assert.ok(ui.nodes.some(n => n.children.includes(card.options[0][field])), field);
    }
  }
  assert.equal(ui.calls.length, 0);
});

test("Runs hides internal in-progress/done slices, renders interactive decision cards (options + inline reply), and keeps ✕ close for needs-human slices", async () => {
  const closedWithLateEvents = deriveSliceBoard([
    { ts: "2026-12-03T01:00:00Z", from: "parent", to: "dev", kind: "handoff", slice: "S4", summary: "Old work" },
    { ts: "2026-12-03T01:01:00Z", from: "dev", to: "reviewer", kind: "ready", slice: "S4", round: 1 },
    { ts: "2026-12-03T01:02:00Z", from: "reviewer", to: "dev", kind: "review", slice: "S4", round: 1, verdict: "fail", summary: "Failed r1" },
    { ts: "2026-12-03T01:03:00Z", from: "parent", to: "dev", kind: "close", slice: "S4", summary: "PO closed S4" },
    { ts: "2026-12-03T01:04:00Z", from: "system", to: "parent", kind: "blocked", slice: "S4", reason: "round-cap" },
  ].map(x => JSON.stringify(x)).join("\n"), { hasParent: true });
  assert.equal(closedWithLateEvents.counts.fixing, 0);
  assert.equal(closedWithLateEvents.counts.needsHuman, 0);
  assert.equal(closedWithLateEvents.counts.closed, 1);
  assert.equal(closedWithLateEvents.slices[0].phase, "done");
  assert.equal(closedWithLateEvents.slices[0].outcome, "closed");
  assert.equal(closedWithLateEvents.slices[0].failNote, null);

  const poTerm = terminal("tpo", { status: "idle", name: "PO", program: { key: "claude", name: "Claude", agent: true } });
  const devTerm = terminal("tdev", { status: "working", labels: teamLabels("run001", { "hc.team.parent": "tpo", "hc.team.role": "dev" }) });
  const revTerm = terminal("trev", { status: "idle", labels: teamLabels("run001", { "hc.team.parent": "tpo", "hc.team.role": "reviewer" }) });
  const allTerms = [poTerm, devTerm, revTerm];
  const runs = groupRuns(allTerms);
  const board = deriveSliceBoard([
    // Internal passed slice (should NOT render "✓ 완료" in Runs)
    { ts: "2026-12-03T01:00:00Z", from: "parent", to: "dev", kind: "handoff", slice: "S1", summary: "Done slice" },
    { ts: "2026-12-03T01:01:00Z", from: "dev", to: "reviewer", kind: "ready", slice: "S1", round: 1 },
    { ts: "2026-12-03T01:02:00Z", from: "reviewer", to: "dev", kind: "review", slice: "S1", round: 1, verdict: "pass", summary: "OK" },
    { ts: "2026-12-03T01:02:01Z", from: "system", to: "parent", kind: "result", slice: "S1", round: 1, settled: true, verdicts: { reviewer: "pass" } },
    // Internal fixing & active slices (should NOT clutter Runs)
    { ts: "2026-12-03T02:00:00Z", from: "parent", to: "dev", kind: "handoff", slice: "S60", summary: "Internal rework" },
    { ts: "2026-12-03T02:01:00Z", from: "dev", to: "reviewer", kind: "ready", slice: "S60", round: 1 },
    { ts: "2026-12-03T02:02:00Z", from: "reviewer", to: "dev", kind: "review", slice: "S60", round: 1, verdict: "fail", summary: "Perf issue" },
    { ts: "2026-12-03T02:03:00Z", from: "parent", to: "dev", kind: "handoff", slice: "S61", summary: "Active work" },
    // Genuine round-cap blocked slice (SHOULD render under 확인 필요 with ✕ close)
    { ts: "2026-12-03T02:04:00Z", from: "parent", to: "dev", kind: "handoff", slice: "S62", summary: "Round-cap slice" },
    { ts: "2026-12-03T02:05:00Z", from: "system", to: "parent", kind: "blocked", slice: "S62", reason: "round-cap" },
    // Rich human decision item with options + recommendation + resume packet
    {
      ts: "2026-12-03T02:06:00Z", from: "parent", to: "human", kind: "human-need", humanId: "H1", category: "decision", slice: "S61",
      summary: "티켓 연결 시 브랜치 이름을 자동 생성할까요?",
      context: "사용자가 하루 수십 번 티켓에서 바로 작업 브랜치를 만듭니다.",
      options: [
        { id: "A", label: "자동 생성", detail: "티켓 키+슬러그로 즉시 생성" },
        { id: "B", label: "매번 직접 입력", detail: "다이얼로그에서 이름 확인 후 생성" },
      ],
      recommend: "A — 마찰을 가장 크게 줄입니다",
      resume: "target=dev, files=work.rs, if A -> auto-slugify",
    },
    // Non-option item to verify inline custom reply
    {
      ts: "2026-12-03T02:07:00Z", from: "parent", to: "human", kind: "human-need", humanId: "H2", category: "verify",
      summary: "실제 사내 Jira 연결 확인",
      context: "토큰 발급 후 연결 테스트가 필요합니다.",
    },
  ].map(x => JSON.stringify(x)).join("\n"), { hasParent: true });

  const ui = await mockTeamView();
  ui.setTerminals(allTerms);
  ui.setProps({});
  ui.setResponder(args => {
    if (args[0] === "close") return { code: 0, stdout: JSON.stringify({ runId: "run001", slice: args[1], closed: true, outcome: "closed" }) };
    return { code: 0, stdout: JSON.stringify({ runId: "run001", item: { id: args[2], resolved: true }, parentNotified: true }) };
  });
  const panel = new ui.Team();
  panel.init(null, ui.cx);
  panel.presets = [{
    id: "web-squad",
    preset: { id: "web-squad", roles: [{ id: "dev" }, { id: "reviewer", readOnly: true, verify: true, after: ["dev"] }] },
  }];
  panel.expandedRunParents.add("tpo");
  panel.sliceBoards = new Map([["run001", board]]);
  const choice = runCard(question, "H1"), verify = runCard(action, "H2");
  ui.setCards(panel, [choice, verify]);
  try {
    ui.nodes.length = 0;
    panel.renderRuns(ui.theme, runs, null, [], allTerms);

    // Internal in-progress slices, pipeline strip, fixing badge, and done/closed badges must NOT appear in Runs.
    assert.equal(ui.nodes.some(n => n.id === "sl-focus-run001-S60"), false, "internal fixing slice hidden from Runs");
    assert.equal(ui.nodes.some(n => n.id === "sl-focus-run001-S61"), false, "internal active slice hidden from Runs");
    assert.equal(ui.nodes.some(n => n.id === "run-chain-run001-0-0-dev"), false, "internal pipeline strip hidden from Runs");
    assert.equal(ui.nodes.some(n => n.id === "pg-fix-tpo"), false, "internal fixing count badge hidden from parent header");
    assert.equal(ui.nodes.some(n => n.children.some(c => typeof c === "string" && (c.startsWith("✓ 완료") || c.startsWith("종료 ")))), false, "done/closed badges hidden from Runs");

    // Genuine human decisions (H1, H2) and needs-human slice (S62) DO appear.
    assert.ok(ui.nodes.some(n => n.id === "compact-hc:run001:H1-option-A"));
    assert.ok(ui.nodes.some(n => n.id === "compact-hc:run001:H1-option-B"));
    assert.ok(!ui.nodes.some(n => n.id === "compact-hc:run001:H1-done"));
    assert.ok(ui.nodes.some(n => n.id === "compact-hc:run001:H2-done"));
    assert.ok(ui.nodes.some(n => n.id === "sl-close-run001-S62"), "needs-human slice keeps 1-click close button");

    ui.nodes.find(n => n.id === "compact-hc:run001:H1-option-A").click(null, ui.cx);
    assert.equal(ui.calls.length, 0, "preview does not resolve");
    ui.nodes.length = 0;
    panel.renderRuns(ui.theme, runs, null, [], allTerms);
    ui.nodes.find(n => n.id === "compact-hc:run001:H1-choose").click(null, ui.cx);
    await ui.flush();
    assert.deepEqual(ui.calls.at(-1), decisions.answerCommand(choice, { choice: "A" }));

    ui.nodes.find(n => n.id === "compact-hc:run001:H2-reply").click(null, ui.cx);
    panel.inbox.draft.input.set_value("토큰 등록 완료");
    ui.nodes.length = 0;
    panel.renderRuns(ui.theme, runs, null, [], allTerms);
    ui.nodes.find(n => n.id === "compact-hc:run001:H2-submit").click(null, ui.cx);
    await ui.flush();
    assert.deepEqual(ui.calls.at(-1), decisions.answerCommand(verify, { text: "토큰 등록 완료" }));
    assert.equal(panel.inbox.draft, null);

    // Closing needs-human S62 removes it cleanly.
    ui.nodes.find(n => n.id === "sl-close-run001-S62").click(null, ui.cx);
    await ui.flush();
    assert.deepEqual(ui.calls.at(-1).args, ["close", "S62", "Closed from Herdr Runs panel", "--run", "run001", "--from", "operator", "--json"]);
    assert.equal(panel.sliceBoards.get("run001").counts.needsHuman, 0);
  } finally {
    delete globalThis.__teamTestMocks;
  }
});

test("deriveSliceBoard counts >=3 decisions without duplicates, preserves importance, and Runs renders decision log button + importance badge", async () => {
  const jsonl = [
    JSON.stringify({ ts: "2026-12-03T01:00:00Z", from: "parent", to: "log", kind: "decision", decisionId: "D1", importance: 3, decidedBy: "po", summary: "페이징 50건", decision: "50건" }),
    JSON.stringify({ ts: "2026-12-03T01:01:00Z", from: "advisor", to: "log", kind: "decision", decisionId: "D2", importance: 6, decidedBy: "advisor", summary: "캐시 TTL", decision: "5분" }),
    JSON.stringify({ ts: "2026-12-03T01:02:00Z", from: "parent", to: "human", kind: "human-need", humanId: "H1", category: "decision", importance: 9, summary: "영구 삭제 정책", options: [{ id: "A", label: "휴지통" }, { id: "B", label: "즉시 삭제" }] }),
    JSON.stringify({ ts: "2026-12-03T01:03:00Z", from: "dev", to: "human", kind: "human-need", humanId: "H2", category: "auth", summary: "SSO 로그인" }),
  ].join("\n");
  const board = deriveSliceBoard(jsonl, { hasParent: true });
  assert.equal(board.decisionCount, 3, "counts D1, D2, and decision H1 (excludes plain auth H2 without importance)");
  assert.equal(board.humanItems.find(h => h.id === "H1").importance, 9);

  const poTerm = terminal("tpo", { status: "idle", name: "PO", program: { key: "claude", name: "Claude", agent: true } });
  const devTerm = terminal("tdev", { status: "idle", labels: teamLabels("run001", { "hc.team.parent": "tpo", "hc.team.role": "dev" }) });
  const allTerms = [poTerm, devTerm];
  const runs = groupRuns(allTerms);

  const ui = await mockTeamView();
  ui.setTerminals(allTerms);
  try {
    const panel = new ui.Team();
    panel.init(null, ui.cx);
    panel.expandedRunParents = new Set(["tpo"]);
    panel.sliceBoards = new Map([["run001", board]]);
    ui.setCards(panel, [{ ...runCard(question, "H1"), importance: 9 }]);
    ui.nodes.length = 0;
    panel.renderRuns(ui.theme, runs, null, [], allTerms);

    const logBtn = ui.nodes.find(n => n.id === "run-decisions-run001");
    assert.ok(logBtn, "decision log button renders when decisionCount > 0");
    assert.ok(logBtn.children.includes("결정 로그 3"));
    assert.ok(ui.nodes.some(n => n.children.some(c => typeof c === "string" && c.includes("중요도 9/10"))), "importance badge renders on decision card");
  } finally {
    delete globalThis.__teamTestMocks;
  }
});

test("ADE pointers are not decision log entries", () => {
  const need = { kind: "human-need", humanId: "H1", category: "decision", link: reportCard.key, importance: 7 };
  const resolved = { kind: "human-resolve", humanId: "H1", summary: "mirror" };
  for (const events of [[need], [need, resolved]]) {
    assert.equal(deriveSliceBoard(events.map(e => JSON.stringify(e)).join("\n")).decisionCount, 0);
  }
});

test("linked runs receive priority", () => {
  const runs = groupRuns(["aaa001", "zzz002"].map(run => terminal(run, { labels: teamLabels(run, { "hc.team.role": "dev" }) })));
  const graph = parentRunsToFlowGraph({ parent: "tpo", runs, cards: [{ ...reportCard, linked: ["zzz002.H1"] }] });
  assert.equal(graph.groups[0].data.runId, "zzz002");
});

test("reused addresses cannot take focus for ADE decisions", async () => {
  const terms = ["aaa001", "zzz002"].map((run, i) => terminal("t" + i, {
    created_ms: i + 10, labels: teamLabels(run, { "hc.team.parent": "tpo", "hc.team.role": "dev" }),
  }));
  const runs = groupRuns(terms);
  const linked = { ...reportCard, source: { ...reportCard.source, from: null },
    recipient: { address: "t1", created_ms: 11 }, linked: ["zzz002.H1"] };
  const graph = parentRunsToFlowGraph({ parent: "tpo", runs, cards: [linked] });
  const ui = await mockTeamView();
  ui.setTerminals(terms);
  const win = new ui.Team();
  win.init(null, ui.cx);
  const selected = [];
  win.flow = { layout: { node: () => true }, select: id => selected.push(id), centerOn() {} };
  win.decisionCard(linked, runs, graph);
  const nodeId = `compact-${linked.key}-node`;
  const button = ui.nodes.find(n => n.id === nodeId);
  assert.ok(button);

  ui.setTerminals([terms[0], { ...terms[1], created_ms: 12 }]);
  button.click(null, ui.cx);
  assert.deepEqual(selected, []);
  assert.doesNotMatch(button.children.join(""), /null/);
  ui.nodes.length = 0;
  win.decisionCard(linked, runs, graph);
  assert.ok(!ui.nodes.some(n => n.id === nodeId));
});

test("flow isolates report authors, linked decisions, and ended runs; delivery is not activity", () => {
  const author = { ...reportCard.recipient, state: "live", labels: teamLabels("run001", { "hc.team.parent": "tpo", "hc.team.role": "dev" }) };
  const other = terminal("tother", { labels: teamLabels("run002", { "hc.team.parent": "other", "hc.team.role": "dev" }) });
  const terms = [author, other, terminal("tpo", { created_ms: 11 })];
  const report = { ...reportCard, linked: [] };
  const fromPO = { ...report, key: "ade:id:po", recipient: terms[2] };
  const linked = { ...report, key: "ade:id:linked", recipient: null, linked: ["run001.H2"] };
  const stale = { ...report, key: "ade:id:stale", recipient: { ...author, created_ms: 10 } };
  const cards = [report, fromPO, linked, stale, runCard(action, "H2", "run002", "other")];
  const groups = groupRunsByParent(groupRuns(terms), null, null, terms, null, {
    cards, cardsForParent: decisions.cardsForParent, recipientKey,
  });
  const pg = groups.find(g => g.parent === "tpo");
  assert.deepEqual(pg.cards, [report, fromPO, linked]);
  assert.equal(pg.humanItemsCount, pg.cards.length);
  const board = deriveSliceBoard(JSON.stringify({ kind: "human-delivery", slice: "S9", url: "ignore" }));
  assert.deepEqual(board.recentEvents, []);
  assert.deepEqual(board.slices, []);
  assert.equal(board.previewUrl, null);
});

test("ended HC runs follow the stamped PO, never a new PO at the same address", () => {
  const old = { ...question, state: "open", answer: null };
  const parent = old.source.parent;
  const liveRole = terminal("tnow", { labels: teamLabels("other1", { "hc.team.parent": parent, "hc.team.role": "dev" }) });
  for (const created_ms of [old.recipient.created_ms, 2000000000000]) {
    const po = terminal(parent, { created_ms });
    const terms = [po, liveRole];
    const expected = created_ms === old.recipient.created_ms ? [old] : [];
    const scope = { cards: [old], cardsForParent: decisions.cardsForParent, recipientKey };
    const [bucket] = groupRunsByParent(groupRuns(terms), new Map(terms.map(t => [t.address, t])), null, terms, null, scope);
    assert.deepEqual(bucket.cards, expected);
    assert.equal(bucket.humanItemsCount, expected.length);
    const graph = parentRunsToFlowGraph({ parent, parentTerm: po, runs: bucket.runs, cards: bucket.cards });
    assert.deepEqual(graph.cards, expected);
    assert.equal(graph.summary.humanItems, expected.length);
    assert.deepEqual(scope.cards, [old], "the global inbox keeps the old decision");
  }
});

test("an ADE pointer is enough to find a finished run's PO after the author has left", () => {
  const { recipient, source: { parent, run } } = question;
  const pointer = { run, parent, recipient, id: run + ".H2", link: reportCard.key, state: "open", slice: "S1" };
  const { cards } = decisions.mergeLinked([{ ...reportCard, linked: [] }], { pointers: [pointer] });
  const scope = { cards, cardsForParent: decisions.cardsForParent, recipientKey };
  for (const [po, visible] of [[terminal(parent, recipient), true], [terminal(parent, { created_ms: 2000000000000 }), false]]) {
    const groups = groupRunsByParent([], new Map([[parent, po]]), null, [po], null, scope);
    assert.equal(groups.length, Number(visible));
    if (visible) {
      assert.equal(groups[0].parent, parent);
      assert.deepEqual(groups[0].cards, cards);
      assert.equal(groups[0].humanItemsCount, 1);
    }
  }
  const unowned = decisions.mergeLinked([reportCard], { pointers: [{ ...pointer, parent: null, recipient: null }] });
  const [group] = groupRunsByParent([], null, null, [], null, { ...scope, cards: unowned.cards });
  assert.equal(group.parent, null);
  assert.equal(group.cards.length, 1);
});

test("looper role sits in band 2 as kind looper, skips implicit reviewer edges, and renders dedicated flow sentence", () => {
  const roles = [
    { id: "dev", title: "Dev", route: "implement", default: true, readOnly: false, verify: false },
    { id: "web-qa", title: "Web QA", route: "browser-qa", default: true, readOnly: true, verify: true },
    { id: "looper", title: "System Looper", route: "looper", default: false, readOnly: false, verify: false },
  ];
  assert.equal(isLooperRole(roles[2]), true);
  assert.equal(isLooperRole(roles[0]), false);
  const flow = describeFlow(roles);
  assert.deepEqual(flow.loopers, [{ id: "looper", default: false }]);
  assert.equal(flow.intake.head, null);
  const graph = presetToFlowGraph({ id: "web", name: "Web", roles });
  const looperNode = graph.nodes.find(n => n.id === "looper");
  assert.equal(looperNode.band, 2);
  assert.equal(looperNode.data.kind, "looper");
  assert.ok(graph.edges.some(e => e.from === FLOW_PO && e.to === "looper" && e.data.kind === "looper"));
  assert.ok(!graph.edges.some(e => e.from === "looper" && e.to === "web-qa"));
  assert.match(describeRoleFlowSentence(roles[2], roles), /SIM 원장/);
});
