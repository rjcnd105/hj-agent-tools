import { View, div, svg } from "gpui-kit";
import { h_flex, v_flex, Input, InputState, Popup, ScrollHandle } from "gpui-base";
import { agents, appHome, checking, closeOverlay, exec, focused, home, layout, machines, nextCommand, notify,
  panes, pickFolder, props, readTextFile, run, setBadge, setShared, shared, spaces,
  terminals, theme, watchFolder, window, writeTextFile } from "herdr";
import { mkdir, writeFile } from "fs/promises";
// Shared helpers are copied beside main.js by `just herdr-mods`.
import { Scroller, unzoom } from "./scroller.js";
import { createModConfig, normalizeDir, SETTINGS_REV } from "./mod-config.js";
import { shownIn } from "./shown.js";
import declaration from "./settings.js";
import { Viewer } from "./viewer.js";
import { CommentDelivery, createDecisionDeliveries } from "./comment-delivery.js";
import { createDecisionInbox } from "./decision-inbox.js";
import { isUnread, triageKey } from "./decision-card.js";
import { hasDrafts } from "./comments-model.js";
import { renderFace } from "./card-face.js";
import { CARD_FOOTER_HEIGHT, CARD_PAD, MOD, Pages, artifactsTab, authorKey, cardCursor, cardFace, gridMetrics, gridRows, listArgs,
  liveAuthors, nearEnd, sectionCursor, splitRows, tabAction } from "./model.js";

const ICONS = "mods/workspace-chrome";
const icon = (name, size = 14) => svg(`${ICONS}/${name}.svg`).size(size).flex_none();
const circle = (size, color) => div().size(size).rounded_full().flex_none().bg(color);
const stop = (_event, cx) => cx.stop_propagation();
const activeSpace = () => spaces().find((space) => space.active);
const activeTabId = (space, focus) => focus?.tab ?? space?.tabs.find((item) => item.active)?.id;
const windowVisible = () => window()?.visible !== false;
const previousKey = (space) => `${MOD}.previous.${space}`;
const firstLine = (error) => String(error?.message ?? error).trim().split(/\r?\n/, 1)[0];
const median = (samples, key) => samples.map((s) => s[key]).sort((a, b) => a - b)[Math.floor(samples.length / 2)];
const cliLabel = declaration.fields.find((field) => field.key === "cli").default;
const foldedKey = `${MOD}.folded`;
const rowHasCursor = (row, cursor) => row.section ? sectionCursor(row.section) === cursor
  : row.cards?.some(({ id }) => cardCursor(id) === cursor);

const openKey = `${MOD}.open`;
const toastKey = `${MOD}.decision-toasts`;
const openInbox = () => run("mod.open", { name: "hj-inbox" });
const hasButton = (node) => node?.content?.mod === MOD && node.content.props?.role === "button" ||
  Boolean(node?.children?.some(hasButton));

function useTab() {
  const space = activeSpace();
  const key = space ? previousKey(space.id) : null;
  const request = shared(openKey);
  const selectOnly = Boolean(request?.id && request.nonce != null);
  const { command, args, remember } = tabAction(space, panes(), key ? shared(key) : null, { selectOnly });
  // The first shared write may redraw a visible grid before the launcher runs.
  // Only let that grid consume the link once the launcher has selected its destination.
  if (selectOnly) setShared(openKey, { ...request, ready: true, tab: args.id ?? null });
  if (key && remember && shared(key) !== remember) setShared(key, remember);
  run(command, args);
}

function control(t, id, label, content, action, { selected = false, outlined = false } = {}) {
  return h_flex().id(id).h(26).px(8).gap(5).flex_none().items_center().justify_center().rounded(6)
    .text_size(12).text_color(selected ? t.foreground : t.muted).when(selected, (e) => e.bg(t.selected))
    .when(outlined, (e) => e.border_1().border_color(t.border))
    .when(Boolean(action), (e) => e.cursor_pointer().hover((s) => s.bg(t.hover)).on_click((_e, cx) => action(cx)))
    .tooltip(label).accessibility_label(label).on_mouse_down("left", stop).child(content);
}

function relativeTime(ms) {
  const minutes = Math.max(0, Math.floor((Date.now() - ms) / 60000));
  if (minutes < 1) return "방금";
  if (minutes < 60) return `${minutes}분 전`;
  if (minutes < 24 * 60) return `${Math.floor(minutes / 60)}시간 전`;
  return new Date(ms).toLocaleDateString("ko-KR", { month: "short", day: "numeric" });
}

export default class Artifacts extends View {
  init(_props, cx) {
    this.p = props() ?? {};
    this.role = this.p.role ?? (this.p.overlay ? "launcher" : "grid");
    if (this.role === "launcher") {
      if (!checking()) { closeOverlay(this.p.overlay); useTab(); }
      return;
    }
    this.config = createModConfig({ settings: declaration, exec, home, readTextFile, writeTextFile, checking });
    this.configRev = null;
    if (this.role === "grid") {
      this.handle = cx.focus_handle();
      // The shell can keep the last tab snapshot when it is out of view. Its
      // retained child must outlive any one report, like the grid's filter.
      const grid = this;
      this.reportContent = cx.new(class ReportContent extends View {
        render() { return grid.viewer?.renderDocument() ?? div(); }
      });
      this.delivery = new CommentDelivery(localStorage);
      this.scroller = new Scroller("artifacts-scroll", { onResize: ({ width }) => { this.gridDirty ||= width; } });
      this.timelineScroll = ScrollHandle.new();
      this.pages = new Pages();
      this.rows = [];
      this.live = new Map();
      this.gridDirty = true;
      this.filter = InputState.new({ placeholder: "검색" });
      this.filter.on("change", (_e, cx) => this.queueFilter(cx));
      this.filter.on("focus", () => { this.filterFocused = true; });
      this.filter.on("blur", () => { this.filterFocused = false; });
      this.filter.on("submit", (_e, cx) => { this.applyFilter(cx); this.focusGrid(); });
      this.settingsInputs = {
        store: InputState.new({ placeholder: declaration.fields[0].placeholder }),
        cli: InputState.new({ placeholder: cliLabel }),
      };
      for (const input of Object.values(this.settingsInputs)) input.on("submit", (_e, cx) => this.saveSettings(cx));
      try { this.folded = JSON.parse(localStorage.getItem(foldedKey) ?? "{}") ?? {}; }
      catch { this.folded = {}; }
      this.scope = this.p.store ? "all" : "space";
      this.myTurn = this.p.myTurn === true;
      this.cardVariant = this.p.cardFace === "rows2" ? "rows2" : "rows1";
      this.query = "";
      this.cursor = sectionCursor("live");
    }
    if (checking()) return;
    if (this.role === "grid") cx.spawn(async (cx) => {
      for (;;) {
        const command = await nextCommand();
        if (command === "focus") this.handle.focus();
        else if (command === "refresh") this.refreshCurrent(cx);
        else if (command === "end" || command === "home") {
          if (!this.viewer) {
            this.gridFrame = null;
            this.gridFrameSample = null;
            this.gridFrameSamples = [];
            this.move(command, cx);
          }
        }
        else if (command === "open-current" && this.p.store && !this.viewer) this.move("enter", cx);
        else if (command === "next-section") this.moveCurrent("alt-down", cx);
        else if (command === "prev-section") this.moveCurrent("alt-up", cx);
        else if (command === "qa-step-space" && this.p.store && this.viewer) this.moveCurrent("space", cx);
        else if (command === "qa-my-turn" && this.p.store && !this.viewer) this.toggleMyTurn(cx);
        else if (command === "back") this.back(cx);
        else if (command === "leave") { if (this.onPane) this.leave(cx); } // Every copy of the mod gets the command.
        else if (command === "dump" && this.p.store) await this.dump();
        else if (this.p.store && command.startsWith("qa-comments-")) this.viewer?.qaComments(command, cx);
        else if (this.p.store && command.startsWith("qa-history-")) this.viewer?.qaHistory(command, cx);
        cx.notify();
      }
    });
  }

