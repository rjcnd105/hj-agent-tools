// Cloned from "agents" in herdr-app 0.1.16. Sub-agents take the keyboard
// in their pane even without a reported status. Server URLs follow the terminal
// that owns them, or the space they were started in for detached processes.
// To show standalone servers separately, add this below Agents in sidebar-lists:
//   { "id": "servers", "type": "block", "hidden": true, "size": { "px": 30 },
//     "content": { "mod": "hj-agents", "props": { "view": "servers" } } }
// Without the block, standalone servers stay in the Agents list.

// Agents in grouped or priority views; parents take their most urgent sub-agent's place.

import { View, div, image, svg } from "gpui-kit";
import { v_flex, h_flex, Scrollbar } from "gpui-base";
import { agents, terminals, panes, focused, spaces, run, theme, shared, setShared, setAgentOrder, openOverlay, closeOverlay, props, window, layout, checking, exec, home, readTextFile, watchFolder } from "herdr";
import { buildAgentMenuItems, buildAgentRows, buildClosePlan, buildServerMenuItems, buildShellServerGroups, buildStopServerPlan, countServerRows, liveChildren, openUrlCommand, pruneStoppedServer, shortUrl, worktreeName } from "./model.js";
// Copied from herdr/lib/mod-config.js by `just herdr-mods`.
import { createModConfig, SETTINGS_REV } from "./mod-config.js";
import { projectLocation } from "./mod-project.js";
import { defaultsOf } from "./mod-settings.js";
import declaration from "./settings.js";
import { HJ_CONFIG, modifiersMatch, openInApp } from "./hj-config.js";
import { shownIn } from "./shown.js";
import { createAgentNotices, supportsNoticeAddress } from "./agent-notice.js";

const agentNotices = createAgentNotices({ home, readTextFile, exec });
const where = () => projectLocation(spaces(), focused());
const modConfig = createModConfig({
  settings: declaration, home, exec, readTextFile, checking, where, revision: () => shared(SETTINGS_REV),
});
// Links settings are read for the active Project on click; they don't need a render-time watch.
const hjConfig = createModConfig({ ...HJ_CONFIG, home, exec, readTextFile, checking, where });
const SERVER_POLL_MS = 12_000, SERVER_REFRESH_MS = 2_000, NARROW_SIDEBAR_PX = 160;
let agentsConfig = defaultsOf(declaration);
const mountConfig = (view, cx) => modConfig.mount(view, cx, {
  watchFolder,
  shown: () => shownIn(layout(), "hj-agents"),
  onConfig({ config }) { agentsConfig = config; },
  onChange(_result, cx) { cx.notify(); },
});

function find(node, id) {
  if (node?.id === id) return node;
  for (const child of node?.children ?? []) {
    const found = find(child, id);
    if (found) return found;
  }
  return null;
}

// The sidebar's rail goes by its width, not a flag: dragging its edge narrows it too.
// Render passes the layout it already read: every layout() call copies the whole tree into JS.
const narrow = (tree = layout()) => (find(tree, "sidebar")?.size?.px ?? Infinity) < NARROW_SIDEBAR_PX;

const SERVER_HEADER_PX = 30, SERVER_ROW_PX = 23, SERVER_BODY_PADDING = 4;
let snapshot = { byTerminal: {}, detached: [] }, snapshotVersion = 0;
let rawJson = "", inFlight = false, lastPollAt = 0, backoffUntil = 0;
let latestTerminalKey = null, scannedTerminalKey = null;
// The navigation order last handed to the host, which keeps it until the next call.
let agentOrderKey = null;

// `collapsed`: the sidebar's state when the caller already knows it, so no second layout() read.
function pollAllowed(now = Date.now(), collapsed) {
  return agentsConfig.serversEnabled && !checking() && now >= backoffUntil && !(collapsed ?? narrow()) && window()?.active !== false;
}

// Terminate a server PID and its descendant tree (post-order), never touching guardPid (the parent agent/shell).
const STOP_PID_SH = `
pid="$1"; guard="$2"
[ "$pid" -gt 1 ] 2>/dev/null || exit 1
[ "$pid" = "$guard" ] && exit 1
tree() {
  ps -axo pid=,ppid= | awk -v root="$1" -v guard="$2" '
    { p=$1+0; pp=$2+0; kids[pp]=kids[pp] " " p }
    END {
      q[1]=root; h=1; t=1; seen[root]=1
      while (h<=t) {
        cur=q[h++]
        if (cur != guard && cur > 1) out[++n]=cur
        m=split(kids[cur], arr, " ")
        for (i=1; i<=m; i++) {
          c=arr[i]+0
          if (c > 1 && c != guard && !seen[c]) { seen[c]=1; q[++t]=c }
        }
      }
      for (i=n; i>=1; i--) printf "%d ", out[i]
    }'
}
pids="$(tree "$pid" "$guard")"
[ -n "$pids" ] || exit 0
kill -TERM $pids 2>/dev/null || true
i=0
while [ $i -lt 8 ]; do
  kill -0 "$pid" 2>/dev/null || exit 0
  sleep 0.1
  i=$((i+1))
done
pids="$(tree "$pid" "$guard")"
[ -n "$pids" ] && kill -KILL $pids 2>/dev/null || true
`;

const FALLBACK_SEND_SH = 'PATH="$HOME/.local/bin:/opt/homebrew/bin:$PATH"; command -v hc >/dev/null 2>&1 && hc send "$1" "$2" </dev/null >/dev/null 2>&1 &';

async function pollServers(cx, force = false) {
  const now = Date.now();
  if (inFlight || (!force && now - lastPollAt < SERVER_REFRESH_MS) || !pollAllowed(now)) return;
  inFlight = true;
  lastPollAt = now;
  scannedTerminalKey = latestTerminalKey;
  try {
    const args = ["servers", "--json"];
    // A space's configured folder need not contain any terminal's current cwd.
    // Pass it so the scanner doesn't filter out detached listeners we can place.
    const folders = spaces().filter((s) => !s.machine && s.folder).map((s) => s.folder);
    if (folders.length) args.push("--spaces", JSON.stringify([...new Set(folders)]));
    const commands = ["hj-team", `${home()}/.local/bin/hj-team`];
    for (const command of commands) {
      let stdout, next;
      try {
        const result = await exec(command, args, { timeout: 5000 });
        if (result.code !== 0) continue;
        stdout = result.stdout;
        if (!force && stdout === rawJson) return;
        const { byTerminal, detached } = JSON.parse(stdout);
        if (!byTerminal || typeof byTerminal !== "object" || Array.isArray(byTerminal) || !Array.isArray(detached)) continue;
        next = { byTerminal, detached };
      } catch { continue; }
      rawJson = stdout;
      // updatedAt can change on every scan without changing any rows.
      if (JSON.stringify(next) !== JSON.stringify(snapshot) || JSON.stringify(next) !== JSON.stringify(shared("hj-agents.servers"))) {
        snapshot = next;
        snapshotVersion++;
        setShared("hj-agents.servers", snapshot);
        cx.notify();
      } else if (!shared("hj-agents.servers")) {
        setShared("hj-agents.servers", snapshot);
      }
      return;
    }
    backoffUntil = Date.now() + 60000;
  } finally {
    inFlight = false;
  }
}

