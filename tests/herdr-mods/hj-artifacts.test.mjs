import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";
import { MOD, Pages, authorKey, gridMetrics, gridRows, listArgs, liveAuthors, nearEnd, splitRows, tabAction }
  from "../../herdr/hj-artifacts/model.js";
import { fixtureList, fixtureRows } from "./hj-artifacts-fixture.mjs";

const author = { address: "t3", created_ms: 42, machine: null };
const all = fixtureRows({ authors: [author] });
const liveKey = authorKey(author);
const live = new Map([[liveKey, {}]]);
const firstPage = fixtureList(all, { live: [liveKey] });

function loaded() {
  const pager = new Pages();
  const first = pager.begin(true);
  assert.equal(pager.begin(true), null);
  assert.equal(first.limit, 24);
  pager.finish(first, firstPage);
  return pager;
}

test("column counts and card sizing at the S4 boundaries", () => {
  for (const [width, cols] of [[280, 1], [315, 1], [316, 2], [563, 2], [564, 3], [755, 3],
    [756, 4], [947, 4], [948, 5], [1139, 5], [1140, 6], [1172, 6], [2400, 6]]) {
    const m = gridMetrics(width);
    assert.equal(m.cols, cols, `pane width ${width}`);
    assert.ok(m.cardWidth * cols + (cols - 1) * m.gap + m.inset * 2 <= width);
    assert.ok(m.cardWidth <= 320);
    assert.equal(m.faceHeight, Math.max(196, Math.min(260, Math.round(m.cardWidth * 1.05))));
    assert.equal(m.cardHeight, m.faceHeight + 70);
    assert.ok(m.inset > m.gap, "the page edge is wider than the gutter");
  }
});

test("section row grouping, folds, and static skeletons do not move existing row tops", () => {
  const sections = { live: firstPage.live, ended: firstPage.ended.rows.slice(0, 13) };
  const m = gridMetrics(1172);
  const rows = gridRows(sections, {}, m);
  assert.deepEqual(rows.map((row) => row.section ?? row.cards.length), ["live", 3, "ended", 6, 6, 1]);
  const loading = gridRows(sections, {}, m, { loading: true });
  assert.deepEqual(loading.map((row) => row.skeletons), [undefined, 0, undefined, 0, 0, 5, 6]);
  assert.deepEqual(loading.slice(0, -1).map((row) => row.height), rows.map((row) => row.height));
  assert.deepEqual(gridRows(sections, { ended: true }, m, { loading: true }).map((r) => r.section ?? r.cards.length), ["live", 3, "ended"]);
});

test("내 차례 keeps only decisions and nonblank asks in one newest-first stream across page boundaries", () => {
  const rows = all.map((row, i) => ({ ...row, status: i === 27 ? "needs-decision" : "info",
    ask: i === 26 || i === 67 ? "확인해 주세요" : i === 1 ? "  " : null }));
  const pages = new Pages();
  const options = { live: [], myTurn: true, limit: 2 };
  pages.finish(pages.begin(true), fixtureList(rows, options));
  assert.equal(pages.rows.size, 2, "the first page is dense even though the first 24 reports do not match");
  assert.ok(pages.next);
  const after = pages.next;
  pages.finish(pages.begin(false), fixtureList(rows, { ...options, after }));
  assert.equal(pages.next, null);
  const sections = splitRows(pages.rows.values(), live, true);
  assert.deepEqual(sections.live, []);
  assert.deepEqual(sections.ended.map(({ id }) => id), [26, 27, 67].map((i) => rows[i].id));
  assert.deepEqual(gridRows(sections, { ended: true }, gridMetrics(1172), { myTurn: true }).flatMap((row) => row.cards ?? []), sections.ended);
});

test("Live needs identity, not merely the address; include unplaced agents but not offline machines", () => {
  const remote = { address: "vps/t3", created_ms: 42, machine: "vps", parent: "vps/t1", status: "blocked", state: "live" };
  const identities = liveAuthors([{ address: "t3", pane: "p3", status: "done" }], [
    { ...author, state: "live" }, remote, { ...remote, address: "t4", machine: null, state: "finished" },
  ], [{ name: "vps", layout: "unavailable" }]);
  assert.deepEqual([...identities.keys()], [liveKey]);
  assert.equal(identities.get(liveKey).status, "done");
  assert.equal(liveAuthors([], [remote], []).get("vps/t3@42").pane, null);
  const titled = { ...author, state: "live", title: "ade-artifact 스킬로 checkout.txt 정리" };
  const named = (agent) => liveAuthors([{ address: titled.address, pane: "p3", status: "done", ...agent }], [titled], []).get(authorKey(titled)).name;
  assert.equal(named({ tab_name: "작성자 A · 결제" }), "작성자 A · 결제", "the owner's tab name wins over the agent's own session title");
  assert.equal(named({ tab_name: "작성자 A · 결제", pane_name: "결제" }), "결제");
  assert.equal(named({}), "ade-artifact 스킬로 checkout.txt 정리");
  assert.equal(authorKey({ ...remote, address: "t3" }), "vps/t3@42");
  const local = all[0];
  const reused = { ...local, id: "other", author: { ...author, created_ms: 41 } };
  const otherHost = { ...local, id: "remote", author: remote };
  const split = splitRows([reused, otherHost, local], identities);
  assert.deepEqual(split.live.map((r) => r.id), [local.id]);
  assert.deepEqual(split.ended.map((r) => r.id), ["remote", "other"]);
});