  close() {
    this.stopInbox();
    this.stopWatch();
    this.releaseViewer();
    this.timelineScroll?.release();
    this.filter?.release();
    for (const input of Object.values(this.settingsInputs ?? {})) input.release();
  }

  syncConfig(cx) {
    const rev = shared(SETTINGS_REV) ?? 0;
    if (checking() || rev === this.configRev) return;
    this.configRev = rev;
    cx.spawn(async (cx) => {
      const result = await this.config.loadSafe();
      if (rev !== this.configRev) return;
      this.settingsError = result.error ? "설정을 불러오지 못했습니다." : null;
      this.settingsErrorDetail = result.error ? firstLine(result.error) : null;
      this.applyConfig(result.config);
      if (this.role === "grid" && this.p.open && !this.openedInitial) {
        this.openedInitial = true;
        this.open({ id: this.p.open, title: this.p.open }, cx, { initial: true });
      }
      cx.notify();
    });
  }

  applyConfig(values) {
    const cli = normalizeDir(values.cli || cliLabel, home(), "");
    const store = normalizeDir(this.p.store ?? values.store, home(), "");
    if (cli !== this.location?.cli || store !== this.location?.store) {
      this.stopWatch();
      this.stopInbox();
      this.watchRetryAt = null;
      this.watchRetryDelay = null;
      this.unseen = 0;
      if (store !== this.location?.store) this.releaseViewer();
      this.menu = this.reportError = null;
      this.location = { cli, store };
      if (this.role === "grid" && store) {
        this.createInbox();
        if (this.viewer) Object.assign(this.viewer.comments, {
          location: this.location, inbox: this.inbox, decisionDelivery: this.decisions.ade,
        });
      }
    }
    this.values = values;
  }

  createInbox() {
    const delivery = this.decisions = createDecisionDeliveries();
    const inbox = this.inbox = createDecisionInbox({
      exec, home, terminals, shared, setShared, watchFolder, checking, delivery,
      history: this.role === "grid", coordinated: this.role === "button",
      locations: { ade: this.location.store ? this.location : null },
      onChange: (snapshot) => {
        if (this.role === "button" && this.inbox === inbox) this.updateAlerts(snapshot, { prune: true });
      },
    });
  }

  stopInbox() {
    this.inbox?.stop();
    this.inbox = null;
    if (this.badge) this.setOpenCount(0);
  }

  setOpenCount(count) {
    const text = count && this.values.decisionBadge !== false ? String(count) : null;
    if (this.badge === text) return;
    this.badge = text;
    setBadge(text);
  }

  updateAlerts({ counts, groups, triage, errors }, { prune = false } = {}) {
    this.setOpenCount(counts.open);
    if (!prune && !groups.hold.length) return;
    const previous = shared(toastKey) ?? {};
    const fresh = groups.hold.filter((card) => !previous[triageKey(card)] && isUnread(card, triage));
    if (!prune && !fresh.length) return;
    // Only a completed read establishes absence. A render can see the empty
    // startup snapshot, and snoozing a question must not re-arm its toast.
    const seen = { ...previous };
    let changed = false;
    if (prune && !errors?.length) {
      const active = new Set([...groups.hold, ...groups.snoozed].map(triageKey));
      for (const key of Object.keys(seen)) if (!active.has(key)) {
        delete seen[key];
        changed = true;
      }
    }
    for (const card of fresh) seen[triageKey(card)] = true;
    if (changed || fresh.length) setShared(toastKey, seen);
    if (!fresh.length || this.values.decisionToast === false) return;
    const [card] = fresh;
    const batch = fresh.length > 1;
    const sensitive = card.reason === "access" || ["auth", "permission", "secret"].includes(card.category) ||
      /비밀번호|암호|토큰|시크릿|인증\s*코드|api[ _-]?key|password|secret|bearer|token|https?:\/\/\S+[?@]|\S+@\S+\.\S+/i.test(card.question);
    notify({ title: batch ? `결정 필요 ${fresh.length}건` : "결정 필요",
      body: batch || sensitive ? "눌러서 요청함 열기" : card.question,
      action: { name: "mod.open", args: { name: "hj-inbox" } } });
  }

  syncInbox(tree, cx) {
    // Unlike the unread-report counter, decisions must reach the Dock even when minimized.
    if (checking() || !this.values || !hasButton(tree)) { this.stopInbox(); return; }
    if (!this.inbox) {
      this.createInbox();
      this.inbox.start(cx);
    } else this.updateAlerts(this.inbox.snapshot(cx));
  }

  stopWatch() {
    const task = this.watcher;
    this.watcher = null;
    task?.watch?.cancel();
  }