// To the rail (on macOS wide enough for the traffic lights), or back to the width it had.
function toggleSidebar() {
  const width = find(layout(), "sidebar")?.size?.px;
  if (!narrow()) setShared("sidebar.width", width);
  // Mods edited before the rail went by width still read the flag.
  setShared("sidebar.collapsed", !narrow());
  run("layout.resize", { id: "sidebar", px: narrow() ? (shared("sidebar.width") ?? 268) : window()?.platform === "macos" ? 76 : 44 });
}

// Drops what an agent puts before its title: a status glyph or spinner and the separator
// after it ("✦  Working", "⠋ - Thinking"), and Codex's blinking "[ ! ] " / "[ . ] " mark.
// Stops at an opening bracket or quote, so a title that starts with one ("[web] login") keeps it.
const clean = (s) => (s ?? "").replace(/^[^\p{L}\p{N}\p{Ps}\p{Pi}]+/u, "").replace(/^\[ [!.] \] /, "").trim();

function leadPanes(all) {
  const leads = new Map();
  for (const p of all) {
    if (!p.terminal) continue;
    const current = leads.get(p.tab);
    // First agent, else first focused terminal, else first terminal in the tab.
    if (!current || (!current.program?.agent && (p.program?.agent || (!current.focused && p.focused)))) leads.set(p.tab, p);
  }
  return leads;
}

function title(tab, l) {
  const prog = l?.program?.name;
  const live = clean(l?.title);
  // clean() would strip a path's leading ~ or /: test the title with only its status glyph gone.
  const path = /^[~/]|^[A-Za-z]:\\/.test((l?.title ?? "").replace(/^[^\p{L}\p{N}~/]+/u, ""));
  const telling = live && live !== (l?.terminal ?? l?.address) && live !== prog && !path && !live.includes("@") && live.toLowerCase() !== l?.program?.key;
  return (tab.name === prog || !tab.named) && telling ? live : tab.name;
}
const RANK = { blocked: 4, done: 3, working: 2, idle: 1 };
// A sub-agent without a pane isn't in agents(): its raw word, error counting as
// blocked. It's never done: it reports to its parent, and the parent's done is the news.
const kidStatus = (k, listed) => {
  const s = listed.get(k.address) ?? k.status;
  return s === "error" ? "blocked" : s === "done" ? "idle" : s;
};
const SORTS = [
  { id: "priority", label: "Priority", icon: "clock" },
  { id: "grouped", label: "Grouped by space", icon: "layers" },
];
const sortOf = () => SORTS.find((s) => s.id === shared("agents.sort")) ?? SORTS[0];
const SECTION = { 4: "Needs you", 3: "Done", 2: "Working", 1: "Idle" };
const SECTION_STATUS = { 4: "blocked", 3: "done", 2: "working" };

function duration(ms) {
  const m = Math.floor(ms / 60000);
  if (m < 1) return "<1m";
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  return h < 24 ? `${h}h` : `${Math.floor(h / 24)}d`;
}

// The agent's icon from the app's program table: a one-color glyph or a picture.
function icon(p, size, color) {
  if (!p?.icon) return null;
  return p.tint ? svg(p.icon).size(size).flex_none().text_color(color) : image(p.icon).w(size).h(size).flex_none();
}

function treeLines(t, lines, height) {
  return lines.map((line) => div().w(9).h(height).mr(4).flex_none().self_start()
    .when(line === "│" || line === "├", (el) => el.border_l(1.5).border_color(t.input))
    .when(line === "├", (el) => el.child(div().h(height / 2).border_b(1.5).border_color(t.input)))
    .when(line === "└", (el) => el.child(div().h(height / 2).border_l(1.5).border_b(1.5).rounded_bl(6).border_color(t.input))));
}

// A terminal's folder → the linked worktree it is in (null: the repository's own checkout, no
// repository, or not answered yet). Asked once for as long as a row is in that folder.
const worktrees = new Map();

// The worktree a row's terminal is in: a small branch mark and the worktree's name, fainter than dim.
function worktreeChip(t, id, name) {
  return h_flex().id(id).min_w(0).gap(2).items_center().text_color(t.dim).opacity(0.55).tooltip(`Worktree: ${name}`)
    .child(svg("mods/workspace-chrome/git-branch.svg").size(10).flex_none())
    .child(div().min_w(0).truncate().text_size(10.5).child(name));
}

function focusTerminal(terminal) {
  const inPane = panes().some((p) => p.terminal === terminal);
  run(inPane ? "pane.focus" : "terminal.peek", { terminal });
}

export default class Agents extends View {
  init(_props, cx) {
    if (props()?.sortMenu) return;
    if (props()?.agentMenu || props()?.serverMenu) {
      this.menuAt = -1;
      this.handle = cx.focus_handle();
      this.handle.focus();
      return;
    }
    this.expandedServers = new Set();
    if (props()?.view === "servers") {
      if (checking()) return;
      mountConfig(this, cx);
      this.wake(cx);
      return;
    }
    this.folded = new Set();
    // Each agent's last state and when it changed (ms), kept across restarts.
    try { this.changed = JSON.parse(localStorage.getItem("changed") ?? "{}"); } catch { this.changed = {}; }
    if (!this.changed || typeof this.changed !== "object" || Array.isArray(this.changed)) this.changed = {};
    try { this.pendingPins = JSON.parse(localStorage.getItem("pins") ?? "[]"); } catch { this.pendingPins = []; }
    if (!Array.isArray(this.pendingPins)) this.pendingPins = [];
    if (checking()) return;
    mountConfig(this, cx);
    if (!this.pendingPins.length) localStorage.removeItem("pins");
    this.migratingPins = new Set();
    this.wake(cx);
  }