test("one initial request and cursor-preserving pagination even when timestamp ties cross a page", () => {
  assert.equal(firstPage.live.length, 3);
  assert.equal(firstPage.ended.rows.length, 24);
  assert.equal(firstPage.ended.total, 297);
  const pager = loaded();
  assert.equal(all[26].published_ms, all[27].published_ms);
  for (let next = pager.next; next; next = pager.next) {
    const request = pager.begin(false);
    assert.equal(request.after, next);
    assert.equal(request.limit, 48);
    assert.equal(pager.begin(false), null);
    const args = listArgs({ store: "/store with spaces", live: [liveKey], scope: "/repo", filter: "two words" }, next);
    assert.deepEqual(args, ["--store", "/store with spaces", "list", "--live", liveKey, "--scope", "/repo",
      "--filter", "two words", "--after", next, "--limit", "48", "--json"]);
    assert.equal(pager.finish(request, fixtureList(all, { after: next, live: [liveKey] })), true);
  }
  assert.equal(pager.begin(false), null);
  assert.equal(pager.rows.size, 300);
  assert.deepEqual(splitRows(pager.rows.values(), live).ended.map((r) => r.id), all.slice(3).map((r) => r.id));
  assert.deepEqual(listArgs({ store: "/tmp/ade", live: [] }),
    ["--store", "/tmp/ade", "list", "--live", "", "--limit", "24", "--json"]);
});

test("one failed request does not auto-retry, a retry can use the same cursor, and stale completions are ignored", () => {
  const pager = loaded();
  const page = pager.begin(false);
  assert.equal(pager.fail(page, "temporary"), true);
  assert.equal(pager.rows.size, 27);
  assert.equal(pager.begin(false), null);
  const retry = pager.begin(false, { retry: true });
  assert.equal(retry.after, page.after);
  assert.equal(pager.begin(false, { retry: true }), null);
  assert.throws(() => pager.finish(retry, { rows: [], next: retry.after, total: 297 }), /같은 커서가 반복/);
  pager.reset();
  const request = pager.begin(true);
  assert.equal(pager.finish(retry, {}), false);
  assert.equal(pager.fail(retry, "stale"), false);
  assert.equal(pager.active, request);
});

test("refresh revalidates the loaded prefix and puts newly ended live rows in order", () => {
  const pager = loaded();
  pager.finish(pager.begin(false), fixtureList(all, { after: pager.next, live: [liveKey] }));
  const expanded = [{ ...all[0], id: "ade-new", author: { ...all[0].author, created_ms: 15 }, published_ms: all[0].published_ms + 1 }, ...all];
  const refresh = pager.begin(true);
  assert.equal(refresh.limit, 72);
  const query = { store: "/store", cache: "/cache", live: [] };
  assert.deepEqual(listArgs(query, refresh.after, refresh.limit).slice(-3), ["--limit", "72", "--json"]);
  const data = fixtureList(expanded, { limit: refresh.limit });
  pager.finish(refresh, data);
  assert.equal(pager.next, data.ended.next);
  assert.equal(pager.total, 301);
  assert.deepEqual(splitRows(pager.rows.values(), new Map()).ended.map((r) => r.id), expanded.slice(0, 72).map((r) => r.id));
});

test("refresh plus more results is a contiguous prefix even when new rows replace the entire first page", () => {
  const pager = loaded();
  pager.finish(pager.begin(false), fixtureList(all, { after: pager.next, live: [liveKey] }));
  const added = Array.from({ length: 36 }, (_, i) => ({ ...all[10 + i], id: `new-${i}`, published_ms: all[0].published_ms + 100 - i }));
  const rows = [...added, ...all];
  const refresh = pager.begin(true);
  const data = fixtureList(rows, { live: [liveKey], limit: refresh.limit });
  pager.finish(refresh, data);
  assert.equal(pager.next, data.ended.next);
  const next = pager.begin(false);
  pager.finish(next, fixtureList(rows, { after: next.after, live: [liveKey] }));
  assert.deepEqual(splitRows(pager.rows.values(), live).ended.map((r) => r.id), rows.filter((r) => authorKey(r.author) !== liveKey).slice(0, 120).map((r) => r.id));
});

test("a refresh drops republished rows no longer in the CLI filter, including beyond page one", () => {
  const filter = "cache";
  const matching = all.filter((r) => r.title.toLowerCase().includes(filter));
  const removed = matching[30];
  const changed = [
    { ...removed, title: "Maintenance completed", published_ms: all[0].published_ms + 1 },
    ...all.filter((r) => r.id !== removed.id),
  ];
  const pager = new Pages();
  const first = pager.begin(true);
  pager.finish(first, fixtureList(all, { filter, limit: first.limit }));
  while (pager.next) {
    const more = pager.begin(false);
    pager.finish(more, fixtureList(all, { filter, after: more.after, limit: more.limit }));
  }
  assert.equal(pager.rows.size, 50);
  assert.ok(pager.rows.has(removed.id));

  const refresh = pager.begin(true);
  pager.finish(refresh, fixtureList(changed, { filter, limit: refresh.limit }));
  assert.equal(pager.rows.has(removed.id), false);
  assert.equal(pager.rows.size, pager.total);
  assert.equal(pager.total, 49);
  assert.equal(pager.next, null);

  // A replacement outside the head can change membership without changing the total.
  const replaced = matching[36];
  const replacement = { ...replaced, id: "different-id" };
  const sameTotal = changed.map((r) => r.id === replaced.id ? replacement : r);
  const nextRefresh = pager.begin(true);
  pager.finish(nextRefresh, fixtureList(sameTotal, { filter, limit: nextRefresh.limit }));
  assert.equal(pager.total, 49);
  assert.equal(pager.rows.size, 49);
  assert.equal(pager.rows.has(replaced.id), false);
  assert.equal(pager.rows.has(replacement.id), true);
});

