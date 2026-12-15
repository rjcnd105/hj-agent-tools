import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { anchorSlot, commentArgs, DRAFT_DELAY, Drafts, draftStorageKey, feedbackTarget, hasDrafts, pinModel,
  pinTarget, recipientChoice, replyTarget, selectedAnchor } from "../../herdr/hj-artifacts/comments-model.js";
import { authorKey, liveAuthors } from "../../herdr/hj-artifacts/model.js";

const block = (block, extra) => ({ block, ...extra });
const pin = (id, original, location, extra) => ({ id, anchor: original, location, ...extra });

test("only the CLI's current placement anchors pins; resolved markers and outdated history stay separate", () => {
  const moved = pin("a", block("b", { row: 0 }), block("b", { row: 1 }));
  const resolved = pin("b", block("c"), block("c"), { resolved: true });
  const old = pin("c", block("b", { row: 0 }), null, { outdated: true });
  const damaged = pin("d", block("b"), block("missing"));
  const model = pinModel({ sections: [{ blocks: [{ id: "c" }, { id: "b" }] }], pins: [moved, resolved, old, damaged] });
  assert.deepEqual(model.placed.map(({ id, number }) => [id, number]), [["b", 2], ["a", 1]]);
  assert.deepEqual(model.outdated.map(({ id }) => id), ["c", "d"]);
  assert.equal(model.at.get(anchorSlot(moved.anchor)), undefined);
  assert.equal(model.at.get(anchorSlot(moved.location))[0].id, "a");
  assert.equal(model.at.get(anchorSlot(resolved.location))[0].resolved, true);
});

test("wire row 0 goes to the CLI unchanged; a real prose range slices view Markdown in UTF-16 units", () => {
  const source = { id: "prose", md: "**증거🧪**입니다" };
  const prose = selectedAnchor(source, { text: "증거🧪", range: { start: 0, end: 8 } });
  assert.deepEqual(prose, { block: "prose", quote: "**증거🧪**", range: { start: 0, end: 8 } });
  assert.equal(selectedAnchor(source, { text: "증거🧪" }), null);
  assert.equal(selectedAnchor(source, { range: { start: 0, end: 5 } }), null); // Split surrogate.
  assert.equal(selectedAnchor(source, { range: { start: 0, end: 50 } }), null);
  assert.deepEqual(commentArgs("report", pinTarget(4, prose), "-question", null),
    ["comment", "add", "--version=4", "--block=prose", "--quote=**증거🧪**", "--start=0", "--end=8", "--body=-question", "--", "report"]);
  assert.deepEqual(commentArgs("-report", pinTarget(2, block("compare", { row: 0 })), "", "근거"),
    ["comment", "add", "--version=2", "--block=compare", "--row=0", "--prompt=근거", "--", "-report"]);
});

function memory() {
  const values = new Map();
  return { getItem: (k) => values.get(k), setItem: (k, v) => values.set(k, v), removeItem: (k) => values.delete(k) };
}

test("draft debounce cancels stale writes; close/restart restore each composer; send clears only its draft", () => {
  const storage = memory(), key = draftStorageKey("/fixtures", "report"), drafts = new Drafts(storage, key);
  const tasks = [], schedule = (ms, run) => { assert.equal(ms, DRAFT_DELAY); tasks.push(run); };
  const row = pinTarget(1, block("compare", { row: 0 })), reply = replyTarget("report.23");
  drafts.change(feedbackTarget, "first", schedule);
  drafts.change(feedbackTarget, "final", schedule);
  tasks[0]();
  assert.equal(new Drafts(storage, key).get(feedbackTarget), "");
  tasks[1]();
  assert.equal(new Drafts(storage, key).get(feedbackTarget), "final");
  drafts.change(row, "row", schedule);
  drafts.change(reply, "reply", schedule);
  drafts.flush(); // closing before debounce
  const reopened = new Drafts(storage, key);
  assert.equal(reopened.get(row), "row");
  assert.equal(reopened.get(reply), "reply");
  assert.equal(reopened.get(pinTarget(2, row.anchor)), ""); // never attach an old row draft to a different row
  assert.equal(new Drafts(storage, draftStorageKey("/elsewhere", "report")).get(row), "");
  assert.equal(new Drafts(storage, draftStorageKey("/fixtures", "other")).get(row), "");
  assert.equal(hasDrafts(storage, "/fixtures", "report"), true);
  assert.equal(reopened.sent(row, reopened.snapshot(row)), true);
  tasks.slice(2).forEach((fn) => fn()); // cancelled timers cannot resurrect it
  assert.equal(new Drafts(storage, key).get(row), "");
  assert.equal(reopened.get(feedbackTarget), "final");
  assert.equal(reopened.get(reply), "reply");
});