  syncWatch(showing, cx) {
    const location = this.location;
    if (checking() || !showing || !location?.store) { this.stopWatch(); return; }
    if (this.watcher || (this.watchRetryAt != null && Date.now() < this.watchRetryAt)) return;
    const task = this.watcher = {};
    const recovered = this.watchRetryDelay != null;
    cx.spawn(async (cx) => {
      if (this.role === "button") await this.refreshUnseen(location, cx);
      while (this.watcher === task) {
        let paths;
        try {
          task.watch = watchFolder(location.store);
          if (!task.started) {
            task.started = true;
            if (this.role === "grid") {
              this.viewer?.syncVersion(location, appHome(), cx, { includeComments: true });
              if (recovered) this.refresh(cx);
            }
          }
          paths = await task.watch;
        } catch {
          if (this.watcher !== task) return;
          this.watcher = null;
          const delay = this.watchRetryDelay = Math.min(10_000, (this.watchRetryDelay ?? 500) * 2);
          const retryAt = this.watchRetryAt = Date.now() + delay;
          cx.timer?.after(delay, (cx) => {
            if (this.watchRetryAt !== retryAt) return;
            this.watchRetryAt = null;
            if (this.location === location && windowVisible() && this.watchShowing()) this.syncWatch(true, cx);
          });
          return;
        }
        if (this.watcher !== task) return;
        if (!paths.length) { this.watcher = null; return; }
        this.watchRetryDelay = null;
        if (this.role === "button") await this.refreshUnseen(location, cx);
        else if (!windowVisible() || (!this.p.overlay && activeTabId(activeSpace(), focused()) !== this.tabId)) {
          // The host can keep an inactive pane without rendering it again.
          this.wasShown = false;
          this.stopWatch();
          return;
        } else {
          const changed = paths.filter((path) => path === location.store || path.endsWith("/.local/confirmed.json") ||
            (!path.startsWith(`${location.store}/.local/`) && !/\/\.local\/(?:claims|seen)(?:\/.*)?$/.test(path)));
          if (!changed.length) continue;
          const viewer = this.viewer;
          if (viewer) {
            // The host can report canonical paths and coalesce an overflow to the root.
            const includeComments = changed.some((path) => {
              if (path === location.store) return true;
              const artifact = path.match(/.*\/a\/([\w-]+)\/(comments|log|v|meta\.json)(?:\/|$)/);
              return !artifact || (artifact[1] === viewer.row.id && (artifact[2] === "comments" || artifact[2] === "log"));
            });
            viewer.syncVersion(location, appHome(), cx, { includeComments });
          }
          this.refresh(cx);
        }
      }
    });
  }

  watchShowing() {
    if (this.role === "button") return shownIn(layout(), MOD, (p) => p?.role === "button");
    return Boolean(this.p?.overlay || (this.tabId && activeTabId(activeSpace(), focused()) === this.tabId));
  }

  async refreshUnseen(location, cx) {
    try {
      const out = await exec(location.cli, ["--store", location.store, "count", "--unseen"], { timeout: 5000 });
      const count = Number(out.stdout.trim());
      if (this.location === location && out.code === 0 && Number.isSafeInteger(count) && count >= 0 && this.unseen !== count) {
        this.unseen = count;
        cx.notify();
      }
    } catch { /* list errors are shown by the grid, not the layout button */ }
  }

  queueFilter(cx) {
    const seq = this.filterSeq = (this.filterSeq ?? 0) + 1;
    cx.timer.after(180, (cx) => { if (seq === this.filterSeq) this.applyFilter(cx); });
  }

  applyFilter(cx) {
    const query = this.filter.value().trim();
    if (query === this.query) return;
    this.query = query;
    cx.notify();
  }

  clearFilter(cx) {
    this.filter.set_value("");
    this.applyFilter(cx);
    this.focusGrid();
  }

  toggleMyTurn(cx) {
    this.myTurn = !this.myTurn;
    this.focusGrid();
    cx.notify();
  }

  syncQuery(space, cx) {
    const live = this.live = liveAuthors(agents(), terminals(), machines());
    const scope = this.scope === "space" ? space?.folder ?? "" : "";
    const args = { ...this.location, live: this.myTurn ? [] : [...live.keys()].sort(), scope, filter: this.query, myTurn: this.myTurn };
    const queryId = JSON.stringify([args.cli, args.store, scope, args.filter, Boolean(this.myTurn)]);
    const liveId = args.live.join(",");
    const queryChanged = queryId !== this.queryId;
    if (!queryChanged && liveId === this.liveId) return;
    this.queryId = queryId;
    this.liveId = liveId;
    this.args = args;
    this.pendingRefresh = false;
    if (queryChanged) {
      this.menu = null;
      this.pages.reset();
      this.requests = 0;
      this.scroller.setTop(0);
      this.cursor = this.myTurn ? null : sectionCursor("live");
    } else {
      this.pages.active = null; // Its response classified the old live set.
    }
    this.gridDirty = true;
    this.load(true, cx);
  }

  refreshCurrent(cx) {
    this.watchRetryAt = null;
    this.syncWatch(windowVisible() && this.watchShowing(), cx);
    if (this.viewer && this.location?.store) this.viewer.load(this.location, appHome(), cx);
    else this.refresh(cx);
  }

  refresh(cx) {
    if (this.pages.active) { this.pendingRefresh = true; return; }
    this.load(true, cx);
  }

  load(first, cx, retry = false) {
    const args = this.args;
    if (!args?.store || checking()) return;
    const request = this.pages.begin(first, { retry });
    if (!request) return;
    this.requests = (this.requests ?? 0) + 1;
    this.gridDirty = true;
    cx.spawn(async (cx) => {
      try {
        const out = await exec(args.cli, listArgs(args, request.after, request.limit), { timeout: 10000 });
        if (out.code !== 0) throw new Error(out.stderr.trim() || `ade exited ${out.code}`);
        if (!this.pages.finish(request, JSON.parse(out.stdout))) return;
      } catch (error) {
        if (!this.pages.fail(request, firstLine(error))) return;
      }
      this.gridDirty = true;
      if (this.pendingRefresh) {
        this.pendingRefresh = false;
        this.refresh(cx);
      }
      cx.notify();
    });
  }

  syncGrid() {
    if (!this.gridDirty) return;
    this.gridDirty = false;
    const scroll = this.scroller;
    const i = scroll.indexAt(0), anchor = this.rows[i], offset = scroll.top - (scroll.offsets[i] ?? 0);
    const metrics = this.metrics = gridMetrics(scroll.width || 960);
    const data = this.sections = splitRows(this.pages.rows.values(), this.live, this.myTurn);
    const loading = this.pages.active?.first === false;
    const footer = this.pages.failed === "more" ? "artifacts-load-failed"
      : !this.myTurn && !this.pages.next && this.pages.pages > 1 ? "artifacts-end" : null;
    this.rows = gridRows(data, this.folded, metrics, { loading, footer, myTurn: this.myTurn });
    scroll.measure(this.rows.map((row) => row.height));
    if (i > 0 || offset > 0) {
      const ids = new Set(anchor?.cards?.map(({ id }) => id));
      const j = this.rows.findIndex((row) => row.key === anchor?.key || row.cards?.some(({ id }) => ids.has(id)));
      if (j >= 0) scroll.setTop(scroll.offsets[j] + Math.min(offset, this.rows[j].height - 1));
    }
    if (!this.rows.some((row) => rowHasCursor(row, this.cursor))) {
      const first = this.rows.find((row) => row.cards?.length)?.cards[0];
      this.cursor = first ? cardCursor(first.id) : this.myTurn ? null : sectionCursor("live");
    }
  }