  // Timers run only while this copy's block is shown: one that fires hidden ends there, and the
  // render that shows the block again starts it. A hidden sidebar costs no scan and no repaint.
  wake(cx) {
    if (checking() || props()?.sortMenu || props()?.agentMenu || props()?.serverMenu) return;
    const servers = props()?.view === "servers";
    const shown = () => shownIn(layout(), "hj-agents", (p) => (p?.view === "servers") === servers);
    if (!this.serverTimer) {
      this.serverTimer = cx.timer.after(servers ? SERVER_REFRESH_MS : SERVER_POLL_MS, (cx) => {
        this.serverTimer = null;
        if (!shown()) return;
        if (!servers) {
          if (pollAllowed()) cx.spawn(pollServers);
        } else {
          if (this.seenVersion !== snapshotVersion || this.seenFolded !== Boolean(shared("servers.folded")) || this.seenRescan !== (shared("hj-agents.servers.rescan") ?? 0)) cx.notify();
          // Normally Agents scans. A standalone Servers copy can bootstrap the snapshot.
          if (snapshotVersion === 0 && pollAllowed() && Date.now() - lastPollAt >= SERVER_POLL_MS) cx.spawn(pollServers);
        }
        this.wake(cx);
      });
    }
    // Durations ("3m") age between events: redraw them twice a minute.
    if (!servers && !this.clock) {
      this.clock = cx.timer.after(30000, (cx) => {
        this.clock = null;
        if (shown()) { cx.notify(); this.wake(cx); }
      });
    }
  }

  close() {
    this.serverTimer?.cancel?.();
    this.clock?.cancel?.();
    modConfig.unmount(this);
  }

  refreshOnTerminalChange(cx, list, all) {
    // Ignore cursor, selection, and title updates: they don't change the scan.
    latestTerminalKey = JSON.stringify([
      list.map((a) => [a.address, a.status]),
      all.map((t) => [t.address, t.state, t.pid, t.parent, t.labels?.["hc.team.parent"], t.cwd, t.status, t.labels?.["hj.url"], t.labels?.["hj.urls"]]),
    ]);
    // Render calls this only while the sidebar is wide.
    if (latestTerminalKey === scannedTerminalKey || this.serverRefreshQueued || !pollAllowed(Date.now(), false)) return;
    this.serverRefreshQueued = true;
    cx.spawn(async (cx) => {
      try {
        // Start after the render, and coalesce changes that arrive during a scan.
        do {
          await cx.sleep(Math.max(inFlight ? 250 : 0, lastPollAt + SERVER_REFRESH_MS - Date.now()));
        } while (pollAllowed() && latestTerminalKey !== scannedTerminalKey && (inFlight || Date.now() - lastPollAt < SERVER_REFRESH_MS));
      } finally {
        this.serverRefreshQueued = false;
      }
      if (latestTerminalKey !== scannedTerminalKey) await pollServers(cx);
    });
  }

  // Asks git about the folders it hasn't yet; a row draws without a worktree until the answer comes.
  resolveWorktrees(cx, cwds) {
    for (const cwd of worktrees.keys()) if (!cwds.has(cwd)) worktrees.delete(cwd);
    for (const cwd of cwds) {
      if (worktrees.has(cwd)) continue;
      worktrees.set(cwd, null);
      cx.spawn(async (cx) => {
        const r = await exec("git", ["--no-optional-locks", "rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir", "--show-toplevel"], { cwd, timeout: 5000 }).catch(() => null);
        const name = r?.code === 0 ? worktreeName(r.stdout) : null;
        if (!name || !worktrees.has(cwd)) return;
        worktrees.set(cwd, name);
        setShared("hj-agents.worktrees", Object.fromEntries([...worktrees.entries()].filter(([, v]) => Boolean(v))));
        cx.notify();
      });
    }
  }

  // Stamps agents whose state changed. Done and idle count as one: looking at a
  // finished agent turns done into idle, and looking isn't the agent doing anything.
  track(list, now) {
    let dirty = false;
    for (const a of list) {
      const s = a.status === "done" ? "idle" : a.status;
      if (this.changed[a.address]?.s === s) continue;
      this.changed[a.address] = { s, at: now };
      dirty = true;
    }
    if (!dirty) return;
    // Gone and old: the list alone is empty right after a start.
    const listed = new Set(list.map((a) => a.address));
    for (const [k, c] of Object.entries(this.changed)) if (!listed.has(k) && now - c.at > 30 * 86400000) delete this.changed[k];
    localStorage.setItem("changed", JSON.stringify(this.changed));
  }

  // Keep offline pins until their terminal returns, and keep each pending until
  // core echoes the label so a failed write doesn't erase the old pin.
  migratePins(all) {
    const listed = new Map(all.filter((t) => t.state === "live").map((t) => [t.address, t]));
    const pending = this.pendingPins.filter((address) => {
      const terminal = listed.get(address);
      if (!terminal) return true;
      if (terminal.labels?.["herdr.pinned"]) return false;
      if (!this.migratingPins.has(address)) {
        this.migratingPins.add(address);
        run("terminal.pin", { terminal: address, pinned: true });
      }
      return true;
    });
    if (pending.length === this.pendingPins.length) return;
    this.pendingPins = pending;
    if (pending.length) localStorage.setItem("pins", JSON.stringify(pending));
    else localStorage.removeItem("pins");
  }

  since(a) {
    return this.changed[a.address]?.at ?? 0;
  }

  rank(a) {
    return RANK[a.status] ?? 0;
  }

  openServerMenu(e, target) {
    openOverlay({
      mod: "hj-agents",
      kind: "popup",
      width: 240,
      ...(e?.position ? { at: e.position } : {}),
      props: { serverMenu: target },
    });
  }

  async stopServer(target) {
    const plan = buildStopServerPlan(target, { agents: agents(), terminals: terminals() });
    if (!plan.kill) return;
    // Optimistically clear the row across sidebar and standalone Servers views right away.
    const cur = shared("hj-agents.servers") ?? snapshot;
    const pruned = pruneStoppedServer(cur, {
      pid: plan.kill.kind === "pid" ? plan.kill.pid : target?.srv?.pid,
      terminal: plan.kill.kind === "terminal" ? plan.kill.terminal : null,
    });
    snapshot = pruned;
    snapshotVersion++;
    rawJson = "";
    setShared("hj-agents.servers", pruned);

    try {
      if (plan.kill.kind === "terminal") {
        run("terminal.kill", { terminal: plan.kill.terminal });
      } else {
        await exec("/bin/sh", ["-c", STOP_PID_SH, "_", String(plan.kill.pid), String(plan.kill.ownerPid ?? 0)], { timeout: 5000 }).catch(() => null);
      }

      if (plan.notice && supportsNoticeAddress(plan.parentAgent)) {
        const parent = terminals().find((t) => t?.address === plan.parentAgent);
        if (await agentNotices.isHooked(plan.parentAgent, Number(parent?.created_ms ?? 0))) {
          // Zero-turn passive notice: consumed automatically on the agent's next prompt or tool call.
          const { event, url, port, pid, text } = plan.notice;
          await agentNotices.append(plan.parentAgent, { ts: Date.now(), event, url, port, pid, text }).catch(() => null);
        } else if (!plan.redundantHcSend) {
          // Fallback for already-running or non-hooked agents: fire-and-forget so a draft pause never freezes the menu.
          await exec("/bin/sh", ["-c", FALLBACK_SEND_SH, "_", plan.parentAgent, plan.notice.fallbackText], { timeout: 2000 }).catch(() => null);
        }
      }
    } finally {
      setShared("hj-agents.servers.rescan", Date.now());
    }
  }