async function commentsHarness() {
  const data = (js) => `data:text/javascript;base64,${Buffer.from(js).toString("base64")}`;
  const host = data(`
    export const state = {};
    export const readTextFile = async () => JSON.stringify({version: state.metaVersion ?? state.report.version});
    export const terminals = () => [];
    export const exec = async (_cli, args) => {
      if (args[2] === "comment") return state.comment;
      if (args[2] === "seen") return { code: 0 };
      state.viewCalls++;
      return {code: 0, stdout: JSON.stringify(state.report)};
    };
    export class View {}
    export const div = null, h_flex = null, v_flex = null, Textarea = null, Popup = null;
    export const TextareaState = { new: ({value}) => ({
      value: () => value, set_value: (text) => { value = text; },
      set_auto_grow() {}, on() {}, blur() {}, release() {},
    }) };
  `);
  const base = new URL("../../herdr/hj-artifacts/", import.meta.url);
  const mocks = {
    herdr: host, "gpui-kit": host, "gpui-base": host,
    "./blocks.js": data("export const chip = null, highlightFill = null, label = null, markdown = null, renderBlock = null, tone = null, typed = null;"),
    "./scroller.js": data("export class Scroller { setTop(top) { this.top = top; } }; export const unzoom = null;"),
    "./agent-delivery.js": new URL("../lib/agent-delivery.js", base).href,
    "./comment-delivery.js": data("export const canRetryDelivery = () => false, deliveryRecoveryAt = () => null, needsDeliveryStatus = () => false;"),
  };
  const module = (file, transform = (source) => source) => data(transform(readFileSync(new URL(file, base), "utf8"))
    .replace(/from "([^"]+)"/g, (_m, name) => `from "${mocks[name] ?? new URL(name, base).href}"`));
  mocks["./comments.js"] = module("comments.js", (source) =>
    `import { state as fixture } from "herdr";\n${source.replace(/\blocalStorage\b/g, "fixture.storage")}`);
  const { Comments } = await import(mocks["./comments.js"]);
  const { Viewer } = await import(module("viewer.js"));
  const { state } = await import(host);
  state.storage = memory();
  const location = { cli: "ade", store: "/fixtures" }, sent = [], tasks = [];
  const cx = { spawn: (fn) => tasks.push(fn(cx)), notify() {}, timer: { after() {} } };
  const settle = async () => { while (tasks.length) await Promise.all(tasks.splice(0)); };
  const opts = { id: "report", location, focus() {}, reload() {},
    delivery: { send: (_location, id) => sent.push(id), read: () => ({}) } };
  return { Comments, Viewer, state, location, opts, cx, settle, sent };
}

test("late sends acknowledge only their own draft revision, even across viewers of the same report", async () => {
  const { Comments, state, opts, cx, settle, sent } = await commentsHarness();
  const { storage } = state;
  const key = draftStorageKey(opts.location.store, opts.id);
  for (const [index, { next, close }] of [
    { next: "draft B", close: true }, { next: "draft A", close: true },
    { next: "draft B", close: false }, { next: null, close: false },
  ].entries()) {
    const first = new Comments(opts);
    first.choice = { recipient: { address: "agent" }, isAuthor: true };
    first.feedback.input.set_value("draft A");
    first.change(first.feedback, cx);
    let finish;
    state.comment = new Promise((done) => { finish = done; });
    first.submit(first.feedback, cx);
    if (close) first.release();
    if (next !== null) {
      const reopened = new Comments(opts);
      reopened.feedback.input.set_value(next);
      reopened.change(reopened.feedback, cx);
      reopened.release();
    }
    const id = `report.${index}`;
    finish({ code: 0, stdout: id });
    await settle();
    assert.equal(sent.at(-1), id);
    assert.equal(new Drafts(storage, key).get(feedbackTarget), next ?? "");
    if (!close) {
      assert.equal(first.feedback.input.value(), next === null ? "" : "draft A");
      first.release();
    }
  }
});