  fold(section, value, cx) {
    this.folded[section] = value;
    localStorage.setItem(foldedKey, JSON.stringify(this.folded));
    this.gridDirty = true;
    cx.notify();
  }

  focusGrid() {
    this.filter.blur();
    this.handle.focus();
  }

  consumeLink(cx) {
    const request = shared(openKey);
    if (!request?.ready || !request.id || this.p.overlay || !this.tabId || !this.location?.store ||
      (request.tab && this.tabId !== request.tab) || this.linkPending === request.nonce) return;
    this.linkPending = request.nonce;
    cx.timer.after(0, (cx) => {
      this.linkPending = null;
      if (!windowVisible() || !this.watchShowing() || shared(openKey)?.nonce !== request.nonce) return;
      setShared(openKey, null);
      if (this.settingsOpen) this.closeSettings(cx);
      this.menu = null;
      if (this.viewer?.row.id === request.id) {
        // Report-only links must keep the same editor and its unsubmitted fields, too.
        if (request.block) this.viewer.targetBlock = request.block;
        if (this.viewer.comments.narrow && this.viewer.comments.open) this.viewer.comments.closeSidebar(cx);
        this.focusGrid();
        this.refreshCurrent(cx);
      } else this.open({ id: request.id, title: request.id }, cx, { block: request.block });
    });
  }

  open(row, cx, { initial = false, block = null } = {}) {
    if (!this.location?.store) return;
    this.cursor = cardCursor(row.id);
    this.releaseViewer();
    this.viewer = new Viewer(row, { width: this.scroller.width, height: this.scroller.height }, {
      qa: Boolean(this.p.store), location: this.location, delivery: this.delivery, focus: () => this.focusGrid(),
      inbox: this.inbox, decisionDelivery: this.decisions?.ade, block,
      timelineScroll: this.timelineScroll, homeDir: home(), platform: window()?.platform ?? "macos",
      reload: (cx) => this.refreshCurrent(cx), go: (agent) => this.focusAgent(agent),
      onSeen: (location, cx) => { if (this.location === location) this.refresh(cx); },
    });
    this.viewer.attach(cx, this.reportContent);
    if (!initial || this.onPane) this.focusGrid();
    this.refreshCurrent(cx);
  }

  releaseViewer() {
    const viewer = this.viewer;
    this.viewer = null;
    viewer?.release();
  }

  closeViewer(cx) {
    this.releaseViewer();
    this.focusGrid();
    // A direct-open QA tab may not have requested its first list yet.
    if (!this.args && this.location?.store) this.syncQuery(activeSpace(), cx);
    cx.notify();
  }

  goAgent(row) { this.focusAgent(this.live.get(authorKey(row.author))); }

  focusAgent(agent) {
    if (agent) run(agent.pane ? "pane.focus" : "terminal.peek", { terminal: agent.address });
  }

  back(cx) {
    if (this.settingsOpen) this.closeSettings(cx);
    else if (this.menu) { this.menu = null; cx.notify(); }
    else if (this.filterFocused) this.clearFilter(cx);
    else if (this.viewer) { if (!this.viewer.comments.escape(cx)) this.closeViewer(cx); }
    else useTab();
  }

  /** The mouse's back button and ⌘[: from a report to the list. A draft is kept, so an open editor does not hold it. */
  leave(cx) {
    if (this.settingsOpen) this.closeSettings(cx);
    else if (this.viewer) this.closeViewer(cx);
    else run("agent.prev"); // What ⌘[ does everywhere else.
  }

  async dump() {
    const path = `${appHome()}/data/${MOD}/qa`;
    try {
      await mkdir(path, { recursive: true });
      await writeFile(`${path}/dump.json`, JSON.stringify({
        width: this.scroller.width, height: this.scroller.height, cols: this.metrics?.cols ?? null,
        ended_loaded: this.sections?.ended.length ?? 0, ended_total: this.pages.total, live_loaded: this.sections?.live.length ?? 0,
        requests: this.requests ?? 0, next: this.pages.next, scroll_y: this.scroller.top,
        cursor: this.cursor, open: this.viewer?.row.id ?? null, error: this.pages.error,
        tab_id: this.tabId ?? null, host_active_tab: focused()?.tab ?? null, shown: this.wasShown ?? false,
        first_card_ms: this.firstCardMs ?? null, grid_frame: this.gridFrame ?? null,
        card_face: this.cardVariant, my_turn: this.myTurn, cards: this.rows.flatMap((row) => row.cards?.map(({ id }) => id) ?? []),
        settings_error: this.settingsError ? this.settingsErrorDetail : null,
        ...this.viewer?.dump(),
      }, null, 2));
    } catch (error) { console.error(`${MOD}: could not write QA dump: ${firstLine(error)}`); }
  }

  key(e, cx) {
    const key = e.keystroke;
    if (key === "escape") { if (!e.is_held) this.back(cx); } // A repeat would go on from the list to the previous tab.
    else if (this.menu) { cx.stop_propagation(); return; }
    else if (key === "cmd-r") { this.refreshCurrent(cx); cx.notify(); }
    else if (this.settingsOpen || this.filterFocused) return;
    else if (!this.viewer && (key === "/" || e.key_char === "/")) this.filter.focus();
    else if (this.viewer && !this.viewer.textFocused() && (key === "[" || key === "]")) {
      const cards = this.rows.flatMap((row) => row.cards ?? []);
      const index = cards.findIndex((row) => row.id === this.viewer.row.id);
      const next = index >= 0 ? cards[index + (key === "[" ? -1 : 1)] : null;
      if (next) this.open(next, cx);
    } else if (!this.moveCurrent(key, cx)) return;
    cx.stop_propagation();
  }

  moveCurrent(key, cx) {
    return this.viewer ? this.viewer.move(key, cx) : this.move(key, cx);
  }

  move(key, cx) {
    const rows = this.rows;
    const i = rows.findIndex((row) => rowHasCursor(row, this.cursor));
    if (i < 0) return false;
    const current = rows[i];
    const col = current.cards?.findIndex(({ id }) => cardCursor(id) === this.cursor) ?? 0;
    let j = i, x = col;
    if (key === "enter" || key === "space" || key === "g") {
      if (current.cards?.length) {
        if (key === "g") this.goAgent(current.cards[col]);
        else this.open(current.cards[col], cx);
      } else if (key !== "g") this.fold(current.section, !this.folded[current.section], cx);
      return true;
    }
    if (key === "left" || key === "right") {
      if (current.section) { this.fold(current.section, key === "left", cx); return true; }
      x += key === "left" ? -1 : 1;
      if (x < 0) { j--; x = this.metrics.cols - 1; }
      if (x >= current.cards.length && key === "right") { j++; x = 0; }
    } else if (key === "up" || key === "down") j += key === "up" ? -1 : 1;
    else if (key === "alt-up") j = rows.findLastIndex((row, k) => row.section && k < i);
    else if (key === "alt-down") j = rows.findIndex((row, k) => row.section && k > i);
    else if (key === "home" || key === "cmd-up") { j = rows.findIndex((row) => row.cards?.length); x = 0; }
    else if (key === "end" || key === "cmd-down") { j = rows.findLastIndex((row) => row.cards?.length); x = this.metrics.cols - 1; }
    else return false;
    if (rows[j]?.section || rows[j]?.cards?.length) {
      this.cursor = rows[j].section ? sectionCursor(rows[j].section) :
        cardCursor(rows[j].cards[Math.min(x, rows[j].cards.length - 1)].id);
      this.scroller.reveal(j);
    }
    cx.notify();
    return true;
  }

