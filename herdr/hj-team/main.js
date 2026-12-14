// In your personal Herdr layout, add this block to `panel-body.children`:
//   { "id": "teams", "type": "block", "content": { "mod": "hj-team" } }
// The hj-tabs bar then adds Teams beside Files and Changes; leave workspace.panels alone.
import { View, div, image, svg } from "gpui-kit";
import { h_flex, v_flex, Button, HoverCard, InputState, Input, EditorState, Editor, Scrollbar } from "gpui-base";
import {
  checking, closeOverlay, exec, focused, hc, home, layout, openOverlay, panes, props, readTextFile, run,
  setShared, settings, shared, spaces, terminals, theme, watchFolder, window as herdrWindow,
} from "herdr";
import {
  MAX_ROLE_INSTANCES, MAX_TOTAL_ROLES, ROLE_CARDINALITIES,
  FLOW_PO, HUMAN_CATEGORY_META, availableParents, buildLaunchArgs, buildLaunchNotice, buildMachineSetupPrompt, buildModelSyncPrompt, buildOnboardingPrompt, buildPresetEditPrompt, buildTabLookup, collectSubDescendants, deriveSliceBoard, describeFlow, describeRoleCommand, describeRoleFlowSentence, describeTerminalHarness, formatCommandInput, formatValidationError, formDraftToPreset, groupRuns, groupRunsByParent, newPresetSkeleton,
  defaultEditScope, nextScaledRoleId, normalizePresetFromEdit, overlayBadge, overlayDocChips, overlayOf, overlayRemoveArgs, overlaySummaryChips, overlayVersionChip, pairAnchorOf, pairBundleOf, parentRunsToFlowGraph, parseTerminalFooterModel, pickDefaultParent, pickFocusedParent, preparePresetForEdit, presetSaveArgs, presetToFlowGraph, presetToFormDraft, projectFormPreset, removedOverlayRoles, resolveSpaceCwd, roleActivity, roleCardinality, roleLaunchUnits, roleLiveInstances, roleOverlayMark, sortPresets, splitModelEffort, terminalDisplayName, updateProjectNoticeLines, wouldCreateAfterCycle,
} from "./model.js";
// Copied from skills/hc-team/scripts/model-pool.mjs by `just herdr-mods`.
import { buildLaunchModalCatalog, previewLaunchModels } from "./model-pool.js";
// Copied from herdr/lib/mod-config.js by `just herdr-mods`.
import { createModConfig, SETTINGS_REV } from "./mod-config.js";
import { projectLocation } from "./mod-project.js";
import { defaultsOf } from "./mod-settings.js";
import declaration from "./settings.js";
import { shownIn } from "./shown.js";
// Copied from herdr/lib/flow-canvas.js (and its flow-layout.js) by `just herdr-mods`.
import { createFlowCanvas, flowGlyph, flowTheme } from "./flow-canvas.js";

const SELECT = "hj-team.select";
const REVISION = "hj-team.presets-revision";
const LAUNCH_RESULT = "hj-team.launch-result";
const FLOW_PRESETS = "hj-team.flow-presets";
const LAST_USED = "lastUsed";
const DYNAMIC_MODELS_KEY = "hj-team.dynamicModels";
const PRESET_TIMEOUT_MS = 8_000, STOP_TIMEOUT_MS = 60_000, LAUNCH_TIMEOUT_MS = 240_000;
const VISIBLE_PRESET_ROWS = 5;
const modConfig = createModConfig({
  settings: declaration, home, exec, readTextFile, checking,
  where: () => projectLocation(spaces(), focused()), revision: () => shared(SETTINGS_REV),
});
let teamConfig = defaultsOf(declaration), configDir, dialogViews = 0;
let bin;
const canPoll = () => teamConfig.enabled && modConfig.isCurrent();

function applyTeamConfig({ dir, config }) {
  configDir = dir;
  teamConfig = config;
}

const mountConfig = (view, cx) => modConfig.mount(view, cx, {
  watchFolder,
  shown: () => dialogViews > 0 || shownIn(layout(), "hj-team"),
  onConfig: applyTeamConfig,
  onReady(_result, cx) { cx.notify(); },
  onChange({ config }, cx) {
    if (!config.enabled) {
      view.stopRunFlowLive();
      view.watchDirectory("presetWatch", null, cx);
      view.watchDirectory("overlayWatch", null, cx);
      view.context = null;
      view.lastSlicePoll = 0;
    }
    cx.notify();
  },
  onFolderChange({ dir }, cx) {
    if (view.watchesDialogConfig || (view.presetsDir && view.presetsDir !== dir)) return;
    if (shownIn(layout(), "hj-team")) view.refresh(cx);
    else view.presetsNeedRefresh = true;
  },
});

async function team(args, timeout) {
  if (checking() || !canPoll()) return;
  const effectiveTimeout = timeout ?? PRESET_TIMEOUT_MS;
  // Resolve before running anything that mutates state; never retry a timed-out launch.
  bin ??= exec("which", ["hc-team"], { timeout: PRESET_TIMEOUT_MS })
    .then(result => result.code === 0 && result.stdout.trim() || `${home()}/.local/bin/hc-team`)
    .catch(() => `${home()}/.local/bin/hc-team`);
  const command = await bin;
  if (canPoll()) return exec(command, args, { timeout: effectiveTimeout });
}

function expectSuccess(result) {
  if (result.code !== 0) throw new Error(formatValidationError(result.stderr, result.stdout));
  return result;
}
const message = error => error?.message ?? String(error);
const parseResult = result => JSON.parse(expectSuccess(result).stdout);

function action(t, id, label, click, { selected = false, primary = false, danger = false, disabled = false } = {}) {
  return Button.new(id).flex().h(28).px(8).gap(4).min_w(0).items_center().justify_center().rounded(6)
    .border_1().border_color(selected ? t.input : t.border).bg(primary && !disabled ? t.solid : selected ? t.selected : t.raised)
    .text_color(disabled ? t.dim : primary ? t.solid_foreground : danger ? t.ansi1 : t.foreground)
    .text_size(12).when(primary || selected, el => el.font_semibold()).selected(selected).disabled(disabled)
    .when(!disabled, el => el.cursor_pointer().hover(s => primary ? s.opacity(0.88) : s.bg(t.hover))
      .active(s => s.opacity(0.75)).focus(s => s.border_color(t.working)).on_click(click))
    .child(typeof label === "string" ? div().min_w(0).truncate().child(label) : label);
}
// Compact row-level button (Run, md, Update).
function miniButton(t, id, label, click, { disabled = false, tooltip = null } = {}) {
  return Button.new(id).flex().flex_none().h(20).px(6).items_center().rounded(5)
    .border_1().border_color(t.border).bg(t.background).text_size(10).text_color(t.dim).disabled(disabled)
    .when(Boolean(tooltip), btn => btn.tooltip(tooltip))
    .when(!disabled, btn => btn.cursor_pointer().hover(s => s.bg(t.hover).text_color(t.foreground)).on_click(click))
    .child(label);
}
// Compact version label (v2, v2.1).
const versionLabel = (t, label, color = t.dim) => div().flex_none().rounded(4).px(4).bg(t.selected).text_size(9).text_color(color).child(label);
const badge = (t, label, color = t.muted) => div().flex_none().rounded(8).px(6).bg(t.selected).text_size(11).text_color(color).child(label);
const projectBadge = (t, overlay) => {
  const spec = overlayBadge(overlay);
  return spec ? badge(t, spec.label, spec.tone === "danger" ? t.ansi1 : spec.tone === "accent" ? t.ansi2 : t.muted) : null;
};
const meta = (t, label) => div().text_size(12).text_color(t.muted).child(label);
const caption = (t, label) => div().text_size(11).font_semibold().text_color(t.muted).child(label);
const chips = () => h_flex().gap(4).flex_wrap();
const card = t => v_flex().gap(8).p(12).rounded(8).bg(t.chrome).border_1().border_color(t.border);
const panelBody = id => v_flex().id(id).flex_1().min_h(0).overflow_y_scrollbar().p(12).gap(12);
const textField = (t, state, h = 28) => Input.new(state).h(h).w_full().min_w(0).px(8).rounded(6).border_1().border_color(t.input).bg(t.background).text_color(t.foreground).text_size(12);

function hoverTip(t, id, trigger, tip) {
  if (!tip) return trigger;
  return HoverCard.new(`${id}-tip`).open_delay(350).close_delay(150)
    .trigger(trigger)
    .content(div().max_w(420).px(8).py(6).rounded(6).bg(t.popover).border_1().border_color(t.input)
      .text_size(11).line_height("15px").text_color(t.foreground).child(tip));
}

function checkbox(t, id, label, checked, onClick, tip = null, disabled = false) {
  const control = Button.new(id).flex().flex_none().h(24).px(6).gap(6).items_center().rounded(5)
    .bg(checked ? t.selected : t.background).border_1().border_color(checked ? t.input : t.border).disabled(disabled)
    .when(!disabled, el => el.cursor_pointer().hover(s => s.bg(checked ? t.selected : t.hover)).on_click(onClick))
    .when(disabled, el => el.opacity(0.65))
    .child(div().size(13).flex().flex_none().items_center().justify_center().rounded(3)
      .border_1().border_color(checked ? t.solid : t.input).bg(checked ? t.solid : t.background)
      .text_size(9.5).font_bold().text_color(t.solid_foreground).child(checked ? "✓" : ""))
    .child(div().text_size(11.5).text_color(checked && !disabled ? t.foreground : t.muted).child(label));
  return hoverTip(t, id, control, tip);
}

function statusMark(t, status) {
  if (status === "working") return svg("mods/workspace-chrome/spinner.svg").size(12).mx(1).flex_none().text_color(t.working).spin(900);
  if (status === "blocked" || status === "error") return div().size(14).flex_none().rounded(4).bg(t.blocked + "26")
    .text_size(10.5).font_bold().text_color(t.blocked).flex().items_center().justify_center().child("!");
  return div().size(7).mx(3).flex_none().rounded(4)
    .when(status === "idle", el => el.border(1.5).border_color(t.idle ?? t.dim))
    .when(status === "done", el => el.bg(t.done));
}

const runsDir = () => `${home()}/.local/state/hc-team/runs`;
const baseName = path => (typeof path === "string" ? path.replace(/[\\/]+$/, "").split(/[\\/]/).pop() : "");

// One read per run of its events.jsonl. A missing or unreadable file leaves that run out, so a
// caller merging into earlier boards keeps the last good one.
async function readSliceBoards(runIds, metasByRun = null) {
  const next = new Map();
  await Promise.all(runIds.map(async runId => {
    const text = await readTextFile(`${runsDir()}/${runId}/events.jsonl`).catch(() => null);
    if (!text) return;
    const runMeta = metasByRun instanceof Map ? metasByRun.get(runId) : metasByRun?.[runId];
    const hasParent = runMeta ? runMeta.parent !== null : null;
    next.set(runId, deriveSliceBoard(text, { hasParent }));
  }));
  return next;
}

async function readRunPresetSnapshot(runId) {
  const text = await readTextFile(`${runsDir()}/${runId}/preset.json`).catch(() => null);
  if (!text) return null;
  try {
    const parsed = JSON.parse(text);
    if (Array.isArray(parsed?.roles)) return { roles: parsed.roles.map(flowRoleSnapshot), hasServers: Boolean(parsed?.servers?.length) };
  } catch { /* Ignore malformed snapshot. */ }
  return null;
}

async function readRunMetaSnapshot(runId) {
  const text = await readTextFile(`${runsDir()}/${runId}/meta.json`).catch(() => null);
  if (!text) return null;
  try {
    const parsed = JSON.parse(text);
    if (parsed && typeof parsed === "object") {
      return {
        parent: parsed.parent ?? null,
        projectRoot: parsed.projectRoot ?? null,
        dynamicModels: Boolean(parsed.dynamicModels),
        instanceCommands: parsed.instanceCommands && typeof parsed.instanceCommands === "object" ? parsed.instanceCommands : {},
      };
    }
  } catch { /* Ignore malformed snapshot. */ }
  return null;
}

async function readEndedHumanItems(cwd = null) {
  const args = ["human", "list", ...(cwd ? ["--cwd", cwd] : ["--all-runs"]), "--json"];
  const res = await team(args).catch(() => null);
  if (!res || res.code !== 0) return null;
  try {
    const parsed = JSON.parse(res.stdout);
    const items = Array.isArray(parsed?.items) ? parsed.items : [];
    return items.filter(it => it && !it.resolved && !it.live);
  } catch {
    return null;
  }
}

function focusTerminal(address, allPanes = panes()) {
  if (checking() || !address) return;
  run(allPanes.some(pane => pane.terminal === address) ? "pane.focus" : "terminal.peek", { terminal: address });
}

function openTarget(target) {
  if (checking() || !target) return;
  exec(home().startsWith("/Users/") ? "open" : "xdg-open", [target], { timeout: 5000 }).catch(() => {});
}

async function openProjectEdit({ id, cwd, routes, onReady }) {
  const show = parseResult(await team(["overlay", "show", id, "--cwd", cwd, "--json"]));
  if (show.state === "broken" || !show.mergedPreset) throw new Error(show.error?.message || "프로젝트 override를 읽을 수 없습니다.");
  onReady?.();
  openOverlay({
    mod: "hj-team", kind: "dialog", modal: true, width: 720, height: 640,
    props: { dialog: "edit", scope: "project", preset: show.mergedPreset, isNew: false,
      globalSha: show.globalSha, overlaySha: show.overlaySha, cwd, routes },
  });
}

async function readOverlayRemovalPlan(id, cwd) {
  return parseResult(await team(overlayRemoveArgs({ id, cwd })));
}

// The role fields the live flow window needs, without instructions or skills.
function flowRoleSnapshot(role) {
  const keep = ["id", "title", "command", "routeError", "verify", "readOnly", "after", "default", "scalable", "paired", "talksTo", "worktree", "ownServer"];
  return Object.fromEntries(keep.filter(key => role?.[key] !== undefined).map(key => [key, role[key]]));
}

const TINT_ICONS = new Set(["pi", "codex", "shell", "program", "agent"]);
function harnessIcon(icon, size, color) {
  if (!icon) return null;
  return TINT_ICONS.has(icon)
    ? svg(`icons/${icon}.svg`).size(size).flex_none().text_color(color)
    : image(`icons/${icon}.svg`).size(size).flex_none();
}

function harnessBadge(t, { name, icon }, count = 1) {
  return h_flex().flex_none().items_center().gap(4).rounded(8).px(6).bg(t.selected).text_size(11).text_color(t.foreground)
    .when(Boolean(icon), el => el.child(harnessIcon(icon, 12, t.foreground)))
    .child(count > 1 ? `${name} ×${count}` : name);
}

export default class Team extends View {
  init(_props, cx) {
    this.error = null;
    const p = props();
    if (p?.dialog) {
      if (p.dialog === "edit" || p.dialog === "routes") {
        this.scope = p.scope ?? "global";
        this.overlaySha = p.overlaySha ?? null;
        this.cwd = p.cwd;
        const t = theme();
        const syntax = { keyword: t.ansi5, string: t.ansi2, comment: t.dim, function: t.ansi4, type: t.ansi3, number: t.ansi1, constant: t.ansi6 };
        if (p.dialog === "edit" && !p.isNew) {
          this.origId = p.preset.id;
          this.origSha = p.globalSha;
        }
        let doc = p.dialog === "routes" ? p.doc : p.preset;
        if (p.dialog === "edit") {
          this.editMode = "form";
          this.openRoleRouteMenu = null;
          this.initFormFromPreset(p.preset, p.routes ?? {}, syntax);
          const prepared = p.isNew ? { doc: p.preset, autoCommands: {} } : preparePresetForEdit(p.preset, p.routes ?? {});
          doc = prepared.doc;
          this.autoCommands = prepared.autoCommands;
        }
        this.editorSyntax = syntax;
        this.editor = EditorState.new({ language: "json", value: JSON.stringify(doc, null, 2),
          font_family: settings().font_family, font_size: 12, syntax });
        if (p.dialog === "routes") {
          this.modelsSection = "routes";
          this.modelsEditor = EditorState.new({ language: "markdown", value: p.modelsText ?? "",
            font_family: settings().font_family, font_size: 12, syntax });
          this.machineEditor = EditorState.new({ language: "json", value: JSON.stringify(p.machineConfig ?? { schemaVersion: 1, executables: {}, path: [], env: {} }, null, 2),
            font_family: settings().font_family, font_size: 12, syntax });
          this.syncInput = InputState.new({ placeholder: "예: claude 6 추가 / pi - deepseek 4.1 조사해서 반영해줘" });
          this.syncInput.on("submit", (_event, cx) => this.syncModels(cx));
          this.syncTarget = p.syncTarget ?? null;
          this.syncNotice = null;
          this.syncing = false;
        }
      } else if (p.dialog === "edit-agent") {
        this.editScope = defaultEditScope({ state: p.overlayState, hasProject: Boolean(p.projectRoot) });
        this.agentPromptInput = InputState.new({ placeholder: "예: reviewer 빼고 qa에 모바일 체크 추가해줘" });
        this.agentPromptInput.on("submit", (_event, cx) => this.sendPresetEdit(cx));
        this.syncTarget = p.syncTarget ?? null;
        this.syncNotice = null;
        this.syncing = false;
      } else if (p.dialog === "confirm-remove-overlay") {
        this.removePlan = p.plan;
        this.confirmRemoveOverlay = false;
      } else if (p.dialog === "launch") {
        const { catalog, harnesses } = buildLaunchModalCatalog({ routesDoc: p.routesDoc, preset: p.preset });
        this.launchCatalog = catalog;
        this.launchHarnesses = harnesses;
        this.launchEnabledHarnesses = new Set(harnesses.map(h => h.id));
        this.launchEnabledModels = new Set(Object.keys(catalog));
        let savedDynamic = false;
        try {
          const raw = localStorage.getItem(DYNAMIC_MODELS_KEY);
          if (raw === "true") savedDynamic = true;
          else if (raw === "false") savedDynamic = false;
        } catch { /* Ignore unavailable storage. */ }
        this.launchDynamicModels = Boolean(p.parent && savedDynamic);
        this.focusHandle = cx?.focus_handle?.() ?? null;
        if (!checking() && this.focusHandle) {
          this.focusHandle.focus();
          this.focusTimer = cx?.timer?.after?.(60, () => { this.focusTimer = null; this.focusHandle?.focus?.(); }) ?? null;
        }
      } else if (p.dialog === "flow") {
        this.flow = createFlowCanvas({ id: "preset-flow" });
        this.focusHandle = cx?.focus_handle?.() ?? null;
        if (!checking() && this.focusHandle) {
          this.focusHandle.focus();
          this.focusTimer = cx?.timer?.after?.(60, () => { this.focusTimer = null; this.focusHandle?.focus?.(); }) ?? null;
        }
      } else if (p.dialog === "run-flow") {
        this.flow = createFlowCanvas({ id: "run-flow" });
        this.focusHandle = cx?.focus_handle?.() ?? null;
        if (!checking() && this.focusHandle) {
          this.focusHandle.focus();
          this.focusTimer = cx?.timer?.after?.(60, () => { this.focusTimer = null; this.focusHandle?.focus?.(); }) ?? null;
        }
        this.activeParent = p.parent ?? null;
        this.parentMenuOpen = false;
        this.inspectorExpanded = false;
        this.humanPanelOpen = true;
        this.humanError = null;
        this.resolvingHuman = new Set();
        this.humanReplyInputs = new Map();
        this.sliceBoards = new Map();
        this.runPresets = new Map();
        this.runMetas = new Map();
        this.endedHumanItems = [];
        this.endedHumanSignature = "";
        this.probedModels = new Map();
        this.probingModels = new Set();
        this.probedModelKeys = new Map();
        this.sliceBoardsSignature = "";
        this.runFlowIds = [];
        this.runFlowCwd = null;
        this.runFlowKey = null;
        this.boardsPending = new Set();
        this.boardsPendingSnapshots = new Set();
        this.lastBoardRead = 0;
        this.lastFullBoardRead = 0;
        this.lastStallBucket = Math.floor(Date.now() / 30000);
        this.runFlowGen = 0;
      }
      if (!checking()) {
        this.watchesDialogConfig = true;
        dialogViews++;
        mountConfig(this, cx);
      }
      return;
    }
    this.tab = "presets";
    this.presets = [];
    this.presetsDir = null;
    this.projectRoot = null;
    this.presetErrors = [];
    this.sliceBoards = new Map();
    this.runMetas = new Map();
    this.endedHumanItems = [];
    this.endedHumanSignature = "";
    this.sliceBoardsSignature = "";
    this.lastSlicePoll = 0;
    this.resolvingHuman = new Set();
    this.humanReplyInputs = new Map();
    this.closingSlices = new Set();
    this.expandedRunParents = new Set();
    this.expandedRunRoles = new Set();
    this.roles = new Set();
    this.roleCounts = new Map();
    this.lastRoleCounts = new Map();
    this.lastUsed = {};
    this.selectSignal = this.pendingSelection = shared(SELECT) ?? null;
    this.revision = shared(REVISION);
    this.launchSignal = shared(LAUNCH_RESULT);
    if (checking()) return;
    try { this.lastUsed = JSON.parse(localStorage.getItem(LAST_USED)) ?? {}; } catch { /* Ignore invalid storage. */ }
    mountConfig(this, cx);
  }

  async close() {
    this.focusTimer?.cancel?.();
    this.focusTimer = null;
    if (this.watchesDialogConfig) {
      this.watchesDialogConfig = false;
      dialogViews--;
    }
    modConfig.unmount(this);
    this.stopRunFlowLive();
    this.watchDirectory("presetWatch", null);
    this.watchDirectory("overlayWatch", null);
    if (this.humanReplyInputs) {
      for (const input of this.humanReplyInputs.values()) input?.release?.();
      this.humanReplyInputs.clear();
    }
    this.flow?.dispose();
  }

  stopRunFlowLive() {
    const live = this.runFlowLive;
    if (!live) return;
    this.runFlowLive = null;
    this.runFlowGen++;
    live.pending?.cancel();
    live.timer?.cancel();
  }

  // Run-flow window: one watch on the runs folder for latency, a 5 s timer for correctness. Both
  // only read files; terminals come from Herdr's live data in render.
  startRunFlowLive(cx) {
    if (checking() || !canPoll() || this.runFlowLive) return;
    const live = this.runFlowLive = { pending: null, failed: false, timer: null };
    const dir = runsDir();
    const loop = cx => cx.spawn(async cx => {
      live.failed = false;
      try {
        while (this.runFlowLive === live) {
          live.pending = watchFolder(dir);
          const paths = await live.pending;
          live.pending = null;
          if (this.runFlowLive !== live || !paths.length) break;
          await cx.sleep(150);
          if (this.runFlowLive !== live || herdrWindow()?.visible === false) continue;
          const ids = this.runFlowIds;
          const root = paths.some(path => path.replace(/\/+$/, "") === dir);
          const hit = root ? ids : ids.filter(id => paths.some(path => path.includes(`/${id}/`) || path.endsWith(`/${id}`)));
          const snapHit = root ? ids : hit.filter(id => paths.some(path =>
            (path.includes(`/${id}/`) || path.endsWith(`/${id}`))
            && (path.endsWith("/preset.json") || path.endsWith("/meta.json") || path.endsWith(`/${id}`)),
          ));
          this.queueBoards(hit, cx, { full: root, reloadSnapshots: snapHit });
        }
      } catch { /* The timer restarts the watch. */ }
      if (this.runFlowLive === live) Object.assign(live, { pending: null, failed: true });
    });
    loop(cx);
    live.timer = cx.timer.every(5000, cx => {
      if (this.runFlowLive !== live || !canPoll() || herdrWindow()?.visible === false) return;
      if (live.failed && !live.pending) loop(cx);
      if (Date.now() - this.lastFullBoardRead >= 5000) this.queueBoards(this.runFlowIds, cx, { full: true, reloadSnapshots: this.runFlowIds });
      const bucket = Math.floor(Date.now() / 30000);
      if (bucket !== this.lastStallBucket) {
        this.lastStallBucket = bucket;
        cx.notify();
      }
    });
  }

  // Passive one-shot footer read for interactive agents (e.g. bare `claude` / `agy` PO) whose argv
  // has no --model flag. Re-reads only when the terminal's turn count advances; never sends input.
  probeModelFooters(terms, cx) {
    if (checking()) return;
    for (const term of terms) {
      if (!term?.address || term.state !== "live") continue;
      if (term.program?.shell || (!term.program?.agent && !/^(claude|codex|pi|antigravity|agy)$/i.test(term.program?.key || term.program?.name || ""))) continue;
      const h = describeTerminalHarness(term);
      if (h?.model) continue;
      const cacheKey = `${term.address}@${term.turn ?? 0}`;
      if (this.probedModelKeys.get(term.address) === cacheKey || this.probingModels.has(term.address)) continue;
      this.probingModels.add(term.address);
      const addr = term.address;
      cx.spawn(async cx => {
        try {
          const res = await hc(["read", addr]);
          if (!this.runFlowLive) return;
          this.probedModelKeys.set(addr, cacheKey);
          if (res?.code === 0 && res.stdout) {
            const parsed = parseTerminalFooterModel(res.stdout);
            if (parsed) {
              const prev = this.probedModels.get(addr);
              if (prev?.model !== parsed.model || prev?.effort !== parsed.effort) {
                this.probedModels.set(addr, parsed);
                cx.notify();
              }
            }
          }
        } catch { /* Best-effort passive read. */ } finally {
          this.probingModels.delete(addr);
        }
      });
    }
  }

  queueBoards(ids, cx, { full = false, reloadSnapshots = null } = {}) {
    if (checking() || !canPoll() || (!ids?.length && !full)) return;
    for (const id of ids ?? []) this.boardsPending.add(id);
    for (const id of reloadSnapshots ?? []) this.boardsPendingSnapshots.add(id);
    if (full) this.boardsPendingFull = true;
    if (this.boardsLoading) return;
    this.boardsLoading = true;
    const gen = this.runFlowGen;
    cx.spawn(async cx => {
      try {
        while ((this.boardsPending.size || this.boardsPendingFull) && this.runFlowLive && canPoll()) {
          const batch = [...this.boardsPending];
          const wasFull = Boolean(this.boardsPendingFull);
          const snapSet = new Set(this.boardsPendingSnapshots);
          this.boardsPending.clear();
          this.boardsPendingSnapshots.clear();
          this.boardsPendingFull = false;
          const reloadIds = batch.filter(id => wasFull || snapSet.has(id) || !this.runPresets.has(id) || !this.runMetas.has(id));
          const [loadedPresets, loadedMetas, freshEnded] = await Promise.all([
            Promise.all(reloadIds.map(async id => [id, await readRunPresetSnapshot(id)])),
            Promise.all(reloadIds.map(async id => [id, await readRunMetaSnapshot(id)])),
            wasFull ? readEndedHumanItems(this.runFlowCwd ?? null) : Promise.resolve(null),
          ]);
          if (!this.runFlowLive || gen !== this.runFlowGen) return;
          let snapChanged = false;
          for (const [id, snap] of loadedPresets) {
            if (JSON.stringify(this.runPresets.get(id) ?? null) !== JSON.stringify(snap ?? null)) snapChanged = true;
            this.runPresets.set(id, snap);
          }
          for (const [id, m] of loadedMetas) {
            if (JSON.stringify(this.runMetas.get(id) ?? null) !== JSON.stringify(m ?? null)) snapChanged = true;
            this.runMetas.set(id, m);
          }
          const fresh = batch.length ? await readSliceBoards(batch, this.runMetas) : new Map();
          if (!this.runFlowLive || gen !== this.runFlowGen) return;
          const now = Date.now();
          this.lastBoardRead = now;
          if (wasFull) this.lastFullBoardRead = now;
          let endedChanged = false;
          if (freshEnded !== null) {
            const endedSig = JSON.stringify(freshEnded);
            if (endedSig !== this.endedHumanSignature) {
              this.endedHumanItems = freshEnded;
              this.endedHumanSignature = endedSig;
              endedChanged = true;
            }
          }
          const current = new Set(this.runFlowIds);
          const next = new Map([...this.sliceBoards].filter(([id]) => current.has(id)));
          for (const [id, board] of fresh) if (current.has(id)) next.set(id, board);
          const sig = JSON.stringify([...next.entries()]);
          if (sig !== this.sliceBoardsSignature || snapChanged || endedChanged) {
            this.sliceBoards = next;
            this.sliceBoardsSignature = sig;
            cx.notify();
          }
        }
      } finally {
        this.boardsLoading = false;
      }
    });
  }

