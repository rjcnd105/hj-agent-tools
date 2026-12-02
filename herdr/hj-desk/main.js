import { View, div } from "gpui-kit";
import { Button, h_flex, v_flex, Scrollbar } from "gpui-base";
import { checking, exec, home, layout, readTextFile, run, terminals, theme, watchFolder, window } from "herdr";
import { activeDesk, isSnapshotFile, orderedDesks, parseSnapshot } from "./model.js";
// The installer copies these shared helpers into the mod directory.
import { createModConfig } from "./mod-config.js";
import { shownIn } from "./shown.js";
import declaration from "./settings.js";

const config = createModConfig({ settings: declaration, checking, exec, home, readTextFile });
const trimDir = (path) => path.replace(/[\\/]+$/, "");
const parentDir = (path) => path.slice(0, Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")));
const windows = () => window()?.platform === "windows";
const isShown = () => window()?.visible !== false && shownIn(layout(), declaration.mod);
const caption = (status) => status.charAt(0).toUpperCase() + status.slice(1);
const workLimit = 8;

async function stateRoot() {
  const { config: { stateDir } } = await config.loadSafe();
  let root = stateDir;
  if (!root) {
    try {
      const result = windows()
        ? await exec("powershell", ["-NoProfile", "-Command", '[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); [Environment]::GetEnvironmentVariable("HJ_DESK_STATE")'], { timeout: 2000 })
        : await exec("printenv", ["HJ_DESK_STATE"], { timeout: 2000 });
      if (result.code === 0) root = result.stdout.trim();
    } catch { /* No override */ }
  }
  if (root?.startsWith("~/")) root = `${home()}${root.slice(1)}`;
  return trimDir(root || `${home()}/.local/state/hj-desk`);
}

async function readDesk(dir, file) {
  try { return parseSnapshot(file, await readTextFile(`${dir}/${file}`)); } catch { return null; }
}

// Herdr has no directory-list binding. Use its local exec bridge for the initial
// scan and for events that don't identify the changed files.
async function readDesks(dir) {
  let result;
  try {
    result = windows()
      ? await exec("powershell", ["-NoProfile", "-Command", `[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); (Get-ChildItem -ErrorAction Stop -File -LiteralPath '${dir.replace(/['‘’‚‛]/g, "$&$&")}').Name`], { timeout: 3000 })
      : await exec("ls", ["-1", "--", dir], { timeout: 3000 });
  } catch { return null; }
  if (result.code !== 0) return null;
  const files = result.stdout.split(/\r?\n/).filter(isSnapshotFile);
  return orderedDesks(await Promise.all(files.map(file => readDesk(dir, file))));
}

async function updateDesks(dir, desks, files) {
  const retained = desks.filter(desk => !files.has(`${desk.id}.json`));
  const updated = await Promise.all([...files].map(file => readDesk(dir, file)));
  return orderedDesks([...retained, ...updated]);
}

const watchKey = path => trimDir(path.replaceAll("\\", "/"));

// The host reports the watched root for a coalesced/overflow event. Ancestor
// changes can also create or remove the whole Snapshot directory.
function snapshotChanges(paths, dir) {
  const normalized = watchKey(dir), files = new Set();
  for (const path of paths) {
    const name = watchKey(path);
    if (name === normalized || normalized.startsWith(`${name}/`)) return null;
    if (!name.startsWith(`${normalized}/`)) continue;
    const file = name.slice(normalized.length + 1);
    if (isSnapshotFile(file)) files.add(file);
  }
  return files;
}

function watchTargets(dir) {
  // watchFolder is recursive: don't fall back to watching HOME or any of its
  // ancestors. If no narrower watch works, the panel offers a manual retry.
  const broad = new Set();
  for (let path = trimDir(home()); path; path = parentDir(path)) broad.add(watchKey(path));
  const targets = [];
  for (let path = dir; path && !broad.has(watchKey(path)) && !/^[a-z]:$/i.test(path); path = parentDir(path)) targets.push(path);
  return targets;
}

function label(value, t, { size = 11, muted = false, weight = 400, middle = false } = {}) {
  const el = div().min_w(0).text_size(size).font_weight(weight).text_color(muted ? t.muted : t.foreground);
  return (middle ? el.whitespace_nowrap().text_ellipsis_middle() : el.truncate()).child(value);
}

function pill(id, value, t, action, { selected = false, disabled = false, tooltip = value } = {}) {
  return Button.new(id).min_w(0).max_w_full().h(22).px(6).items_center().rounded(4).text_size(10)
    .border(1).border_color(t.border).bg(selected ? t.selection : t.background)
    .text_color(selected ? t.foreground : t.muted).selected(selected).disabled(disabled)
    .when(disabled, el => el.opacity(0.55))
    .when(!disabled, el => el.cursor_pointer().hover(s => s.bg(t.hover)).active(s => s.bg(t.selection)))
    .focus(s => s.border_color(t.foreground)).tooltip(tooltip).accessibility_label(value)
    .on_click(action).child(div().min_w(0).whitespace_nowrap().text_ellipsis_middle().child(value));
}

function section(name, t, rows) {
  return v_flex().min_w(0).gap(4).child(label(name, t, { size: 10, weight: 600, muted: true })).children(rows);
}

function card(t) {
  return v_flex().flex_none().min_w(0).border(1).border_color(t.border).rounded(4).p(8).gap(4);
}

function goButton(key, agent, t, live) {
  const present = live.has(agent.address);
  return pill(key, "Go to agent", t, () => run("agent.focus", { terminal: agent.address }), {
    disabled: !present, tooltip: present ? `Go to ${agent.name} (${agent.address})` : "This Agent is no longer running in Herdr",
  }).flex_none();
}

function agentRow(key, agent, t, live, context) {
  return h_flex().min_w(0).gap(4).items_center()
    .child(label(context, t, { middle: true }).flex_1().tooltip(context))
    .child(div().flex_none().text_size(10).text_color(t[agent.status] ?? t.muted).child(caption(agent.status)))
    .child(goButton(key, agent, t, live));
}

const savedAt = (seconds) => `Saved ${new Date(seconds * 1000).toISOString().slice(0, 16).replace("T", " ")} UTC`;

export default class HjDesk extends View {
  init() {
    this.desks = [];
    this.selection = null;
    this.expanded = new Set();
    this.loaded = false;
    this.watchUnavailable = false;
    this.closed = false;
  }

  close() {
    this.closed = true;
    this.stopWatching();
  }

  stopWatching() {
    const watch = this.watch;
    this.watch = null;
    watch?.pending?.cancel();
  }

  startWatching(cx) {
    if (checking() || this.closed || this.watch) return;
    const watch = this.watch = { pending: null, dirty: new Set(), reading: false, directoryPresent: false };
    const current = () => this.watch === watch;
    this.watchUnavailable = false;
    cx.spawn(async cx => {
      const root = await (this.root ??= stateRoot());
      const dir = `${root}/snapshot`;
      const targets = watchTargets(dir);
      let index = 0, files = null;
      while (current() && isShown() && index < targets.length) {
        // Re-arm the one-shot watch before handing this batch to the independent reader.
        let pending;
        try { pending = watchFolder(targets[index]); } catch { /* Try an ancestor below. */ }
        watch.pending = pending;
        const signal = pending?.then(paths => paths, () => null);
        this.queueSnapshotRead(dir, watch, files, cx);
        const paths = await signal;
        if (!current()) return;
        if (!paths?.length) { index++; files = null; continue; }
        files = snapshotChanges(paths, dir);
        if (index > 0 && (files === null || (!watch.directoryPresent && files.size))) {
          index = 0;
          files = null;
        }
      }
      if (!current()) return;
      if (!isShown()) { this.stopWatching(); return; }
      watch.pending = null;
      this.watchUnavailable = true;
      this.loaded = true;
      cx.notify();
    });
  }

  queueSnapshotRead(dir, watch, files, cx) {
    if (files?.size === 0) return;
    // A full scan subsumes queued paths, but not events received after it starts.
    if (files === null) watch.dirty = null;
    else if (watch.dirty !== null) for (const file of files) watch.dirty.add(file);
    if (watch.reading) return;
    watch.reading = true;
    const current = () => this.watch === watch && isShown();
    cx.spawn(async cx => {
      try {
        while (current() && (watch.dirty === null || watch.dirty.size)) {
          const batch = watch.dirty;
          watch.dirty = new Set();
          const desks = batch === null ? await readDesks(dir) : await updateDesks(dir, this.desks, batch);
          if (!current()) return;
          if (batch === null) watch.directoryPresent = desks !== null;
          this.desks = desks ?? [];
          this.selection = activeDesk(this.desks, this.selection)?.id ?? null;
          this.loaded = true;
          cx.notify();
        }
      } finally {
        watch.reading = false;
      }
    });
  }

  openApp(cx) {
    cx.spawn(async cx => {
      try {
        const result = await exec("/usr/bin/open", ["-b", "dev.hj.desk"], { timeout: 3000 });
        if (result.code !== 0) throw new Error("hj-desk did not open");
        this.launchError = false;
      } catch { this.launchError = true; }
      if (!this.closed) cx.notify();
    });
  }

  render(cx) {
    if (!isShown()) { this.stopWatching(); return div(); }
    this.startWatching(cx);
    const t = theme(), desk = activeDesk(this.desks, this.selection);
    const content = v_flex().id("hj-desk-content").size_full().min_w(0).pl(8).pr(18).py(8).gap(12).overflow_y_scroll();
    const header = h_flex().gap(4).items_center().child(label("hj-desk", t, { weight: 600 }).flex_1());
    if (window()?.platform === "macos") header.child(pill("open-hj-desk", "Open in hj-desk", t, (_e, cx) => this.openApp(cx)).flex_none());
    content.child(header);
    if (this.launchError) content.child(label("Could not open hj-desk", t, { muted: true }));
    if (this.watchUnavailable) content.child(pill("retry-snapshot-watch", "Retry snapshot watch", t, (_e, cx) => {
      this.stopWatching();
      this.startWatching(cx);
      cx.notify();
    }).self_start());
    if (!desk) {
      content.child(label(this.loaded || checking() ? "No hj-desk snapshot yet" : "Reading hj-desk snapshots…", t, { muted: true }));
    } else {
      const live = new Set(terminals().filter(term => term.state === "live").map(term => term.address));
      const switcher = h_flex().min_w(0).gap(4).flex_wrap().children(this.desks.map((next) => {
        const overlap = this.desks.some(other => other !== next && other.name === next.name);
        const name = overlap ? `${next.name} · ${next.id.split("~").at(-1).slice(0, 6)}` : next.name;
        return pill(`desk-${next.id}`, name, t, (_e, cx) => {
          this.selection = next.id;
          cx.notify();
        }, { selected: desk.id === next.id });
      }));
      content.child(v_flex().min_w(0).gap(4).child(switcher)
        .child(label(desk.writtenAt === null ? "Snapshot time unavailable" : savedAt(desk.writtenAt), t, { size: 10, muted: true })));
      content.child(section("Needs You", t, desk.needsYou.length ? desk.needsYou.map(agent => card(t)
        .child(label([agent.repo, agent.ticket].filter(Boolean).join(" · "), t, { size: 10, muted: true }))
        .child(agentRow(`attention-${agent.address}`, agent, t, live, agent.branch)))
        : [label("No blocked or done Agents", t, { muted: true })]));
      content.child(section("Work Items", t, desk.groups.length ? desk.groups.map(group => this.renderGroup(desk, group, t, live))
        : [label("No Work Items in this Desk", t, { muted: true })]));
      content.child(section("Summary", t, desk.feed.length ? desk.feed.slice(0, 5).map(item => card(t)
        .child(label([item.target || item.title, item.author].filter(Boolean).join(" · "), t, { size: 10, muted: true, middle: true }))
        .child(label(item.excerpt || item.title, t).tooltip(item.excerpt || item.title)))
        : [label("No recent activity", t, { muted: true })]));
      content.child(section("Tickets", t, desk.tickets.length ? desk.tickets.slice(0, 8).map(ticket => h_flex().min_w(0).gap(4).items_center()
        .child(label(ticket.key, t, { size: 10, weight: 600 }).flex_none())
        .child(label(ticket.title, t).flex_1().tooltip(ticket.title))
        .child(label(ticket.status, t, { size: 10, muted: true }).max_w(72)))
        : [label("No saved Tickets", t, { muted: true })]));
    }
    return div().size_full().min_h(0).relative().child(content)
      .child(Scrollbar.vertical("hj-desk-content").absolute().inset_0().opacity(0.4));
  }

  renderGroup(desk, group, t, live) {
    const id = JSON.stringify([desk.id, group.repo]), expanded = this.expanded.has(id);
    const work = card(t).child(label(group.repo, t, { weight: 600, middle: true }).tooltip(group.repo));
    for (const item of group.items.slice(0, expanded ? undefined : workLimit)) {
      const meta = [...item.tickets, ...item.prs.map(pr => `PR #${pr.id}${pr.state ? ` ${caption(pr.state)}` : ""}`)];
      if (item.worktree) meta.push("Worktree");
      if (item.servers) meta.push(`${item.servers} ${item.servers === 1 ? "Server" : "Servers"}`);
      const row = v_flex().min_w(0).gap(2).py(4).border_t(1).border_color(t.border)
        .child(label(item.branch, t, { middle: true }).tooltip(item.branch));
      if (meta.length) row.child(label(meta.join(" · "), t, { size: 10, muted: true }).tooltip(meta.join(" · ")));
      row.children(item.agents.map(agent => agentRow(JSON.stringify([id, item.branch, agent.address]), agent, t, live, agent.name)));
      work.child(row);
    }
    if (group.items.length > workLimit) work.child(pill(`more-${id}`, expanded ? "Show fewer" : `Show ${group.items.length - workLimit} more`, t, (_e, cx) => {
      if (expanded) this.expanded.delete(id);
      else this.expanded.add(id);
      cx.notify();
    }).self_start());
    return work;
  }
}