test("same-version comment refresh replaces the projection without replacing an active pin draft", async () => {
  const { Viewer, state, location, opts, cx, settle } = await commentsHarness();
  const viewer = new Viewer({ id: opts.id }, { width: 900, height: 640 }, opts);
  const anchor = block("prose");
  const record = { kind: "pin", body: "note", created_ms: 1, version: 3, resolved: false, outdated: false, replies: [] };
  const a = pin("report.a", anchor, anchor, record), b = pin("report.b", anchor, anchor, record);
  state.viewCalls = 0;
  state.metaVersion = null;
  state.report = { schema: 1, id: opts.id, version: 3, published_ms: 1,
    author: { address: null, machine: null, name: null, app: null, model: null, cwd: null, created_ms: null },
    head: { title: { t: "T" }, verdict: { t: "V" }, status: "info", status_label: "정보", ask: null, risk: null, gaps: [] },
    overview: { todo: null, sections: [] }, sections: [{ id: "s", title: null, level: 1,
      blocks: [{ id: "prose", kind: "prose", md: "body", sub: "p", marks: [], title: null, ln: [1, 1] }] }],
    pins: [a, b], feedback: [], warnings: [] };
  viewer.load(location, "/test/app", cx);
  await settle();
  viewer.comments.update(viewer.model, false);
  viewer.comments.addPin("prose", null, cx);
  const draft = viewer.comments.editor;
  draft.input.set_value("still composing");
  viewer.comments.change(draft, cx);
  viewer.scroll.top = 42;
  state.report = { ...state.report, pins: [{ ...a, resolved: true, replies: [{ id: "report.reply", body: "reply", created_ms: 2 }] }] };
  viewer.syncVersion(location, "/test/app", cx, { includeComments: true });
  await settle();
  viewer.comments.update(viewer.model, false);
  assert.equal(state.viewCalls, 2);
  assert.deepEqual(viewer.comments.projection.pins.map(({ id, resolved, replies }) => [id, resolved, replies.length]), [[a.id, true, 1]]);
  assert.equal(viewer.comments.editor, draft);
  assert.equal(draft.input.value(), "still composing");
  assert.equal(viewer.scroll.top, 42);

  state.report = { ...state.report, version: 4 };
  viewer.syncVersion(location, "/test/app", cx, { includeComments: true });
  await settle();
  assert.equal(viewer.pendingVersion, 4);
  assert.equal(viewer.model.version, 3);
  assert.equal(viewer.comments.editor, draft);

  state.metaVersion = 3; // A publish lands after the meta lookup, before ade view.
  viewer.syncVersion(location, "/test/app", cx, { includeComments: true });
  await settle();
  assert.equal(state.viewCalls, 3);
  assert.equal(viewer.pendingVersion, 4);
  assert.equal(viewer.model.version, 3);
  assert.equal(viewer.comments.editor, draft);
});

test("step navigation is bounded, targets findings by number, and leaves a focused composer alone", async () => {
  const { Viewer, location, opts, cx } = await commentsHarness();
  const viewer = new Viewer({ id: opts.id }, { width: 900, height: 640 }, opts);
  viewer.data = { model: { version: 1, sections: ["a", "b", "c"].map((id, i) => ({ id, level: i === 1 ? 3 : 2, blocks: [] })) } };
  viewer.dataLocation = location;
  viewer.comments.update(viewer.model, false);
  viewer.setReading("step", "now", false);
  for (const [key, expected] of [["alt-up", 0], ["space", 1], ["alt-down", 2], ["alt-down", 3],
    ["space", 3], ["shift-space", 2], ["2", 3], ["0", 0]]) {
    assert.equal(viewer.move(key, cx), true);
    assert.equal(viewer.step, expected, key);
  }
  viewer.jump("b", cx);
  assert.equal(viewer.step, 2);
  viewer.comments.focused = viewer.comments.feedback;
  assert.equal(viewer.move("space", cx), false);
  assert.equal(viewer.step, 2);
});