  watchDirectory(slot, dir, cx) {
    // The config watcher also reports folder events, including unchanged config snapshots.
    if (slot === "presetWatch" && dir === configDir) dir = null;
    if (checking() || props()?.dialog || this[slot]?.dir === dir) return;
    const previous = this[slot];
    const watch = this[slot] = dir ? { dir } : null;
    previous?.pending?.cancel();
    if (watch) this.runWatch(slot, watch, cx);
  }

  // The loop parks, holding no watch and no timer, while the Team block is hidden and when the
  // folder can't be watched (it doesn't exist yet, or no watch was free). wakeWatches() resumes it
  // from render.
  runWatch(slot, watch, cx) {
    watch.parked = 0;
    cx.spawn(async cx => {
      let failed = false;
      try {
        while (this[slot] === watch && shownIn(layout(), "hj-team")) {
          watch.pending = watchFolder(watch.dir);
          const paths = await watch.pending;
          if (this[slot] !== watch) return;
          if (!paths.length) { failed = true; break; }
          this.refresh(cx);
        }
      } catch { failed = true; }
      if (this[slot] === watch) Object.assign(watch, { pending: null, parked: Date.now(), failed });
    });
  }

  // A watch parked while hidden resumes at once and reloads what changed meanwhile. A failed one
  // checks at most every 30 seconds whether its folder exists now, with one `test`, not a refresh.
  wakeWatches(cx) {
    for (const slot of ["presetWatch", "overlayWatch"]) {
      const watch = this[slot];
      if (!watch?.parked || (watch.failed && Date.now() - watch.parked < 30000)) continue;
      const failed = watch.failed;
      if (failed) watch.parked = Date.now();
      else this.runWatch(slot, watch, cx);
      cx.spawn(async cx => {
        if (!canPoll() || this[slot] !== watch) return;
        if (failed) {
          if ((await exec("test", ["-d", watch.dir]).catch(() => null))?.code !== 0) return;
          if (this[slot] !== watch || !watch.parked) return;
          this.runWatch(slot, watch, cx);
        }
        this.refresh(cx);
      });
    }
  }

  syncPresets(space, allPanes, allTerminals, cx) {
    const focus = focused();
    const cwd = resolveSpaceCwd(space, allPanes, focus);
    const key = JSON.stringify([space?.id, cwd]);
    let changed = false;
    if (this.context?.key !== key) {
      this.context = { key, cwd };
      this.watchDirectory("overlayWatch", null, cx);
      this.parentOverride = undefined;
      this.lastFocusedAgent = null;
      this.soloParentMenu = false;
      this.launchParentMenu = false;
      this.presets = [];
      this.presetErrors = [];
      this.listError = null;
      this.notice = null;
      changed = true;
    }
    const focusedAgent = pickFocusedParent(space, allPanes, allTerminals, focus);
    if (focusedAgent && focusedAgent !== this.lastFocusedAgent) {
      this.lastFocusedAgent = focusedAgent;
      this.parentOverride = undefined;
      this.soloParentMenu = false;
      this.launchParentMenu = false;
    }
    const select = shared(SELECT) ?? null, revision = shared(REVISION);
    if (select !== this.selectSignal || (revision?.count !== this.revision?.count && revision?.saved)) {
      this.selectSignal = select;
      this.pendingSelection = select;
      changed = true;
    }
    if (revision?.count !== this.revision?.count) {
      this.revision = revision;
      this.watchDirectory("overlayWatch", null, cx);
      if (revision?.notice && revision.cwd === this.context.cwd) this.notice = { lines: [revision.notice] };
      changed = true;
    }
    const launchRes = shared(LAUNCH_RESULT);
    if (launchRes?.count !== this.launchSignal?.count) {
      this.launchSignal = launchRes;
      if (launchRes?.presetId && launchRes.success) {
        this.lastUsed = { ...this.lastUsed, [launchRes.presetId]: launchRes.at ?? Date.now() };
      }
      if (!launchRes?.cwd || launchRes.cwd === this.context.cwd) {
        this.notice = launchRes?.notice ?? null;
        if (launchRes?.success) {
          this.tab = "runs";
          this.lastSlicePoll = 0;
        }
      }
    }
    if (changed) this.refresh(cx);
  }

  resolveParent(space, allPanes, allTerminals) {
    const candidates = availableParents(space, allPanes, allTerminals);
    const parents = [...candidates.map(terminal => terminal.address), null];
    const parent = this.parentOverride === undefined
      ? pickDefaultParent(space, allPanes, allTerminals, focused(), this.lastFocusedAgent)
      : parents.includes(this.parentOverride) ? this.parentOverride : null;
    return { candidates, parents, parent };
  }

  refresh(cx) {
    if (checking() || !canPoll() || props()?.dialog || !this.context) return;
    const context = this.context;
    if (context.loading) { context.reload = true; return; }
    context.loading = true;
    cx.spawn(async cx => {
      try {
        do {
          context.reload = false;
          const cwdArgs = context.cwd ? ["--cwd", context.cwd] : [];
          const [list, routes, machine] = await Promise.allSettled([
            team(["preset", "list", ...cwdArgs, "--json"]).then(parseResult),
            team(["routes", "--json"]).then(parseResult),
            team(["machine", "show", "--json"]).then(parseResult),
          ]);
          if (context !== this.context) return;
          this.routesDoc = routes.status === "fulfilled" ? routes.value : null;
          this.routesError = routes.status === "rejected" ? message(routes.reason) : null;
          this.machineDoc = machine.status === "fulfilled" ? machine.value : null;
          if (list.status === "fulfilled") {
            const { presets, presetsDir, projectRoot, errors } = list.value;
            this.presetsDir = presetsDir ?? this.presetsDir;
            this.projectRoot = projectRoot ?? null;
            if (presetsDir) this.watchDirectory("presetWatch", presetsDir, cx);
            if (context.cwd && projectRoot) this.watchDirectory("overlayWatch", `${projectRoot.replace(/\/$/, "")}/docs/agent-presets`, cx);
            this.presets = presets;
            this.presetErrors = errors ?? [];
            this.listError = null;
            setShared(FLOW_PRESETS, Object.fromEntries(presets.map(item => [item.id, { roles: (item.preset?.roles ?? []).map(flowRoleSnapshot), hasServers: Boolean(item.preset?.servers?.length) }])));
            const saved = this.presets.find(item => item.id === this.pendingSelection);
            if (saved) this.pendingSelection = null;
            this.selectPreset(saved ?? this.presets.find(item => item.id === this.selectedId)
              ?? sortPresets(this.presets, this.lastUsed)[0]);
          } else {
            this.listError = message(list.reason);
          }
          context.loading = context.reload;
          cx.notify();
        } while (context.reload);
      } catch (error) {
        if (context === this.context) this.listError = message(error);
      } finally {
        if (context === this.context) {
          context.loading = false;
          cx.notify();
        }
      }
    });
  }

  releaseServerRow(row) {
    row?.id?.release?.();
    row?.commandText?.release?.();
    row?.cwd?.release?.();
  }

  releaseRoleRow(row) {
    row?.id?.release?.();
    row?.title?.release?.();
    row?.commandText?.release?.();
    row?.skillsText?.release?.();
    row?.toolsText?.release?.();
    row?.instructions?.release?.();
  }

  releaseFormStates() {
    this.formMeta?.id?.release?.();
    this.formMeta?.name?.release?.();
    this.formMeta?.description?.release?.();
    for (const row of this.formServers ?? []) this.releaseServerRow(row);
    for (const row of this.formRoles ?? []) this.releaseRoleRow(row);
  }

  initFormFromPreset(preset, routes, syntax) {
    this.releaseFormStates();
    const draft = presetToFormDraft(preset, routes);
    this.formMeta = {
      id: InputState.new({ value: draft.id, placeholder: "preset-id" }),
      name: InputState.new({ value: draft.name, placeholder: "Preset name" }),
      description: InputState.new({ value: draft.description, placeholder: "When to use this preset" }),
      po: draft.po ?? null,
      preview: draft.preview ?? null,
    };
    this.formServers = draft.servers.map(srv => this.makeServerFormRow(srv));
    this.formRoles = draft.roles.map(role => this.makeRoleFormRow(role, syntax));
    this.expandedRoles = new Set(this.formRoles.length ? [0] : []);
    this.expandedRoleAdvanced = new Set();
    this.confirmDelRoleIdx = null;
    if (this.scope === "project") {
      this.formOriginalPreset = JSON.parse(JSON.stringify(preset));
      this.formBaseline = null;
      this.formBaseline = this.readFormPreset();
    }
  }

  makeServerFormRow(srv = {}) {
    return {
      id: InputState.new({ value: srv.id ?? "web", placeholder: "web" }),
      commandText: InputState.new({ value: srv.commandText ?? "", placeholder: "bun dev --port {port}" }),
      cwd: InputState.new({ value: srv.cwd ?? ".", placeholder: "." }),
    };
  }

  makeRoleFormRow(role = {}, syntax = this.editorSyntax) {
    return {
      prevId: String(role.id ?? "worker").trim(),
      id: InputState.new({ value: role.id ?? "worker", placeholder: "role-id" }),
      title: InputState.new({ value: role.title ?? "", placeholder: "Role title" }),
      mode: role.mode ?? "route",
      route: role.route ?? "",
      commandText: InputState.new({ value: role.commandText ?? "", placeholder: "pi --provider openai --model gpt-6.2-sol" }),
      default: role.default !== false,
      readOnly: Boolean(role.readOnly || role.verify),
      verify: Boolean(role.verify),
      scalable: Boolean(role.scalable),
      paired: Boolean(role.paired),
      worktree: Boolean(role.worktree),
      ownServer: Boolean(role.ownServer),
      skillsText: InputState.new({ value: role.skillsText ?? "", placeholder: "ego-browser, input-replay" }),
      toolsText: EditorState.new({
        language: "text",
        value: role.toolsText ?? "",
        font_family: settings().font_family,
        font_size: 11.5,
        syntax,
      }),
      owns: [...(role.owns ?? [])],
      after: [...(role.after ?? [])],
      talksTo: [...(role.talksTo ?? [])],
      checkpoints: [...(role.checkpoints ?? [])],
      instructions: EditorState.new({
        language: "markdown",
        value: role.instructions ?? "",
        font_family: settings().font_family,
        font_size: 11.5,
        syntax,
      }),
    };
  }

  readFormPreset() {
    const edited = formDraftToPreset({
      id: this.formMeta.id.value(),
      name: this.formMeta.name.value(),
      description: this.formMeta.description.value(),
      ...(this.formMeta.po ? { po: this.formMeta.po } : {}),
      ...(this.formMeta.preview ? { preview: this.formMeta.preview } : {}),
      servers: this.formServers.map(srv => ({
        id: srv.id.value(),
        commandText: srv.commandText.value(),
        cwd: srv.cwd.value(),
      })),
      roles: this.formRoles.map(role => ({
        id: role.id.value(),
        title: role.title.value(),
        mode: role.mode,
        route: role.route,
        commandText: role.commandText.value(),
        default: role.default,
        readOnly: role.readOnly || role.verify,
        verify: role.verify,
        scalable: role.scalable,
        paired: Boolean(role.paired),
        worktree: role.worktree,
        ownServer: role.ownServer,
        skillsText: role.skillsText.value(),
        toolsText: role.toolsText.value(),
        owns: role.owns,
        after: role.after,
        talksTo: role.talksTo,
        checkpoints: role.checkpoints,
        instructions: role.instructions.value(),
      })),
    });
    return this.scope === "project" && this.formBaseline
      ? projectFormPreset(this.formOriginalPreset, this.formBaseline, edited) : edited;
  }