test("prefetch begins 1.5 viewport heights before the loaded end, not before layout", () => {
  assert.equal(nearEnd({ top: 0, height: 0, total: 0 }), false);
  assert.equal(nearEnd({ top: 99, height: 100, total: 350 }), false);
  assert.equal(nearEnd({ top: 100, height: 100, total: 350 }), true);
  assert.equal(nearEnd({ top: 0, height: 100, total: 20 }), true);
});

test("entry opens once per space, selects an existing Artifacts tab, then returns", () => {
  const other = { id: "other", active: true };
  const artifacts = { id: "gallery", active: false };
  const space = { id: "sp1", tabs: [other] };
  const pane = { tab: artifacts.id, mod: MOD };
  assert.deepEqual(tabAction(space, [pane]), { command: "tab.new", args: { name: "보고서", mod: MOD, props: {}, space: "sp1" }, remember: "other" });
  space.tabs.push(artifacts);
  assert.deepEqual(tabAction(space, [pane]), { command: "tab.select", args: { id: "gallery" }, remember: "other" });
  other.active = false;
  artifacts.active = true;
  assert.deepEqual(tabAction(space, [pane], "other"), { command: "tab.select", args: { id: "other" } });
  assert.deepEqual(tabAction(space, [pane], "closed"), { command: "tab.prev" });
});

async function gridHarness() {
  const source = new URL("../../herdr/hj-artifacts/main.js", import.meta.url);
  const data = (js) => `data:text/javascript;base64,${Buffer.from(js).toString("base64")}`;
  const hostModule = data(`
    export const state = { shared: new Map(), badges: [], alerts: [], starts: 0, stops: 0 };
    export const setShared = (k, v) => state.shared.set(k, v), shared = k => state.shared.get(k);
    export const setBadge = (n) => state.badges.push(n), notify = n => state.alerts.push(n);
    export const spaces = () => [state.space], panes = () => state.panes;
    export const settings = () => ({ zoom: state.zoom ?? 1 });
    export const focused = () => state.focus, machines = () => [];
    export const window = () => ({ visible: state.visible !== false }), checking = () => Boolean(state.checking), theme = () => ({});
    export const appHome = () => "/test/app";
    export const watchFolder = (store) => {
      let resolve;
      const pending = new Promise((done) => { resolve = done; });
      pending.cancel = () => resolve([]);
      state.watches.push({store, resolve});
      if (state.missing) throw Error("missing");
      return pending;
    };
    export const props = () => state.props, home = () => "/test/home";
    export const agents = null, closeOverlay = () => {}, exec = (...args) => state.exec(...args),
      layout = () => state.layout, nextCommand = () => state.commands.shift() ?? new Promise(() => {}), pickFolder = null, readTextFile = null,
      run = (...args) => state.runs.push(args), terminals = null, writeTextFile = null;
  `);
  const ui = data(`
    export class View {}
    export function v_flex() {
      const calls = [], children = [];
      const node = new Proxy({}, { get(t, key) {
        if (key === "on_size_change") return fn => { t.resize = fn; return node; };
        if (key === "resize") return t.resize;
        if (key === "recording") return { calls, children };
        if (key === "child" || key === "content") return (child) => { children.push(child); return node; };
        if (key === "when") return (yes, branch) => yes ? branch(node) : node;
        return (...args) => { calls.push([key, ...args]); return node; };
      }});
      return node;
    }
    export const InputState = { new: () => ({ on() {}, blur() {}, release() {} }) };
    export const Popup = { new: id => v_flex().id(id) };
    export const ScrollHandle = { new: () => ({ scroll_to_item() {}, release() {} }) };
    export const div = v_flex, h_flex = v_flex, svg = v_flex, image = null, Input = null;
  `);
  const paths = { herdr: hostModule, "gpui-kit": ui, "gpui-base": ui,
    "./viewer.js": data(`export class Viewer {
      constructor(row) { this.row = row; }
      attach(_cx, content) { this.content = content; }
      release() { this.released = true; }
    }`),
    "./card-face.js": data("export function renderFace() {}"),
    "./decision-card.js": new URL("../lib/decision-card.js", source).href,
    "./decision-inbox.js": data(`import {state} from "${hostModule}";
      export const createDecisionInbox = (options) => {
        state.options = options;
        return { start: () => state.starts++, stop: () => state.stops++, snapshot: () => state.snapshot };
      };`),
    "./comment-delivery.js": data("export class CommentDelivery {} export const createDecisionDeliveries = () => ({ade:{},'hc-team':{}});") };
  const compile = url => data(readFileSync(url, "utf8").replace(/from "([^"]+)"/g, (_import, name) =>
    `from ${JSON.stringify(paths[name] ?? (name.startsWith("./")
      ? new URL(["./mod-config.js", "./shown.js"].includes(name) ? `../lib/${name.slice(2)}` : name, source).href
      : name))}`));
  paths["./scroller.js"] = compile(new URL("../lib/scroller.js", source));
  const { default: Grid } = await import(compile(source));
  const { state } = await import(hostModule);
  return { Grid, state };
}