  openSettings(cx) {
    this.settingsOpen = true;
    this.filter.blur();
    this.settingsInputs.store.set_value(this.values?.store ?? "");
    this.settingsInputs.cli.set_value(this.values?.cli ?? cliLabel);
    this.settingsReading = { readingFlow: this.values?.readingFlow ?? "scroll", readingRuler: this.values?.readingRuler ?? false,
      decisionBadge: this.values?.decisionBadge !== false, decisionToast: this.values?.decisionToast !== false };
    this.handle.focus();
    cx.notify();
  }

  closeSettings(cx) {
    this.settingsOpen = false;
    for (const input of Object.values(this.settingsInputs)) input.blur();
    this.focusGrid();
    cx.notify();
  }

  saveSettings(cx) {
    if (checking() || this.saving) return;
    const values = { store: this.settingsInputs.store.value().trim(), cli: this.settingsInputs.cli.value().trim() || cliLabel,
      ...this.settingsReading };
    this.saving = true;
    this.settingsError = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        await this.config.save(values, { scope: "global" });
        this.applyConfig(values);
        const rev = this.configRev = Number(shared(SETTINGS_REV) ?? 0) + 1;
        setShared(SETTINGS_REV, rev);
        this.closeSettings(cx);
      } catch (error) { this.settingsError = "설정을 저장하지 못했습니다."; this.settingsErrorDetail = firstLine(error); }
      this.saving = false;
      cx.notify();
    });
  }

  browse(cx) {
    cx.spawn(async (cx) => {
      try {
        const path = await pickFolder({ prompt: "이 폴더 사용" });
        if (path && this.settingsOpen) this.settingsInputs.store.set_value(path);
      } catch (error) { this.settingsError = "폴더를 선택하지 못했습니다."; this.settingsErrorDetail = firstLine(error); }
      cx.notify();
    });
  }

  settingsView(t) {
    const field = (key) => v_flex().gap(4).child(div().text_color(t.muted).child(declaration.fields.find((f) => f.key === key).label))
      .child(h_flex().gap(6).child(Input.new(this.settingsInputs[key]).flex_1().min_w(0).h(28).px(8)
        .rounded(6).border_1().border_color(t.input).bg(t.background).text_color(t.foreground))
        .when(key === "store", (e) => e.child(control(t, "artifacts-browse", "폴더 선택", "찾아보기…", (cx) => this.browse(cx), { outlined: true }))));
    return div().absolute().inset_0().on_mouse_down("left", (_e, cx) => { cx.stop_propagation(); this.closeSettings(cx); })
      .child(v_flex().id("artifacts-settings-panel").absolute().top(42).right(8)
        .w(Math.min(340, Math.max(180, (this.scroller.width || 960) - 16)))
        .gap(10).p(12).rounded(8).border_1().border_color(t.border).bg(t.popover).shadow_lg()
        .text_size(12).on_mouse_down("left", stop).on_scroll_wheel(stop)
        .child(div().font_semibold().child("보고서 설정"))
        .child(field("store")).child(field("cli"))
        .child(v_flex().gap(4).child(div().text_color(t.muted).child("읽기 방식"))
          .child(h_flex().gap(4).children(declaration.fields.find(({ key }) => key === "readingFlow").options.map(({ value, label }) =>
            control(t, `artifacts-flow-${value}`, label, label, (cx) => { this.settingsReading.readingFlow = value; cx.notify(); },
              { outlined: true, selected: this.settingsReading.readingFlow === value })))))
        .child(control(t, "artifacts-ruler", "포인터가 가리키는 문단이나 행 표시", this.settingsReading.readingRuler ? "읽기 가이드 켬" : "읽기 가이드 끔",
          (cx) => { this.settingsReading.readingRuler = !this.settingsReading.readingRuler; cx.notify(); },
          { outlined: true, selected: this.settingsReading.readingRuler }))
        .child(h_flex().gap(4).children(declaration.fields.filter(({ key }) => key.startsWith("decision")).map(({ key, label, description }) =>
          control(t, `artifacts-${key}`, description, `${label} ${this.settingsReading[key] ? "켬" : "끔"}`,
            (cx) => { this.settingsReading[key] = !this.settingsReading[key]; cx.notify(); },
            { outlined: true, selected: this.settingsReading[key] }))))
        .when(Boolean(this.settingsError), (e) => e.child(div().text_color(t.blocked).child(this.settingsError)))
        .child(h_flex().justify_end().gap(6)
          .child(control(t, "artifacts-settings-cancel", "취소", "취소", (cx) => this.closeSettings(cx)))
          .child(control(t, "artifacts-settings-save", "설정 저장", this.saving ? "저장 중…" : "저장",
            this.saving ? null : (cx) => this.saveSettings(cx), { outlined: true }))));
  }

  header(t) {
    const controlRow = h_flex().id("artifacts-header").h(40).flex_none().px(16).gap(8).items_center()
      .bg(t.chrome).border_b_1().border_color(t.border).text_color(t.foreground);
    if (this.viewer) controlRow
      .child(control(t, "artifact-back", "목록으로 돌아가기 (Esc)", "‹ 보고서", (cx) => this.closeViewer(cx)))
      .child(div().flex_1().min_w(0).truncate().text_size(13).font_semibold().child(this.viewer.title))
      .when(Boolean(this.viewer.model), (e) => e.child(control(t, "artifact-feedback-toggle", "히스토리 열기·닫기 (h)",
        this.viewer.comments.historyTitle(this.viewer.model),
        (cx) => this.viewer.comments.toggle(cx), { selected: this.viewer.comments.open === true, outlined: true })));
    else controlRow
      .child(div().text_size(13).font_semibold().flex_none().child("보고서"))
      .child(control(t, "artifacts-scope", "공간 범위 바꾸기", this.scope === "space" ? "이 공간" : "모든 공간",
        (cx) => { this.scope = this.scope === "space" ? "all" : "space"; cx.notify(); }))
      .child(control(t, "artifacts-my-turn", "결정이 필요하거나 요청이 있는 보고서", "내 차례",
        (cx) => this.toggleMyTurn(cx), { selected: this.myTurn, outlined: true }))
      .child(div().flex_1())
      .child(Input.new(this.filter).w(168).min_w(48).h(24).px(7).text_size(12).rounded(5)
        .border_1().border_color(t.input).bg(t.background).text_color(t.foreground))
      .when(Boolean(this.pages.pages && this.scroller.width >= 520), (e) => e.child(div().text_size(11).text_color(t.dim)
        .flex_none().child(this.myTurn ? `${this.sections.ended.length}${this.pages.next ? "+" : ""}`
          : String(this.sections.live.length + this.pages.total))));
    return controlRow
      .child(control(t, "artifacts-inbox", "전체 요청함 열기", "요청함", openInbox, { outlined: true }))
      .child(control(t, "artifacts-refresh", "새로 고침 (⌘R)", (this.viewer ? this.viewer.request : this.pages.active?.first) ? icon("spinner", 14).spin(900) : "↻",
        (cx) => { this.refreshCurrent(cx); cx.notify(); }))
      .child(control(t, "artifacts-settings", "보고서 설정", icon("settings"), (cx) => this.openSettings(cx)));
  }

  card(t, row, measureFirst) {
    const { cardWidth, cardHeight } = this.metrics;
    const live = this.live.get(authorKey(row.author));
    const selected = this.cursor === cardCursor(row.id);
    const face = cardFace(row);
    const ask = face?.ask ?? row.ask;
    const offline = row.author?.machine && this.offline.has(row.author.machine);
    const name = live?.name || row.author?.name || row.author?.app || "에이전트";
    const meta = [name, row.author?.model, offline ? `${row.author.machine} 연결 끊김` : null].filter(Boolean).join(" · ");
    return v_flex().id(`artifact-card-${row.id}`).w(cardWidth).h(cardHeight).flex_none().overflow_hidden().rounded(8)
      .border_1().border_color(selected ? t.accent : t.border).bg(selected ? t.selected : t.surface)
      .cursor_pointer().hover((s) => s.bg(t.hover)).tooltip(face?.title ?? row.title)
      .when(measureFirst, (e) => e.on_size_change(({ width, height }) => {
        if (width > 0 && height > 0) this.firstCardMs ??= Date.now() - this.firstShownAt;
      }))
      .on_mouse_down("left", stop).on_click((_e, cx) => this.open(row, cx))
      .on_mouse_down("right", (ev, cx) => {
        cx.stop_propagation();
        if (this.changingReport || this.menu?.deleting) return;
        this.focusGrid();
        this.cursor = cardCursor(row.id);
        this.menu = { row, location: this.location, x: unzoom(ev.local_position.x), y: unzoom(ev.local_position.y) };
        cx.notify();
      })
      .when(this.menu?.row.id === row.id && !this.menu.deleting, e => e.relative().child(this.cardMenu(t)))
      .child(renderFace(row, this.metrics, t, this.cardVariant))
      .child(v_flex().flex_none().h(CARD_FOOTER_HEIGHT).px(CARD_PAD).py(7).gap(4).border_t_1().border_color(t.border)
        // The ask is the one thing to do, so it carries the same weight as the title.
        .child(div().h(32).flex_none().overflow_hidden().text_size(12).line_height("16px").font_medium().text_color(t.foreground).child(ask ? `→ ${ask}` : ""))
        .child(h_flex().h(16).flex_none().gap(5).items_center().text_size(11).text_color(t.muted)
          .child(div().flex_none().text_color(t.dim).child(relativeTime(row.published_ms)))
          .when(live?.status === "working", (e) => e.child(icon("spinner", 9).spin(900).text_color(t.working)))
          .when(Boolean(live?.status && live.status !== "working"), (e) => e.child(circle(6, t[live.status] ?? t.dim)))
          .when(Boolean(live?.program?.icon && live.program.tint), (e) => e.child(svg(live.program.icon).size(12).flex_none()))
          .child(div().flex_1().min_w(0).truncate().child(meta))
          .when(row.open_pins > 0, (e) => e.child(div().flex_none().text_color(t.accent).child(`⚲${row.open_pins}`)))
          .when(Boolean(this.location?.store && hasDrafts(localStorage, this.location.store, row.id)),
            (e) => e.child(div().flex_none().text_color(t.accent).tooltip("저장된 초안").child("✎")))));
  }

  skeleton(t) {
    const m = this.metrics;
    return v_flex().w(m.cardWidth).h(m.cardHeight).flex_none().rounded(8).overflow_hidden().border_1().border_color(t.border)
      .child(div().h(m.faceHeight).bg(t.background).flex_none()).child(div().m(CARD_PAD).w(64).h(5).rounded(3).bg(t.border));
  }

  changeReport(menu, cx) {
    const { row, deleting, location } = menu;
    if (location !== this.location || this.changingReport) return;
    this.changingReport = menu;
    this.reportError = null;
    let deleted = false;
    const args = ["--store", location.store, deleting ? "delete" : "confirm", "--version", String(row.version),
      ...(deleting ? ["--yes"] : row.confirmed ? ["--undo"] : []), "--", row.id];
    cx.spawn(async (cx) => {
      try {
        const out = await exec(location.cli, args, { timeout: 15000 });
        if (out.code !== 0) throw new Error(out.stderr.trim() || `ade exited ${out.code}`);
        if (deleting) {
          deleted = true;
          if (this.location === location && out.stderr?.trim()) this.reportError = `삭제됨 · 정리 경고: ${firstLine(out.stderr)}`;
          for (const journal of [this.delivery, this.decisions?.ade]) {
            if (!journal) continue;
            const ids = Object.keys(journal.read(location.store)).filter(id => id.startsWith(`${row.id}.`));
            if (ids.length) journal.cancel(location, ids, cx);
          }
        }
      } catch (error) {
        if (this.location === location) this.reportError = deleted ? `삭제됨 · 알림 정리 실패: ${firstLine(error)}`
          : firstLine(error).includes("version changed")
          ? "새 버전이 발행됐습니다. 내용을 확인한 뒤 다시 시도하세요."
          : `${deleting ? "삭제" : "확인 상태 변경"} 실패: ${firstLine(error)}`;
      } finally {
        if (this.changingReport === menu) this.changingReport = null;
        if (this.location === location) this.refresh(cx);
        cx.notify();
      }
    });
  }

  cardMenu(t) {
    const menu = this.menu, { row, x, y } = menu;
    const dismiss = (cx) => { if (this.menu === menu) { this.menu = null; cx.notify(); } };
    const item = (id, text, action, danger = false) => div().id(`artifact-menu-${id}`).h(29).px(9).flex().items_center()
      .rounded(5).role("button").accessibility_label(text).cursor_pointer().text_color(danger ? t.blocked : t.foreground)
      .hover(s => s.bg(t.hover)).on_click((_e, cx) => {
        cx.stop_propagation();
        if (this.menu !== menu) return;
        dismiss(cx);
        action(cx);
      }).child(text);
    const list = v_flex().id("artifact-card-menu").w(176).p(5).gap(2).bg(t.popover)
      .rounded(8).shadow_lg().border_1().border_color(t.border).text_size(12)
      .on_mouse_down("left", stop).on_mouse_down("right", stop).on_mouse_down_out((_e, cx) => dismiss(cx))
      .child(item("open", "열기", cx => this.open(row, cx)))
      .when(this.live.has(authorKey(row.author)), e => e.child(item("agent", "에이전트로 이동", () => this.goAgent(row))))
      .child(item("confirm", row.confirmed ? "확인 취소" : "읽음 (확인했음)", cx => this.changeReport(menu, cx)))
      .child(div().h(1).mx(6).my(2).bg(t.border))
      .child(item("delete", "삭제…", cx => { this.menu = { ...menu, deleting: true }; cx.notify(); }, true));
    return Popup.new("artifact-card-popup", div().size(1)).absolute().left(x).top(y).anchor("top_left").content(list);
  }

  deleteDialog(t) {
    const menu = this.menu, { row } = menu;
    const close = (cx) => { if (this.menu === menu) { this.menu = null; cx.notify(); } };
    return div().absolute().inset_0().flex().items_center().justify_center().bg("#00000055")
      .on_mouse_down("left", (_e, cx) => { cx.stop_propagation(); close(cx); }).on_mouse_down("right", stop)
      .child(v_flex().id("artifact-delete-dialog").w(Math.min(388, (this.scroller.width || 420) - 24))
        .p(16).gap(10).rounded(10).bg(t.popover).border_1().border_color(t.border).shadow_lg().text_size(13)
        .on_mouse_down("left", stop).on_mouse_down("right", stop)
        .child(div().font_semibold().child("보고서를 영구 삭제할까요?"))
        .child(div().max_h(64).overflow_hidden().child(`${row.title} · v${row.version}`))
        .child(div().text_color(t.muted).child("저장된 모든 버전과 첨부 파일, 의견, 결정 기록이 삭제됩니다. 외부 원본과 초안은 남습니다. 이 작업은 되돌릴 수 없습니다."))
        .child(h_flex().justify_end().gap(8)
          .child(control(t, "artifact-delete-cancel", "취소 (Esc)", "취소", close, { outlined: true }))
          .child(control(t, "artifact-delete-confirm", "보고서 영구 삭제", div().text_color(t.blocked).font_semibold().child("영구 삭제"),
            cx => { if (this.menu === menu) { close(cx); this.changeReport(menu, cx); } }, { outlined: true }))));
  }

  gridRow(t, row, measureFirst) {
    const { section, height, cards, skeletons, footer } = row;
    if (row.spacer) return div().h(height).flex_none();
    if (section) {
      const live = section === "live", total = live ? this.sections.live.length : this.pages.total;
      // Air above the label and little below it ties the label to its own cards.
      // Align the chevron with the cards and toolbar title; the pill extends around it.
      return h_flex().h(height).flex_none().px(this.metrics.inset - 6).pt(10).pb(6).items_center()
        .child(h_flex().id(`artifacts-${section}`).h(24).px(6).gap(6).flex_none().items_center()
          .text_size(12).font_semibold().text_color(t.muted).rounded(5).cursor_pointer()
          .when(this.cursor === sectionCursor(section), (e) => e.bg(t.selected).text_color(t.foreground))
          .hover((s) => s.bg(t.hover)).on_click((_e, cx) => { this.cursor = sectionCursor(section); this.focusGrid(); this.fold(section, !this.folded[section], cx); })
          .child(icon(this.folded[section] ? "chevron-right" : "chevron-down", 11))
          .child(live ? "활성" : this.sections.ended.some(row => row.confirmed) ? "종료 · 확인했음" : "종료").child(div().font_normal().text_color(t.dim).child(String(total))));
    }
    if (footer) {
      const message = footer === "artifacts-end" ? `보고서 ${this.pages.total}개를 모두 표시했습니다` : `다음 보고서를 불러오지 못했습니다`;
      return h_flex().id(footer).h(height).px(this.metrics.inset).items_center().gap(8).text_size(11)
        .text_color(footer === "artifacts-end" ? t.dim : t.blocked).child(div().min_w(0).truncate().child(message))
        .when(footer !== "artifacts-end", (e) => e.child(control(t, "artifacts-load-retry", "다음 페이지 다시 불러오기", "다시 시도", (cx) => { this.load(false, cx, true); cx.notify(); })));
    }
    return h_flex().id(`artifacts-row-${row.key}`).h(height).px(this.metrics.inset).gap(this.metrics.gap).items_start()
      .children(cards.map((card, i) => this.card(t, card, measureFirst && i === 0)))
      .children(Array.from({ length: skeletons }, () => this.skeleton(t)));
  }

  notice(t, message, actionId, label, action) {
    return h_flex().px(16).py(12).gap(8).items_center().text_size(12).text_color(t.muted)
      .child(div().min_w(0).child(message)).child(control(t, actionId, label, label, action, { outlined: true }));
  }

  grid(t) {
    const qa = this.p.store && this.firstShownAt != null;
    const targetSamples = this.p.gridSamples === 5 ? 5 : 1;
    const start = qa && this.scroller.width > 0 && !this.gridFrame && !this.gridFrameSample ? Date.now() : null;
    let cards = 0;
    const view = this.scroller.view(t, (i) => {
      const row = this.rows[i], count = row.cards?.length ?? 0;
      const measureFirst = qa && this.firstCardMs == null && cards === 0 && count > 0;
      cards += count;
      return this.gridRow(t, row, measureFirst);
    });
    if (start === null || !cards) return view;
    const build_ms = Date.now() - start;
    const sample = this.gridFrameSample = this.gridFrameSeq = (this.gridFrameSeq ?? 0) + 1;
    return view.child(div().id(`artifacts-grid-frame-${sample}`).absolute().top(0).left(0).w(1).h(1)
      .on_size_change((_size, cx) => {
        if (this.gridFrameSample !== sample) return;
        const measurement = { cards, build_ms, layout_callback_ms: Date.now() - start };
        this.gridFrameSample = null;
        if (targetSamples === 1) { this.gridFrame = measurement; return; }
        if (this.gridFrameSamples?.[0]?.cards !== cards) this.gridFrameSamples = [];
        const samples = this.gridFrameSamples;
        samples.push(measurement);
        if (samples.length === targetSamples) this.gridFrame = { cards,
          build_ms: median(samples, "build_ms"), layout_callback_ms: median(samples, "layout_callback_ms"), samples };
        else cx.notify();
      }));
  }

  body(t, space, cx) {
    if (this.viewer) {
      const flow = ["scroll", "step"].includes(this.p.readingFlow) ? this.p.readingFlow : this.values?.readingFlow ?? "scroll";
      const overview = ["ask-first", "leads"].includes(this.p.overview) ? this.p.overview : "now";
      const ruler = typeof this.p.readingRuler === "boolean" ? this.p.readingRuler : this.values?.readingRuler ?? false;
      this.viewer.setReading(flow, overview, ruler);
      return this.viewer.view(t, (cx) => this.refreshCurrent(cx), this.live, space?.id, cx);
    }
    if (!this.values) return div();
    if (!this.location.store) return this.notice(t, this.settingsError || "에이전트 보고서를 모으려면 설정에서 저장 폴더를 지정하세요.",
      "artifacts-empty-settings", "설정 열기", (cx) => this.openSettings(cx));
    if (!this.pages.pages && !this.pages.error) {
      return h_flex().id("artifacts-loading").px(this.metrics.inset).pt(12).gap(this.metrics.gap).items_start()
        .children(Array.from({ length: this.metrics.cols }, () => this.skeleton(t)));
    }
    const empty = this.myTurn ? !this.sections.ended.length && !this.pages.next : !this.sections.live.length && !this.pages.total;
    if (this.pages.pages && empty && !this.pages.error) {
      if (this.myTurn) return this.notice(t, "결정이 필요하거나 요청이 있는 보고서가 없습니다.", "artifacts-clear-turn", "전체 보기",
        (cx) => this.toggleMyTurn(cx));
      if (this.query) return this.notice(t, `“${this.query}”에 맞는 보고서가 없습니다`, "artifacts-clear-filter", "검색 지우기", (cx) => this.clearFilter(cx));
      return this.notice(t, "아직 보고서가 없습니다. 에이전트가 발행한 보고서가 여기에 표시됩니다.", "artifacts-empty-refresh", "새로 고침", (cx) => { this.refreshCurrent(cx); cx.notify(); });
    }
    return v_flex().flex_1().min_h(0)
      .when(this.pages.failed === "first", (e) => e.child(this.notice(t, "보고서 목록을 불러오지 못했습니다",
        "artifacts-refresh-retry", "다시 시도", (cx) => { this.refreshCurrent(cx); cx.notify(); })))
      .when(Boolean(this.pages.pages), (e) => e.child(this.grid(t)));
  }

  render(cx) {
    const t = theme();
    if (this.role === "launcher") return div();
    this.syncConfig(cx);
    const space = activeSpace();
    const allPanes = panes();
    if (this.role === "button") {
      const tab = artifactsTab(space, allPanes);
      const current = space?.tabs.find((item) => item.active);
      if (!checking() && space && current && current.id !== tab?.id) {
        const key = previousKey(space.id);
        if (shared(key) !== current.id) setShared(key, current.id);
      }
      const tree = layout();
      this.syncInbox(tree, cx);
      const showing = shownIn(tree, MOD, (p) => p?.role === "button") && windowVisible();
      this.syncWatch(showing, cx);
      const count = this.unseen ?? 0;
      return h_flex().size_full().items_center().bg(t.chrome).border_b_1().border_color(t.border)
        .child(control(t, "artifacts-entry", count ? `보고서 · 새 글 ${count}개` : "보고서",
          h_flex().relative().child(icon("archive"))
            .when(count > 0, e => e.child(circle(5, t.accent).absolute().top(-2).right(-3))),
          useTab, { selected: tab?.active === true }));
    }
    if (!checking() && this.location?.store) this.delivery?.sync(this.location, cx);
    const isVisible = windowVisible();
    const here = focused();
    const currentId = activeTabId(space, here);
    const shown = Boolean(this.p.overlay || (this.tabId && currentId === this.tabId));
    // A retained mod pane is not entitled to focus just because the app drew another tab.
    const onPane = shown && Boolean(this.p.overlay || allPanes.some((pane) =>
      pane.mod === MOD && pane.tab === this.tabId && pane.pane === here?.pane));
    if (!checking() && onPane !== this.onPane) {
      this.onPane = onPane;
      // GPUI rejects focus mutations during render or layout.
      cx.timer.after(0, () => {
        if (onPane !== this.onPane) return;
        if (onPane && !this.p.overlay) this.handle.focus();
        else if (!onPane) {
          this.filter.blur();
          for (const input of Object.values(this.settingsInputs)) input.blur();
        }
      });
    }
    if (shown && isVisible) this.firstShownAt ??= Date.now();
    this.syncWatch(shown && isVisible, cx);
    this.offline = new Set(machines().filter((machine) => machine.layout === "unavailable").map((machine) => machine.name));
    if (!checking() && shown && isVisible && this.location) {
      this.consumeLink(cx);
      const hadQuery = this.args;
      this.syncQuery(space, cx);
      if (!this.wasShown && hadQuery === this.args) this.refresh(cx);
    }
    this.wasShown = shown && isVisible;
    this.syncGrid();
    if (shown && isVisible && !this.viewer && (this.myTurn || !this.folded.ended) && !this.pages.error && !this.pages.active &&
      nearEnd({ top: this.scroller.top, total: this.scroller.total(), height: this.scroller.height })) {
      this.load(false, cx);
      this.syncGrid();
    }
    return v_flex().id("artifacts-root").relative().size_full().min_h(0).bg(t.canvas).text_color(t.foreground)
      .on_size_change(({ width, height }, cx) => {
        // Only a laid-out tab copy can bind to the shown tab. The launcher's target
        // can be a different copy (for example, when a QA tab is open).
        if (this.tabId || this.p.overlay || checking() || width <= 0 || height <= 0) return;
        const tab = activeSpace()?.tabs.find((item) => item.active);
        if (!tab || !panes().some((pane) => pane.mod === MOD && pane.tab === tab.id)) return;
        this.tabId = tab.id;
        cx.notify();
      })
      .track_focus(this.handle).on_key_down((e, cx) => this.key(e, cx))
      .when(Boolean(this.viewer), (e) => e.on_mouse_down("back", (_e, cx) => { cx.stop_propagation(); this.leave(cx); }))
      .child(this.header(t))
      .when(Boolean(this.reportError), e => e.child(this.notice(t, this.reportError, "artifact-action-dismiss", "닫기",
        cx => { this.reportError = null; cx.notify(); })))
      .child(this.body(t, space, cx))
      .when(Boolean(this.settingsOpen), (e) => e.child(this.settingsView(t)))
      .when(Boolean(this.menu?.deleting), e => e.child(this.deleteDialog(t)));
  }
}