  switchEditMode(nextMode, p, cx) {
    if (this.editMode === nextMode) return;
    this.error = null;
    this.openRoleRouteMenu = null;
    this.confirmDelRoleIdx = null;
    this.confirmDeletePreset = false;
    const routes = p.routes ?? {};
    if (nextMode === "json") {
      const preset = this.readFormPreset();
      const prepared = preparePresetForEdit(preset, routes);
      this.autoCommands = prepared.autoCommands;
      this.editor?.release?.();
      this.editor = EditorState.new({
        language: "json",
        value: JSON.stringify(prepared.doc, null, 2),
        font_family: settings().font_family,
        font_size: 12,
        syntax: this.editorSyntax,
      });
      this.editMode = "json";
    } else {
      const normalized = normalizePresetFromEdit(this.editor.value(), routes, this.autoCommands ?? {});
      let parsed;
      try { parsed = JSON.parse(normalized); } catch (error) {
        this.error = `JSON 문법 오류로 Form으로 전환할 수 없습니다: ${message(error)}`;
        cx.notify();
        return;
      }
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed) || !Array.isArray(parsed.roles)) {
        this.error = "프리셋 JSON은 객체이며 roles 배열을 포함해야 Form으로 전환할 수 있습니다.";
        cx.notify();
        return;
      }
      this.initFormFromPreset(parsed, routes, this.editorSyntax);
      this.editMode = "form";
    }
    cx.notify();
  }

  selectPreset(item) {
    // A context change can change a preset's defaults even if its id stays the same.
    const preset = item?.preset;
    const signature = JSON.stringify([this.context.key, item?.id, preset?.roles.map(role => [role.id, role.default, role.scalable, role.ownServer]), Boolean(preset?.servers?.length)]);
    if (signature !== this.selectionSignature) {
      this.selectionSignature = signature;
      this.selectedId = item?.id;
      this.roles = new Set(preset?.roles.filter(role => role.default !== false).map(role => role.id));
      this.roleCounts = new Map();
      this.lastRoleCounts = new Map();
      const autoServers = Boolean(preset?.servers?.length) && preset.roles.some(role => this.roles.has(role.id) && role.ownServer);
      this.withServers = autoServers;
    }
  }

  edit(preset, isNew, globalSha, overlay = null) {
    openOverlay({
      mod: "hj-team", kind: "dialog", modal: true, width: 720, height: 640,
      props: { dialog: "edit", preset, isNew, globalSha, overlay, routes: this.routesDoc?.routes ?? {} },
    });
  }

  editProject(id, cwd, routes, cx, onReady) {
    if (checking() || this.openingProjectEdit) return;
    this.openingProjectEdit = true;
    cx.spawn(async cx => {
      try {
        await openProjectEdit({ id, cwd, routes, onReady });
      } catch (error) {
        if (props()?.dialog) this.error = message(error);
        else this.notice = { error: message(error) };
      } finally {
        this.openingProjectEdit = false;
        cx.notify();
      }
    });
  }

  openFlowDiagram(preset, editCtx = null) {
    if (checking() || !preset) return;
    openOverlay({
      mod: "hj-team", kind: "dialog", modal: true, width: 1120, height: 820,
      props: { dialog: "flow", preset, ...(editCtx ? { editCtx } : {}) },
    });
  }

  openRunFlowWindow(parent) {
    if (checking()) return;
    const presets = Object.fromEntries(this.presets.map(item => [item.id, { roles: (item.preset?.roles ?? []).map(flowRoleSnapshot), hasServers: Boolean(item.preset?.servers?.length) }]));
    setShared(FLOW_PRESETS, presets);
    openOverlay({
      mod: "hj-team", kind: "window", key: "hj-team.run-flow", width: 1240, height: 820,
      props: { dialog: "run-flow", parent: parent ?? null, presets },
    });
  }

  editRoutes(space, allPanes, allTerminals) {
    if (checking() || !this.routesDoc) return;
    const { reviewed, models, routes, routesSha, routesPath, modelsPath, modelsText, modelsSha } = this.routesDoc;
    const doc = { schemaVersion: 1, reviewed, ...(models ? { models } : {}), routes };
    const candidates = availableParents(space, allPanes, allTerminals);
    const tabLookup = buildTabLookup(space ? [space] : spaces(), allPanes);
    const syncCandidates = candidates.map(terminal => ({
      address: terminal.address,
      label: [terminalDisplayName(terminal, tabLookup), terminal.address].filter(Boolean).join(" · "),
    }));
    const syncTarget = pickDefaultParent(space, allPanes, allTerminals, focused());
    openOverlay({
      mod: "hj-team", kind: "dialog", modal: true, width: 720, height: 600,
      props: {
        dialog: "routes", doc, routesSha, routesPath, modelsPath, modelsText, modelsSha,
        machinePath: this.machineDoc?.path ?? null,
        machineSha: this.machineDoc?.sha ?? null,
        machineConfig: this.machineDoc?.config ?? { schemaVersion: 1, executables: {}, path: [], env: {} },
        machineExecutables: this.machineDoc?.executables ?? [],
        presetsDir: this.presetsDir,
        syncCandidates, syncTarget,
      },
    });
  }

  setupMachineWithAgent(cx) {
    if (checking() || this.syncing || this.busy) return;
    const p = props();
    const target = this.syncTarget;
    if (!target) {
      this.error = "현재 스페이스에 요청을 보낼 활성 에이전트가 없습니다.";
      this.syncNotice = null;
      cx.notify();
      return;
    }
    if (!terminals().some(t => t.address === target && t.state === "live")) {
      this.error = `대상 에이전트(${target})가 더 이상 실행 중이 아닙니다.`;
      this.syncNotice = null;
      cx.notify();
      return;
    }
    const label = p.syncCandidates?.find(c => c.address === target)?.label || target;
    const prompt = buildMachineSetupPrompt({ machinePath: p?.machinePath, presetsDir: p?.presetsDir });
    this.syncing = true;
    this.error = null;
    this.syncNotice = null;
    cx.notify();
    cx.spawn(async cx => {
      try {
        const result = await hc(["send", target, prompt]);
        if (result.code !== 0) throw new Error(result.stderr?.trim() || result.stdout?.trim() || "hc send failed");
        this.syncNotice = `${label}에 이 머신 환경 세팅 요청을 보냈습니다.`;
      } catch (error) {
        this.error = message(error);
      } finally {
        this.syncing = false;
        cx.notify();
      }
    });
  }

  syncModels(cx) {
    if (checking() || this.syncing || this.busy) return;
    const p = props();
    const prompt = buildModelSyncPrompt({ request: this.syncInput?.value(), modelsPath: p?.modelsPath, routesPath: p?.routesPath });
    if (!prompt) {
      this.error = "동기화할 모델이나 요청 내용을 입력하세요.";
      this.syncNotice = null;
      cx.notify();
      return;
    }
    const target = this.syncTarget;
    if (!target) {
      this.error = "현재 스페이스에 요청을 보낼 활성 에이전트가 없습니다.";
      this.syncNotice = null;
      cx.notify();
      return;
    }
    if (!terminals().some(t => t.address === target && t.state === "live")) {
      this.error = `대상 에이전트(${target})가 더 이상 실행 중이 아닙니다.`;
      this.syncNotice = null;
      cx.notify();
      return;
    }
    const label = p.syncCandidates?.find(c => c.address === target)?.label || target;
    this.syncing = true;
    this.error = null;
    this.syncNotice = null;
    cx.notify();
    cx.spawn(async cx => {
      try {
        const result = await hc(["send", target, prompt]);
        if (result.code !== 0) throw new Error(result.stderr?.trim() || result.stdout?.trim() || "hc send failed");
        this.syncInput.set_value("");
        this.syncNotice = `${label}에 모델 동기화 요청을 보냈습니다.`;
      } catch (error) {
        this.error = message(error);
      } finally {
        this.syncing = false;
        cx.notify();
      }
    });
  }

  confirm(dialog, id) {
    openOverlay({ mod: "hj-team", kind: "dialog", modal: true, width: 420, height: 248, props: { dialog, id } });
  }

  editWithAgent(item, parent, space, allPanes, allTerminals) {
    const candidates = availableParents(space, allPanes, allTerminals);
    const tabLookup = buildTabLookup(space ? [space] : spaces(), allPanes);
    const syncCandidates = candidates.map(terminal => ({
      address: terminal.address,
      label: [terminalDisplayName(terminal, tabLookup), terminal.address].filter(Boolean).join(" · "),
    }));
    const syncTarget = parent && candidates.some(t => t.address === parent)
      ? parent : pickDefaultParent(space, allPanes, allTerminals, focused());
    const overlay = overlayOf(item);
    const projectRoot = this.context.cwd && this.projectRoot ? this.projectRoot : null;
    const overlayDir = overlay.dir ?? (projectRoot ? `${projectRoot.replace(/\/+$/, "")}/docs/agent-presets/${item.id}` : null);
    openOverlay({
      mod: "hj-team", kind: "dialog", modal: true, width: 520, height: 296,
      props: {
        dialog: "edit-agent",
        presetId: item.id,
        presetName: item.preset.name,
        presetsDir: this.presetsDir,
        overlayDir,
        projectRoot,
        overlayState: overlay.state,
        overlayError: overlay.error,
        syncCandidates,
        syncTarget,
      },
    });
  }

  sendPresetEdit(cx) {
    if (checking() || this.syncing || this.busy) return;
    const p = props();
    const prompt = buildPresetEditPrompt({
      presetId: p?.presetId,
      presetName: p?.presetName,
      presetsDir: p?.presetsDir,
      overlayDir: p?.overlayDir,
      scope: this.editScope,
      projectRoot: p?.projectRoot,
      overlayState: p?.overlayState,
      overlayError: p?.overlayError,
      request: this.agentPromptInput?.value(),
    });
    if (!prompt) {
      this.error = p?.presetsDir ? "프리셋 수정 요청 내용을 입력하세요." : "전역 저장소 경로를 확인하지 못했습니다. 프리셋을 다시 불러오세요.";
      this.syncNotice = null;
      cx.notify();
      return;
    }
    const target = this.syncTarget;
    if (!target) {
      this.error = "현재 스페이스에 요청을 보낼 활성 에이전트가 없습니다.";
      this.syncNotice = null;
      cx.notify();
      return;
    }
    if (!terminals().some(t => t.address === target && t.state === "live")) {
      this.error = `대상 에이전트(${target})가 더 이상 실행 중이 아닙니다.`;
      this.syncNotice = null;
      cx.notify();
      return;
    }
    const label = p.syncCandidates?.find(c => c.address === target)?.label || target;
    this.syncing = true;
    this.error = null;
    this.syncNotice = null;
    cx.notify();
    cx.spawn(async cx => {
      try {
        const result = await hc(["send", target, prompt]);
        if (result.code !== 0) throw new Error(result.stderr?.trim() || result.stdout?.trim() || "hc send failed");
        this.agentPromptInput.set_value("");
        this.syncNotice = `${label}에 프리셋 수정 요청을 보냈습니다.`;
      } catch (error) {
        this.error = message(error);
      } finally {
        this.syncing = false;
        cx.notify();
      }
    });
  }

  applyDialog(cx) {
    if (checking() || this.busy) return;
    const p = props();
    const savingCollected = p?.dialog === "routes" && this.modelsSection === "collected";
    const savingMachine = p?.dialog === "routes" && this.modelsSection === "machine";
    if (!p?.dialog || (p.dialog === "routes" && !savingCollected && !savingMachine && !p.routesSha)) return;
    const editedPreset = p.dialog === "edit"
      ? (this.editMode === "form"
        ? JSON.stringify(this.readFormPreset(), null, 2)
        : normalizePresetFromEdit(this.editor.value(), p.routes ?? {}, this.autoCommands ?? {}))
      : null;
    const args = p.dialog === "edit" ? presetSaveArgs({ scope: this.scope, text: editedPreset, isNew: p.isNew,
      origId: this.origId, origSha: this.origSha, overlaySha: this.overlaySha, cwd: this.cwd })
      : savingCollected ? ["models", "save", "--text", this.modelsEditor.value(), ...(p.modelsSha ? ["--expected-sha", p.modelsSha] : []), "--json"]
        : savingMachine ? ["machine", "save", "--json", this.machineEditor.value(), ...(p.machineSha ? ["--expected-sha", p.machineSha] : [])]
          : p.dialog === "routes" ? ["routes", "save", "--json", this.editor.value(), "--expected-sha", p.routesSha]
            : p.dialog === "confirm-delete" ? ["preset", "delete", p.id, "--json"] : ["stop", p.id];
    this.busy = true;
    this.error = null;
    cx.notify();
    cx.spawn(async cx => {
      try {
        const result = expectSuccess(await team(args, p.dialog === "confirm-stop" ? STOP_TIMEOUT_MS : PRESET_TIMEOUT_MS));
        const saved = p.dialog === "edit" ? JSON.parse(result.stdout) : null;
        if (saved) setShared(SELECT, saved.id);
        const notice = saved && this.scope === "project"
          ? saved.written === false ? "전역과 차이가 없어 저장할 내용이 없습니다" : `Project override saved · ${saved.summary?.count ?? 0} changes`
          : null;
        if (p.dialog !== "confirm-stop") setShared(REVISION, { count: (shared(REVISION)?.count ?? 0) + 1,
          saved: p.dialog === "edit", ...(notice ? { notice, cwd: this.cwd } : {}) });
        closeOverlay(p.overlay);
      } catch (error) {
        this.busy = false;
        this.error = message(error);
        cx.notify();
      }
    });
  }

  deletePresetInDialog(cx) {
    const p = props();
    if (checking() || this.busy || p?.dialog !== "edit" || p.isNew || this.scope === "project" || !this.origId) return;
    if (!this.confirmDeletePreset) {
      this.confirmDeletePreset = true;
      this.error = null;
      cx.notify();
      return;
    }
    this.busy = true;
    this.error = null;
    cx.notify();
    cx.spawn(async cx => {
      try {
        expectSuccess(await team(["preset", "delete", this.origId, "--json"]));
        setShared(REVISION, { count: (shared(REVISION)?.count ?? 0) + 1, saved: false });
        closeOverlay(p.overlay);
      } catch (error) {
        this.busy = false;
        this.confirmDeletePreset = false;
        this.error = message(error);
        cx.notify();
      }
    });
  }

  removeOverlay(item, cx) {
    const context = this.context;
    if (checking() || this.planningRemoval || !context?.cwd) return;
    this.planningRemoval = true;
    cx.spawn(async cx => {
      try {
        const plan = await readOverlayRemovalPlan(item.id, context.cwd);
        if (context !== this.context) return;
        if (!plan.exists) {
          this.watchDirectory("overlayWatch", null, cx);
          this.refresh(cx);
          return;
        }
        openOverlay({ mod: "hj-team", kind: "dialog", modal: true, width: 460, height: 300,
          props: { dialog: "confirm-remove-overlay", id: item.id, name: item.name, cwd: context.cwd, plan } });
      } catch (error) {
        if (context === this.context) this.notice = { error: message(error) };
      } finally {
        this.planningRemoval = false;
        cx.notify();
      }
    });
  }

  removeOverlayInDialog(mode, cx) {
    const p = props();
    const plan = this.removePlan;
    const planSha = mode === "config" ? plan?.configPlanSha : plan?.planSha;
    if (checking() || this.busy || p?.dialog !== "confirm-remove-overlay" || !planSha) return;
    if (mode === "all" && !this.confirmRemoveOverlay) {
      this.confirmRemoveOverlay = true;
      this.error = null;
      cx.notify();
      return;
    }
    this.busy = true;
    this.error = null;
    cx.notify();
    cx.spawn(async cx => {
      try {
        expectSuccess(await team(overlayRemoveArgs({ id: p.id, cwd: p.cwd, mode, planSha })));
        setShared(REVISION, { count: (shared(REVISION)?.count ?? 0) + 1, saved: false, cwd: p.cwd,
          notice: mode === "config" ? `Project config reset · ${p.id}` : `Project override removed · ${p.id}` });
        closeOverlay(p.overlay);
      } catch (error) {
        const failure = message(error);
        this.confirmRemoveOverlay = false;
        this.removePlan = null;
        try {
          const fresh = await readOverlayRemovalPlan(p.id, p.cwd);
          if (!fresh.exists) {
            setShared(REVISION, { count: (shared(REVISION)?.count ?? 0) + 1, saved: false });
            closeOverlay(p.overlay);
            return;
          }
          this.removePlan = fresh;
          this.error = failure;
        } catch (refreshError) {
          this.error = `${failure}\n계획을 다시 읽지 못했습니다: ${message(refreshError)}`;
        }
        this.busy = false;
        cx.notify();
      }
    });
  }

  seedPresets(cx) {
    if (checking() || this.seeding) return;
    this.seeding = true;
    this.notice = null;
    cx.notify();
    cx.spawn(async cx => {
      try {
        const result = parseResult(await team(["seed", "--json"]));
        this.notice = { lines: [`${result.created.length}개 기본 예시 프리셋을 불러왔습니다.`] };
      } catch (error) {
        this.notice = { error: message(error) };
      } finally {
        this.seeding = false;
        this.refresh(cx);
        cx.notify();
      }
    });
  }

  onboardWithAgent(space, allPanes, allTerminals, cx) {
    if (checking() || this.onboarding) return;
    const target = pickDefaultParent(space, allPanes, allTerminals, focused());
    if (!target) {
      this.notice = { error: "현재 스페이스에 요청을 보낼 활성 에이전트가 없습니다." };
      cx.notify();
      return;
    }
    const prompt = buildOnboardingPrompt({ presetsDir: this.presetsDir, machinePath: this.machineDoc?.path });
    this.onboarding = true;
    this.notice = null;
    cx.notify();
    cx.spawn(async cx => {
      try {
        const result = await hc(["send", target, prompt]);
        if (result.code !== 0) throw new Error(result.stderr?.trim() || result.stdout?.trim() || "hc send failed");
        this.notice = { lines: [`${target}에 내 워크플로우 맞춤 초기 세팅 요청을 보냈습니다.`] };
      } catch (error) {
        this.notice = { error: message(error) };
      } finally {
        this.onboarding = false;
        cx.notify();
      }
    });
  }

  updateDocs(item, cx) {
    const context = this.context;
    if (checking() || this.updatingDocs || !context.cwd) return;
    this.updatingDocs = true;
    this.notice = null;
    cx.notify();
    cx.spawn(async cx => {
      try {
        const result = parseResult(await team(["update-project", item.id, "--cwd", context.cwd, "--json"]));
        if (context === this.context) this.notice = { lines: updateProjectNoticeLines(result) };
      } catch (error) {
        if (context === this.context) this.notice = { error: message(error) };
      } finally {
        this.updatingDocs = false;
        if (context === this.context) this.refresh(cx);
        cx.notify();
      }
    });
  }

  openLaunchModal(item, parent, space, allPanes, allTerminals) {
    const context = this.context;
    const selectedRoles = [...this.roles];
    if (checking() || this.launching || !selectedRoles.length || !context?.cwd || overlayOf(item).state === "broken") return;
    if (parent && !availableParents(space ?? spaces().find(s => s.active), allPanes ?? panes(), allTerminals ?? terminals()).some(t => t.address === parent)) {
      this.notice = { error: "That parent is no longer available. Choose a parent and launch again." };
      return;
    }
    const presetRoles = item.preset?.roles ?? [];
    const pairedSet = new Set(presetRoles.filter(r => pairAnchorOf(r)).map(r => r.id));
    const roleCounts = Object.fromEntries([...this.roleCounts.entries()].filter(([id, n]) => n > 1 && !pairedSet.has(id)));
    const excludedDefaultPair = presetRoles.some(r => {
      const anchor = pairAnchorOf(r);
      return anchor && r.default !== false && this.roles.has(anchor) && !this.roles.has(r.id);
    });
    const tabLookup = buildTabLookup(space ? [space] : spaces(), allPanes ?? panes());
    const parentTerm = parent ? (allTerminals ?? terminals()).find(t => t.address === parent) : null;
    const parentLabel = parent ? [terminalDisplayName(parentTerm, tabLookup), parent].filter(Boolean).join(" · ") : "None";
    openOverlay({
      mod: "hj-team", kind: "dialog", modal: true, width: 580, height: 580,
      props: {
        dialog: "launch",
        presetId: item.id,
        presetName: item.preset?.name || item.name || item.id,
        preset: item.preset,
        cwd: context.cwd,
        parent: parent ?? null,
        parentLabel,
        selectedRoles,
        roleCounts,
        withServers: Boolean(this.withServers),
        noPair: excludedDefaultPair,
        routesDoc: this.routesDoc,
      },
    });
  }

  confirmLaunchInDialog(p, preview, cx) {
    if (checking() || this.busy || !preview.hasValidPool || preview.errorCount > 0) return;
    if (p.parent && !availableParents(spaces().find(s => s.active), panes(), terminals()).some(t => t.address === p.parent)) {
      this.error = "That parent is no longer available. Close and choose a parent again.";
      cx.notify();
      return;
    }
    if (p.parent) {
      try { localStorage.setItem(DYNAMIC_MODELS_KEY, String(Boolean(this.launchDynamicModels))); } catch { /* Ignore unavailable storage. */ }
    }
    const args = buildLaunchArgs({
      presetId: p.presetId, cwd: p.cwd, parent: p.parent,
      selectedRoles: p.selectedRoles, roleCounts: p.roleCounts,
      task: "", withServers: Boolean(p.withServers), notifyParent: Boolean(p.parent),
      noPair: Boolean(p.noPair),
      allowHarnesses: preview.isRestricted ? preview.allowHarnesses : null,
      allowModels: preview.isRestricted ? preview.allowModels : null,
      dynamicModels: Boolean(p.parent && this.launchDynamicModels),
    });
    this.busy = true;
    this.error = null;
    cx.notify();
    cx.spawn(async cx => {
      try {
        const result = await team(args, LAUNCH_TIMEOUT_MS);
        const success = result.code === 0;
        let output;
        try { output = JSON.parse(result.stdout); } catch (e) { if (success) throw e; }
        const notice = buildLaunchNotice({ success, output, stderr: result.stderr, stdout: result.stdout });
        if (success) {
          const at = Date.now();
          if (!checking()) {
            try {
              const prev = JSON.parse(localStorage.getItem(LAST_USED)) ?? {};
              localStorage.setItem(LAST_USED, JSON.stringify({ ...prev, [p.presetId]: at }));
            } catch { /* Keep in-memory ordering. */ }
          }
          setShared(LAUNCH_RESULT, {
            count: (shared(LAUNCH_RESULT)?.count ?? 0) + 1,
            presetId: p.presetId, cwd: p.cwd, success: true, notice, at,
          });
          closeOverlay(p.overlay);
        } else {
          this.busy = false;
          this.error = [notice?.error, ...(notice?.lines ?? [])].filter(Boolean).join("\n") || "Launch failed.";
          cx.notify();
        }
      } catch (error) {
        this.busy = false;
        this.error = message(error);
        cx.notify();
      }
    });
  }

  launch(item, parent, cx, { roles: overrideRoles = null, runId = null, withServers = this.withServers } = {}) {
    const context = this.context;
    const selectedRoles = overrideRoles ?? [...this.roles];
    if (checking() || this.launching || !selectedRoles.length || !context.cwd || overlayOf(item).state === "broken") return;
    if (!runId && parent && !availableParents(spaces().find(s => s.active), panes(), terminals()).some(t => t.address === parent)) {
      this.notice = { error: "That parent is no longer available. Choose a parent and launch again." };
      cx.notify();
      return;
    }
    const presetRoles = item.preset?.roles ?? [];
    const pairedSet = new Set(presetRoles.filter(r => pairAnchorOf(r)).map(r => r.id));
    const roleCounts = overrideRoles ? undefined : Object.fromEntries([...this.roleCounts.entries()].filter(([id, n]) => n > 1 && !pairedSet.has(id)));
    const excludedDefaultPair = !overrideRoles && !runId && presetRoles.some(r => {
      const anchor = pairAnchorOf(r);
      return anchor && r.default !== false && this.roles.has(anchor) && !this.roles.has(r.id);
    });
    const args = buildLaunchArgs({
      presetId: item.id, cwd: context.cwd, parent, selectedRoles, roleCounts,
      task: "", withServers: Boolean(withServers), runId, notifyParent: Boolean(parent || runId),
      noPair: excludedDefaultPair,
    });
    this.launching = true;
    this.notice = null;
    cx.notify();
    cx.spawn(async cx => {
      try {
        const result = await team(args, LAUNCH_TIMEOUT_MS);
        const success = result.code === 0;
        let output;
        try { output = JSON.parse(result.stdout); } catch (e) { if (success) throw e; }
        if (success && !checking()) {
          this.lastUsed = { ...this.lastUsed, [item.id]: Date.now() };
          try { localStorage.setItem(LAST_USED, JSON.stringify(this.lastUsed)); } catch { /* Keep in-memory ordering. */ }
        }
        if (context !== this.context) return;
        this.notice = buildLaunchNotice({ success, output, stderr: result.stderr, stdout: result.stdout });
        this.tab = success ? "runs" : "presets";
        if (success) this.lastSlicePoll = 0;
      } catch (error) {
        if (context === this.context) this.notice = { error: message(error) };
      } finally {
        this.launching = false;
        cx.notify();
      }
    });
  }

  renderEditForm(t, p) {
    const routes = p.routes ?? {};
    const routeNames = Object.keys(routes).sort();
    // Propagate live role ID renames into other roles' after and talksTo arrays.
    for (let i = 0; i < this.formRoles.length; i++) {
      const r = this.formRoles[i];
      const cur = r.id.value().trim();
      if (cur && r.prevId && cur !== r.prevId) {
        const collision = this.formRoles.some((other, j) => j !== i && other.id.value().trim() === cur);
        if (!collision) {
          for (const other of this.formRoles) {
            other.after = other.after.map(x => (x === r.prevId ? cur : x));
            other.talksTo = other.talksTo.map(x => (x === r.prevId ? cur : x));
          }
          r.prevId = cur;
        }
      } else if (cur && !r.prevId) {
        r.prevId = cur;
      }
    }
    const draftRoles = this.formRoles.map(r => ({
      id: r.id.value().trim(),
      default: r.default,
      readOnly: r.readOnly || r.verify,
      verify: r.verify,
      scalable: r.scalable,
      paired: Boolean(r.paired),
      after: r.after,
    }));
    const draftById = new Map(draftRoles.filter(r => r.id).map(r => [r.id, r]));
    // Keep paired invariant valid if the user edited after targets or toggled scalable off on the target.
    for (const r of this.formRoles) {
      if (!r.paired) continue;
      const anchor = r.after.length === 1 ? draftById.get(r.after[0]) : null;
      if (!anchor || anchor.verify || !anchor.scalable) r.paired = false;
    }
    const roleIds = draftRoles.map(r => r.id).filter(Boolean);
    const verifyIds = new Set(draftRoles.filter(r => r.verify && r.id).map(r => r.id));
    const field = (label, el) => v_flex().gap(3).min_w(0)
      .child(div().text_size(10.5).text_color(t.muted).child(label))
      .child(el);
    return v_flex().id("edit-form").flex_1().min_h(0).overflow_y_scrollbar().gap(10).pr(4)
      .child(card(t).gap(8)
        .child(h_flex().gap(8).items_center()
          .child(field("Preset ID", p.isNew
            ? textField(t, this.formMeta.id)
            : div().h(28).px(8).flex().items_center().rounded(6).bg(t.background).border_1().border_color(t.border).text_size(12).text_color(t.muted).child(this.formMeta.id.value())).w(180))
          .child(field("Name", textField(t, this.formMeta.name)).flex_1()))
        .child(field("Description", textField(t, this.formMeta.description))))
      .child(card(t).gap(6)
        .child(h_flex().gap(8).items_center()
          .child(caption(t, "Servers").flex_none())
          .child(div().text_size(10.5).text_color(t.dim).flex_1().truncate().child("역할별 서버 사용 시 {port} 또는 PORT 환경변수로 포트가 분리됩니다."))
          .child(action(t, "form-add-server", "+ Server", (_e, cx) => {
            this.formServers.push(this.makeServerFormRow({ id: `srv${this.formServers.length + 1}`, commandText: "bun dev --port {port}", cwd: "." }));
            cx.notify();
          })))
        .when(!this.formServers.length, box => box.child(div().text_size(11).text_color(t.dim).child("등록된 서버 없음 (프로젝트 오버레이에서 정의할 수도 있습니다).")))
        .when(this.formServers.length > 0, box => box.child(h_flex().gap(6).px(2)
          .child(div().w(88).text_size(10).text_color(t.dim).child("ID"))
          .child(div().flex_1().text_size(10).text_color(t.dim).child("Command"))
          .child(div().w(72).text_size(10).text_color(t.dim).child("Cwd"))
          .child(div().w(28))))
        .children(this.formServers.map((srv, idx) => h_flex().gap(6).items_center().min_w(0)
          .child(textField(t, srv.id, 26).w(88))
          .child(textField(t, srv.commandText, 26).flex_1())
          .child(textField(t, srv.cwd, 26).w(72))
          .child(action(t, `form-del-server-${idx}`, "✕", (_e, cx) => {
            const [removed] = this.formServers.splice(idx, 1);
            this.releaseServerRow(removed);
            cx.notify();
          }, { danger: true })))))
      .child(h_flex().gap(8).items_center()
        .child(caption(t, `Roles (${this.formRoles.length})`))
        .child(div().flex_1())
        .child(action(t, "form-add-role", "+ Role", (_e, cx) => {
          const fallbackRoute = routeNames[0] ?? "";
          const nextIdx = this.formRoles.length;
          this.formRoles.push(this.makeRoleFormRow({
            id: `worker-${nextIdx + 1}`,
            title: "Worker",
            mode: fallbackRoute ? "route" : "command",
            route: fallbackRoute,
            commandText: fallbackRoute ? formatCommandInput(routes[fallbackRoute]?.command ?? []) : "pi",
            default: true,
            instructions: "Complete the assigned task and report via hc-team send.",
          }));
          this.expandedRoles.add(nextIdx);
          this.confirmDelRoleIdx = null;
          cx.notify();
        })))
      .children(this.formRoles.map((role, idx) => {
        const curId = role.id.value().trim();
        const curTitle = role.title.value().trim();
        const otherIds = roleIds.filter(id => id && id !== curId);
        const workOtherIds = otherIds.filter(id => !verifyIds.has(id));
        const staleAfter = role.after.filter(id => !workOtherIds.includes(id));
        const staleTalks = role.talksTo.filter(id => !otherIds.includes(id));
        const expanded = this.expandedRoles?.has(idx) ?? true;
        const advOpen = (this.expandedRoleAdvanced?.has(idx) ?? false) || staleTalks.length > 0;
        const menuOpen = this.openRoleRouteMenu === idx;
        const confirmingDel = this.confirmDelRoleIdx === idx;
        const routeSummary = role.mode === "command"
          ? "Custom command"
          : (role.route ? `route: ${role.route}` : "route 선택");
        const resolvedHint = role.mode === "route" && role.route && routes[role.route]?.command
          ? describeRoleCommand(routes[role.route].command)
          : null;
        const routeUnknown = role.mode === "route" && role.route && !Object.hasOwn(routes, role.route);
        const cardInfo = roleCardinality(role);
        const pairTarget = role.after.length === 1 ? draftById.get(role.after[0]) : null;
        const canPair = Boolean(pairTarget && !pairTarget.verify && pairTarget.scalable);
        const isSharedN1 = role.verify && !role.paired && (role.after.length
          ? role.after.some(id => draftById.get(id)?.scalable)
          : draftRoles.some(r => !r.verify && !r.readOnly && r.scalable));
        const summaryTags = [
          { text: role.paired && pairTarget ? `1:1 ↔ ${pairTarget.id}` : cardInfo.label, color: role.paired ? t.ansi6 : t.muted },
          { text: role.verify ? (isSharedN1 ? "N:1 검토" : "검토") : "작업", color: role.verify ? t.ansi6 : t.muted },
          ...(role.after.length && !role.paired ? [{ text: `← ${role.after.join("·")}`, color: role.verify ? t.ansi6 : t.ansi4 }] : []),
          ...(role.readOnly && !role.verify ? [{ text: "RO", color: t.muted }] : []),
          ...(role.worktree ? [{ text: "worktree", color: t.muted }] : []),
          ...(role.ownServer ? [{ text: this.formServers.length ? "개별서버" : "서버미정의", color: this.formServers.length ? t.muted : t.ansi1 }] : []),
        ];
        const flowSentence = describeRoleFlowSentence(draftRoles[idx], draftRoles);
        return card(t).gap(expanded ? 8 : 0)
          .child(h_flex().gap(6).items_center().min_w(0)
            .child(Button.new(`form-role-toggle-${idx}`).flex().flex_1().min_w(0).h(24).px(4).gap(6).items_center().rounded(5)
              .cursor_pointer().hover(s => s.bg(t.hover))
              .on_click((_e, cx) => {
                if (expanded) this.expandedRoles.delete(idx);
                else this.expandedRoles.add(idx);
                this.openRoleRouteMenu = null;
                this.confirmDelRoleIdx = null;
                cx.notify();
              })
              .child(div().flex_none().text_size(10.5).text_color(t.dim).child(expanded ? "▾" : "▸"))
              .child(badge(t, `#${idx}`))
              .child(div().flex_none().font_semibold().text_size(12).child(curId || "(id)"))
              .child(div().flex_1().min_w(0).truncate().text_size(11).text_color(t.muted).child(curTitle || routeSummary))
              .children(summaryTags.map(tag => badge(t, tag.text, tag.color))))
            .child(action(t, `form-del-role-${idx}`, confirmingDel ? "삭제?" : "✕", (_e, cx) => {
              if (this.formRoles.length <= 1) return;
              if (!confirmingDel) {
                this.confirmDelRoleIdx = idx;
                cx.notify();
                return;
              }
              const [removed] = this.formRoles.splice(idx, 1);
              this.releaseRoleRow(removed);
              if (curId) {
                for (const other of this.formRoles) {
                  other.talksTo = other.talksTo.filter(x => x !== curId);
                  other.after = other.after.filter(x => x !== curId);
                }
              }
              const shiftSet = set => {
                const shifted = new Set();
                for (const i of set ?? []) {
                  if (i < idx) shifted.add(i);
                  else if (i > idx) shifted.add(i - 1);
                }
                return shifted;
              };
              const shifted = shiftSet(this.expandedRoles);
              if (!shifted.size && this.formRoles.length) shifted.add(0);
              this.expandedRoles = shifted;
              this.expandedRoleAdvanced = shiftSet(this.expandedRoleAdvanced);
              this.openRoleRouteMenu = null;
              this.confirmDelRoleIdx = null;
              cx.notify();
            }, { danger: true, selected: confirmingDel, disabled: this.formRoles.length <= 1 })))
          .when(expanded, body => body
            .child(h_flex().gap(6).items_center().min_w(0)
              .child(field("ID", textField(t, role.id, 26)).w(140))
              .child(field("Title", textField(t, role.title, 26)).flex_1()))
            .child(h_flex().gap(6).items_center().min_w(0).flex_wrap()
              .child(action(t, `form-role-route-${idx}`, `${routeSummary} ${menuOpen ? "▴" : "▾"}`, (_e, cx) => {
                this.openRoleRouteMenu = menuOpen ? null : idx;
                cx.notify();
              }, { selected: menuOpen }))
              .when(Boolean(routeUnknown), row => row.child(badge(t, `없는 route: ${role.route}`, t.ansi1)))
              .when(Boolean(resolvedHint && !resolvedHint.error), row => row
                .child(harnessBadge(t, resolvedHint))
                .when(Boolean(resolvedHint.model), inner => inner.child(badge(t, resolvedHint.model).max_w(240).truncate()))))
            .when(menuOpen, box => box.child(v_flex().id(`form-route-menu-${idx}`).max_h(150).overflow_y_scrollbar().p(4).gap(2).rounded(6).bg(t.background).border_1().border_color(t.border)
              .children(routeNames.map(name => {
                const active = role.mode === "route" && role.route === name;
                const info = describeRoleCommand(routes[name]?.command);
                return Button.new(`form-route-opt-${idx}-${name}`).flex().w_full().min_w(0).h(26).px(8).gap(6).items_center().rounded(5)
                  .bg(active ? t.selected : t.background).text_size(11.5).text_color(t.foreground).when(active, b => b.font_semibold())
                  .cursor_pointer().hover(s => s.bg(active ? t.selected : t.hover))
                  .on_click((_e, cx) => {
                    role.mode = "route";
                    role.route = name;
                    role.commandText.set_value(formatCommandInput(routes[name]?.command ?? []));
                    this.openRoleRouteMenu = null;
                    cx.notify();
                  })
                  .child(div().flex_none().child(name))
                  .child(div().flex_1().min_w(0).truncate().text_size(10.5).text_color(t.dim).child([info.name, info.model].filter(Boolean).join(" · ")))
                  .when(active, b => b.child(div().flex_none().text_size(11).text_color(t.ansi2).child("✓")));
              }))
              .child(Button.new(`form-route-opt-${idx}-custom`).flex().w_full().min_w(0).h(26).px(8).gap(6).items_center().rounded(5)
                .bg(role.mode === "command" ? t.selected : t.background).text_size(11.5).text_color(t.foreground).when(role.mode === "command", b => b.font_semibold())
                .cursor_pointer().hover(s => s.bg(role.mode === "command" ? t.selected : t.hover))
                .on_click((_e, cx) => {
                  role.mode = "command";
                  this.openRoleRouteMenu = null;
                  cx.notify();
                })
                .child(div().flex_1().child("Custom command (직접 입력)"))
                .when(role.mode === "command", b => b.child(div().flex_none().text_size(11).text_color(t.ansi2).child("✓"))))))
            .when(role.mode === "command", box => box.child(field("Command (argv)", textField(t, role.commandText, 26))))
            .child(v_flex().gap(5)
              .child(h_flex().gap(6).items_center().flex_wrap()
                .child(div().w(58).text_size(10.5).text_color(t.dim).child("인원"))
                .child(h_flex().gap(2).p(2).rounded(7).bg(t.chrome).border_1().border_color(t.border)
                  .children(ROLE_CARDINALITIES.map(opt => {
                    const active = cardInfo.key === opt.key;
                    return Button.new(`form-card-${idx}-${opt.key}`).flex().h(22).px(8).items_center().rounded(5)
                      .bg(active ? t.selected : t.chrome).text_size(11.5).text_color(active ? t.foreground : t.muted)
                      .when(active, b => b.font_semibold())
                      .cursor_pointer().hover(s => s.bg(active ? t.selected : t.hover))
                      .on_click((_e, cx) => {
                        role.default = opt.default;
                        role.scalable = opt.scalable;
                        cx.notify();
                      })
                      .child(opt.label);
                  }))))
              .child(div().pl(64).text_size(10.5).text_color(t.dim).child(cardInfo.hint(curId)))
              .child(h_flex().gap(6).items_center().flex_wrap()
                .child(div().w(58).text_size(10.5).text_color(t.dim).child("역할 종류"))
                .child(h_flex().gap(2).p(2).rounded(7).bg(t.chrome).border_1().border_color(t.border)
                  .child(hoverTip(t, `form-kind-work-${idx}`, Button.new(`form-kind-work-${idx}`).flex().h(22).px(10).items_center().rounded(5)
                    .bg(!role.verify ? t.selected : t.chrome).text_size(11.5).text_color(!role.verify ? t.foreground : t.muted)
                    .when(!role.verify, b => b.font_semibold()).cursor_pointer().hover(s => s.bg(!role.verify ? t.selected : t.hover))
                    .on_click((_e, cx) => {
                      role.verify = false;
                      cx.notify();
                    }).child("작업"),
                  "슬라이스를 받아 코드나 산출물(계획·분석·스펙)을 만들고 hc-team ready로 넘깁니다."))
                  .child(hoverTip(t, `form-kind-verify-${idx}`, Button.new(`form-kind-verify-${idx}`).flex().h(22).px(10).items_center().rounded(5)
                    .bg(role.verify ? t.selected : t.chrome).text_size(11.5).text_color(role.verify ? t.ansi6 : t.muted)
                    .when(role.verify, b => b.font_semibold()).cursor_pointer().hover(s => s.bg(role.verify ? t.selected : t.hover))
                    .on_click((_e, cx) => {
                      role.verify = true;
                      role.readOnly = true;
                      if (curId) {
                        for (const other of this.formRoles) {
                          if (other !== role) other.after = other.after.filter(x => x !== curId);
                        }
                      }
                      cx.notify();
                    }).child("검토"),
                  "지정한 역할이 ready하면 diff·프리뷰·산출물을 자동으로 받아 통과/실패만 판정합니다. 모두 판정하면 PO에게 알립니다. 항상 읽기 전용입니다."))))
              .when(workOtherIds.length > 0 || staleAfter.length > 0, box => box.child(h_flex().gap(6).items_center().flex_wrap()
                .child(hoverTip(t, `form-after-label-${idx}`, div().w(58).text_size(10.5).text_color(t.dim).child(role.verify ? "검토 대상" : "이어받기"),
                  role.verify
                    ? "이 검토 역할이 자동으로 검증할 작업 역할을 고릅니다. 비워 두면 모든 쓰기 역할을 검토합니다."
                    : "선택한 역할의 결과가 검토를 통과하면(검토자가 없으면 ready 즉시) 이 역할에 새 슬라이스로 자동 전달됩니다."))
                .children(workOtherIds.map(other => {
                  const linked = role.after.includes(other);
                  const wouldCycle = !role.verify && !linked && wouldCreateAfterCycle(draftRoles, curId, other);
                  const btn = action(t, `form-after-${idx}-${other}`, `${linked ? "✓ " : "+ "}${other}`, (_e, cx) => {
                    role.after = linked ? role.after.filter(x => x !== other) : [...role.after, other];
                    cx.notify();
                  }, { selected: linked, disabled: wouldCycle });
                  return wouldCycle ? hoverTip(t, `form-after-cyc-${idx}-${other}`, btn, "순환 연결을 만들므로 선택할 수 없습니다.") : btn;
                }))
                .children(staleAfter.map(stale => action(t, `form-after-stale-${idx}-${stale}`, `✕ ${stale} (${verifyIds.has(stale) ? "검토" : "없음"})`, (_e, cx) => {
                  role.after = role.after.filter(x => x !== stale);
                  cx.notify();
                }, { danger: true })))
                .when(role.verify && !role.after.length, row => row.child(div().text_size(10.5).text_color(t.dim).child("비우면: 모든 쓰기 역할")))))
              .when(canPair, box => box.child(h_flex().gap(6).pl(64).items_center().flex_wrap()
                .child(checkbox(t, `form-cb-paired-${idx}`, `1:1 짝 (${pairTarget.id}-k ↔ ${curId || "role"}-k)`, Boolean(role.paired), (_e, cx) => {
                  role.paired = !role.paired;
                  if (role.paired) {
                    role.scalable = true;
                    role.default = pairTarget.default;
                  }
                  cx.notify();
                }, `켜면 ${pairTarget.id}가 늘어날 때 같은 번호의 ${curId || "role"}가 자동으로 1:1 생성·라우팅됩니다. 끄면 모든 ${pairTarget.id}를 N:1로 공통 처리합니다.`))
                .child(div().text_size(10.5).text_color(role.paired ? t.ansi6 : t.dim).child(role.paired
                  ? "1:1 전담 (번호 일치 라우팅·동반 스케일링)"
                  : "N:1 공유 (모든 인스턴스 공통)"))))
              .child(div().pl(64).text_size(10.5).text_color(t.dim).child(flowSentence))
              .child(h_flex().gap(6).items_center().flex_wrap()
                .child(div().w(58).text_size(10.5).text_color(t.dim).child("권한·격리"))
                .child(checkbox(t, `form-cb-ro-${idx}`, "읽기 전용", role.readOnly || role.verify, (_e, cx) => { role.readOnly = !role.readOnly; cx.notify(); },
                  role.verify ? "검토 역할은 항상 읽기 전용입니다." : "파일을 수정하지 않고 조사·설계·스펙 산출물만 작성합니다.", role.verify))
                .child(checkbox(t, `form-cb-worktree-${idx}`, "개별 Worktree", role.worktree, (_e, cx) => { role.worktree = !role.worktree; cx.notify(); },
                  "이 역할 전용 git worktree / jj workspace를 따로 만들어 파일 충돌 없이 병렬 작업합니다."))
                .child(checkbox(t, `form-cb-server-${idx}`, "역할별 서버·포트", role.ownServer, (_e, cx) => { role.ownServer = !role.ownServer; cx.notify(); },
                  "이 역할 작업 폴더에서 별도 포트(PORT / {port})로 전용 개발 서버를 함께 실행합니다.")))
              .when(role.ownServer && !this.formServers.length, box => box.child(div().text_size(11).text_color(t.ansi3)
                .child("⚠ 상단 Servers(또는 docs/ 오버레이)에 서버를 추가해야 역할별 서버가 실행됩니다.")))
              .when(role.scalable && !role.worktree && !role.readOnly && !role.verify, box => box.child(div().text_size(10.5).text_color(t.dim)
                .child("팁: 쓰기 가능한 N개 병렬 워커는 개별 Worktree를 켜면 충돌을 피할 수 있습니다."))))
            .child(field("Skills (쉼표 구분)", textField(t, role.skillsText, 26)))
            .child(field("Tools (한 줄에 하나씩)", Editor.new(role.toolsText).h(48).w_full().border_1().border_color(t.input).rounded(6)))
            .child(field("Instructions", Editor.new(role.instructions).h(76).w_full().border_1().border_color(t.input).rounded(6)))
            .when(otherIds.length > 0 || staleTalks.length > 0, box => box.child(v_flex().gap(4)
              .child(Button.new(`form-adv-toggle-${idx}`).flex().h(20).px(4).gap(4).items_center().rounded(4)
                .text_size(10.5).text_color(t.dim).cursor_pointer().hover(s => s.bg(t.hover).text_color(t.muted))
                .on_click((_e, cx) => {
                  if (advOpen) this.expandedRoleAdvanced.delete(idx);
                  else this.expandedRoleAdvanced.add(idx);
                  cx.notify();
                })
                .child(advOpen ? "▾ 고급 · 직접 메시지 허용" : `▸ 고급 · 직접 메시지 허용${role.talksTo.length ? ` (${role.talksTo.length})` : ""}`))
              .when(advOpen, inner => inner.child(h_flex().gap(6).pl(8).items_center().flex_wrap()
                .children(otherIds.map(other => {
                  const linked = role.talksTo.includes(other);
                  return action(t, `form-talks-${idx}-${other}`, `${linked ? "✓ " : "+ "}${other}`, (_e, cx) => {
                    role.talksTo = linked ? role.talksTo.filter(x => x !== other) : [...role.talksTo, other];
                    cx.notify();
                  }, { selected: linked });
                }))
                .children(staleTalks.map(stale => action(t, `form-talks-stale-${idx}-${stale}`, `✕ ${stale} (없음)`, (_e, cx) => {
                  role.talksTo = role.talksTo.filter(x => x !== stale);
                  cx.notify();
                }, { danger: true }))))))));
      }));
  }

  // Fixed-height developer detail strip under a flow canvas (with optional expandable drawer) so
  // selecting never shifts the canvas. Stops mouse-down so clicks never drag a floating window.
  flowInspector(t, ft, lines, { height = 58, drawer = null } = {}) {
    const hasDrawer = Boolean(drawer?.length);
    return v_flex().flex_none().h(hasDrawer ? 204 : height).min_w(0).px(12).py(7).gap(3)
      .when(!hasDrawer, el => el.justify_center())
      .overflow_hidden().rounded(8).bg(ft.card).border_1().border_color(ft.hair)
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .children(lines.map((row, idx) => h_flex().flex_none().h(idx === 0 ? 20 : 17).w_full().min_w(0).gap(8).items_center().overflow_hidden().children(row.filter(Boolean))))
      .when(hasDrawer, el => el.child(v_flex().id("flow-insp-drawer").flex_1().min_h(0).overflow_y_scrollbar()
        .pt(5).mt(3).border_t(1).border_color(ft.hair).gap(3).children(drawer)));
  }

  flowBits(t, ft) {
    const stop = (_e, cx) => cx.stop_propagation();
    const compactModel = harness => {
      const { model, effort } = splitModelEffort(harness);
      return [model, effort].filter(Boolean).join(" · ");
    };
    return {
      compactModel,
      bold: text => div().flex_none().max_w(200).truncate().text_size(12).font_semibold().text_color(t.foreground).child(text),
      mono: (text, color = t.muted) => div().flex_none().max_w(240).truncate().font_family(ft.mono).text_size(10).text_color(color).child(text),
      long: (id, text, color = t.muted, size = 11) => {
        const el = div().w_full().min_w(0).truncate().text_size(size).text_color(color).child(text || "");
        return div().flex_1().min_w(0).child(text && text.length > 48 ? hoverTip(t, id, el, text) : el);
      },
      chip: (id, label, onClick, tip = null) => {
        const btn = Button.new(id).flex().flex_none().h(20).px(6).items_center().rounded(5).bg(t.selected)
          .border_1().border_color(t.border).text_size(10.5).text_color(t.foreground)
          .cursor_pointer().hover(s => s.bg(t.hover)).on_mouse_down("left", stop).on_click(onClick).child(label);
        return tip ? btn.tooltip(tip) : btn;
      },
      stop,
    };
  }

  renderFlowDialog(t, p, cx) {
    const preset = p.preset ?? { id: "team", name: "Team", roles: [] };
    const roles = preset.roles ?? [];
    const graph = presetToFlowGraph(preset);
    const ft = flowTheme(t);
    const { compactModel, bold, mono, long } = this.flowBits(t, ft);
    const kindTag = { work: "작업", artifact: "산출물", verify: "검토", intake: "분석", loose: "슬라이스", report: "자동 보고" };
    const canvas = this.flow.render(cx, {
      graph, options: { nodeW: 228, nodeH: 85, pad: 12 }, theme: t, selectionLabels: true, fallbackWidth: 1088, fallbackHeight: 686,
      lane: l => ({ label: l.data?.label ?? "", kind: l.kind, fillBg: l.kind !== "dock", stack: Boolean(l.stacked), stackDashed: Boolean(l.data?.stackDashed) }),
      node: n => {
        const { kind, role, dedicated, sharedN1 } = n.data ?? {};
        if (kind === "po") return { shape: "pill", title: "PO", status: "none" };
        const harness = describeRoleCommand(role.command, role.routeError);
        const { model, effort } = splitModelEffort(harness);
        const cardinality = roleCardinality(role);
        const roleTag = kind === "verify"
          ? (dedicated ? "검토 · 전담" : sharedN1 ? "검토 · 공용" : "검토")
          : kindTag[kind];
        const metric = n.lane ? null : (cardinality.key === "fixed" ? null : cardinality.label);
        return {
          eyebrow: [roleTag, model].filter(Boolean).join(" · "),
          effort,
          title: n.id, text: role.title || "", icon: harness.icon, status: "none",
          metric, dashed: role.default === false,
          stack: !n.lane && Boolean(role.scalable),
        };
      },
      edge: e => ({ emphasis: ["manual", "report", "split"].includes(e.data?.kind) ? "soft" : "quiet", label: e.data?.label ?? null }),
    });
    const sel = this.flow.selected();
    const role = sel?.data?.role ?? null;
    let line1, line2;
    if (role) {
      const harness = describeRoleCommand(role.command, role.routeError);
      const flags = [
        pairAnchorOf(role) && `1:1 ↔ ${pairAnchorOf(role)}`,
        pairBundleOf(role) && `1:1 묶음: ${pairBundleOf(role)}`,
        role.readOnly && "RO", role.worktree && "worktree", role.ownServer && "ownServer",
        role.after?.length && `after: ${role.after.join(", ")}`, role.talksTo?.length && `talksTo: ${role.talksTo.join(", ")}`,
      ].filter(Boolean);
      const flowSentence = describeRoleFlowSentence(role, roles)
        + (sel?.data?.manyToMany ? " · 모든 인스턴스가 서로 연결됨. 전담이면 paired" : "");
      line1 = [
        bold(role.id),
        role.title && div().flex_none().max_w(180).truncate().text_size(11.5).text_color(t.muted).child(role.title),
        badge(t, roleCardinality(role).label),
        mono(harness.error || [harness.name, compactModel(harness)].filter(Boolean).join(" · ")),
        ...flags.map(flag => mono(flag, t.dim)),
      ];
      line2 = [long("flow-insp-sentence", flowSentence)];
    } else if (sel?.id === FLOW_PO) {
      const roots = graph.edges.filter(e => e.from === FLOW_PO && e.data?.kind === "dispatch").map(e => e.to);
      const direct = graph.edges.filter(e => e.from === FLOW_PO && e.data?.kind === "manual").map(e => e.to);
      const reports = graph.edges.filter(e => e.from === FLOW_PO && e.data?.kind === "report").map(e => e.to);
      const intakeHead = graph.edges.filter(e => e.from === FLOW_PO && e.data?.kind === "intake").map(e => e.to);
      const splits = graph.edges.filter(e => e.data?.kind === "split").map(e => e.to);
      line1 = [bold("PO"), div().text_size(11.5).text_color(t.muted).child("슬라이스를 나눠 보내고 결과를 확인합니다")];
      line2 = [long("flow-insp-po", [intakeHead.length && `새 작업 → ${intakeHead.join(", ")}`, splits.length && `분석 결과 분할 → ${splits.join(", ")}`, roots.length && `슬라이스 → ${roots.join(", ")}`, direct.length && `슬라이스 → ${direct.join(", ")}`, reports.length && `자동 보고 → ${reports.join(", ")}`].filter(Boolean).join(" · ") || "연결된 역할이 없습니다")];
    } else {
      const kinds = graph.nodes.map(n => n.data?.kind);
      const count = kind => kinds.filter(k => k === kind).length;
      line1 = [div().text_size(11.5).text_color(t.foreground).child(
        [count("intake") && `${count("intake")} 분석`, `${count("work") + count("artifact")} 작업`, `${count("verify")} 검토`, count("loose") && `${count("loose")} 단독`, count("report") && `${count("report")} 보고`].filter(Boolean).join(" · "))];
      const hasBundle = (graph.lanes ?? []).some(l => l.kind === "bundle");
      line2 = [div().text_size(11).text_color(t.dim).child(
        `── 이어받기 · ┄ 슬라이스·분할·보고 · 1~N 탭+겹침 = 복제 · 붙은 카드 = 1:1 전담${hasBundle ? " · 점선 테두리 = 함께 복제(선후 없음)" : ""} · 떨어진 검토 = 단독/공용`)];
    }
    return v_flex().id("preset-flow-dialog").when(Boolean(this.focusHandle), el => el.track_focus(this.focusHandle))
      .on_key_down((e, cx) => {
        if (e.key === "escape") {
          cx.stop_propagation();
          closeOverlay(p.overlay);
        }
      })
      .size_full().min_h(0).p(16).gap(10).bg(t.popover).text_color(t.foreground).text_size(13)
      .child(h_flex().gap(8).items_center().flex_none()
        .child(div().text_size(15).font_semibold().truncate().child(`흐름도 · ${preset.name || preset.id}`))
        .child(badge(t, `${roles.length} roles`))
        .child(div().flex_1())
        .when(Boolean(p.editCtx), el => el.child(action(t, "flow-edit", p.editCtx.cwd ? "Edit global" : "Edit", () => {
          closeOverlay(p.overlay);
          openOverlay({
            mod: "hj-team", kind: "dialog", modal: true, width: 720, height: 640,
            props: { dialog: "edit", preset: p.editCtx.globalPreset, isNew: false, globalSha: p.editCtx.globalSha,
              overlay: p.editCtx.overlay, routes: p.editCtx.routes ?? {} },
          });
        })))
        .when(Boolean(p.editCtx?.cwd), el => el.child(hoverTip(t, "flow-edit-project", action(t, "flow-edit-project", "Edit project", (_e, cx) =>
          this.editProject(preset.id, p.editCtx.cwd, p.editCtx.routes ?? {}, cx, () => closeOverlay(p.overlay)),
        { disabled: p.editCtx.overlayState === "broken" || Boolean(this.openingProjectEdit) }),
        p.editCtx.overlayState === "broken" ? "preset.json 오류를 고치거나 override를 제거하세요" : null)))
        .child(action(t, "flow-close", "Close", () => closeOverlay(p.overlay))))
      .when(graph.errors.length > 0, el => el.child(v_flex().gap(2).px(10).py(6).rounded(6).bg(t.chrome).border_1().border_color(t.ansi1)
        .children(graph.errors.map(err => div().text_size(11.5).text_color(t.ansi1).child(`⚠ ${err}`)))))
      .when(Boolean(this.error), el => el.child(div().text_size(11.5).text_color(t.ansi1).child(this.error)))
      .child(canvas)
      .child(this.flowInspector(t, ft, [line1, line2], { height: 58 }));
  }

  addRoleFromFlow({ nodeId = null, runId, presetId, cwd, roleId, noPair = false, withServers = false }, cx) {
    if (checking() || this.flowAdding || !runId || !presetId || !cwd || !roleId) return;
    const args = buildLaunchArgs({
      presetId, cwd, parent: null, selectedRoles: [roleId], task: "",
      withServers: Boolean(withServers), runId, notifyParent: true, noPair,
    });
    this.flowAdding = true;
    this.flowAddState = { nodeId, notice: null, error: null };
    this.flowLastToast = null;
    cx.notify();
    cx.spawn(async cx => {
      try {
        const result = await team(args, LAUNCH_TIMEOUT_MS);
        if (result.code !== 0) {
          this.flowAddState = { nodeId, notice: null, error: formatValidationError(result.stderr, result.stdout) };
        } else {
          let spawned = [roleId];
          try {
            const parsed = JSON.parse(result.stdout);
            if (Array.isArray(parsed?.roles) && parsed.roles.length) spawned = parsed.roles.map(r => r.id);
          } catch { /* fallback to requested roleId */ }
          this.flowAddState = null;
          this.flowLastToast = `${spawned.join(" + ")} 추가됨`;
          this.flow?.select(null);
        }
      } catch (error) {
        this.flowAddState = { nodeId, notice: null, error: message(error) };
      } finally {
        this.flowAdding = false;
        cx.notify();
      }
    });
  }

  releaseHumanReplyInput(key) {
    const input = this.humanReplyInputs?.get(key);
    if (input) {
      input.release?.();
      this.humanReplyInputs.delete(key);
    }
  }

  toggleHumanReplyInput(runId, humanId, notifyParent, cx) {
    this.humanReplyInputs ??= new Map();
    const key = `${runId}:${humanId}`;
    if (this.humanReplyInputs.has(key)) {
      this.releaseHumanReplyInput(key);
    } else {
      const input = InputState.new({ placeholder: "결정 또는 추가 지시 입력 (Enter로 전송)…" });
      input.on("submit", (_e, submitCx) => this.submitHumanReply(runId, humanId, notifyParent, submitCx));
      this.humanReplyInputs.set(key, input);
    }
    cx?.notify?.();
  }

  submitHumanReply(runId, humanId, notifyParent, cx) {
    const key = `${runId}:${humanId}`;
    const note = String(this.humanReplyInputs?.get(key)?.value?.() ?? "").trim();
    if (!note) return;
    this.resolveHumanItem(runId, humanId, { dismiss: false, notifyParent, note }, cx);
  }

  resolveHumanItem(runId, humanId, { dismiss = false, notifyParent = false, choice = null, note = null } = {}, cx) {
    if (checking() || !runId || !humanId) return;
    this.resolvingHuman ??= new Set();
    const key = `${runId}:${humanId}`;
    if (this.resolvingHuman.has(key)) return;
    this.resolvingHuman.add(key);
    this.humanError = null;
    cx?.notify?.();
    const cleanNote = typeof note === "string" && note.trim() ? note.trim() : null;
    const cleanChoice = typeof choice === "string" && choice.trim() ? choice.trim() : null;
    const args = [
      "human", "resolve", humanId,
      ...(cleanNote ? [cleanNote] : []),
      "--run", runId,
      ...(cleanChoice ? ["--choice", cleanChoice] : []),
      ...(dismiss ? ["--dismiss"] : []),
      ...(notifyParent && !dismiss ? ["--notify-parent"] : []),
      "--json",
    ];
    cx.spawn(async cx => {
      try {
        const res = parseResult(await team(args));
        this.releaseHumanReplyInput(key);
        const board = this.sliceBoards?.get(runId);
        if (board && Array.isArray(board.humanItems)) {
          const nextHumanItems = board.humanItems.filter(it => it.id !== humanId);
          const nextAll = (board.allHumanItems ?? []).map(it => (it.id === humanId
            ? { ...it, resolved: true, dismissed: dismiss, choice: cleanChoice ?? it.choice, resolution: cleanNote ?? it.resolution }
            : it));
          const nextBoard = {
            ...board,
            humanItems: nextHumanItems,
            allHumanItems: nextAll,
            resolvedHumanCount: nextAll.length - nextHumanItems.length,
            counts: { ...(board.counts ?? {}), humanItems: nextHumanItems.length },
          };
          const nextMap = new Map(this.sliceBoards);
          nextMap.set(runId, nextBoard);
          this.sliceBoards = nextMap;
          this.sliceBoardsSignature = JSON.stringify([...nextMap.entries()]);
        }
        if (Array.isArray(this.endedHumanItems) && this.endedHumanItems.some(it => it.runId === runId && it.id === humanId)) {
          this.endedHumanItems = this.endedHumanItems.filter(it => !(it.runId === runId && it.id === humanId));
          this.endedHumanSignature = JSON.stringify(this.endedHumanItems);
        }
        if (props()?.dialog === "run-flow") {
          const tag = cleanChoice ? `${humanId} (${cleanChoice})` : humanId;
          this.flowLastToast = dismiss
            ? `${humanId} 제외됨`
            : res?.alreadyResolved
              ? `${humanId} 이미 해결됨`
              : res?.parentNotified
                ? `${tag} ${cleanChoice ? "결정됨" : "해결됨"} · PO 알림`
                : notifyParent
                  ? `${tag} ${cleanChoice ? "결정됨" : "해결됨"} (PO 알림 미전송)`
                  : `${tag} ${cleanChoice ? "결정됨" : "해결됨"}`;
          this.queueBoards(this.runFlowIds.includes(runId) ? [runId] : [], cx, { full: true });
        } else {
          this.lastSlicePoll = 0;
        }
      } catch (error) {
        if (props()?.dialog === "run-flow") this.humanError = message(error);
        else this.notice = { error: message(error) };
      } finally {
        this.resolvingHuman.delete(key);
        cx.notify();
      }
    });
  }

  closeSliceItem(runId, sliceId, cx) {
    if (checking() || !runId || !sliceId) return;
    this.closingSlices ??= new Set();
    const key = `${runId}:${sliceId}`;
    if (this.closingSlices.has(key)) return;
    this.closingSlices.add(key);
    this.notice = null;
    cx?.notify?.();
    const reason = "Closed from Herdr Runs panel";
    cx.spawn(async cx => {
      try {
        parseResult(await team(["close", sliceId, reason, "--run", runId, "--from", "operator", "--json"]));
        const fresh = await readSliceBoards([runId], this.runMetas);
        if (fresh.has(runId)) {
          const nextMap = new Map(this.sliceBoards);
          nextMap.set(runId, fresh.get(runId));
          this.sliceBoards = nextMap;
          this.sliceBoardsSignature = JSON.stringify([...nextMap.entries()]);
        } else {
          const board = this.sliceBoards?.get(runId);
          if (board && Array.isArray(board.slices)) {
            const nextSlices = board.slices.map(s => (s.id === sliceId && s.phase !== "done"
              ? { ...s, state: "settled", phase: "done", outcome: "closed", closeReason: reason, blockedReason: null, missingReviewers: [], failNote: null }
              : s));
            const phaseRank = { "needs-human": 0, fixing: 1, "awaiting-po": 2, reviewing: 3, active: 4, queued: 5, done: 6 };
            const openSorted = nextSlices.filter(s => s.phase !== "done")
              .sort((a, b) => (phaseRank[a.phase] ?? 9) - (phaseRank[b.phase] ?? 9));
            const needsHuman = openSorted.filter(s => s.phase === "needs-human");
            const allInProgress = openSorted.filter(s => s.phase !== "needs-human");
            const inProgress = allInProgress.slice(0, 3);
            const closedCount = nextSlices.filter(s => s.phase === "done" && s.outcome === "closed").length;
            const settledCount = nextSlices.filter(s => s.phase === "done" && s.outcome !== "closed").length;
            const nextBoard = {
              ...board,
              slices: nextSlices,
              needsHuman,
              inProgress,
              hiddenInProgressCount: Math.max(0, allInProgress.length - inProgress.length),
              settledCount,
              closedCount,
              counts: {
                ...(board.counts ?? {}),
                needsHuman: needsHuman.length,
                fixing: allInProgress.filter(s => s.phase === "fixing").length,
                active: allInProgress.filter(s => s.phase === "reviewing" || s.phase === "active" || s.phase === "queued" || s.phase === "awaiting-po").length,
                done: settledCount,
                ...(closedCount > 0 ? { closed: closedCount } : {}),
              },
            };
            const nextMap = new Map(this.sliceBoards);
            nextMap.set(runId, nextBoard);
            this.sliceBoards = nextMap;
            this.sliceBoardsSignature = JSON.stringify([...nextMap.entries()]);
          }
        }
        this.lastSlicePoll = 0;
      } catch (error) {
        this.notice = { error: message(error) };
      } finally {
        this.closingSlices.delete(key);
        cx.notify();
      }
    });
  }

  renderHumanItemCard(t, ft, item, {
    prefix = "human",
    runId,
    showRunTag = false,
    focusAddr = null,
    onFocus = null,
    onSelectNode = null,
    notifyParent = false,
    stopMouse = false,
  } = {}) {
    const cat = HUMAN_CATEGORY_META[item.category] ?? HUMAN_CATEGORY_META.other;
    const catColor = item.category === "permission" ? t.ansi1
      : item.category === "decision" ? t.ansi4
        : item.category === "verify" ? t.ansi6 : t.ansi3;
    const itemKey = `${runId}:${item.id}`;
    const busy = Boolean(this.resolvingHuman?.has(itemKey));
    const replyState = this.humanReplyInputs?.get(itemKey) ?? null;
    const options = Array.isArray(item.options) ? item.options : [];
    const recText = typeof item.recommend === "string" ? item.recommend.trim() : "";
    const isRecommended = opt => Boolean(recText && new RegExp(`^${opt.id.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}(?:$|[^A-Za-z0-9])`, "i").test(recText));
    const stop = (_e, cx) => cx.stop_propagation();
    const chipBtn = (id, label, color, onClick, { tip = null, disabled = false } = {}) => {
      const btn = Button.new(id).flex().flex_none().h(20).px(5).items_center().rounded(5)
        .bg(t.selected).border_1().border_color(t.border).text_size(10).text_color(disabled ? t.dim : color).disabled(disabled)
        .when(stopMouse, el => el.on_mouse_down("left", stop))
        .when(!disabled, el => el.cursor_pointer().hover(s => s.bg(t.hover)).on_click(onClick))
        .child(label);
      return tip ? hoverTip(t, id, btn, tip) : btn;
    };
    const sliceText = Array.isArray(item.slices) && item.slices.length > 1
      ? item.slices.join(", ")
      : item.slice;
    const originText = [item.from && item.from !== "parent" ? item.from : null, sliceText].filter(Boolean).join(" · ");
    return v_flex().id(`${prefix}-card-${runId}-${item.id}`).gap(5).p(8).rounded(6).bg(t.background)
      .border_1().border_color(item.category === "decision" ? t.ansi4 : t.ansi3)
      .child(h_flex().gap(4).items_center().min_w(0).flex_wrap()
        .child(badge(t, `${cat.glyph} ${cat.label}`, catColor))
        .child(div().flex_none().font_family(ft.mono).text_size(10).font_semibold().text_color(t.muted).child(item.id))
        .when(Number.isInteger(item.importance), r => r.child(badge(t, `중요도 ${item.importance}/10`, item.importance >= 9 ? t.ansi1 : t.ansi3)))
        .when(showRunTag, r => r.child(div().flex_none().font_family(ft.mono).text_size(9.5).text_color(t.dim).child(`#${runId}`)))
        .when(Boolean(item.ended), r => r.child(badge(t, "종료됨", t.dim)))
        .child(div().flex_1())
        .when(Boolean(originText), r => r.child(
          onSelectNode
            ? Button.new(`${prefix}-origin-${runId}-${item.id}`).flex().flex_none().h(18).px(4).items_center().rounded(4)
              .text_size(10).text_color(t.muted).cursor_pointer().hover(s => s.bg(t.hover).text_color(t.foreground))
              .when(stopMouse, el => el.on_mouse_down("left", stop))
              .on_click(onSelectNode)
              .child(originText)
            : div().flex_none().text_size(10).text_color(t.dim).child(originText))))
      .child(div().w_full().min_w(0).whitespace_normal().text_size(12).font_semibold().line_height("16px").text_color(t.foreground)
        .child(item.summary || "(내용 없음)"))
      .when(Boolean(item.context), el => el.child(div().w_full().min_w(0).whitespace_normal().text_size(10.5).line_height("14px").text_color(t.muted)
        .child(item.context)))
      .when(Boolean(recText), el => el.child(div().w_full().min_w(0).whitespace_normal().text_size(10.5).line_height("14px").text_color(t.ansi2)
        .child(`추천: ${recText}`)))
      .when(Boolean(item.action), el => el.child(div().w_full().min_w(0).whitespace_normal().text_size(10.5).line_height("14px").text_color(t.ansi4)
        .child(`조치: ${item.action}`)))
      .when(Boolean(item.impact), el => el.child(div().w_full().min_w(0).whitespace_normal().text_size(10.5).line_height("14px").text_color(t.ansi3)
        .child(`보류: ${item.impact}`)))
      .when(options.length > 0, el => el.child(v_flex().gap(4).pt(1)
        .children(options.map(opt => {
          const rec = isRecommended(opt);
          return Button.new(`${prefix}-opt-${runId}-${item.id}-${opt.id}`).flex().w_full().min_w(0).px(7).py(5).rounded(5)
            .bg(rec ? t.selected : t.chrome).border_1().border_color(rec ? t.ansi2 : t.border).disabled(busy)
            .when(stopMouse, b => b.on_mouse_down("left", stop))
            .when(!busy, b => b.cursor_pointer().hover(s => s.bg(t.hover))
              .on_click((_e, cx) => this.resolveHumanItem(runId, item.id, { dismiss: false, notifyParent, choice: opt.id, note: opt.label }, cx)))
            .child(v_flex().w_full().min_w(0).gap(2)
              .child(h_flex().w_full().min_w(0).gap(5).items_center()
                .child(badge(t, opt.id, rec ? t.ansi2 : t.ansi4))
                .child(div().flex_1().min_w(0).whitespace_normal().text_size(11).font_semibold().text_color(busy ? t.dim : t.foreground).child(opt.label))
                .when(rec, r => r.child(badge(t, "추천", t.ansi2))))
              .when(Boolean(opt.detail), b => b.child(div().w_full().min_w(0).whitespace_normal().text_size(10).line_height("13px").text_color(t.muted).child(opt.detail))));
        }))))
      .when(Boolean(replyState), el => el.child(h_flex().w_full().min_w(0).gap(4).items_center().pt(1)
        .when(stopMouse, r => r.on_mouse_down("left", stop))
        .child(div().flex_1().min_w(0).child(textField(t, replyState, 24)))
        .child(chipBtn(`${prefix}-reply-send-${runId}-${item.id}`, busy ? "…" : "전송", t.ansi2,
          (_e, cx) => this.submitHumanReply(runId, item.id, notifyParent, cx),
          { disabled: busy, tip: notifyParent ? "입력한 결정/지시를 PO에게 즉시 전달" : "입력한 결정 기록" }))))
      .child(h_flex().gap(4).items_center().flex_wrap().pt(1)
        .when(Boolean(item.url), r => r.child(chipBtn(`${prefix}-url-${runId}-${item.id}`, "열기 ↗", t.ansi4, () => openTarget(item.url), { tip: item.url })))
        .when(Boolean(item.artifact), r => r.child(chipBtn(`${prefix}-art-${runId}-${item.id}`, `📄 ${baseName(item.artifact) || "파일"}`, t.ansi6, () => openTarget(item.artifact), { tip: item.artifact })))
        .when(Boolean(focusAddr && onFocus), r => r.child(chipBtn(`${prefix}-focus-${runId}-${item.id}`, "터미널 ↗", t.muted, () => onFocus(focusAddr), { tip: `${item.from || "PO"} (${focusAddr}) 터미널로 이동` })))
        .child(div().flex_1())
        .child(chipBtn(`${prefix}-reply-toggle-${runId}-${item.id}`, replyState ? "취소" : "직접 답변", t.muted,
          (_e, cx) => this.toggleHumanReplyInput(runId, item.id, notifyParent, cx),
          { disabled: busy, tip: "선택지 외에 직접 결정이나 조건을 입력해 PO에게 전달" }))
        .when(!options.length, r => r.child(chipBtn(`${prefix}-resolve-${runId}-${item.id}`, busy ? "…" : "✓ 해결", t.ansi2,
          (_e, cx) => this.resolveHumanItem(runId, item.id, { dismiss: false, notifyParent }, cx),
          { disabled: busy, tip: notifyParent ? "해결 완료로 표시하고 PO에게 알림" : "해결 완료로 표시" })))
        .child(chipBtn(`${prefix}-dismiss-${runId}-${item.id}`, "✕", t.dim,
          (_e, cx) => this.resolveHumanItem(runId, item.id, { dismiss: true, notifyParent: false }, cx),
          { disabled: busy, tip: "불필요한 항목 — 목록에서 제거" })));
  }

  renderRunFlowWindow(t, p, cx) {
    const ft = flowTheme(t);
    const { compactModel, bold, mono, long, chip, stop } = this.flowBits(t, ft);
    const propParent = p.parent ?? null;
    if (this.lastPropParent !== propParent) {
      this.lastPropParent = propParent;
      this.activeParent = propParent;
      this.parentMenuOpen = false;
    }
    const parent = this.activeParent ?? null;
    const allSpaces = spaces(), allTerminals = terminals(), allPanes = panes();
    const { tabById, paneByTerm } = buildTabLookup(allSpaces, allPanes);
    const live = allTerminals.filter(term => term.state === "live");
    const liveByAddr = new Map(live.map(term => [term.address, term]));
    const serversByTerminal = shared("hj-agents.servers")?.byTerminal ?? {};
    const worktreesByCwd = shared("hj-agents.worktrees") ?? {};
    const allRuns = groupRuns(allTerminals);
    const allParentGroups = groupRunsByParent(allRuns, liveByAddr, this.sliceBoards, allTerminals, serversByTerminal, this.endedHumanItems);
    const parentTerm = parent ? liveByAddr.get(parent) ?? null : null;
    const runs = allRuns.filter(r => (r.parent ?? null) === parent);
    const roleAddrs = runs.flatMap(r => r.roles.map(x => x.address));
    const subAgents = collectSubDescendants([...(parent ? [parent] : []), ...roleAddrs], live);
    const ids = runs.map(r => r.runId).sort();
    this.runFlowCwd = parentTerm?.foreground?.cwd || parentTerm?.cwd || runs[0]?.cwd || null;
    const flowKey = `${parent ?? "__none__"}|${ids.join(",")}`;
    if (flowKey !== this.runFlowKey) {
      this.runFlowKey = flowKey;
      this.runFlowIds = ids;
      this.runFlowGen = (this.runFlowGen ?? 0) + 1;
      if (!ids.length) {
        this.sliceBoards = new Map();
        this.sliceBoardsSignature = "";
      }
      this.queueBoards(ids, cx, { full: true, reloadSnapshots: ids });
    }
    const fallbackPresets = shared(FLOW_PRESETS) ?? p.presets ?? {};
    this.probeModelFooters([parentTerm, ...subAgents].filter(Boolean), cx);
    const endedForParent = (this.endedHumanItems ?? []).filter(it => (it.parent ?? null) === parent);
    const graph = parentRunsToFlowGraph({
      parent, parentTerm, runs, subAgents,
      presetsById: fallbackPresets, presetsByRun: this.runPresets, metasByRun: this.runMetas,
      liveByAddr, probedModels: this.probedModels, serversByTerminal, worktreesByCwd, paneByTerm, tabById,
      sliceBoards: this.sliceBoards, endedHumanItems: endedForParent,
    });
    const { summary } = graph;
    const runById = new Map(runs.map(r => [r.runId, r]));
    const parentName = terminalDisplayName(parentTerm, { paneByTerm, tabById });
    const poNodeData = graph.nodes.find(n => n.id === FLOW_PO)?.data ?? null;
    const poSplit = splitModelEffort(poNodeData?.harness ?? describeTerminalHarness(parentTerm));
    const focus = address => focusTerminal(address, allPanes);
    const hasContent = graph.nodes.length > 1;
    const empty = !hasContent;
    const shortPath = cwd => {
      if (!cwd) return "";
      const h = home();
      return h && cwd.startsWith(h) ? `~${cwd.slice(h.length)}` : cwd;
    };
    const humanPanelOpen = this.humanPanelOpen ?? true;
    const canvas = empty ? null : this.flow.render(cx, {
      graph, options: { pad: 12 }, theme: t, dock: graph.dock, fallbackWidth: humanPanelOpen ? 920 : 1096, fallbackHeight: 640,
      lane: l => ({ label: l.data?.label ?? "", kind: l.kind, fillBg: false }),
      node: n => {
        const d = n.data ?? {};
        if (d.kind === "po") {
          const sp = splitModelEffort(d.harness);
          const subLabel = [d.name && d.name !== d.program ? d.name : null, d.address, d.worktree && `⎇ ${d.worktree}`].filter(Boolean).join(" · ");
          return {
            shape: "pill",
            title: parent === null ? "No parent" : d.alive ? "PO" : "PO (종료됨)",
            icon: d.harness?.icon ?? null,
            eyebrow: sp.model || d.program || "",
            effort: sp.effort,
            text: subLabel || d.program || "",
            status: d.alive ? d.status : "none",
            dashed: !d.alive && parent !== null,
            badge: d.needs ? `⏸ ${d.needs}` : null,
          };
        }
        if (d.kind === "slot") {
          return { shape: "slot", title: d.label, metric: d.metric, status: "none" };
        }
        if (d.kind === "vacant") {
          return {
            eyebrow: d.template?.verify ? "검토 · 전담" : "짝 슬롯",
            title: d.roleId,
            text: "미실행",
            status: "none",
            dashed: true,
            vacant: true,
          };
        }
        if (d.kind === "server") {
          return {
            eyebrow: d.ownerId ? `${d.ownerId} srv` : "server",
            address: d.address,
            title: d.serverId,
            text: d.url ? d.url.replace(/^https?:\/\//, "") : (d.harness?.commandText || d.entry?.title || "running server"),
            status: d.status, metric: d.port ? `:${d.port}` : "srv",
          };
        }
        if (d.kind === "sub") {
          const sp = splitModelEffort(d.harness);
          const eye = d.isAgent
            ? (sp.model || d.program || "agent")
            : (d.program || d.harness?.name || "script");
          return {
            eyebrow: eye,
            address: d.address,
            effort: d.isAgent ? sp.effort : "",
            title: d.name,
            worktree: d.worktree,
            text: d.title || d.harness?.commandText || shortPath(d.cwd),
            icon: d.harness?.icon ?? null,
            status: d.status,
            metric: d.isAgent ? (d.turn != null ? `t${d.turn}` : "sub") : "proc",
          };
        }
        const harness = d.harness && !d.harness.error ? d.harness : null;
        const sp = splitModelEffort(harness);
        const roleTag = d.dedicated ? "전담" : d.sharedN1 ? "공용" : null;
        return {
          eyebrow: [roleTag, sp.model || "hc-team"].filter(Boolean).join(" · "),
          address: d.address,
          effort: sp.effort,
          title: d.roleId,
          worktree: d.worktree,
          text: d.activity ?? d.template?.title ?? "",
          metric: d.metric, icon: harness?.icon, phase: d.phase, status: d.status,
          tone: d.stalled ? "need" : d.fixing ? "fail" : null, segments: d.segments,
        };
      },
      edge: e => ({ emphasis: e.data?.emphasis ?? "quiet", arrow: e.data?.arrow ?? "to", label: e.data?.label ?? null, priority: e.data?.priority }),
      group: g => {
        if (g.data?.kind === "sub") return { label: g.label, meta: String(summary.subAgents) };
        const done = this.sliceBoards.get(g.data?.runId)?.counts?.done ?? 0;
        const srvCount = runById.get(g.data?.runId)?.servers?.length ?? 0;
        const metaParts = [done ? `✓ ${done}` : null, srvCount ? `srv ${srvCount}` : null].filter(Boolean);
        return { label: g.label, meta: metaParts.length ? metaParts.join(" · ") : null };
      },
      onCanvasClick: () => {
        if (this.parentMenuOpen) this.parentMenuOpen = false;
      },
      onSelect: nodeId => {
        if (this.parentMenuOpen) this.parentMenuOpen = false;
        if (this.flowAddState && this.flowAddState.nodeId !== nodeId) this.flowAddState = null;
        if (nodeId) this.flowLastToast = null;
      },
      onOpen: node => {
        const k = node?.data?.kind;
        if (k === "slot" || k === "vacant") return;
        if (k === "server" && node.data.url) openTarget(node.data.url);
        else focus(node?.data?.address ?? null);
      },
    });

    const sel = canvas ? this.flow.selected() : null;
    const d = sel?.data ?? null;
    const fmtEvent = ev => {
      let tm = "";
      if (ev.ts) {
        const ms = Date.parse(ev.ts);
        if (Number.isFinite(ms)) {
          const dt = new Date(ms);
          const pad = n => String(n).padStart(2, "0");
          tm = `${pad(dt.getHours())}:${pad(dt.getMinutes())}:${pad(dt.getSeconds())}`;
        } else {
          tm = String(ev.ts).slice(11, 19);
        }
      }
      const tag = [ev.kind, ev.slice, ev.verdict].filter(Boolean).join(" ");
      return `[${tm}] ${tag} ${ev.from}→${ev.to}${ev.summary ? `: ${ev.summary}` : ""}`;
    };
    const sortEventsDesc = list => [...list].sort((a, b) => (Date.parse(b.ts) || 0) - (Date.parse(a.ts) || 0));
    const drawerLine = (label, value, color = t.muted) => h_flex().w_full().min_w(0).gap(6).items_start()
      .child(div().flex_none().w(56).font_family(ft.mono).text_size(9.5).text_color(t.dim).child(label))
      .child(div().flex_1().min_w(0).whitespace_normal().text_size(10.5).line_height("14px").text_color(color).child(value));
    const toggleBtn = chip("run-flow-insp-toggle", this.inspectorExpanded ? "접기 ▾" : "상세 ▴", (_e, cx) => {
      this.inspectorExpanded = !this.inspectorExpanded;
      cx.notify();
    }, "상세 정보·이벤트 로그 펼치기/접기");

    let line1, line2, line3, drawer = null;
    const where = (cwd, runCwd) => (cwd ? (runCwd && cwd !== runCwd ? `⎇ ${shortPath(cwd)}` : shortPath(cwd)) : null);
    if (d?.kind === "role") {
      const term = liveByAddr.get(d.address);
      const runCwd = runById.get(d.runId)?.cwd ?? null;
      const board = this.sliceBoards.get(d.runId);
      const slice = d.slice;
      const preview = slice?.url ?? board?.previewUrl ?? null;
      const verdicts = (slice?.checks ?? []).map(c => `${c.id} ${c.verdict === "pass" ? "✓" : c.verdict === "fail" ? "✗" : "…"}${c.verdict === "fail" && c.summary ? ` "${c.summary}"` : ""}`).join(" · ");
      const sliceSummary = [
        slice && (slice.round ? `${slice.lineage} r${slice.round}` : slice.lineage),
        verdicts,
        slice?.phase === "awaiting-po" && `검토자 복구 대기 (${(slice.missingReviewers ?? []).join(", ")})`,
        slice?.phase === "needs-human" && (slice.blockedReason === "round-cap" ? "라운드 상한 도달" : slice.blockedReason || "검토자 없음 — 사람 확인"),
        slice?.accept && `accept: ${slice.accept}`,
      ].filter(Boolean).join("  ·  ");
      const roleEvList = sortEventsDesc((board?.recentEvents ?? []).filter(ev => ev.from === d.roleId || ev.to === d.roleId));
      const roleEvents = roleEvList.slice(0, 2).map(fmtEvent).join("   |   ");
      const ioLine = roleEvents || [
        d.entry?.task && `in ← ${d.entry.task.from}: ${d.entry.task.summary}`,
        d.entry?.last && `out ${d.entry.last.kind} → ${d.entry.last.to}: ${d.entry.last.summary}`,
        d.entry?.title && `tty: ${d.entry.title}`,
      ].filter(Boolean).join("  ·  ");
      line1 = [
        flowGlyph(ft, d.status, 0.9), bold(d.roleId), mono(d.address),
        d.harness && !d.harness.error && mono([d.harness.name, compactModel(d.harness)].filter(Boolean).join(" · ")),
        d.turn != null && mono(`turn ${d.turn}`, t.dim),
        where(term?.cwd, runCwd) && mono(where(term?.cwd, runCwd), t.dim),
        div().flex_1(),
        chip("run-flow-focus", "포커스 ↗", () => focus(d.address), `${d.roleId} (${d.address}) 터미널로 이동`),
        preview && chip("run-flow-preview", "프리뷰 ↗", () => openTarget(preview), preview),
        slice?.diff && chip("run-flow-diff", slice.stat ? `diff (${slice.stat})` : "diff", () => openTarget(slice.diff), slice.diff),
        slice?.artifact && chip("run-flow-artifact", `📄 ${baseName(slice.artifact) || "산출물"}`, () => openTarget(slice.artifact), slice.artifact),
        toggleBtn,
      ];
      line2 = [
        d.stalled && h_flex().flex_none().h(17).px(6).gap(4).items_center().rounded(5).bg(ft.needFill)
          .child(div().size(5).rounded(3).bg(ft.blockedStroke)).child(div().text_size(10).text_color(t.foreground).child("정체?"))
          .tooltip("검토/수정 중인데 담당 터미널이 2분 넘게 쉬고 있습니다"),
        long(`run-flow-insp-sl-${d.runId}-${d.roleId}`, sliceSummary || d.activity || "진행 중인 슬라이스 없음", t.foreground, 11),
      ];
      line3 = [long(`run-flow-insp-ev-${d.runId}-${d.roleId}`, ioLine || (d.slices?.length ? `슬라이스 ${d.slices.length}건 기록됨` : "최근 이벤트 없음"), t.dim, 10.5)];
      if (this.inspectorExpanded) {
        drawer = [
          slice?.summary && drawerLine("slice", `${slice.lineage}${slice.round ? ` r${slice.round}` : ""} — ${slice.summary}`, t.foreground),
          slice?.accept && drawerLine("accept", slice.accept, t.foreground),
          ...(slice?.checks ?? []).map(c => drawerLine(`check`, `${c.id}: ${c.verdict ?? "pending"}${c.summary ? ` — ${c.summary}` : ""}`, c.verdict === "fail" ? ft.failStroke : c.verdict === "pass" ? ft.doneStroke : t.muted)),
          term?.cwd && drawerLine("cwd", term.cwd, t.dim),
          ...roleEvList.slice(0, 6).map(ev => drawerLine("event", fmtEvent(ev), t.dim)),
        ].filter(Boolean);
      }
    } else if (d?.kind === "server") {
      const term = liveByAddr.get(d.address);
      line1 = [
        flowGlyph(ft, d.status, 0.9), bold(d.serverId), mono(d.address), mono("hc-team server", t.dim),
        term?.cwd && mono(shortPath(term.cwd), t.dim), div().flex_1(),
        chip("run-flow-focus", "포커스 ↗", () => focus(d.address), `${d.serverId} (${d.address}) 서버 터미널로 이동`),
        d.url && chip("run-flow-preview", "열기 ↗", () => openTarget(d.url), d.url),
        toggleBtn,
      ];
      line2 = [long(`run-flow-insp-srv-${d.address}`, [d.url && `URL: ${d.url}`, d.harness?.commandText && `cmd: ${d.harness.commandText}`, term?.title && `title: ${term.title}`].filter(Boolean).join("  ·  ") || "실행 중인 런 서버", t.foreground, 11)];
      line3 = [long(`run-flow-insp-srv2-${d.address}`, term?.cwd ? `cwd: ${term.cwd}` : "터미널 포커스로 로그를 바로 확인할 수 있습니다", t.dim, 10.5)];
      if (this.inspectorExpanded) {
        drawer = [
          d.url && drawerLine("url", d.url, t.foreground),
          d.harness?.commandText && drawerLine("cmd", d.harness.commandText, t.foreground),
          term?.title && drawerLine("title", term.title, t.muted),
          term?.cwd && drawerLine("cwd", term.cwd, t.dim),
        ].filter(Boolean);
      }
    } else if (d?.kind === "sub") {
      const term = liveByAddr.get(d.address);
      line1 = [
        flowGlyph(ft, d.status, 0.9), bold(d.name), mono(d.address),
        d.harness && mono([d.harness.name, compactModel(d.harness)].filter(Boolean).join(" · ")),
        d.turn != null && mono(`turn ${d.turn}`, t.dim),
        mono(d.isAgent ? "sub-agent" : "process/script", t.dim), div().flex_1(),
        chip("run-flow-focus", "포커스 ↗", () => focus(d.address), `${d.name} (${d.address}) 터미널로 이동`),
        d.url && chip("run-flow-sub-url", "열기 ↗", () => openTarget(d.url), d.url),
        toggleBtn,
      ];
      line2 = [long(`run-flow-insp-sub-${d.address}`, [d.url && `URL: ${d.url}`, d.title || term?.title, d.harness?.commandText && `cmd: ${d.harness.commandText}`].filter(Boolean).join("  ·  ") || (d.isAgent ? "PO가 직접 띄운 에이전트" : "PO 아래 실행 중인 서버/스크립트 프로세스"), t.foreground, 11)];
      line3 = [long(`run-flow-insp-sub2-${d.address}`, d.cwd ? `cwd: ${d.cwd}` : "", t.dim, 10.5)];
      if (this.inspectorExpanded) {
        drawer = [
          d.harness?.commandText && drawerLine("cmd", d.harness.commandText, t.foreground),
          d.url && drawerLine("url", d.url, t.foreground),
          term?.title && drawerLine("title", term.title, t.muted),
          d.cwd && drawerLine("cwd", d.cwd, t.dim),
        ].filter(Boolean);
      }
    } else if (d?.kind === "slot") {
      const addState = this.flowAddState?.nodeId === sel.id ? this.flowAddState : null;
      const runHasServers = Boolean((this.runPresets.get(d.runId) ?? fallbackPresets?.[d.presetId])?.hasServers || runById.get(d.runId)?.servers?.length);
      const addLabel = d.nextIds.length > 1
        ? `+ ${d.nextIds[0]} (+${d.nextIds.slice(1).join("+")})`
        : `+ ${d.nextIds[0]}`;
      line1 = [
        bold(`다음 ${d.isPair ? "짝" : "인스턴스"} #${d.nextOrd}`),
        mono(d.nextIds.join(" + ")),
        mono(`${d.count}/${d.max}`, t.dim),
        div().flex_1(),
        Boolean(d.presetId && d.cwd) && chip("run-flow-slot-add", this.flowAdding ? "추가 중…" : addLabel,
          (_e, cx) => this.addRoleFromFlow({
            nodeId: sel.id, runId: d.runId, presetId: d.presetId, cwd: d.cwd,
            roleId: d.role.id, noPair: false, withServers: Boolean(d.role?.ownServer && runHasServers),
          }, cx),
          `#${d.runId} 런에 ${d.nextIds.join(" + ")}를 추가 실행합니다`),
      ];
      line2 = [long("run-flow-insp-slot",
        addState?.error || addState?.notice || (d.isPair
          ? `${d.nextIds.join("와 ")}를 1:1 짝으로 함께 실행합니다`
          : `${d.nextIds[0]} 인스턴스를 이 런에 추가합니다`),
        addState?.error ? t.ansi1 : t.foreground, 11)];
      line3 = [long("run-flow-insp-slot2", `현재 ${d.count}개 실행 중 · 역할당 최대 ${d.max}개 (런 전체 최대 ${MAX_TOTAL_ROLES}개)`, t.dim, 10.5)];
    } else if (d?.kind === "vacant") {
      const addState = this.flowAddState?.nodeId === sel.id ? this.flowAddState : null;
      const repairId = d.launchRoleId ?? d.roleId;
      const runHasServers = Boolean((this.runPresets.get(d.runId) ?? fallbackPresets?.[d.presetId])?.hasServers || runById.get(d.runId)?.servers?.length);
      const canRepair = Boolean(d.presetId && d.cwd);
      line1 = [
        bold(d.roleId), mono("미실행 · 빈 짝", t.dim), div().flex_1(),
        canRepair && chip("run-flow-vacant-add", this.flowAdding ? "복구 중…" : `+ ${repairId} (1:1 복구)`,
          (_e, cx) => this.addRoleFromFlow({
            nodeId: sel.id, runId: d.runId, presetId: d.presetId, cwd: d.cwd,
            roleId: repairId, noPair: true, withServers: Boolean(d.template?.ownServer && runHasServers),
          }, cx),
          `빠진 1:1 짝 ${repairId}만 #${d.runId} 런에 추가합니다`),
      ];
      line2 = [long("run-flow-insp-vacant",
        addState?.error || addState?.notice || `같은 레인의 짝 역할이 실행 중이지만 ${d.roleId}가 없습니다. 짝이 없으면 슬라이스가 정산되지 않습니다.`,
        addState?.error ? t.ansi1 : t.foreground, 11)];
      line3 = [long("run-flow-insp-vacant2", canRepair ? "위 버튼으로 빠진 짝만 복구할 수 있습니다" : "프리셋·작업 경로 정보가 없어 자동 복구할 수 없습니다", t.dim, 10.5)];
    } else if (d?.kind === "po") {
      const poModelStr = d.harness ? [d.harness.name, compactModel(d.harness)].filter(Boolean).join(" · ") : d.program;
      line1 = [
        flowGlyph(ft, d.alive ? d.status : "none", 0.9), bold(parent === null ? "No parent" : d.alive ? "PO" : "PO (종료됨)"),
        parent && mono(parent),
        poModelStr && mono(poModelStr),
        d.turn != null && mono(`turn ${d.turn}`, t.dim),
        parentTerm?.cwd && mono(shortPath(parentTerm.cwd), t.dim), div().flex_1(),
        d.alive && chip("run-flow-focus", "포커스 ↗", () => focus(parent), `PO (${parent}) 터미널로 이동`),
        toggleBtn,
      ];
      line2 = [long("run-flow-insp-po", [
        `run ${summary.runs}`, summary.subAgents && `직접 세션/프로세스 ${summary.subAgents}`, d.needs && `확인 필요 ${d.needs}`,
        summary.fixing && `수정 중 ${summary.fixing}`, `작업 중 ${summary.working}`, d.name,
      ].filter(Boolean).join(" · "), t.foreground, 11)];
      line3 = [long("run-flow-insp-po2", parentTerm?.title || d.harness?.commandText || "노드를 클릭하면 슬라이스·판정·최근 이벤트 로그를 자세히 볼 수 있습니다", t.dim, 10.5)];
      if (this.inspectorExpanded) {
        drawer = [
          d.harness?.commandText && drawerLine("cmd", d.harness.commandText, t.foreground),
          parentTerm?.cwd && drawerLine("cwd", parentTerm.cwd, t.dim),
          ...(graph.humanItems ?? []).map(item => drawerLine("human", `#${item.runId} ${item.id} [${item.category}] ${item.summary}${item.impact ? ` (보류: ${item.impact})` : ""}`, ft.blockedStroke)),
          ...(d.orphanedNeeds ?? []).map(o => drawerLine("orphan", `#${o.runId} ${o.slice.id} (${o.slice.owner} 종료됨) — ${o.slice.blockedReason || "확인 필요"}`, ft.blockedStroke)),
        ].filter(Boolean);
      }
    } else {
      const allEvs = sortEventsDesc(runs.flatMap(r => this.sliceBoards.get(r.runId)?.recentEvents ?? []));
      const latestEvs = allEvs.slice(0, 2).map(fmtEvent).join("   |   ");
      line1 = [
        div().text_size(11.5).text_color(t.foreground).child([
          `${summary.working} working`, summary.need && `${summary.need} 확인 필요`, summary.fixing && `${summary.fixing} 수정 중`, `${summary.idle} idle`,
        ].filter(Boolean).join(" · ")),
        this.flowLastToast && badge(t, this.flowLastToast, t.ansi2),
        div().flex_1(),
        toggleBtn,
      ];
      const hasLiveBundle = (graph.lanes ?? []).some(l => l.kind === "bundle");
      line2 = [div().text_size(10.5).text_color(t.dim).child(
        `── 이어받기 · #k 탭 = 복제 · 붙은 카드 = 1:1 짝${hasLiveBundle ? " · 점선 테두리 = 함께 복제" : ""} · 레일 = 공용 검토 · ◌ 작업 중 · ! 확인 필요 · 더블클릭: 포커스`)];
      line3 = [long("run-flow-insp-recent", latestEvs || "최근 슬라이스 이벤트가 여기에 표시됩니다", t.dim, 10.5)];
      if (this.inspectorExpanded) {
        drawer = allEvs.length
          ? allEvs.slice(0, 6).map(ev => drawerLine("event", fmtEvent(ev), t.dim))
          : [drawerLine("info", "기록된 events.jsonl 이벤트가 없습니다.", t.dim)];
      }
    }
    const operatorSlices = parent === null
      ? runs.flatMap(r => (this.sliceBoards.get(r.runId)?.needsHuman ?? []).map(sl => ({
        ...sl,
        runId: r.runId,
        ownerAddress: r.roles.find(x => x.id === sl.owner)?.address ?? null,
      })))
      : [];
    const humanListItems = graph.humanItems ?? [];
    const totalHumanListCount = humanListItems.length + operatorSlices.length;
    const extraBlockedCount = Math.max(0, summary.need - totalHumanListCount);
    const showRightPanel = humanPanelOpen;
    const renderRightHumanPanel = () => v_flex().id("run-flow-human-panel")
      .w(288).h_full().flex_none().min_h(0).bg(t.chrome)
      .border_l(1).border_color(t.border)
      .on_mouse_down("left", stop)
      .child(h_flex().flex_none().h(32).px(12).gap(6).items_center().min_w(0)
        .border_b(1).border_color(t.border)
        .child(div().flex_1().min_w(0).truncate().text_size(11.5).font_semibold()
          .text_color(totalHumanListCount > 0 ? t.ansi3 : t.foreground).child("사람 확인 필요"))
        .when(totalHumanListCount > 0, el => el.child(badge(t, String(totalHumanListCount), t.ansi3))))
      .when(Boolean(this.humanError), el => el.child(div().flex_none().mx(10).mt(8).px(8).py(6).rounded(6).bg(t.background)
        .border_1().border_color(t.ansi1).whitespace_normal().text_size(10.5).text_color(t.ansi1).child(this.humanError)))
      .child(v_flex().id("run-flow-human-list").flex_1().min_h(0).overflow_y_scrollbar().p(10).gap(8)
        .when(totalHumanListCount === 0, el => el.child(v_flex().gap(4).p(10).rounded(6).bg(t.background).border_1().border_color(t.border)
          .child(div().text_size(11).font_semibold().text_color(t.muted).child("대기 중인 항목 없음"))
          .child(div().whitespace_normal().text_size(10.5).line_height("15px").text_color(t.dim)
            .child("로그인·권한·시크릿·결정 등 직접 조치가 필요한 막힘이 생기면, PO가 다른 일을 진행해도 여기에 계속 쌓입니다."))))
        .children(humanListItems.map(item => {
          const roleNodeId = item.from && item.from !== "parent" ? `${item.runId}/${item.from}` : null;
          const canJumpNode = Boolean(roleNodeId && this.flow?.layout?.node?.(roleNodeId));
          return this.renderHumanItemCard(t, ft, item, {
            prefix: "flow-human",
            runId: item.runId,
            showRunTag: runs.length > 1 || Boolean(item.ended),
            focusAddr: item.ownerAddress,
            onFocus: focus,
            onSelectNode: canJumpNode ? (_e, cx) => {
              this.flow?.select(roleNodeId);
              this.flow?.centerOn(roleNodeId);
              cx.notify();
            } : null,
            notifyParent: Boolean(parent && parentTerm),
            stopMouse: true,
          });
        }))
        .children(operatorSlices.map(sl => {
          const reason = sl.blockedReason === "round-cap"
            ? "라운드 상한 도달 — PO/사람 개입 필요"
            : (sl.blockedReason || "운영자 확인 필요");
          const nodeId = `${sl.runId}/${sl.owner}`;
          return v_flex().id(`flow-human-slice-${sl.runId}-${sl.id}`).gap(4).p(7).rounded(6).bg(t.background)
            .border_1().border_color(t.ansi3)
            .child(h_flex().gap(4).items_center().min_w(0)
              .child(badge(t, sl.round ? `${sl.lineage} r${sl.round}` : sl.lineage, t.ansi3))
              .child(div().flex_none().text_size(11).font_semibold().text_color(t.foreground).child(sl.owner))
              .when(runs.length > 1, r => r.child(div().flex_none().font_family(ft.mono).text_size(9.5).text_color(t.dim).child(`#${sl.runId}`)))
              .child(div().flex_1())
              .when(Boolean(sl.ownerAddress), r => r.child(Button.new(`flow-human-slice-focus-${sl.runId}-${sl.id}`)
                .flex().flex_none().h(18).px(5).items_center().rounded(4).bg(t.selected).border_1().border_color(t.border)
                .text_size(10).text_color(t.muted).cursor_pointer().hover(s => s.bg(t.hover).text_color(t.foreground))
                .on_mouse_down("left", stop)
                .on_click((_e, cx) => {
                  if (this.flow?.layout?.node?.(nodeId)) {
                    this.flow.select(nodeId);
                    this.flow.centerOn(nodeId);
                    cx.notify();
                  }
                  focus(sl.ownerAddress);
                })
                .child("↗"))))
            .child(div().w_full().min_w(0).whitespace_normal().text_size(11).line_height("15px").text_color(t.ansi3).child(reason))
            .when(Boolean(sl.summary), el => el.child(div().w_full().min_w(0).whitespace_normal().text_size(10.5).line_height("14px").text_color(t.muted).child(sl.summary)));
        })));
    const headerTitle = parent === null
      ? "흐름 · No parent"
      : ["흐름", parentName, parent, poSplit.model && `${poSplit.model}${poSplit.effort ? ` ${poSplit.effort}` : ""}`].filter(Boolean).join(" · ");
    const canSwitchParent = allParentGroups.length > 1;
    return v_flex().id("run-flow-window").when(Boolean(this.focusHandle), el => el.track_focus(this.focusHandle))
      .on_key_down((e, cx) => {
        if (e.key === "escape") {
          cx.stop_propagation();
          if (this.parentMenuOpen) {
            this.parentMenuOpen = false;
            cx.notify();
          } else {
            closeOverlay(p.overlay);
          }
        }
      })
      .relative().size_full().min_h(0).bg(t.popover).text_color(t.foreground).text_size(13)
      .child(h_flex().flex_none().h(34).px(12).gap(8).items_center().border_b(1).border_color(t.border)
        .child(Button.new("run-flow-parent-switch").flex().flex_1().min_w(0).h(24).px(6).gap(6).items_center().rounded(5)
          .on_mouse_down("left", stop)
          .when(canSwitchParent, el => el.cursor_pointer().hover(s => s.bg(ft.hover)).on_click((_e, cx) => {
            this.parentMenuOpen = !this.parentMenuOpen;
            cx.notify();
          }))
          .child(div().flex_1().min_w(0).truncate().text_size(12).font_semibold().child(headerTitle))
          .when(canSwitchParent, el => el.child(div().flex_none().text_size(10).text_color(t.dim).child(this.parentMenuOpen ? "▴" : "▾"))))
        .child(Button.new("run-flow-human-toggle").flex().flex_none().h(22).px(7).gap(4).items_center().rounded(6)
          .border_1().border_color(totalHumanListCount > 0 ? t.ansi3 : humanPanelOpen ? t.input : t.border)
          .bg(humanPanelOpen ? t.selected : t.background)
          .text_size(11).text_color(totalHumanListCount > 0 ? t.ansi3 : t.muted)
          .when(totalHumanListCount > 0, el => el.font_semibold())
          .cursor_pointer().hover(s => s.bg(t.hover))
          .tooltip("우측 사람 확인 필요 사이드바 열기/닫기")
          .on_mouse_down("left", stop)
          .on_click((_e, cx) => {
            this.humanPanelOpen = !humanPanelOpen;
            cx.notify();
          })
          .child(totalHumanListCount > 0 ? `사람 확인 ${totalHumanListCount}` : "사람 확인"))
        .when(extraBlockedCount > 0, el => el.child(badge(t, `차단 ${extraBlockedCount}`, t.ansi3)))
        .when(summary.working > 0, el => el.child(badge(t, `▶ ${summary.working}`, t.foreground)))
        .child(div().flex_none().text_size(11).text_color(t.dim).child(`${summary.runs} ${summary.runs === 1 ? "run" : "runs"}${summary.subAgents ? ` · +${summary.subAgents}` : ""}`))
        .child(action(t, "run-flow-close", "Close", () => closeOverlay(p.overlay)).h(24).on_mouse_down("left", stop)))
      .child(h_flex().items_stretch().flex_1().min_h(0)
        .child(v_flex().flex_1().h_full().min_w(0).min_h(0).p(12).gap(10)
          .child(empty
            ? div().flex_1().flex().items_center().justify_center().text_size(12.5).text_color(t.dim).child("이 PO 아래 실행 중인 팀이나 서브세션이 없습니다")
            : canvas)
          .when(!empty, el => el.child(this.flowInspector(t, ft, [line1, line2, line3], { height: 78, drawer }))))
        .when(showRightPanel, el => el.child(renderRightHumanPanel())))
      .when(this.parentMenuOpen && canSwitchParent, el => {
        const contentH = allParentGroups.length * 26 + Math.max(0, allParentGroups.length - 1) * 2 + 12;
        const popoverH = Math.min(320, contentH);
        return el.child(div().id("run-flow-po-backdrop")
          .absolute().top(34).left_0().right_0().bottom_0()
          .on_mouse_down("left", (_e, cx) => {
            cx.stop_propagation();
            this.parentMenuOpen = false;
            cx.notify();
          })
          .on_scroll_wheel(stop)
          .child(div().id("run-flow-po-popover").absolute().left(12).top(4).w(480).h(popoverH)
            .rounded(8).bg(ft.card).border_1().border_color(ft.hairStrong).shadow_lg().overflow_hidden()
            .on_mouse_down("left", stop)
            .on_scroll_wheel(stop)
            .child(v_flex().id("run-flow-po-list").absolute().inset_0().overflow_y_scroll()
              .child(v_flex().flex_none().w_full().min_w(0).p(5).gap(2)
                .children(allParentGroups.map(pg => {
                  const pTerm = pg.parent ? liveByAddr.get(pg.parent) : null;
                  const pH = describeTerminalHarness(pTerm);
                  const pSp = splitModelEffort(pH);
                  const pName = terminalDisplayName(pTerm, { paneByTerm, tabById });
                  const lbl = pg.parent === null ? "No parent"
                    : [pName || "parent", pg.parent, pSp.model && `${pSp.model}${pSp.effort ? ` ${pSp.effort}` : ""}`].filter(Boolean).join(" · ");
                  const active = (pg.parent ?? null) === parent;
                  return Button.new(`run-flow-po-opt-${pg.key}`).flex().flex_none().w_full().min_w(0).h(26).px(8).gap(6).items_center().rounded(5)
                    .bg(active ? t.selected : ft.card).text_size(11.5).text_color(t.foreground).when(active, b => b.font_semibold())
                    .cursor_pointer().hover(s => s.bg(active ? t.selected : ft.hover))
                    .on_click((_e, cx) => {
                      this.activeParent = pg.parent ?? null;
                      this.parentMenuOpen = false;
                      this.flow?.select(null);
                      cx.notify();
                    })
                    .child(div().flex_1().min_w(0).truncate().child(lbl))
                    .child(div().flex_none().font_family(ft.mono).text_size(10).text_color(t.dim).child(`${pg.runs.length}r${pg.subCount ? ` · +${pg.subCount} sub` : ""}`))
                    .when(active, b => b.child(div().flex_none().text_size(11).text_color(t.ansi2).child("✓")));
                }))))
            .when(contentH > popoverH, pop => pop.child(Scrollbar.vertical("run-flow-po-list").absolute().inset_0()))));
      });
  }

  renderLaunchDialog(t, p, cx) {
    const selectedSet = new Set(p.selectedRoles ?? []);
    const presetRoles = (p.preset?.roles ?? []).filter(r => selectedSet.has(r.id));
    const roleCounts = p.roleCounts ?? {};
    const harnesses = this.launchHarnesses ?? [];
    const catalog = this.launchCatalog ?? {};
    const enabledH = this.launchEnabledHarnesses ?? new Set();
    const enabledM = this.launchEnabledModels ?? new Set();
    const preview = previewLaunchModels({
      roles: presetRoles, allRoles: p.preset?.roles ?? [], routesDoc: p.routesDoc, catalog,
      enabledHarnesses: enabledH, enabledModels: enabledM, describeCommand: describeRoleCommand,
    });
    const countOf = role => {
      const anchor = pairAnchorOf(role);
      if (anchor && selectedSet.has(anchor)) return Number(roleCounts[anchor] ?? 1);
      return Number(roleCounts[role.id] ?? 1);
    };
    const totalInstances = presetRoles.reduce((sum, r) => sum + countOf(r), 0);
    const canConfirm = !this.busy && preview.hasValidPool && preview.errorCount === 0 && presetRoles.length > 0;
    const modelChipText = h => {
      const sp = splitModelEffort(h);
      return [sp.model, sp.effort].filter(Boolean).join(" ") || h.name;
    };
    return v_flex().id("launch-modal").when(Boolean(this.focusHandle), el => el.track_focus(this.focusHandle))
      .on_key_down(e => {
        if (e.key === "escape" && !this.busy) closeOverlay(p.overlay);
      })
      .size_full().min_h(0).p(16).gap(10).bg(t.popover).text_color(t.foreground).text_size(13)
      .child(h_flex().gap(8).items_center().flex_none()
        .child(v_flex().flex_1().min_w(0).gap(2)
          .child(div().text_size(15).font_semibold().truncate().child(`Launch · ${p.presetName || p.presetId}`))
          .child(div().text_size(11).text_color(t.dim).truncate().child(
            `${totalInstances} ${totalInstances === 1 ? "role" : "roles"}${p.parentLabel ? ` · Parent: ${p.parentLabel}` : ""}${p.withServers ? " · +Servers" : ""}`)))
        .when(preview.isRestricted, el => el.child(action(t, "launch-reset-models", "전체 선택", (_e, cx) => {
          this.launchEnabledHarnesses = new Set(harnesses.map(h => h.id));
          this.launchEnabledModels = new Set(Object.keys(catalog));
          this.error = null;
          cx.notify();
        }, { disabled: Boolean(this.busy) }))))
      .when(harnesses.length > 0, box => box
        .child(card(t).flex_none().p(10).gap(8)
          .child(h_flex().gap(6).items_center()
            .child(caption(t, "Runners"))
            .child(div().text_size(10.5).text_color(t.dim).child("해제한 runner의 모델은 아래에서 비활성화됩니다")))
          .child(chips().gap(6).children(harnesses.map(h => {
            const on = enabledH.has(h.id);
            return Button.new(`launch-harness-${h.id}`).flex().flex_none().h(26).px(8).gap(6).items_center().rounded(6)
              .bg(on ? t.selected : t.background).border_1().border_color(on ? t.input : t.border).disabled(Boolean(this.busy))
              .when(!this.busy, el => el.cursor_pointer().hover(s => s.bg(on ? t.selected : t.hover)).on_click((_e, cx) => {
                if (on) enabledH.delete(h.id);
                else enabledH.add(h.id);
                this.error = null;
                cx.notify();
              }))
              .child(div().size(13).flex().flex_none().items_center().justify_center().rounded(3)
                .border_1().border_color(on ? t.solid : t.input).bg(on ? t.solid : t.background)
                .text_size(9.5).font_bold().text_color(t.solid_foreground).child(on ? "✓" : ""))
              .when(Boolean(h.icon), el => el.child(harnessIcon(h.icon, 12, on ? t.foreground : t.dim)))
              .child(div().text_size(11.5).when(on, el => el.font_semibold()).text_color(on ? t.foreground : t.muted).child(h.label));
          })))
          .child(div().h(1).w_full().bg(t.border))
          .child(caption(t, "Models"))
          .child(v_flex().id("launch-models-list").max_h(168).overflow_y_scrollbar().gap(5).children(harnesses.map(h => {
            const hOn = enabledH.has(h.id);
            return h_flex().gap(6).items_center().flex_wrap()
              .child(div().w(68).flex_none().text_size(10.5).text_color(hOn ? t.muted : t.dim).truncate().child(h.label))
              .children(h.models.map(m => {
                const checked = hOn && (enabledM.has(m.key) || enabledM.has(m.id));
                return checkbox(t, `launch-model-${h.id}-${m.id}`, m.id, checked, (_e, cx) => {
                  if (!hOn) return;
                  if (enabledM.has(m.key) || enabledM.has(m.id)) {
                    enabledM.delete(m.key);
                    enabledM.delete(m.id);
                  } else {
                    enabledM.add(m.key);
                  }
                  this.error = null;
                  cx.notify();
                }, null, Boolean(this.busy || !hOn));
              }));
          })))
          .when(!preview.hasValidPool, el => el.child(div().text_size(11).text_color(t.ansi1).child("최소 1개 이상의 Runner와 Model을 선택하세요.")))))
      .child(h_flex().flex_none().px(10).py(7).rounded(8).bg(t.chrome).border_1().border_color(t.border).items_center().gap(6)
        .child(checkbox(t, "launch-dynamic-models", "Dynamic models", Boolean(p.parent && this.launchDynamicModels), (_e, cx) => {
          if (!p.parent) return;
          this.launchDynamicModels = !this.launchDynamicModels;
          try { localStorage.setItem(DYNAMIC_MODELS_KEY, String(this.launchDynamicModels)); } catch { /* Ignore unavailable storage. */ }
          cx.notify();
        }, p.parent ? "실행 중 특정 모델/제공사 할당량을 다 쓰면 PO가 fallback 모델로 교체하고 미결 슬라이스·검토를 인계합니다." : "Parent(PO)가 있는 실행에서만 사용할 수 있습니다.", Boolean(this.busy || !p.parent)))
        .child(div().flex_1().min_w(0).truncate().text_size(11).text_color(t.dim).child(p.parent
          ? "할당량 소진 시 PO가 fallback 모델로 교체 후 미결 작업 인계"
          : "Parent(PO)가 있는 실행에서만 사용할 수 있습니다")))
      .child(v_flex().flex_1().min_h(0).gap(5)
        .child(h_flex().gap(6).items_center().flex_none()
          .child(caption(t, `실행 예정 역할 (${preview.entries.length})`))
          .when(preview.changedCount > 0, el => el.child(badge(t, `임시 대체 ${preview.changedCount}`, t.ansi4))))
        .child(v_flex().id("launch-role-preview").flex_1().min_h(0).overflow_y_scrollbar().gap(4).pr(2)
          .children(preview.entries.map(({ role, result, originalHarness, resolvedHarness }) => {
            const cnt = countOf(role);
            const origText = modelChipText(originalHarness);
            const nextText = modelChipText(resolvedHarness);
            return v_flex().gap(2).px(8).py(6).rounded(6).bg(t.chrome).border_1()
              .border_color(result.error ? t.ansi1 : result.replaced ? t.input : t.border)
              .child(h_flex().gap(6).items_center().min_w(0)
                .child(div().flex_none().font_semibold().text_size(12).child(cnt > 1 ? `${role.id} ×${cnt}` : role.id))
                .child(div().flex_1().min_w(0).truncate().text_size(11).text_color(t.dim).child(role.title || ""))
                .when(Boolean(result.error), el => el.child(badge(t, result.error, t.ansi1)))
                .when(!result.error && result.replaced, el => el
                  .child(div().flex_none().text_size(10.5).text_color(t.dim).child(origText))
                  .child(div().flex_none().text_size(10.5).text_color(t.ansi4).child("→"))
                  .child(h_flex().flex_none().items_center().gap(4).rounded(6).px(6).py(1).bg(t.selected)
                    .when(Boolean(resolvedHarness.icon), i => i.child(harnessIcon(resolvedHarness.icon, 11, t.foreground)))
                    .child(div().text_size(11).font_semibold().text_color(t.foreground).child(nextText))))
                .when(!result.error && !result.replaced, el => el
                  .child(h_flex().flex_none().items_center().gap(4).rounded(6).px(6).py(1).bg(t.background)
                    .when(Boolean(originalHarness.icon), i => i.child(harnessIcon(originalHarness.icon, 11, t.muted)))
                    .child(div().text_size(11).text_color(t.muted).child(origText)))))
              .when(Boolean(result.note), el => el.child(div().text_size(10.5).text_color(t.ansi3).child(`⚠ ${result.note}`)));
          }))))
      .when(Boolean(this.error), el => el.child(v_flex().id("launch-modal-errors").flex_none().max_h(64).overflow_y_scrollbar().gap(2)
        .children(this.error.split("\n").map(line => div().text_size(11.5).text_color(t.ansi1).child(line)))))
      .child(h_flex().gap(8).items_center().flex_none()
        .child(div().flex_1().min_w(0).truncate().text_size(11).text_color(t.dim).child(
          preview.errorCount > 0 ? "대체 불가 역할이 있습니다."
            : preview.changedCount > 0 ? `${preview.changedCount}개 역할이 임시 fallback 모델로 실행됩니다.`
              : "기본 모델 그대로 실행됩니다."))
        .child(action(t, "launch-cancel", "Cancel", () => closeOverlay(p.overlay), { disabled: Boolean(this.busy) }))
        .child(action(t, "launch-confirm", this.busy ? "Launching…" : (totalInstances > 1 ? `Launch (${totalInstances})` : "Launch"),
          (_e, cx) => this.confirmLaunchInDialog(p, preview, cx), { primary: true, disabled: !canConfirm })));
  }

  dialog(t, p, cx) {
    if (p.dialog === "launch") return this.renderLaunchDialog(t, p, cx);
    if (p.dialog === "flow") return this.renderFlowDialog(t, p, cx);
    if (p.dialog === "run-flow") return this.renderRunFlowWindow(t, p, cx);
    if (p.dialog === "confirm-remove-overlay") {
      const plan = this.removePlan;
      const entries = plan?.entries ?? [];
      const extra = Math.max(0, entries.length - 5);
      const files = [...entries.slice(0, 5).map(entry => entry.path),
        ...(extra ? [`+${extra}${plan?.truncated ? "+" : ""}`] : plan?.truncated ? ["…"] : [])].join(" · ");
      const size = (plan?.bytes ?? 0) < 1024 ? `${plan?.bytes ?? 0} B` : `${((plan?.bytes ?? 0) / 1024).toFixed(1)} KB`;
      return v_flex().size_full().min_h(0).p(16).gap(10).bg(t.popover).text_color(t.foreground).text_size(13)
        .child(div().text_size(15).font_semibold().truncate().child(`Remove project override · ${p.name || p.id}?`))
        .child(div().text_size(11).text_color(t.dim).truncate().child(plan?.dir ?? p.plan.dir))
        .when(Boolean(plan), el => el.child(meta(t, `파일 ${plan.fileCount}개 · ${size}${plan.summary ? ` · 설정 변경 ${plan.summary.count}건` : ""}`)))
        .when(Boolean(files), el => el.child(div().text_size(11).line_height("16px").text_color(t.muted).child(files)))
        .child(div().text_size(11.5).line_height("16px").text_color(t.dim).child("전역 프리셋은 그대로입니다. 커밋하지 않은 파일은 복구할 수 없습니다."))
        .when(Boolean(this.error), el => el.child(v_flex().id("remove-overlay-errors").max_h(64).overflow_y_scrollbar()
          .children(this.error.split("\n").map(line => div().text_size(11.5).text_color(t.ansi1).child(line)))))
        .child(div().flex_1())
        .child(h_flex().gap(8).justify_end().flex_none()
          .child(action(t, "cancel-remove-overlay", "Cancel", () => closeOverlay(p.overlay), { disabled: Boolean(this.busy) }))
          .when(Boolean(plan?.configPlanSha), el => el.child(action(t, "reset-overlay-config", "Reset config only", (_e, cx) => this.removeOverlayInDialog("config", cx), { disabled: Boolean(this.busy) })))
          .child(action(t, "remove-overlay-all", this.busy ? "Working…" : this.confirmRemoveOverlay ? "Confirm remove" : "Remove all",
            (_e, cx) => this.removeOverlayInDialog("all", cx),
            { danger: true, selected: Boolean(this.confirmRemoveOverlay), disabled: Boolean(this.busy || !plan?.planSha) })));
    }
    if (p.dialog === "edit-agent") {
      const candidates = p.syncCandidates ?? [];
      const targetLabel = candidates.find(c => c.address === this.syncTarget)?.label || "활성 에이전트 없음";
      return v_flex().size_full().min_h(0).p(16).gap(10).bg(t.popover).text_color(t.foreground).text_size(13)
        .child(h_flex().gap(8).items_center().flex_none()
          .child(div().text_size(15).font_semibold().truncate().child(`Edit preset · ${p.presetName || p.presetId}`))
          .child(div().flex_1())
          .child(action(t, "edit-agent-target", `${targetLabel}${candidates.length > 1 ? " ↻" : ""}`, (_e, cx) => {
            if (candidates.length < 2) return;
            const i = candidates.findIndex(c => c.address === this.syncTarget);
            this.syncTarget = candidates[(i + 1) % candidates.length].address;
            cx.notify();
          }, { disabled: candidates.length <= 1 })))
        .child(h_flex().gap(6).items_center()
          .child(caption(t, "대상"))
          .child(action(t, "edit-scope-global", "Global", (_e, cx) => { this.editScope = "global"; cx.notify(); },
            { selected: this.editScope === "global", disabled: Boolean(this.syncing) }))
          .child(action(t, "edit-scope-project", "Project", (_e, cx) => { this.editScope = "project"; cx.notify(); },
            { selected: this.editScope === "project", disabled: Boolean(this.syncing || !p.projectRoot) })))
        .child(div().text_size(11).line_height("16px").text_color(t.dim).truncate().child(this.editScope === "project"
          ? `${p.overlayDir}/ · 이 프로젝트에만 적용${p.overlayState === "none" ? " · 새로 생성" : ""}`
          : p.presetsDir ? `${p.presetsDir.replace(/\/+$/, "")}/${p.presetId}.json · 모든 프로젝트에 적용` : "전역 저장소 경로를 확인하지 못했습니다."))
        .child(Input.new(this.agentPromptInput).h(32).w_full().px(8).rounded(6).border_1().border_color(t.input).bg(t.background).text_color(t.foreground))
        .when(Boolean(this.syncNotice), el => el.child(div().text_size(11.5).text_color(t.ansi2).child(this.syncNotice)))
        .when(Boolean(this.error), el => el.child(div().text_size(12).text_color(t.ansi1).child(this.error)))
        .child(div().flex_1())
        .child(h_flex().gap(8).justify_end().flex_none()
          .child(action(t, "cancel", "Close", () => closeOverlay(p.overlay), { disabled: Boolean(this.syncing) }))
          .child(action(t, "send-edit-agent", this.syncing ? "Sending…" : "Send", (_e, cx) => this.sendPresetEdit(cx),
            { primary: true, disabled: Boolean(this.syncing || !this.syncTarget || !p.presetsDir) })));
    }
    const edit = p.dialog === "edit", routes = p.dialog === "routes", stop = p.dialog === "confirm-stop";
    const editing = edit || routes;
    const editForm = edit && this.editMode === "form";
    const editJson = edit && this.editMode !== "form";
    const collected = routes && this.modelsSection === "collected";
    const machine = routes && this.modelsSection === "machine";
    const title = routes ? "Models" : edit ? (p.isNew ? "New preset" : this.scope === "project" ? "Edit preset · Project" : "Edit preset") : stop ? `Stop run #${p.id}?` : `Delete ${p.id}?`;
    const detail = collected
      ? "수집된 모델 프로파일(_models.md). 아래 입력으로 포커스된 에이전트에게 새 모델 조사·동기화를 바로 요청할 수 있습니다."
      : machine ? `이 컴퓨터 전용 로컬 설정(${p.machinePath || "~/.config/hc-team/machine.json"}). 에이전트 실행 경로·환경을 머신별로 분리합니다.`
        : routes ? "프리셋 역할들이 공통으로 참조하는 에이전트별 모델 라우팅(_routes.json)."
          : edit && this.scope === "project" ? `프로젝트 오버라이드 편집 · 전역과 다른 부분만 docs/agent-presets/${this.origId}/preset.json에 저장`
            : editForm ? `전역 프리셋 편집 · 역할별 모델과 병렬/Worktree/서버 옵션을 체크박스로 설정합니다. (owns·checkpoints 등 고급 필드는 JSON 탭)${p.overlay?.state === "config" ? ` 이 프로젝트는 override ${p.overlay.summary?.count ?? 0}건이 우선 적용됩니다.` : ""}`
            : editJson ? `전역 프리셋 JSON입니다. 각 role의 command를 수정하면 해당 역할만의 모델로 저장되고, 그대로 두거나 지우면 route의 공통 모델을 따릅니다.${p.overlay?.state === "config" ? ` 이 프로젝트는 override ${p.overlay.summary?.count ?? 0}건이 우선 적용됩니다.` : ""}`
              : stop ? "This ends all live role and server terminals in this run, including any still working."
                : "This removes the global preset. Project docs and running sessions are not removed.";
    const label = editing ? "Save" : stop ? "Stop run" : "Delete preset";
    const candidates = p.syncCandidates ?? [];
    const targetLabel = candidates.find(c => c.address === this.syncTarget)?.label || "활성 에이전트 없음";
    const sectionTab = (id, text) => action(t, `models-sec-${id}`, text, (_e, cx) => {
      this.modelsSection = id;
      this.error = null;
      this.syncNotice = null;
      cx.notify();
    }, { selected: this.modelsSection === id }).when(this.modelsSection === id, el => el.border_color(t.working));
    const editModeTab = (mode, text) => action(t, `edit-mode-${mode}`, text, (_e, cx) => this.switchEditMode(mode, p, cx),
      { selected: this.editMode === mode }).when(this.editMode === mode, el => el.border_color(t.working));
    return v_flex().size_full().min_h(0).p(16).gap(10).bg(t.popover).text_color(t.foreground).text_size(13)
      .child(h_flex().gap(8).items_center().flex_none()
        .child(div().text_size(16).font_semibold().child(title))
        .when(edit, el => el.child(h_flex().gap(4).p(2).rounded(8).bg(t.chrome)
          .child(editModeTab("form", "Form"))
          .child(editModeTab("json", "JSON"))))
        .when(edit, el => el.child(action(t, "edit-open-flow", "흐름도", () => {
          const rawPreset = this.editMode === "form"
            ? this.readFormPreset()
            : (() => { try { return JSON.parse(this.editor.value()); } catch { return p.preset; } })();
          const previewPreset = preparePresetForEdit(rawPreset, p.routes ?? {}).doc ?? rawPreset;
          this.openFlowDiagram(previewPreset);
        })))
        .when(routes, el => el.child(h_flex().gap(4).p(2).rounded(8).bg(t.chrome)
          .child(sectionTab("routes", "공통 역할 모델"))
          .child(sectionTab("collected", "수집된 모델"))
          .child(sectionTab("machine", "이 머신"))))
        .child(div().flex_1())
        .when(routes && !machine && Boolean(p.doc.reviewed), el => el.child(div().text_size(10.5).text_color(t.dim).child(p.doc.reviewed))))
      .child(div().text_size(11.5).line_height("16px").text_color(t.dim).child(detail))
      .when(editJson && Object.keys(p.routes ?? {}).length > 0, el => el.child(chips().items_center().flex_none()
        .child(div().text_size(10.5).text_color(t.dim).child("routes:"))
        .children(Object.keys(p.routes).sort().map(name => badge(t, name)))))
      .when(routes && !collected && !machine && !p.routesSha, el => el.child(meta(t, "Run hc-team seed to create _routes.json, then reopen Models.")))
      .when(collected, el => el.child(card(t).p(10).gap(6).flex_none()
        .child(h_flex().gap(8).items_center().min_w(0)
          .child(caption(t, "에이전트 모델 Sync"))
          .child(div().flex_1())
          .child(action(t, "sync-target", `${targetLabel}${candidates.length > 1 ? " ↻" : ""}`, (_e, cx) => {
            if (candidates.length < 2) return;
            const i = candidates.findIndex(c => c.address === this.syncTarget);
            this.syncTarget = candidates[(i + 1) % candidates.length].address;
            cx.notify();
          }, { disabled: candidates.length <= 1 })))
        .child(h_flex().gap(6).items_center()
          .child(Input.new(this.syncInput).flex_1().h(30).px(8).rounded(6).border_1().border_color(t.input).bg(t.background).text_color(t.foreground))
          .child(action(t, "sync-send", this.syncing ? "Sending…" : "Sync", (_e, cx) => this.syncModels(cx),
            { primary: true, disabled: Boolean(this.syncing || !this.syncTarget) })))
        .when(Boolean(this.syncNotice), box => box.child(div().text_size(11.5).text_color(t.ansi2).child(this.syncNotice)))))
      .when(machine, el => el.child(card(t).p(10).gap(6).flex_none()
        .child(h_flex().gap(8).items_center().min_w(0)
          .child(caption(t, "에이전트 머신 세팅"))
          .child(div().flex_1())
          .child(action(t, "machine-target", `${targetLabel}${candidates.length > 1 ? " ↻" : ""}`, (_e, cx) => {
            if (candidates.length < 2) return;
            const i = candidates.findIndex(c => c.address === this.syncTarget);
            this.syncTarget = candidates[(i + 1) % candidates.length].address;
            cx.notify();
          }, { disabled: candidates.length <= 1 }))
          .child(action(t, "machine-setup", this.syncing ? "Sending…" : "에이전트로 세팅", (_e, cx) => this.setupMachineWithAgent(cx),
            { primary: true, disabled: Boolean(this.syncing || !this.syncTarget) })))
        .when(Boolean(p.machineExecutables?.length), box => box.child(chips().children(p.machineExecutables.map(row =>
          badge(t, `${row.name}: ${row.ok ? row.source : "missing"}`, row.ok ? t.ansi2 : t.ansi1)))))
        .when(Boolean(this.syncNotice), box => box.child(div().text_size(11.5).text_color(t.ansi2).child(this.syncNotice)))))
      .when(editForm, el => el.child(this.renderEditForm(t, p)))
      .when((editJson || routes) && !collected && !machine, el => el.child(Editor.new(this.editor).flex_1().min_h(0).border_1().border_color(t.input).rounded(6)))
      .when(collected, el => el.child(Editor.new(this.modelsEditor).flex_1().min_h(0).border_1().border_color(t.input).rounded(6)))
      .when(machine, el => el.child(Editor.new(this.machineEditor).flex_1().min_h(0).border_1().border_color(t.input).rounded(6)))
      .when(!editing, el => el.child(div().flex_1()))
      .when(Boolean(this.error), el => el.child(v_flex().id("dialog-errors").max_h(96).overflow_y_scrollbar().gap(4)
        .children(this.error.split("\n").map(line => div().text_size(12).text_color(t.ansi1).child(line)))))
      .child(h_flex().gap(8).items_center().flex_none()
        .when(edit && !p.isNew && this.scope !== "project", el => el.child(action(t, "delete-preset",
          this.confirmDeletePreset ? "Delete preset?" : "Delete",
          (_e, cx) => this.deletePresetInDialog(cx),
          { danger: true, selected: Boolean(this.confirmDeletePreset), disabled: Boolean(this.busy || this.syncing) })))
        .child(div().flex_1())
        .child(action(t, "cancel", "Cancel", () => closeOverlay(p.overlay), { disabled: Boolean(this.busy || this.syncing) }))
        .child(action(t, "apply", this.busy ? "Working…" : label, (_e, cx) => this.applyDialog(cx),
          { primary: editing, danger: !editing, disabled: Boolean(this.busy || this.syncing || (routes && !collected && !machine && !p.routesSha)) })));
  }

  launchBar(t, item, space, allPanes, allTerminals) {
    const { candidates, parents, parent } = this.resolveParent(space, allPanes, allTerminals);
    const tabLookup = buildTabLookup(space ? [space] : spaces(), allPanes);
    const chosen = candidates.find(terminal => terminal.address === parent);
    const parentName = terminalDisplayName(chosen, tabLookup);
    const preset = item.preset;
    const roleById = new Map(preset.roles.map(r => [r.id, r]));
    const pairedChildrenOf = anchorId => preset.roles.filter(r => pairAnchorOf(r) === anchorId);
    const effectiveCount = roleId => {
      if (!this.roles.has(roleId)) return 0;
      const anchor = pairAnchorOf(roleById.get(roleId));
      if (anchor && this.roles.has(anchor)) return this.roleCounts.get(anchor) ?? 1;
      return this.roleCounts.get(roleId) ?? 1;
    };
    const totalInstances = [...this.roles].reduce((sum, id) => sum + effectiveCount(id), 0);
    const broken = overlayOf(item).state === "broken";
    const canLaunch = this.roles.size > 0 && totalInstances <= MAX_TOTAL_ROLES && Boolean(this.context.cwd) && !this.launching && !broken;
    const parentMenuOpen = Boolean(this.launchParentMenu) && parents.length > 1;
    const hasOwnServer = preset.roles.some(role => this.roles.has(role.id) && role.ownServer);
    const hasServers = Boolean(preset.servers?.length);
    return card(t)
      .child(h_flex().gap(8).items_center().min_w(0)
        .child(caption(t, "Parent").flex_none())
        .child(action(t, "parent", `${parent ? [parentName, parent].filter(Boolean).join(" · ") : "None (no parent)"}${parents.length > 1 ? (parentMenuOpen ? " ▴" : " ▾") : ""}`, (_e, cx) => {
          this.launchParentMenu = !parentMenuOpen;
          cx.notify();
        }, { selected: parentMenuOpen, disabled: parents.length <= 1 }))
        .when(this.parentOverride === undefined && Boolean(parent), el => el.child(div().flex_none().text_size(10).text_color(t.dim).child("auto"))))
      .when(parentMenuOpen, box => box.child(v_flex().id("launch-parent-menu").max_h(144).overflow_y_scrollbar().p(4).gap(2).rounded(6).bg(t.background).border_1().border_color(t.border)
        .children(parents.map(addr => {
          const info = candidates.find(terminal => terminal.address === addr);
          const label = addr ? [terminalDisplayName(info, tabLookup), addr].filter(Boolean).join(" · ") : "None (no parent)";
          const active = addr === parent;
          return Button.new(`launch-parent-opt-${addr ?? "none"}`).flex().w_full().min_w(0).h(26).px(8).gap(6).items_center().rounded(5)
            .bg(active ? t.selected : t.background).text_size(12).text_color(t.foreground).when(active, btn => btn.font_semibold())
            .cursor_pointer().hover(s => s.bg(active ? t.selected : t.hover))
            .on_click((_e, cx) => {
              this.parentOverride = addr;
              this.launchParentMenu = false;
              cx.notify();
            })
            .child(div().flex_1().min_w(0).truncate().child(label))
            .when(active, btn => btn.child(div().flex_none().text_size(11).text_color(t.ansi2).child("✓")));
        }))))
      .child(caption(t, "Roles to launch"))
      .child(chips().children(preset.roles.map(role => {
        const selected = this.roles.has(role.id);
        const anchorId = pairAnchorOf(role);
        if (anchorId && this.roles.has(anchorId)) {
          const pCount = this.roleCounts.get(anchorId) ?? 1;
          const label = `${selected ? "✓ " : "+ "}${role.id} (1:1${pCount > 1 ? ` ×${pCount}` : ""})`;
          return action(t, `role-select-${role.id}`, label, (_e, cx) => {
            if (selected) this.roles.delete(role.id);
            else if (totalInstances + pCount <= MAX_TOTAL_ROLES) this.roles.add(role.id);
            cx.notify();
          }, { selected });
        }
        const count = selected ? (this.roleCounts.get(role.id) ?? 1) : 0;
        if (!role.scalable) {
          return action(t, `role-select-${role.id}`, `${selected ? "✓ " : "+ "}${role.id}`, (_e, cx) => {
            if (selected) {
              this.roles.delete(role.id);
              this.roleCounts.delete(role.id);
            } else {
              this.roles.add(role.id);
              if (role.ownServer && hasServers) this.withServers = true;
            }
            cx.notify();
          }, { selected });
        }
        const activePaired = pairedChildrenOf(role.id).filter(c => this.roles.has(c.id));
        const unitStep = 1 + activePaired.length;
        const canDec = count > 0;
        const canInc = count < MAX_ROLE_INSTANCES && totalInstances + unitStep <= MAX_TOTAL_ROLES;
        const setCount = (next, cx) => {
          const clamped = Math.max(0, Math.min(MAX_ROLE_INSTANCES, next));
          if (clamped === 0) {
            if (count > 0) this.lastRoleCounts.set(role.id, count);
            this.roles.delete(role.id);
            this.roleCounts.delete(role.id);
          } else {
            this.roles.add(role.id);
            this.roleCounts.set(role.id, clamped);
            this.lastRoleCounts.set(role.id, clamped);
            for (const child of pairedChildrenOf(role.id)) {
              if (child.default !== false) this.roles.add(child.id);
            }
            if (role.ownServer && hasServers) this.withServers = true;
          }
          cx.notify();
        };
        return h_flex().items_center().gap(2).h(28).px(4).rounded(6).border_1()
          .border_color(selected ? t.input : t.border).bg(selected ? t.selected : t.raised)
          .child(Button.new(`role-select-${role.id}`).flex().h(22).px(4).items_center().rounded(4)
            .text_size(12).when(selected, b => b.font_semibold()).text_color(selected ? t.foreground : t.dim)
            .cursor_pointer().hover(s => s.bg(t.hover))
            .on_click((_e, cx) => {
              if (count > 0) setCount(0, cx);
              else {
                const restore = Math.min(this.lastRoleCounts.get(role.id) ?? 1, MAX_TOTAL_ROLES - totalInstances);
                if (restore > 0) setCount(restore, cx);
              }
            })
            .child(selected ? `✓ ${role.id}` : role.id))
          .child(div().w(1).h(14).bg(t.border).mx(2))
          .child(Button.new(`role-dec-${role.id}`).flex().size(22).items_center().justify_center().rounded(4)
            .bg(selected ? t.raised : t.background).text_size(11).text_color(canDec ? t.foreground : t.dim).disabled(!canDec)
            .when(canDec, b => b.cursor_pointer().hover(s => s.bg(t.hover)).on_click((_e, cx) => setCount(count - 1, cx)))
            .child("−"))
          .child(div().px(3).text_size(11.5).when(selected, d => d.font_semibold()).text_color(selected ? t.foreground : t.dim).child(String(count)))
          .child(Button.new(`role-inc-${role.id}`).flex().size(22).items_center().justify_center().rounded(4)
            .bg(selected ? t.raised : t.background).text_size(11).text_color(canInc ? t.foreground : t.dim).disabled(!canInc)
            .when(canInc, b => b.cursor_pointer().hover(s => s.bg(t.hover)).on_click((_e, cx) => setCount(count + 1, cx)))
            .child("+"));
      })))
      .when(hasOwnServer && !hasServers, el => el.child(div().text_size(11).text_color(t.ansi3)
        .child("⚠ 역할별 서버가 켜져 있지만 Servers가 미정의 상태입니다. Edit에서 서버를 추가하세요.")))
      .child(h_flex().gap(6).items_center().flex_wrap()
        .child(action(t, "edit-with-agent", "Edit w/ Agent", () => this.editWithAgent(item, parent, space, allPanes, allTerminals),
          { disabled: !candidates.length || !this.presetsDir }))
        .when(hasServers, el => {
          const srvLabel = hasOwnServer ? "Servers (포트 분리)" : "Servers";
          return el.child(action(t, "servers", `${this.withServers ? "✓ " : "+ "}${srvLabel}`, (_e, cx) => {
            this.withServers = !this.withServers;
            cx.notify();
          }, { selected: this.withServers }));
        })
        .child(div().flex_1())
        .child(action(t, "launch", this.launching ? "Launching…" : (totalInstances > 1 ? `Launch (${totalInstances})` : "Launch"),
          () => this.openLaunchModal(item, parent, space, allPanes, allTerminals), { primary: true, disabled: !canLaunch })))
      .child(div().text_size(10.5).text_color(t.dim).child(parent
        ? "선택된 역할은 즉시 생성되어 팀 해체(Stop) 또는 부모 종료 시까지 상주합니다."
        : "선택된 역할은 즉시 생성되어 팀 해체(Stop) 시까지 상주합니다."))
      .when(broken, el => el.child(meta(t, "프로젝트 override 오류 — 수정하거나 제거 후 실행").text_color(t.ansi1)))
      .when(!this.context.cwd, el => el.child(meta(t, "Launch and project docs require a local project folder.")));
  }

  renderPresets(t, space, allPanes, allTerminals) {
    const entries = sortPresets(this.presets, this.lastUsed);
    const item = entries.find(preset => preset.id === this.selectedId);
    const root = v_flex().flex_1().min_h(0);
    if (this.listError) root.child(div().flex_none().px(12).pt(8).text_size(12).text_color(t.ansi1).child(this.listError));
    if (this.routesError) root.child(meta(t, `Models unavailable · ${this.routesError}`).flex_none().px(12).pt(6));
    if (this.presetErrors.length) root.child(card(t).flex_none().mx(12).mt(8).p(8).gap(4)
      .child(caption(t, `${this.presetErrors.length} preset ${this.presetErrors.length === 1 ? "warning" : "warnings"}`).text_color(t.ansi3))
      .child(v_flex().id("preset-warnings").max_h(72).overflow_y_scrollbar().gap(4)
        .children(this.presetErrors.map(({ id, path, message }) => meta(t, `${id || path || "Preset"}: ${message}`)))));
    if (!this.presets.length) {
      if (this.context.loading || this.listError) {
        return root.child(panelBody("teams-presets")
          .child(meta(t, this.context.loading ? "Loading presets…" : "Could not load presets."))
          .when(!this.context.loading, box => box.child(h_flex().child(action(t, "retry-presets", "Retry", (_e, cx) => {
            this.listError = null;
            this.refresh(cx);
            cx.notify();
          })))));
      }
      const hasAgent = Boolean(pickDefaultParent(space, allPanes, allTerminals, focused()));
      return root.child(panelBody("teams-presets").child(card(t).gap(8)
        .child(div().text_size(14).font_semibold().child("내 팀 프리셋 시작하기"))
        .child(div().text_size(11.5).line_height("16px").text_color(t.dim)
          .child(`${this.presetsDir || "~/.herdr/hj-team"} 에 아직 프리셋이 없습니다. 설치된 에이전트와 워크플로우에 맞게 세팅하거나 기본 예시를 불러올 수 있습니다.`))
        .child(h_flex().gap(8).flex_wrap()
          .child(action(t, "onboard-agent", this.onboarding ? "Sending…" : "에이전트로 초기 세팅",
            (_e, cx) => this.onboardWithAgent(space, allPanes, allTerminals, cx),
            { primary: true, disabled: Boolean(this.onboarding || !hasAgent) }))
          .child(action(t, "seed-examples", this.seeding ? "Loading…" : "기본 예시 불러오기",
            (_e, cx) => this.seedPresets(cx), { disabled: Boolean(this.seeding) })))));
    }
    const listHeight = Math.min(entries.length * 32 + 16, VISIBLE_PRESET_ROWS * 32 + 16);
    // overflow_y_scrollbar() wraps the list and breaks absolute inset sizing; pair overflow_y_scroll() with Scrollbar.vertical.
    root.child(div().h(listHeight).flex_none().relative().border_b(1).border_color(t.border)
      .child(v_flex().id("preset-list").absolute().inset_0().overflow_y_scroll()
        .child(v_flex().flex_none().w_full().min_w(0).px(12).py(8)
          .children(entries.map(entry => {
            const selected = entry === item;
            return h_flex().id(`preset-${entry.id}`).h(32).flex_none().w_full().min_w(0).px(8).gap(6).rounded(6)
              .items_center().bg(selected ? t.selected : t.background)
              .cursor_pointer().hover(s => s.bg(selected ? t.selected : t.hover))
              .on_click((_e, cx) => {
                this.pendingSelection = null;
                this.selectPreset(entry);
                this.notice = null;
                cx.notify();
              })
              .child(div().flex_1().min_w(0).truncate().when(selected, el => el.font_semibold()).child(entry.name))
              .child(badge(t, `${entry.roleCount} ${entry.roleCount === 1 ? "role" : "roles"}`))
              .when(Boolean(overlayBadge(overlayOf(entry))), el => el.child(projectBadge(t, overlayOf(entry))));
          }))))
      .child(Scrollbar.vertical("preset-list").mode("always").absolute().inset_0()));
    const body = panelBody("teams-presets");
    if (!item) return root.child(body.child(meta(t, "Select a preset to see its roles.")));
    const preset = item.preset;
    const overlay = overlayOf(item);
    const hasProject = Boolean(this.context.cwd && this.projectRoot);
    const docs = overlay.docs;
    const projectChips = [...overlaySummaryChips(overlay.summary, Infinity), ...overlayDocChips(docs)];
    const visibleProjectChips = projectChips.length > 6 ? [...projectChips.slice(0, 5), `+${projectChips.length - 5}`] : projectChips;
    const unitOf = new Map(roleLaunchUnits(preset.roles).flatMap(unit => unit.ids.map(id => [id, unit])));
    const roles = preset.roles.map(role => ({ role, harness: describeRoleCommand(role.command, role.routeError),
      mark: roleOverlayMark(overlay, role), hasDoc: Boolean(docs?.roles?.includes(role.id)), unit: unitOf.get(role.id) ?? { ids: [role.id], roles: [role] } }));
    const harnesses = new Map();
    for (const { harness } of roles) {
      const count = (harnesses.get(harness.name)?.count ?? 0) + 1;
      harnesses.set(harness.name, { harness, count });
    }
    const { parent: selectedParent } = this.resolveParent(space, allPanes, allTerminals);
    const soloDisabled = !this.context.cwd || Boolean(this.launching) || overlay.state === "broken";
    const versionChip = overlayVersionChip(overlay, item.globalVersion ?? 1);
    return root.child(body
      .child(v_flex().gap(8)
        .child(v_flex().gap(6)
          .child(h_flex().gap(6).items_center().min_w(0)
            .child(div().flex_1().min_w(0).truncate().text_size(15).font_semibold().child(preset.name))
            .child(Button.new(`preset-flow-${preset.id}`).flex().flex_none().h(20).px(6).items_center().rounded(5)
              .border_1().border_color(t.border).bg(t.background).text_size(10).text_color(t.muted)
              .cursor_pointer().hover(s => s.bg(t.hover).text_color(t.foreground))
              .on_click(() => this.openFlowDiagram(preset, { globalPreset: item.globalPreset, globalSha: item.globalSha,
                routes: this.routesDoc?.routes ?? {}, cwd: hasProject ? this.context.cwd : null, overlayState: overlay.state, overlay }))
              .child("흐름도")))
          .when(Boolean(preset.description), el => el.child(div().text_size(11).line_height("15px").text_color(t.dim).child(preset.description))))
        .child(chips().children([...harnesses.values()].map(({ harness, count }) => harnessBadge(t, harness, count)))))
      .when(hasProject, el => el.child(v_flex().gap(4).min_w(0).child(h_flex().gap(6).items_center().min_w(0)
        .child(caption(t, "Project").flex_none())
        .when(Boolean(overlayBadge(overlay)), row => row.child(projectBadge(t, overlay)))
        .when(overlay.state === "none", row => row.child(meta(t, "오버라이드 없음").flex_1().min_w(0).truncate()))
        .when(overlay.state === "broken", row => row.child(hoverTip(t, "overlay-error",
          div().flex_1().min_w(0).truncate().text_size(11).text_color(t.ansi1).child(overlay.error?.message ?? "preset.json 오류"), overlay.error?.message)))
        .when(overlay.state === "docs" || overlay.state === "config", row => row.child(h_flex().gap(4).flex_1().min_w(0).overflow_hidden()
          .children(visibleProjectChips.map(label => badge(t, label)))))
        .when(overlay.state === "docs" || overlay.state === "config", row => row.child(action(t, "open-overlay", "Open", () => openTarget(overlay.dir))))
        .when(overlay.state === "config" || overlay.state === "broken", row => row.child(action(t, "open-overlay-config", "preset.json", () => openTarget(`${overlay.dir}/preset.json`))))
        .when(overlay.state !== "none", row => row.child(action(t, "remove-overlay", "Remove…", (_e, cx) => this.removeOverlay(item, cx), { disabled: Boolean(this.planningRemoval) }))))
        // Versions sit on their own line so the Project actions keep their width.
        .child(h_flex().gap(6).items_center().min_w(0)
          .child(hoverTip(t, "global-version", versionLabel(t, `global v${item.globalVersion ?? 1}`),
            "전역 프리셋 버전 · 저장할 때 내용이 바뀌면 올라갑니다"))
          .when(Boolean(versionChip), row => row.child(hoverTip(t, "overlay-version",
            versionLabel(t, `project ${versionChip.label}`, versionChip.tone === "warn" ? t.ansi3 : t.dim), versionChip.tip)))
          .when(Boolean(overlay.outdated), row => row.child(miniButton(t, "update-docs", this.updatingDocs ? "Updating…" : "Update",
            (_e, cx) => this.updateDocs(item, cx), { disabled: !this.context.cwd || Boolean(this.updatingDocs) }))))))
      .child(this.launchBar(t, item, space, allPanes, allTerminals))
      .child(v_flex().gap(4).child(caption(t, "Role preview"))
        .children(roles.map(({ role, harness, mark, hasDoc, unit }) => v_flex().gap(4).py(8).border_b(1).border_color(t.border)
          .child(h_flex().gap(6).items_center().min_w(0)
            .when(Boolean(mark), el => el.child(div().flex_none().text_color(t.ansi2).child(mark.glyph)))
            .child(div().flex_none().font_semibold().child(role.id))
            .child(meta(t, role.title).flex_1().min_w(0).truncate())
            .when(Boolean(mark), el => el.child(div().flex_none().text_size(10).text_color(t.dim).child(mark.glyph === "+" ? "project"
              : `project: ${[...(mark.defaultOff ? ["기본 해제"] : []), ...mark.fields.filter(field => !(mark.defaultOff && field === "default"))].join(", ")}`)))
            .when(hasDoc, el => el.child(miniButton(t, `open-role-doc-${role.id}`, "md", () => openTarget(`${overlay.dir}/roles/${role.id}.md`))))
            // A flow 1:1 group member runs with its whole group, the same unit as the Runs tab's single-member list.
            .child(miniButton(t, `run-solo-${role.id}`, unit.ids.length > 1 ? "Run 1:1" : "Run",
              (_e, cx) => this.launch(item, selectedParent, cx, { roles: unit.ids,
                withServers: Boolean(unit.roles.some(r => r.ownServer) && preset.servers?.length) }),
              { disabled: soloDisabled, tooltip: unit.ids.length > 1 ? `1:1 그룹 함께 실행: ${unit.ids.join(" ↔ ")}` : null })))
          .child(chips().items_center().min_w(0)
            .child(pairAnchorOf(role)
              ? hoverTip(t, `preview-pair-${role.id}`, badge(t, `1:1 ↔ ${pairAnchorOf(role)}`, t.ansi6),
                `${pairAnchorOf(role)}와 1:1 짝입니다. ${pairAnchorOf(role)} 인스턴스가 늘어날 때 같은 번호의 ${role.id}가 자동으로 함께 생성·라우팅됩니다.`)
              : badge(t, roleCardinality(role).label, role.scalable ? t.ansi4 : t.muted))
            .when(role.verify, el => {
              const isN1 = !role.paired && (role.after?.length
                ? role.after.some(id => preset.roles.find(r => r.id === id)?.scalable)
                : preset.roles.some(r => !r.verify && !r.readOnly && r.scalable));
              return el.child(hoverTip(t, `preview-verify-${role.id}`,
                badge(t, role.paired ? "1:1 검토" : isN1 ? "N:1 검토" : "검토", t.ansi6),
                role.paired && role.after?.length
                  ? `${role.after[0]}-k가 ready하면 짝인 ${role.id}-k가 diff·프리뷰·산출물을 전담 받아 통과/실패를 판정합니다.`
                  : role.after?.length
                    ? `${role.after.join(", ")}가 ready하면 diff·프리뷰·산출물을 자동으로 받아 통과/실패를 판정합니다.`
                    : "모든 쓰기 역할이 ready하면 diff·프리뷰를 자동으로 받아 통과/실패를 판정합니다."));
            })
            .when(!role.verify && !role.paired && Boolean(role.after?.length), el => el.child(hoverTip(t, `preview-after-${role.id}`,
              badge(t, `← ${role.after.join("·")}`, t.ansi4),
              `${role.after.join(", ")}의 결과가 검토를 통과하면(검토자가 없으면 ready 즉시) 새 슬라이스로 자동 이어받습니다.`)))
            .when(role.readOnly && !role.verify, el => el.child(badge(t, "Read-only")))
            .when(role.worktree, el => el.child(badge(t, "Worktree", t.ansi2)))
            .when(role.ownServer, el => el.child(badge(t, preset.servers?.length ? "개별 서버" : "개별 서버 (미정의)", preset.servers?.length ? t.ansi3 : t.ansi1)))
            .when(Boolean(role.route), el => el.child(badge(t, role.route)))
            .when(!harness.error, el => el.child(harnessBadge(t, harness)))
            .when(Boolean(harness.model), el => el.child(badge(t, harness.model).max_w(260).truncate())))
          .when(Boolean(harness.error), el => el.child(meta(t, harness.error).text_color(t.ansi1)))
          .when(Boolean(role.skills?.length), el => el.child(chips().children(role.skills.map(skill => badge(t, skill)))))
          .when(Boolean(role.tools?.length), el => el.child(meta(t, `Tools: ${role.tools.join(" · ")}`).truncate()))
          .when(Boolean(role.talksTo?.length), el => el.child(meta(t, `Talks to: ${role.talksTo.join(", ")}`)))))
        .when(Boolean(removedOverlayRoles(overlay).length), el => el.child(meta(t, `− ${removedOverlayRoles(overlay).join(", ")} · 이 프로젝트에서 제외`))))
      .child(h_flex().justify_end().gap(8)
        .child(action(t, "edit-preset", hasProject ? "Edit global" : "Edit", () => this.edit(item.globalPreset, false, item.globalSha, overlay)))
        .when(hasProject, el => el.child(hoverTip(t, "edit-project", action(t, "edit-project", "Edit project", (_e, cx) =>
          this.editProject(item.id, this.context.cwd, this.routesDoc?.routes ?? {}, cx),
        { disabled: overlay.state === "broken" || Boolean(this.openingProjectEdit) }),
        overlay.state === "broken" ? "preset.json 오류를 고치거나 override를 제거하세요" : null)))));
  }

  syncSliceBoards(runs, cx) {
    if (checking() || props()?.dialog) return;
    if (!runs.length && this.sliceBoards.size) {
      this.sliceBoards = new Map();
      this.sliceBoardsSignature = "";
    }
    if (this.tab !== "runs") return;
    const now = Date.now();
    if (this.slicePollInFlight || now - this.lastSlicePoll < 2500) return;
    this.slicePollInFlight = true;
    this.lastSlicePoll = now;
    const ids = runs.map(r => r.runId);
    const cwd = this.context?.cwd ?? null;
    cx.spawn(async cx => {
      try {
        if (!canPoll()) return;
        this.runMetas ??= new Map();
        const missingMetas = ids.filter(id => !this.runMetas.has(id));
        const [loadedMetas, freshEnded] = await Promise.all([
          Promise.all(missingMetas.map(async id => [id, await readRunMetaSnapshot(id)])),
          readEndedHumanItems(cwd),
        ]);
        for (const [id, m] of loadedMetas) this.runMetas.set(id, m);
        const fresh = ids.length ? await readSliceBoards(ids, this.runMetas) : new Map();
        const keep = new Set(ids);
        const next = new Map([...this.sliceBoards].filter(([id]) => keep.has(id)));
        for (const [id, board] of fresh) if (keep.has(id)) next.set(id, board);
        const sig = JSON.stringify([...next.entries()]);
        let changed = false;
        if (sig !== this.sliceBoardsSignature) {
          this.sliceBoards = next;
          this.sliceBoardsSignature = sig;
          changed = true;
        }
        if (freshEnded !== null) {
          const endedSig = JSON.stringify(freshEnded);
          if (endedSig !== this.endedHumanSignature) {
            this.endedHumanItems = freshEnded;
            this.endedHumanSignature = endedSig;
            changed = true;
          }
        }
        if (changed) cx.notify();
      } finally {
        this.slicePollInFlight = false;
      }
    });
  }

  renderRuns(t, runs, space, allPanes, allTerminals) {
    const ft = flowTheme(t);
    const focusAddr = address => focusTerminal(address, allPanes);
    const focusInfo = focused();
    const focusedPane = focusInfo?.pane ? allPanes.find(p => p.pane === focusInfo.pane) : null;
    const focusedAddr = focusInfo?.shown || focusInfo?.terminal || focusInfo?.agent || focusedPane?.terminal || allPanes.find(p => p.focused)?.terminal || null;
    const liveByAddr = new Map(allTerminals.filter(term => term.state === "live").map(term => [term.address, term]));
    const { tabById, paneByTerm } = buildTabLookup([...(spaces() ?? []), ...(space ? [space] : [])], allPanes);
    const tabLookup = { tabById, paneByTerm };
    const serversByTerminal = shared("hj-agents.servers")?.byTerminal ?? {};
    const worktreesByCwd = shared("hj-agents.worktrees") ?? {};
    const wtOf = addr => {
      const term = liveByAddr.get(addr);
      const cwd = term?.foreground?.cwd || term?.cwd || null;
      return (cwd && worktreesByCwd[cwd]) || paneByTerm.get(addr)?.branch || null;
    };
    const row = (entry, server) => {
      const isFocused = Boolean(focusedAddr && entry.address === focusedAddr);
      const wt = wtOf(entry.address);
      return Button.new(`run-terminal-${entry.address}`).flex().w_full().min_w(0).rounded(6).px(5).py(3)
        .when(isFocused, el => el.bg(t.selected).border_1().border_color(ft.workingStroke))
        .cursor_pointer().hover(s => s.bg(isFocused ? t.selected : t.hover)).focus(s => s.bg(t.selected)).on_click(() => focusAddr(entry.address))
        .child(h_flex().flex_1().gap(6).items_center().min_w(0)
          .child(statusMark(t, entry.status))
          .child(div().flex_1().min_w(0).truncate().when(isFocused, el => el.font_semibold()).child(entry.id))
          .when(Boolean(wt), el => el.child(div().max_w(84).truncate().text_size(10).text_color(t.dim).child(`⎇ ${wt}`)))
          .when(server, el => el.child(badge(t, "server")))
          .child(meta(t, entry.address).truncate()));
    };
    const entries = sortPresets(this.presets, this.lastUsed);
    const byId = new Map(entries.map(entry => [entry.id, entry]));
    const soloGroups = entries.filter(entry => entry.preset?.roles?.length > 0);
    const { candidates, parents, parent } = this.resolveParent(space, allPanes, allTerminals);
    const chosen = candidates.find(terminal => terminal.address === parent);
    const parentLabel = parent ? [terminalDisplayName(chosen, tabLookup), parent].filter(Boolean).join(" · ") : "None";
    const canSummon = Boolean(this.context?.cwd) && !this.launching;
    const parentGroups = groupRunsByParent(runs, liveByAddr, this.sliceBoards, allTerminals, serversByTerminal, this.endedHumanItems);
    const smallChip = (id, label, color, onClick, tip = null) => {
      const btn = Button.new(id).flex().flex_none().h(20).px(5).items_center().rounded(5)
        .bg(t.selected).border_1().border_color(t.border).text_size(10).text_color(color)
        .cursor_pointer().hover(s => s.bg(t.hover)).on_click(onClick).child(label);
      return tip ? hoverTip(t, id, btn, tip) : btn;
    };
    const renderRunCard = group => {
      const presetItem = group.presetId ? byId.get(group.presetId) : null;
      const roleAddrById = new Map(group.roles.map(r => [r.id, r.address]));
      const board = this.sliceBoards?.get(group.runId);
      const previewUrl = board?.previewUrl ?? presetItem?.preset?.preview?.url ?? null;
      const hasRoleRows = group.roles.length > 0 || group.servers.length > 0;
      const rolesExpanded = this.expandedRunRoles?.has(group.runId) ?? false;
      const blockedRoles = group.roles.filter(r => r.status === "blocked");
      const renderSliceRow = (slice, isAttention) => {
        const ownerAddr = roleAddrById.get(slice.owner) ?? null;
        const hasActions = Boolean(slice.url || slice.diff || slice.artifact);
        const closing = Boolean(this.closingSlices?.has(`${group.runId}:${slice.id}`));
        const reasonLabel = slice.blockedReason === "round-cap"
          ? "라운드 상한(3) 도달"
          : slice.blockedReason
            ? slice.blockedReason
            : "검토자 없음 — 사람 확인";
        const isAwaitingPo = slice.phase === "awaiting-po";
        const topRow = h_flex().id(`sl-focus-${group.runId}-${slice.id}`).flex_1().min_w(0).gap(5).items_center().flex_wrap().rounded(4).px(2).py(1)
          .when(Boolean(ownerAddr), r => r.cursor_pointer().hover(s => s.bg(t.hover))
            .tooltip(`${slice.owner} (${ownerAddr}) 터미널로 이동`)
            .on_click(() => focusAddr(ownerAddr)))
          .child(badge(t, slice.round ? `${slice.lineage} r${slice.round}` : slice.lineage,
            isAttention ? t.ansi3 : slice.phase === "fixing" ? t.ansi1 : (slice.phase === "reviewing" || isAwaitingPo) ? t.ansi4 : t.muted))
          .child(div().text_size(11).font_semibold().text_color(ownerAddr ? t.foreground : t.muted).child(slice.owner))
          .when(isAttention, r => r.child(div().flex_1().min_w(0).truncate().text_size(11).text_color(t.ansi3).child(reasonLabel)))
          .when(!isAttention && isAwaitingPo, r => r.child(div().flex_1().min_w(0).truncate().text_size(11).text_color(t.ansi4)
            .child(`검토자 복구 대기 (${(slice.missingReviewers ?? []).join(", ")})`)))
          .when(!isAttention && !isAwaitingPo && Boolean(slice.failNote), r => r.child(div().flex_1().min_w(0).truncate().text_size(11).text_color(t.ansi1)
            .child(`✗ ${slice.failNote.by}${slice.failNote.summary ? ` "${slice.failNote.summary}"` : ""}`)))
          .when(!isAttention && !isAwaitingPo && !slice.failNote && slice.checks.length > 0, r => r.children(slice.checks.map(c =>
            badge(t, `${c.id} ${c.verdict === "pass" ? "✓" : c.verdict === "fail" ? "✗" : "…"}`,
              c.verdict === "pass" ? t.ansi2 : c.verdict === "fail" ? t.ansi1 : t.muted))))
          .when(!isAttention && !isAwaitingPo && !slice.failNote && !slice.checks.length, r => r.child(div().flex_1().min_w(0).truncate().text_size(11).text_color(t.dim)
            .child(slice.phase === "queued" ? "대기 중" : (slice.summary || "작업 중"))))
          .when(slice.large, r => r.child(badge(t, "large", t.ansi3)));
        const closeBtn = hoverTip(t, `sl-close-${group.runId}-${slice.id}`,
          Button.new(`sl-close-${group.runId}-${slice.id}`).flex().flex_none().size(20).items_center().justify_center().rounded(4)
            .text_size(10).text_color(closing ? t.dim : t.muted).disabled(closing)
            .when(!closing, el => el.cursor_pointer().hover(s => s.bg(t.hover).text_color(t.foreground))
              .on_click((_e, cx) => this.closeSliceItem(group.runId, slice.id, cx)))
            .child(closing ? "…" : "✕"),
          "이 슬라이스 닫기 (진행 중·에러 목록에서 제거)");
        return v_flex().gap(3).px(4).py(4).rounded(5)
          .bg(isAttention ? t.chrome : t.background)
          .border_1().border_color(isAttention ? t.ansi3 : t.border)
          .child(h_flex().w_full().min_w(0).gap(4).items_start().child(topRow).child(closeBtn))
          .when(hasActions, box => box.child(h_flex().px(2).gap(4).items_center().flex_wrap()
            .when(Boolean(slice.url), r => r.child(smallChip(`sl-url-${group.runId}-${slice.id}`, "프리뷰 ↗", t.ansi4, () => openTarget(slice.url), slice.url)))
            .when(Boolean(slice.diff), r => r.child(smallChip(`sl-diff-${group.runId}-${slice.id}`, "diff", t.muted, () => openTarget(slice.diff), slice.diff)))
            .when(Boolean(slice.artifact), r => r.child(smallChip(`sl-art-${group.runId}-${slice.id}`, `📄 ${baseName(slice.artifact) || "산출물"}`, t.ansi6, () => openTarget(slice.artifact), slice.artifact)))));
      };
      const isRunFocused = Boolean(focusedAddr && (group.roles.some(r => r.address === focusedAddr) || group.servers.some(s => s.address === focusedAddr)));
      return v_flex().gap(6).p(8).rounded(6).bg(t.background)
        .border(isRunFocused ? 1.5 : 1).border_color(isRunFocused ? ft.workingStroke : t.border)
        .child(h_flex().gap(6).items_center()
          .child(div().flex_1().min_w(0).truncate().font_semibold().text_size(12.5).child(`${group.presetId ?? "Team"} · #${group.runId}`))
          .when(Boolean(board?.decisionCount > 0), el => el.child(Button.new(`run-decisions-${group.runId}`).flex().flex_none().h(22).px(7).gap(4).items_center().rounded(8)
            .bg(t.selected).border_1().border_color(t.border).text_size(10.5).text_color(t.foreground).cursor_pointer().hover(s => s.bg(t.hover))
            .tooltip(`중요도 3 이상 결정 로그 열기 (${runsDir()}/${group.runId}/decisions.md)`)
            .on_click(() => openTarget(`${runsDir()}/${group.runId}/decisions.md`))
            .child(`결정 로그 ${board.decisionCount}`)))
          .when(Boolean(previewUrl), el => el.child(Button.new(`run-preview-${group.runId}`).flex().flex_none().h(22).px(7).gap(4).items_center().rounded(8)
            .bg(t.selected).text_size(11).text_color(t.ansi4).cursor_pointer().hover(s => s.bg(t.hover))
            .tooltip(`프리뷰 열기 · ${previewUrl}`)
            .on_click(() => openTarget(previewUrl))
            .child(div().max_w(160).truncate().child(previewUrl.replace(/^https?:\/\//, "")))))
          .child(action(t, `stop-${group.runId}`, "Stop", () => this.confirm("confirm-stop", group.runId), { danger: true })))
        .when(Boolean(board?.humanItems?.length), el => el.child(v_flex().gap(4)
          .child(caption(t, `내 결정·확인 필요 (${board.humanItems.length})`).text_color(t.ansi3))
          .children(board.humanItems.map(item => this.renderHumanItemCard(t, ft, item, {
            prefix: "runs-human",
            runId: group.runId,
            showRunTag: false,
            focusAddr: (item.from && roleAddrById.get(item.from)) || group.parent || null,
            onFocus: focusAddr,
            notifyParent: Boolean(group.parent && liveByAddr.has(group.parent)),
            stopMouse: false,
          })))))
        .when(Boolean(board?.needsHuman?.length), el => el.child(v_flex().gap(4)
          .child(caption(t, `확인 필요 (${board.needsHuman.length})`).text_color(t.ansi3))
          .children(board.needsHuman.map(slice => renderSliceRow(slice, true)))))
        .when(hasRoleRows, el => el.child(h_flex().gap(8).items_center().pt(2)
          .child(Button.new(`run-roles-toggle-${group.runId}`).flex().h(20).px(5).gap(4).items_center().rounded(5)
            .text_size(10.5).text_color(t.muted).cursor_pointer().hover(s => s.bg(t.hover).text_color(t.foreground))
            .on_click((_e, cx) => {
              if (rolesExpanded) this.expandedRunRoles.delete(group.runId);
              else this.expandedRunRoles.add(group.runId);
              cx.notify();
            })
            .child(group.roles.length > 0
              ? `역할 ${group.roles.length} ${rolesExpanded ? "▾" : "▸"}`
              : `서버 ${group.servers.length} ${rolesExpanded ? "▾" : "▸"}`))))
        .when(!rolesExpanded && blockedRoles.length > 0, el => el.children(blockedRoles.map(role => row(role, false))))
        .when(rolesExpanded, el => el.children(group.roles.map(role => row(role, false)))
          .children(group.servers.map(server => row(server, true))));
    };
    return panelBody("teams-runs")
      .when(!parentGroups.length, el => el.child(meta(t, "No live team runs or sub-sessions.")))
      .children(parentGroups.map(pg => {
        const expanded = this.expandedRunParents?.has(pg.key) ?? false;
        const parentTerm = pg.parent ? liveByAddr.get(pg.parent) : null;
        const parentName = terminalDisplayName(parentTerm, tabLookup);
        const parentTitle = pg.parent
          ? (parentName ? `${parentName} · ${pg.parent}` : `parent ${pg.parent}`)
          : "No parent";
        const poH = describeTerminalHarness(parentTerm);
        const poSp = splitModelEffort(poH);
        const poModelLabel = [poSp.model, poSp.effort].filter(Boolean).join(" ");
        const poWt = pg.parent ? wtOf(pg.parent) : null;
        const isGroupFocused = Boolean(focusedAddr && (
          pg.parent === focusedAddr
          || pg.runs.some(r => r.roles.some(x => x.address === focusedAddr) || r.servers.some(x => x.address === focusedAddr))
          || pg.subs.some(s => s.address === focusedAddr)
        ));
        const countLabel = [
          pg.runs.length ? `${pg.runs.length} ${pg.runs.length === 1 ? "run" : "runs"} · ${pg.roleCount}r` : (pg.endedHumanItems?.length ? "종료된 런" : null),
          pg.subCount ? `+${pg.subCount} sub` : null,
          pg.serverCount ? `${pg.serverCount} srv` : null,
        ].filter(Boolean).join(" · ");
        return card(t).p(8).gap(expanded ? 8 : 4)
          .when(isGroupFocused, el => el.border(1.5).border_color(ft.workingStroke))
          .child(h_flex().gap(5).items_center().min_w(0)
            .child(Button.new(`run-parent-toggle-${pg.key}`).flex().flex_1().min_w(0).h(24).px(4).gap(5).items_center().rounded(5)
              .cursor_pointer().hover(s => s.bg(t.hover))
              .on_click((_e, cx) => {
                if (expanded) this.expandedRunParents.delete(pg.key);
                else this.expandedRunParents.add(pg.key);
                cx.notify();
              })
              .child(div().flex_none().w(11).text_size(11).text_color(t.muted).child(expanded ? "▾" : "▸"))
              .when(Boolean(parentTerm), el => el.child(statusMark(t, parentTerm.status)))
              .child(div().flex_1().min_w(0).truncate().font_semibold().text_size(12.5).child(parentTitle)))
            .when(Boolean(parentTerm), el => el.child(Button.new(`run-parent-focus-${pg.key}`).flex().flex_none().h(22).px(5).items_center().rounded(5)
              .border_1().border_color(pg.parent === focusedAddr ? ft.workingStroke : t.border).bg(pg.parent === focusedAddr ? t.selected : t.background)
              .text_size(10).text_color(pg.parent === focusedAddr ? t.foreground : t.muted)
              .cursor_pointer().hover(s => s.bg(t.hover).text_color(t.foreground))
              .tooltip(`PO (${parentTitle}) 열기`)
              .on_click(() => focusAddr(pg.parent))
              .child("PO ↗")))
            .child(Button.new(`run-parent-flow-${pg.key}`).flex().flex_none().h(22).px(6).items_center().rounded(5)
              .border_1().border_color(t.border).bg(t.background).text_size(10).text_color(t.muted)
              .cursor_pointer().hover(s => s.bg(t.hover).text_color(t.foreground))
              .tooltip("이 PO 아래 팀·서브세션 흐름을 창으로 열기")
              .on_click(() => this.openRunFlowWindow(pg.parent))
              .child("흐름도")))
          .child(h_flex().pl(18).gap(4).items_center().flex_wrap()
            .when(Boolean(poModelLabel), el => el.child(div().max_w(120).truncate().text_size(10).text_color(t.dim).child(poModelLabel)))
            .when(Boolean(poWt), el => el.child(div().max_w(96).truncate().text_size(10).text_color(t.dim).child(`⎇ ${poWt}`)))
            .when(pg.needsHumanCount > 0, el => el.child(hoverTip(t, `pg-attn-${pg.key}`, badge(t, `확인 ${pg.needsHumanCount}`, t.ansi3),
              "내 결정·확인이 필요한 항목 또는 blocked 역할 수")))
            .when(pg.workingCount > 0, el => el.child(hoverTip(t, `pg-act-${pg.key}`, badge(t, `▶${pg.workingCount}`, t.working),
              "현재 작업 중인 역할·서브세션 수")))
            .when(Boolean(countLabel), el => el.child(badge(t, countLabel))))
          .when(expanded, box => box
            .children(pg.runs.map(renderRunCard))
            .when(Boolean(pg.endedHumanItems?.length), endBox => endBox.child(v_flex().gap(4).p(8).rounded(6).bg(t.background).border_1().border_color(t.ansi3)
              .child(caption(t, `종료된 런 · 미해결 사람 확인 (${pg.endedHumanItems.length})`).text_color(t.ansi3))
              .children(pg.endedHumanItems.map(item => this.renderHumanItemCard(t, ft, { ...item, ended: true }, {
                prefix: "runs-ended-human",
                runId: item.runId,
                showRunTag: true,
                focusAddr: pg.parent && liveByAddr.has(pg.parent) ? pg.parent : null,
                onFocus: focusAddr,
                notifyParent: Boolean(pg.parent && liveByAddr.has(pg.parent)),
                stopMouse: false,
              })))))
            .when(pg.subs.length > 0, subBox => subBox.child(v_flex().gap(4).p(8).rounded(6).bg(t.background).border_1().border_color(t.border)
              .child(caption(t, `직접 서브세션 · 프로세스 (${pg.subs.length})`))
              .children(pg.subs.map(term => {
                const subH = describeTerminalHarness(term);
                const subSp = splitModelEffort(subH);
                const subModel = [subSp.model, subSp.effort].filter(Boolean).join(" ");
                const subWt = wtOf(term.address);
                const isSubFocused = Boolean(focusedAddr && term.address === focusedAddr);
                const label = terminalDisplayName(term, tabLookup) || term.name || term.program?.name || subH?.name || term.address;
                const rawDetail = (typeof term.title === "string" && term.title.trim()) || subH?.commandText || "";
                const detail = rawDetail && rawDetail.replace(/^[^\p{L}\p{N}\p{Ps}\p{Pi}]+/u, "").trim() !== label ? rawDetail : (subH?.commandText && subH.commandText !== label ? subH.commandText : "");
                return Button.new(`run-sub-${term.address}`).flex().w_full().min_w(0).rounded(6).px(5).py(4)
                  .when(isSubFocused, el => el.bg(t.selected).border_1().border_color(ft.workingStroke))
                  .cursor_pointer().hover(s => s.bg(isSubFocused ? t.selected : t.hover)).on_click(() => focusAddr(term.address))
                  .child(v_flex().flex_1().min_w(0).gap(2)
                    .child(h_flex().gap(6).items_center().min_w(0)
                      .child(statusMark(t, term.status ?? "idle"))
                      .child(div().flex_1().min_w(0).truncate().text_size(12).when(isSubFocused, el => el.font_semibold()).child(label))
                      .when(Boolean(subWt), el => el.child(div().max_w(72).truncate().text_size(10).text_color(t.dim).child(`⎇ ${subWt}`)))
                      .when(Boolean(subModel), el => el.child(div().max_w(100).truncate().text_size(10).text_color(t.dim).child(subModel)))
                      .child(meta(t, term.address)))
                    .when(Boolean(detail), el => el.child(div().text_size(11).text_color(t.dim).pl(22).truncate().child(detail))));
              }))))
            .when(pg.servers.length > 0, srvBox => srvBox.child(v_flex().gap(3).p(8).rounded(6).bg(t.background).border_1().border_color(t.border)
              .child(caption(t, `실행 중인 서버 (${pg.servers.length})`))
              .children(pg.servers.map((srv, i) => Button.new(`run-pg-srv-${pg.key}-${i}`).flex().w_full().min_w(0).h(24).px(5).gap(6).items_center().rounded(5)
                .cursor_pointer().hover(s => s.bg(t.hover)).tooltip(srv.url).on_click(() => openTarget(srv.url))
                .child(div().size(7).flex_none().rounded(4).bg(ft.doneStroke))
                .child(div().flex_1().min_w(0).truncate().text_size(11.5).text_color(t.ansi4).child(srv.url.replace(/^https?:\/\//, "")))
                .when(Boolean(srv.process), el => el.child(div().flex_none().text_size(10).text_color(t.dim).child(srv.process)))
                .child(meta(t, srv.ownerAddr)))))));
      }))
      .when(soloGroups.length > 0, el => {
        const parentMenuOpen = Boolean(this.soloParentMenu) && parents.length > 1;
        return el.child(v_flex().gap(8).when(parentGroups.length > 0, box => box.pt(8).border_t(1).border_color(t.border))
          .child(h_flex().gap(6).items_center().min_w(0)
            .child(caption(t, "단일 팀원 실행").flex_none())
            .when(Boolean(this.launching), box => box.child(div().text_size(10.5).text_color(t.working).child("실행 중…")))
            .child(div().flex_1())
            .child(action(t, "solo-parent", `Parent: ${parentLabel}${parents.length > 1 ? (parentMenuOpen ? " ▴" : " ▾") : ""}`, (_e, cx) => {
              this.soloParentMenu = !parentMenuOpen;
              cx.notify();
            }, { selected: parentMenuOpen, disabled: parents.length <= 1 })))
          .when(parentMenuOpen, box => box.child(v_flex().id("solo-parent-menu").max_h(144).overflow_y_scrollbar().p(4).gap(2).rounded(6).bg(t.background).border_1().border_color(t.border)
            .children(parents.map(addr => {
              const info = candidates.find(terminal => terminal.address === addr);
              const label = addr ? [terminalDisplayName(info, tabLookup), addr].filter(Boolean).join(" · ") : "None (no parent)";
              const active = addr === parent;
              return Button.new(`solo-parent-opt-${addr ?? "none"}`).flex().w_full().min_w(0).h(26).px(8).gap(6).items_center().rounded(5)
                .bg(active ? t.selected : t.background).text_size(12).text_color(t.foreground).when(active, btn => btn.font_semibold())
                .cursor_pointer().hover(s => s.bg(active ? t.selected : t.hover))
                .on_click((_e, cx) => {
                  this.parentOverride = addr;
                  this.soloParentMenu = false;
                  cx.notify();
                })
                .child(div().flex_1().min_w(0).truncate().child(label))
                .when(active, btn => btn.child(div().flex_none().text_size(11).text_color(t.ansi2).child("✓")));
            }))))
          .child(v_flex().gap(10)
            .children(soloGroups.map((entry, idx) => v_flex().gap(2)
              .when(idx > 0, box => box.pt(8).border_t(1).border_color(t.border))
              .child(h_flex().gap(6).items_center().min_w(0).px(4).pb(2)
                .child(div().flex_1().min_w(0).truncate().text_size(11).font_semibold().text_color(t.muted).child(entry.name))
                .when(Boolean(overlayBadge(overlayOf(entry))), box => box.child(projectBadge(t, overlayOf(entry))))
                .child(div().flex_none().text_size(10.5).text_color(t.dim).child(String(entry.preset.roles.length))))
              .child(v_flex().gap(1)
                // A flow 1:1 group (paired chain or peer bundle) keeps one row per role inside a faint dashed frame, with one + that launches every member.
                .children(roleLaunchUnits(entry.preset.roles).map(unit => {
                  const members = unit.roles.map(role => ({ role, harness: describeRoleCommand(role.command, role.routeError) }));
                  const grouped = members.length > 1;
                  const canRun = canSummon && overlayOf(entry).state !== "broken";
                  const describe = ({ role, harness }) => [grouped ? `${role.id}: ${role.title}` : role.title,
                    harness.error || [harness.name, harness.model].filter(Boolean).join(" · ")].filter(Boolean).join(" · ");
                  const tip = [entry.name, grouped && "1:1 그룹 — 함께 실행",
                    overlayOf(entry).state === "broken" ? "프로젝트 override 오류 — 수정하거나 제거 후 실행" : members.map(describe).join(" / ")].filter(Boolean).join(" · ");
                  const roleRow = ({ role, harness }) => h_flex().w_full().min_w(0).h(grouped ? 24 : 26).gap(6).items_center()
                    .child(div().flex_none().font_semibold().child(role.id))
                    .child(div().flex_1().min_w(0).truncate().text_size(11).text_color(t.muted).child(role.title))
                    .when(!harness.error, row => row.child(h_flex().flex_none().items_center().gap(4).text_size(11).text_color(t.dim)
                      .when(Boolean(harness.icon), icon => icon.child(harnessIcon(harness.icon, 12, t.dim)))
                      .child(harness.name)))
                    .when(Boolean(harness.error), row => row.child(badge(t, "route?", t.ansi1)));
                  return Button.new(`summon-role-${entry.id}-${unit.ids.join("+")}`).flex().w_full().min_w(0).px(6).gap(6).items_center().rounded(6)
                    .when(grouped, btn => btn.px(5).py(1).border_1().border_dashed().border_color(ft.hair))
                    .text_size(12).text_color(canRun ? t.foreground : t.dim).disabled(!canRun)
                    .tooltip(tip)
                    .when(canRun, btn => btn.cursor_pointer().hover(s => s.bg(t.hover)).active(s => s.bg(t.selected))
                      .on_click((_e, cx) => {
                        this.soloParentMenu = false;
                        this.launch(entry, parent, cx, { roles: unit.ids, withServers: false });
                      }))
                    .child(div().flex_none().w(8).font_semibold().child("+"))
                    .child(v_flex().flex_1().min_w(0).children(members.map(roleRow)));
                })))))));
      });
  }

  render(cx) {
    modConfig.wake(this, cx);
    if (!checking() && !modConfig.isCurrent()) {
      const t = theme();
      return v_flex().id("teams").size_full().bg(t.background).p(14).gap(8).text_color(t.foreground).text_size(13)
        .child(div().font_semibold().child(props()?.dialog ? "Team" : "Teams"))
        .child(div().text_size(12).text_color(t.muted).child("Loading settings…"));
    }
    const t = theme(), p = props();
    if (!teamConfig.enabled) return div().p(8).text_color(t.muted).child("Team is disabled.");
    if (p?.dialog) {
      if (p.dialog === "run-flow") this.startRunFlowLive(cx);
      return this.dialog(t, p, cx);
    }
    this.wakeWatches(cx);
    const space = spaces().find(s => s.active), allPanes = panes(), allTerminals = terminals();
    this.syncPresets(space, allPanes, allTerminals, cx);
    if (this.presetsNeedRefresh) {
      this.presetsNeedRefresh = false;
      this.refresh(cx);
    }
    const runs = groupRuns(allTerminals), notice = this.notice;
    const directSubCount = allTerminals.filter(term => term.state === "live" && term.parent && !term.address.includes("/") && !term.labels?.["hc.team.run"]).length;
    const runsBadgeLabel = runs.length ? (directSubCount ? `${runs.length}+${directSubCount}` : String(runs.length)) : String(directSubCount);
    this.syncSliceBoards(runs, cx);
    const tab = (id, label) => {
      const active = this.tab === id;
      return action(t, `teams-tab-${id}`, label, (_e, cx) => {
        this.tab = id;
        if (id === "runs") this.lastSlicePoll = 0;
        cx.notify();
      }, { selected: active }).when(active, el => el.border_color(t.working));
    };
    return v_flex().size_full().min_h(0).overflow_hidden().bg(t.background).text_color(t.foreground).text_size(13)
      .child(h_flex().flex_none().p(8).gap(8).items_center().border_b(1).border_color(t.border)
        .child(h_flex().gap(4).items_center().p(2).rounded(8).bg(t.chrome)
          .child(tab("presets", "Presets"))
          .child(tab("runs", h_flex().gap(4).items_center().child("Runs").child(badge(t, runsBadgeLabel)))))
        .child(div().flex_1())
        .child(action(t, "models", "Models", () => this.editRoutes(space, allPanes, allTerminals), { disabled: !this.routesDoc }))
        .child(action(t, "new-preset", "+ New", () => this.edit(newPresetSkeleton(), true))))
      .when(Boolean(notice), el => el.child(v_flex().id("teams-notice").flex_none().max_h(144).overflow_y_scrollbar().mx(12).mt(8).p(8).gap(4).rounded(6).bg(t.raised)
        .child(h_flex().gap(6).items_center()
          .child(notice.title ? caption(t, notice.title).flex_1() : div().flex_1())
          .child(Button.new("dismiss-notice").flex().size(18).items_center().justify_center().rounded(4)
            .text_size(10.5).text_color(t.dim).cursor_pointer().hover(s => s.bg(t.hover).text_color(t.foreground))
            .on_click((_e, cx) => { this.notice = null; cx.notify(); }).child("✕")))
        .children((notice.lines ?? []).map(line => meta(t, line)))
        .when(Boolean(notice.error), card => card.child(div().text_size(12).text_color(t.ansi1).child(notice.error)))))
      .child(this.tab === "runs" ? this.renderRuns(t, runs, space, allPanes, allTerminals) : this.renderPresets(t, space, allPanes, allTerminals));
  }
}