test("a deep link selects the current report tab and exactly one visible grid consumes the block", async () => {
  const { Grid, state } = await gridHarness();
  const key = "hj-artifacts.open";
  const request = { id: "report", block: "b-1", nonce: 1 };
  state.shared.set(key, request);
  state.shared.set("hj-artifacts.previous.s", "other");
  Object.assign(state, { runs: [], props: { overlay: "popup" }, focus: { tab: "reports" },
    space: { id: "s", active: true, tabs: [{ id: "other" }, { id: "reports", active: true }] },
    panes: [{ pane: "p", tab: "reports", mod: MOD }] });
  const tasks = [], opens = [];
  const cx = { timer: { after: (_ms, cb) => tasks.push(cb) } };
  const grid = (tabId) => Object.assign(new Grid(), { p: {}, tabId, location: { store: "/s" },
    open: (row, _cx, { block }) => opens.push([tabId, row.id, block]) });
  const a = grid("reports"), b = grid("reports"), hidden = grid("other");
  a.consumeLink(cx);
  assert.equal(tasks.length, 0, "the grid must not steal the signal before the launcher");
  new Grid().init(null, cx);
  assert.deepEqual(state.runs, [["tab.select", { id: "reports" }]]);
  for (const pane of [hidden, a, b, a]) pane.consumeLink(cx);
  for (const task of tasks.splice(0)) task(cx);
  assert.equal(state.shared.get(key), null);
  assert.deepEqual(opens, [["reports", request.id, request.block]]);
  const memo = new Map([["memo", "편집 중"]]);
  a.viewer = { row: { id: request.id }, formInputs: memo, release() { memo.clear(); }, comments: {} };
  a.focusGrid = a.refreshCurrent = () => {};
  a.open = () => a.releaseViewer();
  for (const block of [null, "b-2"]) {
    state.shared.set(key, { ...request, block, nonce: block ? 3 : 2 });
    new Grid().init(null, cx);
    a.consumeLink(cx);
    for (const task of tasks.splice(0)) task(cx);
    assert.equal(state.shared.get(key), null);
    assert.equal(memo.get("memo"), "편집 중", "report-only and block links both preserve unsaved form edits");
    assert.equal(a.viewer.targetBlock ?? null, block);
  }
  state.shared.clear();
  state.props = null;
});