  chooseServerMenuItem(item, target, cx) {
    if (!item || this.stopping) return;
    if (item.action === "copy-url") {
      if (item.value) cx?.write_to_clipboard?.(item.value);
      closeOverlay(props()?.overlay);
      return;
    }
    if (item.action === "focus-terminal") {
      closeOverlay(props()?.overlay);
      if (item.value) focusTerminal(item.value);
      return;
    }
    if (item.action === "stop-server") {
      this.stopping = true;
      cx.notify();
      cx.spawn(async () => {
        try { await this.stopServer(target); }
        finally { closeOverlay(props()?.overlay); }
      });
    }
  }

  serverMenu(t) {
    const target = props()?.serverMenu ?? {};
    const items = buildServerMenuItems(target, { agents: agents(), terminals: terminals() });
    if (this.menuAt >= items.length) this.menuAt = items.length - 1;
    const header = shortUrl(target.srv?.url ?? "");
    return v_flex()
      .id("server-menu")
      .track_focus(this.handle)
      .w_full()
      .min_h(0)
      .p(5)
      .bg(t.popover)
      .text_size(12.8)
      .on_key_down((e, cx) => {
        if (e.key === "down" && items.length) this.menuAt = this.menuAt < 0 ? 0 : (this.menuAt + 1) % items.length;
        else if (e.key === "up" && items.length) this.menuAt = this.menuAt < 0 ? items.length - 1 : (this.menuAt + items.length - 1) % items.length;
        else if (e.key === "enter" && this.menuAt >= 0) this.chooseServerMenuItem(items[this.menuAt], target, cx);
        else if (e.key === "escape" && !this.stopping) closeOverlay(props()?.overlay);
        else return;
        cx.stop_propagation();
        cx.notify();
      })
      .when(Boolean(header), (el) => el.child(div().px(8).pt(4).pb(6).truncate().text_size(11).text_color(t.dim).child(header)))
      .children(items.map((item, i) => v_flex()
        .when(item.separator, (el) => el.child(div().mx(7).my(4).h(1).bg(t.border)))
        .child(h_flex()
          .id(`server-mi-${item.id}`)
          .h(31)
          .px(8)
          .gap(9)
          .rounded(7)
          .items_center()
          .text_color(t.foreground)
          .cursor_pointer()
          .when(i === this.menuAt, (el) => el.bg(t.selected))
          .hover((el) => el.bg(t.hover))
          .on_hover((on, cx) => {
            if (on && this.menuAt !== i) {
              this.menuAt = i;
              cx.notify();
            }
          })
          .on_click((_e, cx) => this.chooseServerMenuItem(item, target, cx))
          .child(svg(`mods/workspace-chrome/${item.icon}.svg`).size(14).flex_none().text_color(t.muted))
          .child(div().flex_1().min_w(0).truncate().child(this.stopping && item.action === "stop-server" ? "Stopping…" : item.label))
          .when(Boolean(item.hint), (el) => el.child(div().flex_none().text_size(11).text_color(t.dim).child(item.hint))))));
  }

  openAgentMenu(e, target) {
    openOverlay({
      mod: "hj-agents",
      kind: "popup",
      width: 220,
      ...(e?.position ? { at: e.position } : {}),
      props: { agentMenu: target },
    });
  }

  chooseAgentMenuItem(item, target, cx) {
    if (!item) return;
    if (item.action === "copy-id") {
      if (item.value) cx?.write_to_clipboard?.(item.value);
      closeOverlay(props()?.overlay);
      return;
    }
    closeOverlay(props()?.overlay);
    if (item.action === "close") {
      const plan = buildClosePlan(target?.address, terminals(), panes());
      for (const cmd of plan.commands) run(cmd.name, cmd.args);
      return;
    }
    if (item.command) run(item.command.name, item.command.args ?? {});
  }

  agentMenu(t) {
    const target = props()?.agentMenu ?? {};
    const items = buildAgentMenuItems(target, { agents: agents(), terminals: terminals(), panes: panes() });
    if (this.menuAt >= items.length) this.menuAt = items.length - 1;
    return v_flex()
      .id("agent-menu")
      .track_focus(this.handle)
      .w_full()
      .min_h(0)
      .p(5)
      .bg(t.popover)
      .text_size(12.8)
      .on_key_down((e, cx) => {
        if (e.key === "down" && items.length) this.menuAt = this.menuAt < 0 ? 0 : (this.menuAt + 1) % items.length;
        else if (e.key === "up" && items.length) this.menuAt = this.menuAt < 0 ? items.length - 1 : (this.menuAt + items.length - 1) % items.length;
        else if (e.key === "enter" && this.menuAt >= 0) this.chooseAgentMenuItem(items[this.menuAt], target, cx);
        else if (e.key === "escape") closeOverlay(props()?.overlay);
        else return;
        cx.stop_propagation();
        cx.notify();
      })
      .when(Boolean(target.label), (el) => el.child(div().px(8).pt(4).pb(6).truncate().text_size(11).text_color(t.dim).child(target.label)))
      .children(items.map((item, i) => v_flex()
        .when(item.separator, (el) => el.child(div().mx(7).my(4).h(1).bg(t.border)))
        .child(h_flex()
          .id(`agent-mi-${item.id}`)
          .h(31)
          .px(8)
          .gap(9)
          .rounded(7)
          .items_center()
          .text_color(t.foreground)
          .cursor_pointer()
          .when(i === this.menuAt, (el) => el.bg(t.selected))
          .hover((el) => el.bg(t.hover))
          .on_hover((on, cx) => {
            if (on && this.menuAt !== i) {
              this.menuAt = i;
              cx.notify();
            }
          })
          .on_click((_e, cx) => this.chooseAgentMenuItem(item, target, cx))
          .child(svg(`mods/workspace-chrome/${item.icon}.svg`).size(14).flex_none().text_color(t.muted))
          .child(div().flex_1().min_w(0).truncate().child(item.label))
          .when(Boolean(item.hint), (el) => el.child(div().flex_none().text_size(11).text_color(t.dim).child(item.hint))))));
  }