test("c pins a block on the displayed step and never carries a hidden quote into a new pin", async () => {
  const { Viewer, opts, cx } = await commentsHarness();
  const viewer = new Viewer({ id: opts.id }, { width: 900, height: 640 }, opts);
  const sections = ["A", "B", "C"].map((id) => ({ id, level: 2,
    blocks: [{ id: `block-${id}`, kind: "prose", md: `본문 ${id}` }] }));
  viewer.data = { model: { version: 1, sections } };
  const comments = viewer.comments;
  comments.update(viewer.model, false);
  viewer.setReading("step", "now", false);
  viewer.move("space", cx);
  viewer.move("space", cx);
  viewer.move("c", cx);
  assert.equal(viewer.step, 2);
  assert.deepEqual(comments.editor.target.anchor, { block: "block-B" });
  comments.endEdit(cx);
  comments.onSelection(sections[1].blocks[0], { text: "본문", range: { start: 0, end: 2 } }, cx);
  assert.equal(comments.selection.anchor.block, "block-B");

  viewer.move("space", cx);
  assert.equal(comments.selection, null);
  viewer.move("c", cx);
  assert.equal(viewer.step, 3);
  assert.deepEqual(comments.editor.target.anchor, { block: "block-C" });
  comments.endEdit(cx);

  viewer.move("0", cx);
  viewer.move("c", cx);
  assert.equal(viewer.step, 0);
  assert.equal(comments.editor, null);
});

test("a live author wins by identity; an ended author needs an explicit live choice in the current space", () => {
  const author = { address: "a", created_ms: 13, cwd: "/a" };
  const term = (address, created_ms, state, cwd, parent) => ({ address, created_ms, state: "live", status: { state, app: "pi" }, cwd, parent });
  const agents = [
    { address: "a", status: "blocked", space: "other" },
    { address: "b", status: "blocked", space: "here" },
    { address: "c", status: "idle", space: "here" },
    { address: "new-a", status: "working", space: "here" },
  ];
  const all = [term("a", 13, "blocked", "/a"), term("b", 2, "blocked", "/x"), term("c", 3, "idle", "/x"),
    term("new-a", 14, "working", "/x"), term("sub", 15, "idle", "/a", "c")];
  const live = liveAuthors(agents, all, []);
  const choice = recipientChoice(author, live, "here", "c@3");
  assert.equal(choice.isAuthor, true);
  assert.equal(choice.recipient.address, "a");
  assert.equal(choice.recipient.status, "blocked");
  live.delete(authorKey(author));
  assert.equal(recipientChoice(author, live, "here", null).recipient, null);
  const ended = recipientChoice(author, live, "here", "c@3");
  assert.deepEqual(ended.options.map(({ key, group, disabled }) => [key, group, disabled]),
    [["sub@15", "같은 폴더", false], ["b@2", "이 공간", true], ["c@3", "이 공간", false], ["new-a@14", "이 공간", false]]);
  assert.equal(ended.recipient.address, "c");
  assert.equal(recipientChoice(author, live, "here", "b@2").recipient, null);
  assert.equal(recipientChoice(author, live, "other", "c@3").chosen, null);
  live.delete("c@3");
  assert.equal(recipientChoice(author, live, "here", "c@3").chosen, null);
});

test("M2: a late timer cannot replace a newer draft from a second viewer", () => {
  const store = memory(), first = new Drafts(store, "slot"), second = new Drafts(store, "slot");
  const late = [];
  first.change(feedbackTarget, "older", (_ms, fn) => late.push(fn));
  second.change(feedbackTarget, "newer", () => {});
  second.flush();
  late[0]();
  assert.equal(new Drafts(store, "slot").get(feedbackTarget), "newer");
});