test("only the report button owns the Dock badge", () => {
  const root = new URL("../../herdr/", import.meta.url);
  const owners = readdirSync(root, { recursive: true }).filter((path) =>
    path.endsWith(".js") && /\bsetBadge\s*\(/.test(readFileSync(new URL(path, root), "utf8")));
  assert.deepEqual(owners, ["hj-artifacts/main.js"]);
});

test("only the report button joins background coordination; the grid retains history for manual delivery", async () => {
  const { Grid, state } = await gridHarness();
  for (const role of ["grid", "button"]) {
    const pane = Object.assign(new Grid(), { role, location: { store: "/reports", cli: "ade" } });
    pane.createInbox();
    assert.equal(state.options.coordinated, role === "button");
    assert.equal(state.options.history, role === "grid");
    pane.stopInbox();
  }
});

test("alert settings survive editing and saving the report settings without restarting the grid client", async () => {
  const { Grid, state } = await gridHarness();
  const values = { store: "/reports", cli: "/tools/ade", readingFlow: "step", readingRuler: true,
    decisionBadge: false, decisionToast: true };
  const input = () => ({ set_value(text) { this.text = text; }, value() { return this.text; }, blur() {} });
  let saved;
  const pane = Object.assign(new Grid(), {
    role: "grid", p: {}, values, location: { store: values.store, cli: values.cli },
    settingsInputs: { store: input(), cli: input() }, filter: input(), handle: { focus() {} },
    config: { async save(data) { saved = data; } },
  });
  pane.createInbox();
  const inbox = pane.inbox;
  let task;
  const cx = { notify() {}, spawn(fn) { task = fn(cx); } };
  pane.openSettings(cx);
  assert.equal(pane.settingsReading.decisionBadge, false);
  pane.settingsReading.decisionToast = false;
  pane.saveSettings(cx);
  await task;
  assert.deepEqual(saved, { ...values, decisionToast: false });
  assert.equal(pane.inbox, inbox);
  state.shared.clear();
});

test("toast receipts keep snoozed revisions and survive failed reads but drop closed and replaced revisions", async t => {
  const { Grid, state } = await gridHarness();
  t.after(() => state.shared.clear());
  const { groupCards, countCards, triageKey } = await import("../../herdr/lib/decision-card.js");
  const [first] = JSON.parse(readFileSync(new URL("../fixtures/decision-cards.json", import.meta.url))).cards;
  const second = { ...first, key: "ade:r:b" };
  const pane = Object.assign(new Grid(), { role: "button", values: {}, location: { store: "/reports" } });
  state.shared.clear();
  state.alerts = [];
  pane.createInbox();
  const change = (cards, triage = {}, errors = []) => state.options.onChange({
    cards, errors, groups: groupCards(cards, triage), counts: countCards(cards, triage), triage,
  });
  const seen = () => Object.keys(state.shared.get("hj-artifacts.decision-toasts")).sort();
  change([first, second]);
  pane.updateAlerts({ counts: { open: 0 }, groups: groupCards([]), triage: {} }); // empty before first read
  change([], {}, ["ade: unavailable"]);
  assert.deepEqual(seen(), [first, second].map(triageKey).sort());
  change([first], { [triageKey(first)]: { until: Date.now() + 60000 } });
  assert.deepEqual(seen(), [triageKey(first)]);
  change([first]);
  assert.equal(state.alerts.length, 1);
  const updated = { ...first, rev: "updated" };
  change([updated]);
  assert.deepEqual(seen(), [triageKey(updated)]);
  assert.equal(state.alerts.length, 2);
  change([]);
  assert.deepEqual(seen(), []);
});

test("the report button updates Dock and toasts while hidden and keeps decision delivery alive with both alerts disabled", async () => {
  const { Grid, state } = await gridHarness();
  const { groupCards, countCards, triageKey } = await import("../../herdr/lib/decision-card.js");
  const [first] = JSON.parse(readFileSync(new URL("../fixtures/decision-cards.json", import.meta.url))).cards;
  const snoozed = { ...first, key: "ade:report:later" };
  const triage = { [triageKey(snoozed)]: { until: Date.now() + 60000 } };
  const tree = { children: [{ content: { mod: MOD, props: { role: "button" } } }] };
  const snap = cards => ({ groups: groupCards(cards, triage), counts: countCards(cards, triage), triage });
  const snapshot = snap([first, snoozed, { ...first, key: "ade:r:p", while_pending: "proceed" }]);
  Object.assign(state, { visible: false, layout: tree, snapshot, starts: 0, stops: 0, alerts: [], badges: [],
    space: { id: "s", active: true, tabs: [] }, panes: [] });
  const make = () => Object.assign(new Grid(), { role: "button", values: {}, location: { store: "/s" }, syncConfig() {} });
  const button = make(), cx = { notify() { assert.fail("no hidden repaint"); } };
  button.render(cx);
  assert.equal(state.starts, 1);
  assert.notEqual(state.options.delivery.ade, state.options.delivery["hc-team"]);
  state.options.onChange(snapshot, cx);
  state.options.onChange(snapshot, cx);
  assert.deepEqual(state.badges, ["2"]);
  assert.equal(state.alerts.length, 1);
  assert.deepEqual(state.alerts[0].action, { name: "mod.open", args: { name: "hj-inbox" } });
  button.close();
  const restart = make();
  restart.render(cx);
  state.options.onChange(snapshot, cx);
  assert.equal(state.alerts.length, 1, "same revision was already notified");
  state.options.onChange(snap([{ ...first, rev: "new" }]), cx);
  assert.equal(state.alerts.length, 2);
  assert.equal(state.alerts[1].body, first.question);
  const batch = snap(Array.from({ length: 5 }, (_, i) => ({ ...first, key: `ade:r:${i}`, question: "private" })));
  state.options.onChange(batch, cx);
  state.options.onChange(batch, cx);
  assert.equal(state.alerts.length, 3);
  assert.equal(state.alerts[2].title, "결정 필요 5건");
  assert.ok(!JSON.stringify(state.alerts[2]).includes("private"));
  state.options.onChange(snap([{ ...first, rev: "access", reason: "access", question: "private" }]), cx);
  assert.ok(!JSON.stringify(state.alerts).includes("private"));
  state.options.onChange(snap([{ ...first, rev: "key", question: "API key: private" }]), cx);
  assert.ok(!JSON.stringify(state.alerts).includes("private"));
  const alerted = state.alerts.length;
  state.options.onChange(snap([]), cx);
  assert.equal(state.badges.at(-1), null);
  restart.values = { decisionBadge: false, decisionToast: false };
  restart.render(cx);
  state.options.onChange(snap([{ ...first, rev: "silent" }]), cx);
  assert.equal(state.badges.at(-1), null);
  assert.equal(state.alerts.length, alerted);
  assert.equal(state.stops, 1);
  state.layout = { children: [] };
  restart.render(cx);
  assert.equal(state.stops, 2);
  state.visible = true;
  state.shared.clear();
});

function stubLocalStorage(t) {
  const priorStorage = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", { value: { getItem: () => null }, configurable: true });
  t.after(() => {
    if (priorStorage) Object.defineProperty(globalThis, "localStorage", priorStorage);
    else delete globalThis.localStorage;
  });
}

test("a direct open uses the grid's init-owned document even when config finishes before the first layout", async (t) => {
  const { Grid, state } = await gridHarness();
  state.props = { store: "/fixture", open: "first" };
  stubLocalStorage(t);
  t.after(() => { delete state.props; });
  const mounts = [], tasks = [];
  let initializing = true;
  const cx = {
    focus_handle: () => ({ focus() {} }),
    new(Class) {
      assert.ok(initializing, "the child must be created in the root's init scope");
      const entity = new Class();
      mounts.push(entity);
      return entity;
    },
    spawn(fn) { if (!initializing) tasks.push(fn(cx)); }, // Skip the command loop.
    notify() {},
  };
  const grid = new Grid();
  grid.init(null, cx);
  initializing = false;
  grid.refreshCurrent = () => {};
  grid.config = { loadSafe: async () => ({ config: {} }) };
  grid.syncConfig(cx);
  await Promise.all(tasks);
  assert.equal(grid.viewer.row.id, "first");
  assert.equal(grid.tabId, undefined, "config resolved before the direct-open tab was laid out");
  assert.equal(mounts.length, 1);
  assert.equal(grid.viewer.content, mounts[0]);

  const first = grid.viewer;
  grid.open({ id: "replacement" }, cx);
  assert.equal(first.released, true);
  assert.equal(grid.viewer.content, mounts[0]);
});

test("card footer reserves two wrapped ask lines, including for blank or old faces", async () => {
  const { Grid } = await gridHarness();
  const grid = Object.assign(new Grid(), { metrics: gridMetrics(1172), live: new Map() });
  const render = (face) => grid.card({}, { id: "qa", published_ms: Date.now(), face: { title: "T", verdict: "V", ...face } }).recording.children.at(-1).recording;
  for (const [face, text] of [[{ face: 2, ask: "테스트 확인" }, "→ 테스트 확인"], [{ face: 2, ask: null }, ""],
    [{ face: 1, ask: "이전 요청" }, ""]]) {
    const footer = render(face), ask = footer.children[0].recording;
    const height = (calls, name) => calls.find(([method]) => method === name)?.[1] ?? 0;
    const footerHeight = height(footer.calls, "h"), py = height(footer.calls, "py");
    const gap = height(footer.calls, "gap"), border = Number(footer.calls.some(([name]) => name === "border_t_1"));
    const contentHeight = footer.children.reduce((px, child) => px + height(child.recording.calls, "h"), 0);
    assert.ok(contentHeight + gap + 2 * py + border <= footerHeight, "the metadata line must fit within the bordered footer");
    assert.equal(footerHeight, 68);
    assert.deepEqual(ask.calls.find(([name]) => name === "h"), ["h", 32]);
    assert.deepEqual(ask.calls.find(([name]) => name === "line_height"), ["line_height", "16px"]);
    assert.ok(ask.calls.some(([name]) => name === "overflow_hidden"));
    assert.ok(!ask.calls.some(([name]) => name === "truncate"));
    assert.deepEqual(ask.children, [text]);
  }
});

test("a separate QA tab starts its own list and does not wake the inactive normal copy", async () => {
  const { Grid, state } = await gridHarness();
  const normal = { id: "normal", active: true };
  const qa = { id: "qa", active: false };
  state.space = { id: "space", active: true, tabs: [normal, qa] };
  state.panes = [{ pane: "pn", tab: normal.id, mod: MOD }, { pane: "pq", tab: qa.id, mod: MOD }];
  const view = (p) => Object.assign(new Grid(), {
    role: "grid", p, folded: {}, pages: { active: null, error: null }, location: {}, rows: [],
    scroller: { top: 0, height: 0, total: () => 0 }, filter: { blur() {} }, settingsInputs: {},
    handle: { focus() { assert.equal(rendering, false, "host rejects focus inside render"); } },
    syncConfig() {}, syncGrid() {}, header() {}, body() {},
    syncWatch(show) { this.watching = show; },
    syncQuery() { if (!this.args) { this.args = {}; this.initialRequests = 1; } },
    refresh() { this.refreshes = (this.refreshes ?? 0) + 1; },
  });
  const normalCopy = view({}), qaCopy = view({ store: "/test/qa" });
  const tasks = [];
  let rendering = false;
  const cx = { notify() {}, timer: { after(_ms, callback) { tasks.push(callback); } } };
  const draw = (copy) => {
    rendering = true;
    const element = copy.render(cx);
    element.resize?.({ width: 900, height: 680 }, cx);
    copy.render(cx);
    rendering = false;
    for (const task of tasks.splice(0)) task();
  };
  state.focus = { tab: normal.id, pane: "pn" };
  draw(normalCopy);
  assert.equal(normalCopy.initialRequests, 1);

  normal.active = false;
  qa.active = true;
  state.focus = { tab: qa.id, pane: "pq" };
  normalCopy.render(cx);
  draw(qaCopy);
  assert.equal(qaCopy.initialRequests, 1);
  assert.equal(normalCopy.watching, false);
  assert.equal(qaCopy.watching, true);
  assert.equal(normalCopy.refreshes, undefined);
  assert.deepEqual(tabAction(state.space, state.panes), { command: "tab.select", args: { id: "normal" }, remember: "qa" });
});

test("every way back from a report shows the list, and the tab stays", async t => {
  stubLocalStorage(t);
  const { Grid, state } = await gridHarness();
  state.space = { id: "space", active: true, tabs: [{ id: "normal", active: true }] };
  state.panes = [{ pane: "pn", tab: "normal", mod: MOD }];
  state.focus = { tab: "normal", pane: "pn" };
  const cx = { notify() {}, stop_propagation() {}, timer: { after() {} } };
  const open = (more) => {
    state.runs = [];
    return Object.assign(new Grid(), {
      role: "grid", p: {}, tabId: "normal", args: {}, pages: { active: null, error: null }, location: { store: "/s" },
      rows: [], folded: {}, settingsInputs: {}, scroller: { top: 0, height: 0, total: () => 0 }, filter: { blur() {} },
      handle: { focus() {} }, viewer: { row: { id: "a" }, comments: { escape: () => false }, release() {} },
      syncConfig() {}, syncGrid() {}, syncWatch() {}, syncQuery() {}, refresh() {}, header() {}, body() {}, settingsView() {},
    }, more);
  };
  const side = (grid) => grid.render(cx).recording.calls.find(([name, button]) => name === "on_mouse_down" && button === "back")?.[2];
  const escape = (grid, is_held = false) => grid.key({ keystroke: "escape", is_held }, cx);

  for (const back of [(grid) => side(grid)({}, cx), (grid) => grid.leave(cx), escape]) {
    const grid = open();
    back(grid);
    assert.equal(grid.viewer, null);
    assert.deepEqual(state.runs, []);
  }
  // Holding Esc repeats it. The repeats must not go on from the list to the previous tab.
  const held = open();
  escape(held);
  escape(held, true);
  assert.deepEqual(state.runs, []);

  // A dialog over the report closes first.
  const settings = open({ settingsOpen: true, closeSettings() { this.settingsOpen = false; } });
  settings.leave(cx);
  assert.ok(settings.viewer && !settings.settingsOpen);

  // In the list the chord keeps Herdr's own meaning, and the side button does nothing.
  const list = open({ viewer: null });
  assert.equal(side(list), undefined);
  list.leave(cx);
  assert.deepEqual(state.runs, [["agent.prev"]]);

  // The chord's command reaches every copy of the mod; only the one with the keyboard answers.
  // A press of the side button is on the copy itself, so it needs no focus.
  for (const onPane of [true, false]) {
    const copy = new Grid();
    let loop;
    copy.init(null, { focus_handle: () => ({ focus() {} }), new: (Class) => new Class(), spawn: (fn) => { loop ??= fn; }, notify() {} });
    Object.assign(copy, open({ onPane }));
    state.commands = ["leave"];
    loop(cx);
    await new Promise((done) => setImmediate(done));
    assert.equal(copy.viewer === null, onPane);
    assert.deepEqual(state.runs, []);
  }
  const unfocused = open({ onPane: false });
  side(unfocused)({}, cx);
  assert.equal(unfocused.viewer, null);
});

test("watch refreshes same-version history and comments only for the open report or broad notices", async () => {
  const { Grid, state } = await gridHarness();
  const location = { store: "/tmp/store" };
  const checks = [], tasks = [];
  const grid = Object.assign(new Grid(), {
    role: "grid", p: {}, tabId: "qa", location, wasShown: true,
    viewer: { row: { id: "open" }, syncVersion: (loc, _home, _cx, options) => checks.push([loc, options?.includeComments ?? false]) },
    refresh() { this.refreshes = (this.refreshes ?? 0) + 1; },
  });
  const cx = { spawn: (fn) => tasks.push(fn(cx)) };
  Object.assign(state, { watches: [], focus: { tab: "qa" } });
  grid.syncWatch(true, cx);
  assert.deepEqual(checks, [[location, true]]);
  // The watcher reports real paths even if the configured store is a symlink.
  for (const [index, path, expected] of [
    [0, "/private/tmp/store/a/open/meta.json", false],
    [1, "/private/tmp/store/a/open/comments", true],
    [2, "/private/tmp/store/a/open/log/entry.json", true],
    [3, "/private/tmp/store/a/other/log/entry.json", false],
    [4, "/private/tmp/store", true],
  ]) {
    state.watches[index].resolve([path]);
    await Promise.resolve();
    assert.deepEqual(checks.at(-1), [location, expected], path);
    assert.equal(grid.refreshes, index + 1);
  }
  state.watches[5].resolve(["/private/tmp/store/.local/seen/open"]);
  await Promise.resolve();
  assert.equal(checks.length, 6);

  state.focus = { tab: "other" }; // The hidden copy is retained but never receives render(false).
  state.watches[6].resolve(["/private/tmp/store/a/open/comments/thread.json"]);
  await tasks[0];
  assert.equal(grid.watcher, null);
  assert.equal(grid.wasShown, false);
  assert.equal(checks.length, 6);
  assert.equal(grid.refreshes, 5);

  state.focus = { tab: "qa" };
  grid.syncWatch(true, cx);
  assert.equal(checks.length, 7);
  assert.deepEqual(checks.at(-1), [location, true]);
  grid.stopWatch();
  await tasks[1];
});

test("a confirmed card follows older unconfirmed reports even while its author is live", () => {
  const checked = { ...all[0], confirmed: true };
  assert.deepEqual(splitRows([checked, all[1], all[3]], live), {
    live: [all[1]], ended: [all[3], checked],
  });
});

async function cardActions(t, zoom = 1) {
  stubLocalStorage(t);
  const { Grid, state } = await gridHarness();
  const row = all[1];
  const calls = [], tasks = [];
  const { space, exec, zoom: previousZoom } = state;
  t.after(() => Object.assign(state, { space, exec, zoom: previousZoom }));
  state.zoom = zoom;
  state.space = { active: true, tabs: [] };
  state.exec = (cli, args) => { calls.push([cli, ...args]); return { code: 0 }; };
  const cx = { notify() {}, stop_propagation() {}, spawn(fn) { tasks.push(fn(cx)); } };
  const grid = Object.assign(new Grid(), {
    role: "grid", p: {}, onPane: false, live, metrics: gridMetrics(960), scroller: { width: 960 },
    location: { store: "/reports", cli: "/tools/ade" }, pages: loaded(),
    syncConfig() {}, syncWatch() {}, focusGrid() {}, header() {},
    body(theme) { return this.card(theme, this.pages.rows.get(row.id)); },
  });
  function find(node, id) {
    if (!node?.recording) return;
    const { calls, children } = node.recording;
    if (calls.some(([key, value]) => key === "id" && value === id)) return calls;
    for (const child of children) {
      const match = find(child, id);
      if (match) return match;
    }
  }
  const lookup = id => find(grid.render(cx), id);
  async function click(id) {
    const handler = lookup(id)?.find(([key]) => key === "on_click")?.[1];
    assert.ok(handler, `expected a clickable ${id}`);
    handler({}, cx);
    await Promise.all(tasks.splice(0));
  }
  function rightClick(local_position) {
    const card = lookup(`artifact-card-${row.id}`);
    const right = card.find(([key, button]) => key === "on_mouse_down" && button === "right")?.[2];
    assert.ok(right, "card accepts a right click");
    right({ local_position, position: { x: 700, y: 450 } }, cx);
  }
  function choose(action) {
    rightClick({ x: 20, y: 32 });
    return click(`artifact-menu-${action}`);
  }
  return { calls, rightClick, choose, click, lookup, row, rows: grid.pages.rows };
}

test("right-click anchors the report menu to the pointer inside the card at 80% zoom", async t => {
  const { lookup, rightClick } = await cardActions(t, 0.8);
  for (const [x, y] of [[20, 32], [112, 160]]) {
    rightClick({ x, y });
    const popup = lookup("artifact-card-popup");
    assert.ok(popup, "expected a popup at the right click");
    assert.deepEqual(popup.find(([key]) => key === "left"), ["left", x / 0.8]);
    assert.deepEqual(popup.find(([key]) => key === "top"), ["top", y / 0.8]);
  }
});

test("the card menu confirms the selected version and undoes a confirmed report", async t => {
  const { calls, choose, row, rows } = await cardActions(t);
  await choose("confirm");
  rows.set(row.id, { ...row, confirmed: true });
  await choose("confirm");
  assert.deepEqual(calls, [
    ["/tools/ade", "--store", "/reports", "confirm", "--version", String(row.version), "--", row.id],
    ["/tools/ade", "--store", "/reports", "confirm", "--version", String(row.version), "--undo", "--", row.id],
  ]);
});

test("card deletion waits for confirmation, cancels cleanly and never targets a newer publication", async t => {
  const { calls, choose, click, lookup, row, rows } = await cardActions(t);
  await choose("delete");
  assert.deepEqual(calls, []);
  await click("artifact-delete-cancel");
  assert.equal(lookup("artifact-delete-dialog"), undefined);
  assert.deepEqual(calls, []);

  await choose("delete");
  assert.deepEqual(calls, []);
  rows.set(row.id, { ...row, version: row.version + 1 });
  await click("artifact-delete-confirm");
  assert.deepEqual(calls, [["/tools/ade", "--store", "/reports", "delete", "--version", String(row.version), "--yes", "--", row.id]]);
});

test("M3: a face-less card keeps the row ask", async () => {
  const { Grid } = await gridHarness();
  const grid = Object.assign(new Grid(), { metrics: gridMetrics(1172), live: new Map() });
  const card = grid.card({}, { id: "qa", title: "승인", ask: "오늘 승인", published_ms: 0 });
  assert.deepEqual(card.recording.children.at(-1).recording.children[0].recording.children, ["→ 오늘 승인"]);
});

test("M5: a watch that failed on a missing folder starts once the folder exists", async () => {
  const { Grid, state } = await gridHarness();
  const grid = Object.assign(new Grid(), { role: "grid", location: { store: "/missing" }, watchShowing: () => true, refresh() {} });
  Object.assign(state, { watches: [], missing: true });
  const tasks = [], retry = [], cx = { spawn: (fn) => tasks.push(fn(cx)), notify() {},
    timer: { after(_ms, fn) { retry.push(fn); } } };
  grid.syncWatch(true, cx);
  await tasks[0];
  state.missing = false;
  for (const fn of retry.splice(0)) fn(cx);
  grid.syncWatch(true, cx);
  assert.equal(state.watches.length, 2);
  grid.stopWatch();
  await tasks[1];
});

test("M6: the Ended section and a card named ended are independently reachable", async () => {
  const { Grid } = await gridHarness();
  const metrics = gridMetrics(280);
  const rows = gridRows({ live: [], ended: [{ id: "ended" }] }, {}, metrics);
  const grid = Object.assign(new Grid(), { rows, cursor: rows[1].key, metrics,
    scroller: { reveal() {} }, folded: {},
    fold(section) { this.collapsed = section; }, open(row) { this.opened = row.id; } });
  const cx = { notify() {} };
  grid.move("end", cx);
  grid.move("enter", cx);
  assert.equal(grid.opened, "ended");
  assert.equal(grid.collapsed, undefined);
});

test("M7: 내 차례 sends the CLI filter before reading the first page", () => {
  const argv = listArgs({ store: "/store", live: [], scope: "", filter: "검색", myTurn: true });
  assert.deepEqual(argv.slice(5, -3), ["--filter", "검색", "--my-turn"]);
});

test("M10: a retained hidden grid still polls pending deliveries", async () => {
  const { Grid, state } = await gridHarness();
  const location = { store: "/store" };
  const grid = Object.assign(new Grid(), {
    role: "grid", p: {}, tabId: "report-tab", location, folded: {}, onPane: false,
    pages: { active: null, error: null }, syncConfig() {}, syncGrid() {}, syncWatch() {}, header() {}, body() {},
    delivery: { flush() {}, sync(loc) { assert.equal(loc, location); grid.polled = true; } },
  });
  Object.assign(state, { space: { id: "s", active: true, tabs: [] }, panes: [], focus: { tab: "agent-tab" } });
  grid.render({});
  assert.equal(grid.polled, true);
});