  sortMenu(t) {
    const on = sortOf().id;
    return v_flex()
      .w_full()
      .p(5)
      .bg(t.popover)
      .text_size(12.8)
      .child(div().px(8).pt(4).pb(6).text_size(11).text_color(t.dim).child("Sort agents"))
      .children(SORTS.map((s) => h_flex()
        .id(`sort-${s.id}`)
        .h(31)
        .px(8)
        .gap(9)
        .rounded(7)
        .items_center()
        .text_color(t.foreground)
        .hover((el) => el.bg(t.hover))
        .on_click(() => {
          setShared("agents.sort", s.id);
          closeOverlay(props().overlay);
        })
        .child(svg(`mods/workspace-chrome/${s.icon}.svg`).size(14).flex_none().text_color(t.muted))
        .child(div().flex_1().child(s.label))
        .when(s.id === on, (el) => el.child(svg("mods/workspace-chrome/check.svg").size(14).flex_none().text_color(t.foreground)))));
  }

  serverRow(t, row, height = 21) {
    const base = h_flex().pl(39).pr(8).h(height).flex_none().rounded(6).items_center()
      .text_size(11).text_color(t.muted).cursor_pointer().hover((el) => el.bg(t.hover).text_color(t.foreground))
      .children(treeLines(t, row.lines, height));
    if (row.kind === "more") return base.id(`srv-more-${row.ownerKey}`)
      .on_click((_e, cx) => {
        cx.stop_propagation();
        this.expandedServers.add(row.ownerKey);
        cx.notify();
      })
      .child(`+${row.remaining} more`);

    const { ownerKey, ownerAddr, srv } = row;
    const ownerId = ownerAddr ?? `${ownerKey}-${srv.pid}`;
    const url = shortUrl(srv.url);
    const link = base.id(`srv-${ownerId}-${srv.port}`).tooltip(url)
      .on_mouse_down("right", (e, cx) => {
        cx.stop_propagation();
        this.openServerMenu(e, { ownerKey, ownerAddr, srv });
      })
      .on_click((e, cx) => {
        cx.stop_propagation();
        if (checking() || !/^https?:\/\/[^\s]+$/i.test(url)) return;
        const platform = window()?.platform;
        // cmd.exe interprets shell syntax even though exec takes an argv array.
        if (platform === "windows" && /[&|<>()^%!"\\]/.test(url)) return cx.open_url(url);
        const openDefault = () => {
          const { cmd, args } = openUrlCommand(platform, url);
          return exec(cmd, args).catch((err) => console.warn(`hj-agents: could not open server URL: ${err.message}`));
        };
        if (platform !== "macos") return openDefault();
        // A click with exactly the keys HJ Config names (links.agentsModifiers) opens in its browser
        // (links.browser) when one is set and links.agentsClick is on; a browser that won't open falls
        // back to the default one. The keys are read now, before the event goes.
        const m = e.modifiers ?? {}, held = { control: m.control, alt: m.alt, shift: m.shift, platform: m.platform };
        return hjConfig.loadSafe()
          .then(({ config: { links } }) => links.agentsClick && links.browser && modifiersMatch(links.agentsModifiers, held)
            ? openInApp(exec, links.browser, url).catch((err) => {
              console.warn(`hj-agents: could not open server URL in ${links.browser}, using the default browser: ${err.message}`);
              return openDefault();
            })
            : openDefault())
          .catch((err) => console.warn(`hj-agents: could not open server URL in the HJ Config browser: ${err.message}`));
      })
      .child(div().size(5).flex_none().rounded(3).mr(6).bg(t.done))
      .child(div().flex_1().min_w(0).truncate().child(url))
      .when(Boolean(ownerAddr), (el) => el.child(div().id(`srv-focus-${ownerId}-${srv.port}`).ml(4).size(17).flex_none()
        .flex().items_center().justify_center().rounded(4).text_color(t.dim).cursor_pointer()
        .hover((s) => s.bg(t.raised).text_color(t.foreground)).tooltip("Focus server terminal")
        .on_click((_e, cx) => {
          cx.stop_propagation();
          focusTerminal(ownerAddr);
        })
        .child(svg("mods/workspace-chrome/terminal.svg").size(11))));
    // hj.urls can advertise several names for the same terminal and port.
    return v_flex().flex_none().id(`srv-link-${ownerId}-${srv.url}`).child(link);
  }

  shellRows(t, group, showSpace, rowHeight) {
    return group.owners.flatMap((owner) => [
      div().id(`srv-owner-${owner.ownerKey}`).pl(26).pr(8).h(rowHeight ?? 22).flex_none().flex().items_center()
        .text_size(12).text_color(t.muted)
        .child(div().min_w(0).truncate().child(showSpace && group.space?.name ? `${owner.label} · ${group.space.name}` : owner.label)),
      ...owner.rows.map((row) => this.serverRow(t, row, rowHeight)),
    ]);
  }

  // Only Agents can reveal a Servers block that hasn't been mounted yet.
  syncServersBlock(block, shellGroups, collapsed) {
    const show = !collapsed && shellGroups.length > 0;
    const px = !show ? null : shared("servers.folded") ? SERVER_HEADER_PX
      : Math.min(220, SERVER_HEADER_PX + SERVER_BODY_PADDING + countServerRows(shellGroups) * SERVER_ROW_PX);
    const visibilityChanged = !block.hidden !== show;
    const sizeChanged = show && block.size?.px !== px;
    if (!visibilityChanged && !sizeChanged) { this.serversAsked = null; return; }
    const now = Date.now();
    if (this.serversAsked?.px === px && now - this.serversAsked.at < 1000) return;
    this.serversAsked = { px, at: now };
    if (visibilityChanged) run(show ? "layout.show" : "layout.hide", { id: "servers" });
    if (sizeChanged) run("layout.resize", { id: "servers", px });
  }

  renderServers(t) {
    const folded = Boolean(shared("servers.folded"));
    this.seenVersion = snapshotVersion;
    this.seenFolded = folded;
    this.seenRescan = shared("hj-agents.servers.rescan") ?? 0;
    const activeSnap = shared("hj-agents.servers") ?? snapshot;
    // The block scrolls, so it can show every URL without per-owner expand state.
    const groups = buildShellServerGroups(terminals(), agents().map((a) => a.address), spaces(), activeSnap.byTerminal, activeSnap.detached, this.expandedServers, Infinity);
    const total = groups.reduce((n, g) => n + g.owners.reduce((rows, owner) => rows + owner.rows.length, 0), 0);
    return v_flex().size_full().min_h(0).bg(t.chrome).border_t(1).border_color(t.border)
      .child(h_flex().id("servers-fold").px(16).h(SERVER_HEADER_PX - 1).gap(6).flex_none().items_center()
        .text_size(11.5).font_medium().text_color(t.muted).cursor_pointer()
        .hover((el) => el.bg(t.hover).text_color(t.foreground))
        .tooltip(folded ? "Expand servers" : "Collapse servers")
        .on_click(() => setShared("servers.folded", !folded))
        .child(svg(`mods/workspace-chrome/chevron-${folded ? "right" : "down"}.svg`).size(11).flex_none())
        .child("Servers")
        .child(div().text_color(t.dim).child(String(total))))
      .when(!folded, (el) => el.child(
        v_flex().relative().flex_1().min_h(0)
          .child(v_flex().id("servers-list").size_full().pl(8).pr(18).pb(SERVER_BODY_PADDING)
            .overflow_y_scroll().children(groups.flatMap((g) => [
              h_flex().id(`servers-space-${g.space?.id ?? "unassigned"}`).px(8).h(SERVER_ROW_PX).flex_none().items_center()
                .text_size(11).font_medium().text_color(t.dim)
                .child(div().min_w(0).truncate().child(g.space?.name || g.space?.id || "No space")),
              ...this.shellRows(t, g, false, SERVER_ROW_PX),
            ])))
          .child(div().absolute().inset_0().opacity(0.4)
            .child(Scrollbar.vertical("servers-list").absolute().inset_0())),
      ));
  }

  subRow(t, s, shown, compact) {
    const k = s.t;
    const st = kidStatus(k, this.listed);
    const pic = icon(k.program, 14, t.foreground);
    const on = k.address === shown;
    const wt = worktrees.get(k.cwd);
    const subLabel = k.name || k.template || k.program?.name || k.address;
    return h_flex()
      .id(`sub-${k.address}`)
      .pl(39)
      .pr(8)
      .rounded(8)
      .h(26)
      .flex_none()
      .gap(0)
      .items_center()
      .text_size(12.5)
      .when(on, (el) => el.bg(t.raised))
      .hover((s) => s.bg(t.hover))
      .on_click(() => focusTerminal(k.address))
      .on_mouse_down("right", (e, cx) => {
        cx.stop_propagation();
        this.openAgentMenu(e, { address: k.address, label: subLabel, isSub: true });
      })
      .children(treeLines(t, s.lines, 26))
      .when(Boolean(pic), el => el.child(div().mr(8).child(pic)))
      .child(div().truncate().text_color(on ? t.foreground : t.muted)
        .when(!wt, (el) => el.flex_1()).when(Boolean(wt), (el) => el.flex_none().max_w(150))
        .child(subLabel))
      .when(Boolean(wt), (el) => el.child(worktreeChip(t, `sub-wt-${k.address}`, wt).flex_1().ml(4)))
      .child(this.status(t, { status: st }, compact));
  }

  // compact: a ! for blocked where a header already says "Needs you".
  status(t, a, compact = false) {
    const color = t[a.status] ?? t.dim;
    if (a.status === "working") return svg("mods/workspace-chrome/spinner.svg").size(12).mx(1).flex_none().text_color(t.working).spin(900);
    if (a.status === "blocked" && compact) return div().size(14).flex_none().rounded(4).bg(t.blocked + "26").text_size(10.5).font_bold().text_color(t.blocked).flex().items_center().justify_center().child("!");
    if (a.status === "blocked") return div().flex_none().px(6).h(18).rounded(5).bg(t.blocked + "26").text_size(10.5).font_semibold().text_color(t.blocked).flex().items_center().child("Needs you");
    // Idle: a ring; done: a dot.
    if (a.status === "idle") return div().size(7).mx(3).flex_none().rounded(4).border(1.5).border_color(t.idle ?? t.dim);
    return div().size(7).mx(3).flex_none().rounded(4).bg(a.status === "done" ? color : t.dim + "00");
  }

  render(cx) {
    modConfig.wake(this, cx);
    const t = theme();
    if (props()?.sortMenu) return this.sortMenu(t);
    if (props()?.agentMenu) return this.agentMenu(t);
    if (props()?.serverMenu) return this.serverMenu(t);
    this.wake(cx);
    if (props()?.view === "servers") return this.renderServers(t);
    const rescanAt = shared("hj-agents.servers.rescan") ?? 0;
    if (!checking() && rescanAt && rescanAt !== this.seenRescan) {
      this.seenRescan = rescanAt;
      cx.spawn(async (cx) => {
        await cx.sleep(450);
        await pollServers(cx, true);
      });
    }
    const activeSnap = shared("hj-agents.servers") ?? snapshot;
    // Read the layout once: narrow() and the Servers block lookup both walk it.
    const tree = layout();
    const collapsed = narrow(tree);
    const sort = sortOf();
    let list = agents();
    this.listed = new Map(list.map((a) => [a.address, a.status]));
    const all = terminals();
    const shown = focused()?.agent;
    const now = Date.now();
    if (!checking()) {
      if (!collapsed) this.refreshOnTerminalChange(cx, list, all);
      this.migratePins(all);
      this.track(list, now);
    }
    // A kept sub-agent (one with a pane) is in agents() too: where a tree shows
    // it, it gets no row of its own, unless it's pinned.
    const kidsByParent = liveChildren(all);
    const trees = new Map(list.map((a) => [a.address, buildAgentRows(a.address, kidsByParent, activeSnap.byTerminal, this.expandedServers)]));
    const subsByAgent = new Map([...trees].map(([addr, rows]) => [addr, rows.filter((row) => row.kind === "sub")]));
    const nested = new Set(collapsed ? [] : [...subsByAgent.values()].flatMap((subs) => subs.map((s) => s.t.address)));
    list = list.filter((a) => a.pinned || !nested.has(a.address));
    // Another machine's folders aren't here to ask about.
    const cwdOf = new Map(all.filter((x) => x.cwd && !x.address.includes("/")).map((x) => [x.address, x.cwd]));
    if (!checking() && !collapsed) this.resolveWorktrees(cx, new Set([...list.map((a) => a.address), ...nested].map((addr) => cwdOf.get(addr)).filter(Boolean)));
    const tabCounts = new Map();
    for (const a of list) tabCounts.set(a.tab, (tabCounts.get(a.tab) ?? 0) + 1);
    const byPriority = sort.id === "priority";
    const urgency = new Map(list.map((a) => [a.address, Math.max(this.rank(a), ...subsByAgent.get(a.address).map((s) => RANK[kidStatus(s.t, this.listed)] ?? 0))]));
    const rankOf = (a) => urgency.get(a.address);
    if (byPriority) list = [...list].sort((x, y) => rankOf(y) - rankOf(x) || this.since(y) - this.since(x) || y.seq - x.seq);
    const pinned = list.filter((a) => a.pinned);
    const rest = list.filter((a) => !a.pinned);
    list = [...pinned, ...rest];
    // The host keeps the last order; hand it over only when it changes.
    const order = list.map((a) => a.address), orderKey = order.join("\n");
    if (orderKey !== agentOrderKey) {
      agentOrderKey = orderKey;
      setAgentOrder(order);
    }

    const withKids = (a, i) => {
      const children = collapsed ? [] : trees.get(a.address);
      const r = row(a, i, subsByAgent.get(a.address), children.length > 0);
      if (this.folded.has(a.address) || !children.length) return r;
      return v_flex().id(`ag-tree-${a.address}`).flex_none().child(r)
        .children(children.map((s) => s.kind === "sub" ? this.subRow(t, s, shown, byPriority) : this.serverRow(t, s)));
    };

    // The fold chevron; folded, the count too, colored by the most urgent one.
    const fold = (a, subs) => {
      const sts = subs.map((s) => kidStatus(s.t, this.listed));
      const top = sts.reduce((m, s) => ((RANK[s] ?? 0) > (RANK[m] ?? 0) ? s : m), null);
      const open = !this.folded.has(a.address);
      return div()
        .id(`fold-${a.address}`)
        .h(18)
        .px(3)
        .gap(3)
        .flex()
        .items_center()
        .rounded(4)
        .text_size(11)
        .text_color(open ? t.dim : (t[top] ?? t.dim))
        .cursor_pointer()
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .on_click((_e, cx) => {
          cx.stop_propagation();
          open ? this.folded.add(a.address) : this.folded.delete(a.address);
          cx.notify();
        })
        .child(svg(`mods/workspace-chrome/chevron-${open ? "down" : "right"}.svg`).size(11).flex_none())
        .when(!open && subs.length > 0, (el) => el.child(String(subs.length)));
    };

    // A row reads "space \u00b7 detail": the detail is a tab someone named or the
    // agent's own title, never an automatic tab number unless two rows would
    // otherwise read the same.
    // Read the pane snapshot once: every host read copies the whole list into JS.
    const leads = leadPanes(panes());
    const allSpaces = spaces();
    const tabs = new Map(allSpaces.flatMap(s => s.tabs).map(tab => [tab.id, tab]));
    const serversBlock = find(tree, "servers");
    const standalone = collapsed ? [] : buildShellServerGroups(all, this.listed.keys(), allSpaces, activeSnap.byTerminal, activeSnap.detached, this.expandedServers, serversBlock ? Infinity : undefined);
    if (serversBlock && !checking()) this.syncServersBlock(serversBlock, standalone, collapsed);
    const shellGroups = serversBlock ? [] : standalone;
    const labels = new Map(list.map(a => {
      const tab = tabs.get(a.tab);
      const many = tabCounts.get(a.tab) > 1;
      return [a.address, tab ? title(many ? { ...tab, named: false } : tab, many ? a : leads.get(a.tab)) : (a.title || a.program?.name || "")];
    }));
    const label = (a) => labels.get(a.address);
    const detail = new Map(list.map(a => [a.address, /^\d+$/.test(label(a)) ? null : label(a)]));
    const seen = {};
    for (const a of list) { const k = `${a.space_name}\u0000${detail.get(a.address) ?? ""}`; seen[k] = (seen[k] ?? 0) + 1; }
    for (const a of list) {
      if (detail.get(a.address) == null && seen[`${a.space_name}\u0000`] > 1) detail.set(a.address, label(a));
    }

    const row = (a, i, subs, hasChildren) => {
      const pic = icon(a.program, 16, t.foreground);
      const more = detail.get(a.address);
      const wt = worktrees.get(cwdOf.get(a.address));
      // An agent on another machine (`vps/t7`) says which.
      const machine = a.address.includes("/") ? a.address.split("/")[0] : null;
      const menuLabel = more && a.space_name ? `${a.space_name} · ${more}` : (a.space_name || label(a) || a.address);
      if (collapsed) {
        return h_flex()
          .id(`ag-${a.address}`)
          .h(26)
          .px(8)
          .flex_none()
          .items_center()
          .gap(4)
          .hover((s) => s.bg(t.hover))
          .on_click(() => run("pane.focus", { pane: a.pane }))
          .on_mouse_down("right", (e, cx) => {
            cx.stop_propagation();
            this.openAgentMenu(e, { address: a.address, label: menuLabel, isSub: false });
          })
          .child(div().flex_1().min_w(0).whitespace_nowrap().text_right().text_color(t.muted).child(String(i + 1)))
          .child(h_flex().w(14).flex_none().items_center().justify_center().child(this.status(t, a, true)));
      }
      const when = this.since(a);
      const idle = a.status === "idle" && !a.focused;
      const isPinned = a.pinned;
      const pin = div()
        .id(`pin-${a.address}`)
        .flex_none()
        .p(2)
        .rounded(4)
        .text_color(t.dim)
        .cursor_pointer()
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .tooltip(isPinned ? "Unpin" : "Pin to the top")
        .on_click((_e, cx) => {
          cx.stop_propagation();
          run("terminal.pin", { terminal: a.address, pinned: !isPinned });
          // The row moves away from under the pointer, and no hover-out comes.
          this.hovered = null;
          cx.notify();
        })
        .child(svg(`mods/workspace-chrome/${isPinned ? "pin-off" : "pin"}.svg`).size(13));
      // Under a space header the space goes without saying; an automatic tab number says nothing.
      // Without a space header above (priority, pinned) the row names its space.
      const full = byPriority || isPinned;
      const name = full ? a.space_name || label(a) : more ?? (/^\d+$/.test(label(a)) ? a.program?.name || label(a) : label(a));
      return h_flex()
        .id(`ag-${a.address}`)
        .px(8)
        .h(30)
        .flex_none()
        .rounded(8)
        .items_center()
        .gap(9)
        .when(a.focused, (el) => el.bg(t.selected))
        .cursor_pointer()
        .hover((s) => s.bg(t.hover))
        .on_hover((on, cx) => {
          // Only the pin button depends on this: redraw when the hovered row changes, not on every crossing.
          const next = on ? a.address : this.hovered === a.address ? null : this.hovered;
          if (next === this.hovered) return;
          this.hovered = next;
          cx.notify();
        })
        .on_click(() => run("pane.focus", { pane: a.pane }))
        .on_mouse_down("right", (e, cx) => {
          cx.stop_propagation();
          this.openAgentMenu(e, { address: a.address, label: menuLabel, isSub: false });
        })
        .when(Boolean(pic), el => el.child(div().id(`agent-fold-${a.address}`)
          .when(hasChildren, el => el.on_click((_e, cx) => {
            cx.stop_propagation();
            this.folded.has(a.address) ? this.folded.delete(a.address) : this.folded.add(a.address);
            cx.notify();
          })).child(pic)))
        .child(h_flex().flex_1().min_w(0).gap(5).items_center()
          .child(div().min_w(0).max_w(full && more ? 120 : 200).truncate().text_color(idle ? t.muted : t.foreground).child(name))
          .when(Boolean(wt), el => el.child(worktreeChip(t, `ag-wt-${a.address}`, wt).max_w(120)))
          .when(full && Boolean(more), el => el.child(div().flex_1().min_w(0).truncate().text_color(t.dim).child(`\u00b7 ${more}`))))
        .when(Boolean(machine), el => el.child(div().text_size(10).text_color(t.dim).child(machine)))
        .when(hasChildren, el => el.child(fold(a, subs)))
        .when(this.hovered === a.address, el => el.child(pin))
        .when(this.hovered !== a.address && Boolean(when), el => el.child(div().flex_none().text_size(11).text_color(t.dim).child(duration(now - when))))
        .child(this.status(t, a, byPriority && !isPinned));
    };

    // Groups in list order: spaces (grouped) or priority sections. Agents of a
    // space are next to each other in agents(), so neighbours make a group.
    const groups = pinned.length ? [{ id: "pinned", label: "Pinned", status: null, members: pinned }] : [];
    for (const a of rest) {
      const r = rankOf(a) || RANK.idle;
      const id = byPriority ? `sec-${r}` : `sp-${a.space}`;
      if (groups.at(-1)?.id === id) groups.at(-1).members.push(a);
      else groups.push({ id, label: byPriority ? SECTION[r] : a.space_name || "", status: byPriority ? SECTION_STATUS[r] : null, members: [a] });
    }

    if (shellGroups.length && byPriority) {
      groups.push({ id: "shell-servers", label: "Shell Servers", members: [], shells: shellGroups });
    } else for (const g of shellGroups) {
      const matching = g.space && groups.find((group) => group.id === `sp-${g.space.id}`);
      if (matching) matching.shells = [g];
      else groups.push({
        id: g.space ? `shell-servers-${g.space.id}` : "shell-servers",
        label: g.space?.name ? `Shell Servers · ${g.space.name}` : "Shell Servers",
        members: [],
        shells: [g],
      });
    }

    // A group's header; it folds the group. Folded, it says how many and the most urgent state.
    const header = (g) => {
      const open = !this.folded.has(g.id);
      const top = g.members.reduce((m, a) => ((RANK[a.status] ?? 0) > (RANK[m] ?? 0) ? a.status : m), null);
      return h_flex()
        .id(g.id)
        .px(8)
        .pt(8)
        .h(30)
        .flex_none()
        .gap(6)
        .items_center()
        .text_size(11)
        .font_medium()
        .cursor_pointer()
        .hover((s) => s.text_color(t.foreground))
        .on_click((_e, cx) => {
          open ? this.folded.add(g.id) : this.folded.delete(g.id);
          cx.notify();
        })
        .child(div().truncate().text_color(t[g.status] ?? t.dim).child(g.label))
        .when(g.members.length > 0 && (byPriority || !open), (el) => el.child(div().text_color(t.dim).child(String(g.members.length))))
        .child(div().flex_1())
        .when(!open, (el) => el
          .when(!byPriority && top && top !== "idle", (el) => el.child(this.status(t, { status: top }, true)))
          .child(svg("mods/workspace-chrome/chevron-right.svg").size(11).flex_none().text_color(t.dim)));
    };
    const rows = collapsed ? list.map(withKids) : groups.flatMap((g) => [
      header(g),
      ...(this.folded.has(g.id) ? [] : [
        ...g.members.map(withKids),
        ...(g.shells ?? []).flatMap((group) => this.shellRows(t, group, byPriority)),
      ]),
    ]);

    return v_flex()
      .size_full()
      .min_h(0)
      .bg(t.chrome)
      .border_t(1)
      .border_color(t.border)
      .text_size(13)
      .when(!collapsed, (el) =>
        el.child(
          h_flex()
            .px(16)
            .h(41)
            .pt(14)
            .pb(5)
            .flex_none()
            .items_center()
            .justify_between()
            .child(div().text_size(11.5).font_medium().text_color(t.dim).child("Agents"))
            .child(
              div()
                .id("ag-sort")
                .text_size(11)
                .text_color(t.dim)
                .hover((s) => s.text_color(t.foreground))
                .on_click(() => openOverlay({ mod: "hj-agents", kind: "popup", width: 200, height: 140, props: { sortMenu: true } }))
                .tooltip(`Sort agents: ${sort.label}`)
                .child(svg(`mods/workspace-chrome/${sort.icon}.svg`).size(14)),
            ),
        ),
      )
      .when(list.length === 0 && shellGroups.length === 0 && !collapsed, (el) =>
        el.child(div().px(12).text_size(12).text_color(t.dim).child("No agent status yet. Agents show up here when they report their status. Older versions and agents inside tmux may not.")),
      )
      .child(
        v_flex()
          .relative()
          .flex_1()
          .min_h(0)
          .child(
            v_flex()
              .id("ag-list")
              .size_full()
              .pl(collapsed ? 0 : 8)
              .pr(collapsed ? 0 : 18)
              .overflow_y_scroll()
              .children(rows),
          )
          .child(
            div()
              .absolute()
              .inset_0()
              .opacity(0.4)
              .child(Scrollbar.vertical("ag-list").mode("always").absolute().inset_0()),
          ),
      )
      .when(collapsed, (el) =>
        el.child(
          h_flex()
            .h(28)
            .items_center()
            .justify_center()
            .child(
              div()
                .id("collapse")
                .text_size(13)
                .text_color(t.dim)
                .hover((s) => s.text_color(t.foreground))
                .on_click(toggleSidebar)
                .child("»"),
            ),
        ),
      );
  }
}
