import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, renameSync, rmSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createAgentNotices } from "../../herdr/lib/agent-notice.js";
import { test } from "node:test";
import { createDecisionInbox, resolveHcTeam } from "../../herdr/lib/decision-inbox.js";
import { answerCommand, cardsForParent, groupCards, mergeLinked, parseCards, recipientFor } from "../../herdr/lib/decision-card.js";
import * as agent from "../../herdr/lib/agent-delivery.js";
const { recipientKey, deliveryActionState } = agent;

const fixture = JSON.parse(readFileSync(new URL("../fixtures/decision-cards.json", import.meta.url)));
const [ade, hc, action, form] = fixture.cards;
const home = () => "/fake/.home";
const store = home() + "/.local/share/ade", inbox = home() + "/.local/state/hc-team/inbox";
const notices = home() + "/.local/state/herdr/agent-notices";
const locations = { ade: { cli: "ade", store } };
const live = (recipient, status = "idle") => ({ ...recipient, state: "live", status });
const ok = (data = "") => ({ code: 0, stdout: typeof data === "string" ? data : JSON.stringify(data) });
const fail = stderr => ({ code: 1, stderr });
const receipt = (state, recipient = hc.recipient, route = "hc-send", age = 500) => ({
  ...hc.answer.delivery, state, route, recipient, claimed_ms: Date.now() - age, age_ms: age,
  ...(state === "unclaimed" ? { token: null, route: null, recipient: null, claimed_ms: null, age_ms: null } : {}),
});
const answered = (card, record, id = card === ade ? "report.1" : "08c7b6.H1-1") => ({ ...card, state: "answered",
  answer: { ...hc.answer, delivery_id: id, delivery: record } });
const open = { ...hc, state: "open", answer: null };
const pointer = { id: "08c7b6.H2", link: ade.key, state: "open", run: "08c7b6", parent: "t6fr" };
const url = source => `data:text/javascript;base64,${Buffer.from(source).toString("base64")}`;
let instance = 0;

// Exercise the installed delivery implementation, isolating each mod's module
// globals just as separate Herdr runtimes do. Only the host and CLIs are fake.
async function harness(cards = [], peer, coordinated = false) {
  const n = ++instance, calls = [], tasks = [], timers = [], watches = new Map(), changes = [];
  const db = peer?.db ?? { cards: structuredClone(cards), pointers: [], sends: [], notices: new Map(),
    terminals: [live(ade.recipient), live(hc.recipient)], shared: new Map(), writes: 0, listed: true };
  const cx = { notify() {}, spawn: fn => tasks.push(fn), timer: { after: (ms, fn) => timers.push({ ms, fn }) } };
  function watchFolder(dir) {
    if (dir === inbox && !db.listed) throw new Error("inbox doesn't exist yet");
    if (db.unwatchable === dir) throw new Error("watch unavailable");
    let resolve;
    const promise = new Promise(r => { resolve = r; });
    promise.cancel = () => { watches.delete(dir); resolve([]); };
    watches.set(dir, paths => { watches.delete(dir); resolve(paths); });
    return promise;
  }
  async function flush() {
    for (let i = 0; i < 80; i++) {
      for (const fn of tasks.splice(0)) fn(cx);
      await new Promise(r => setImmediate(r));
      if (!tasks.length) return;
    }
    assert.fail("unbounded dispatch");
  }
  async function tick(ms) {
    const index = timers.findIndex(t => t.ms === ms);
    assert.notEqual(index, -1, `missing timer ${ms}`);
    timers.splice(index, 1)[0].fn(cx);
    await flush();
  }
  async function exec(bin, args) {
    calls.push([bin, ...args]);
    if (bin === "which") return db.absent ? fail("missing") : ok("hc-team\n");
    if (bin === "/bin/sh") { db.sends.push(args.slice(-2)); return ok(); }
    if (bin === "python3") {
      if (db.noticeExec) return db.noticeExec(bin, args);
      const [, , op, , , value] = args;
      if (op === "append") {
        const message = JSON.parse(value);
        db.notices.set(message.comment_id, message.text);
      }
      if (op === "pending-ids") return ok([...db.notices.keys()]);
      if (op === "pending") return ok(db.notices.has(value) ? "pending" : "drained");
      if (op === "take") return db.busy ? { code: 3 } : ok(db.notices.get(value));
      if (op === "finish" || op === "discard") db.notices.delete(value);
      return ok();
    }
    const isAde = bin === "ade", owner = isAde ? "ade" : "hc-team";
    if (db.offline === owner || db.absent && !isAde) return fail("unavailable\nextra");
    if (db.statusOffline && args.includes("status")) return fail("unavailable");
    const argv = isAde ? args.slice(2) : args.slice(1);
    const [group, op, id] = argv;
    if (op === "list" || group === "list") {
      if (!isAde) db.listed = true;
      return ok({ v: 1, cards: db.cards.filter(c => c.owner === owner), pointers: isAde ? [] : db.pointers });
    }
    if (group === "mirror") { db.pointers.forEach(p => p.state = "done"); return ok({}); }
    if (group === "decision" || group === "resolve") {
      if (db.stale) return isAde ? fail("stale decision") : { code: 1, stdout: JSON.stringify({ error: { message: "stale decision" } }) };
      const card = db.cards.find(c => c.owner === owner);
      const already = card.answer != null && !args.includes("--replace");
      if (!already) {
        const deliveryId = (isAde ? "report." : "08c7b6.H1-") + (++db.writes);
        Object.assign(card, answered(card, receipt("unclaimed"), deliveryId));
      }
      return ok({ already, delivery_id: card.answer.delivery_id, answer: card.answer });
    }
    if (group === "show" || group === "comment") return db.formatError ? fail(db.formatError) : ok("Decision: " + (isAde ? id : op));
    const record = db.cards.find(c => c.answer?.delivery_id === id)?.answer.delivery;
    if (!record || group !== "deliver") return fail("unexpected command");
    if (op === "status") {
      if (db.supersede) record.comment = { ...record.comment, resolved: true };
      // ADE deliver status has no recipient; only the card list carries it.
      return ok(isAde ? { ...record, recipient: undefined } : record);
    }
    if (op === "claim") {
      await exec.beforeClaim?.(args);
      if (args.includes("--expected-token") && (record.state !== "claimed" ||
          record.token !== args[args.indexOf("--expected-token") + 1])) return fail("comment claim token no longer matches: " + id);
      if (db.claimError) return fail(db.claimError);
      if (["sent", "delivered"].includes(record.state)) return fail("comment already sent: " + id);
      if (record.state === "claimed" && record.age_ms <= 60000) return fail("comment already claimed: " + id);
      Object.assign(record, receipt("claimed", JSON.parse(args[args.indexOf("--recipient") + 1]), args[args.indexOf("--route") + 1]));
      return ok(record.token);
    }
    if (op === "refresh" && db.onRefresh) db.onRefresh();
    if (db.failReceipt === op) return fail("receipt offline");
    if (op === "release") Object.assign(record, receipt("unclaimed"));
    if (op === "sent" || op === "delivered") record.state = op;
    return ok();
  }
  const env = { home, exec, terminals: () => db.terminals, shared: key => db.shared.get(key),
    setShared: (key, value) => db.shared.set(key, value), readTextFile: () => db.hooked ? JSON.stringify({ at: Date.now() }) : null };
  const mock = url(`// runtime ${n}\nexport const state = {};\n` + Object.keys(env).map(key =>
    `export const ${key} = (...args) => state.${key}(...args);`).join("\n"));
  Object.assign((await import(mock)).state, env);
  const source = new URL("../../herdr/lib/comment-delivery.js", import.meta.url);
  const lib = await import(url(readFileSync(source, "utf8").replace('"herdr"', JSON.stringify(mock))
    .replace('"./agent-delivery.js"', JSON.stringify(new URL(`./agent-delivery.js?copy=${n}`, source).href))));
  const delivery = lib.createDecisionDeliveries();
  const client = createDecisionInbox({ ...env, watchFolder, locations, delivery, coordinated, onChange: state => changes.push(state) });
  return { client, cx, flush, tick, timers, calls, db, watches, changes, delivery, exec };
}

test("watch owner resumes a busy alternate after the sending window closes without a store event", async () => {
  const card = answered(ade, receipt("unclaimed"));
  const leader = await harness([card], null, true);
  const follower = await harness([], leader, true);
  const alternate = live(hc.recipient, "working");
  leader.db.terminals = [alternate];
  leader.client.start(leader.cx); await leader.flush();
  follower.client.start(follower.cx); await follower.flush();
  assert.equal(follower.watches.size, 0);
  await follower.client.retry(card, hc.recipient, follower.cx);
  await follower.flush();
  assert.ok(!follower.timers.some(timer => timer.ms === 5000), "only the watch owner tracks idle transitions");
  follower.client.stop();
  assert.equal(leader.db.sends.length, 0);
  const calls = leader.calls.length;
  leader.client.snapshot(leader.cx); await leader.flush(); // shared journal redraw
  assert.equal(leader.calls.length, calls);
  leader.db.terminals = [live(hc.recipient)];
  await leader.tick(5000);
  assert.deepEqual(leader.db.sends.map(([address]) => address), [hc.recipient.address]);
  leader.client.stop();
});

test("v1 contract, recipient incarnation, parent boundaries, linked and missing pointers", () => {
  const { cards, rejected } = parseCards(JSON.stringify(fixture));
  assert.deepEqual(cards, fixture.cards);
  assert.equal(rejected, 0);
  assert.equal(parseCards({ v: 1, cards: [{}, answered(hc, "sent"), null] }).rejected, 3);
  assert.throws(() => parseCards({ v: 2, cards: [] }));
  assert.equal(recipientFor(ade, [live({ ...ade.recipient, created_ms: 1 })]), null);
  const merged = mergeLinked([{ ...ade, linked: [] }], { cards: [open], pointers: [pointer] });
  assert.deepEqual(merged.cards, [{ ...ade, linkedPointers: [pointer] }, open]);
  assert.deepEqual(cardsForParent(cards, { runIds: ["08c7b6"], parent: "t6fr" }), [ade, hc]);
  assert.deepEqual(cardsForParent(cards, { runIds: [], parent: "other", terminalKeys: [recipientKey(ade.recipient)] }), [ade, form]);
  const missing = mergeLinked([], { pointers: [pointer] }).cards[0];
  assert.equal(missing.missing, true);
  assert.throws(() => answerCommand(missing, { text: "x" }));
  assert.deepEqual(answerCommand(open, { text: "--dismiss" }).args.slice(-2), ["--", "--dismiss"]);
  assert.ok(answerCommand(ade, { text: "-arg" }).args.includes("--text=-arg"));
  assert.ok(answerCommand(action, { dismiss: true }).args.includes("--dismiss"));
  assert.deepEqual(groupCards(cards).action, [form, action]);
});

test("absolute default roots, claim updates from other panes, filtered locks and watch cancellation", async () => {
  const h = await harness([ade]);
  h.client.start(h.cx);
  await h.flush();
  assert.ok(h.watches.has(inbox));
  const paths = [store + "/.local/inbox.json", store + "/.local/seen/foo", store + "/events.lock"];
  h.watches.get(store)(paths);
  await h.flush();
  assert.equal(h.calls.length, 3);
  for (const [dir, file] of [[store, "/a/report/comments/1"], [inbox, "/index.json"], [store, "/.local/claims/report.1"]]) {
    const before = h.calls.length;
    h.db.cards[0].question = file;
    h.watches.get(dir)([dir + file]);
    await h.flush();
    await h.tick(100);
    assert.equal(h.calls.length - before, 2, file);
    assert.equal(h.client.snapshot().cards[0].question, file);
  }
  h.client.stop();
  assert.equal(h.watches.size, 0);
});

for (const count of [0, 1, 50, 200]) {
  test("start + both deliveries: 3 processes for " + count + " receipts and none in 10 idle minutes", async () => {
    const cards = Array.from({ length: count }, (_, i) => {
      const card = i % 2 ? ade : hc;
      const key = card === ade ? "ade:report:b-" + i : "hc:inbox:H" + i;
      return { ...answered(card, receipt("delivered"), "report.c" + i), key };
    });
    const h = await harness(cards);
    h.client.start(h.cx);
    await h.flush();
    assert.equal(h.client.snapshot().cards.length, count);
    assert.equal(h.client.snapshot(), h.client.snapshot(), "render reuses grouping and counts");
    assert.equal(h.calls.length, 3);
    assert.equal(h.calls.filter(call => call[0] === "which").length, 1);
    for (let i = 0; i < 120; i++) {
      h.client.sync(h.cx);
      const timers = h.timers.splice(0);
      for (const timer of timers) timer.fn(h.cx);
      await h.flush();
    }
    assert.equal(h.calls.length, 3);
    assert.equal(h.timers.length, 0);
    h.client.stop();
  });
}

test("concurrent list requests coalesce; failure preserves the last good source, missing CLI falls back", async () => {
  const h = await harness([ade, action]);
  await Promise.all([h.client.load(h.cx), h.client.load(h.cx)]);
  assert.equal(h.calls.length, 3);
  h.db.offline = "ade";
  h.db.cards = [open];
  const snapshot = await h.client.load(h.cx);
  assert.deepEqual(snapshot.cards, [ade, open]);
  assert.deepEqual(snapshot.errors, ["ade: unavailable"]);
  h.db.offline = "hc-team";
  assert.deepEqual((await h.client.load(h.cx)).cards, [open]);
  const other = await harness([ade]);
  other.db.absent = true;
  assert.equal(await resolveHcTeam({ exec: other.exec, home }), home() + "/.local/bin/hc-team");
  const partial = await other.client.load(other.cx);
  assert.deepEqual(partial.cards, [ade]);
  assert.deepEqual(partial.errors, ["hc-team: unavailable"]);
});

test("revision-scoped read/snooze survives rerender and expires without another list process", async t => {
  t.mock.timers.enable({ apis: ["Date"], now: 100000 });
  const h = await harness([ade]);
  h.client.start(h.cx);
  await h.flush();
  h.client.markSeen(ade, h.cx);
  assert.deepEqual(h.client.snapshot().counts, { open: 1, unread: 0 });
  h.client.snooze(ade, Date.now() + 1000, h.cx);
  assert.equal(h.client.snapshot().groups.snoozed.length, 1);
  assert.equal(h.client.snapshot().counts.open, 0);
  t.mock.timers.tick(1000);
  await h.tick(1000);
  assert.equal(h.changes.at(-1).counts.open, 1);
  assert.equal(h.calls.length, 3);
  h.db.cards[0].rev += "2";
  assert.equal((await h.client.load(h.cx)).counts.unread, 1);
  h.client.stop();
});

test("linked ADE answer saved before exit: one batched mirror and one delivery on restart", async () => {
  const h = await harness([answered(ade, receipt("unclaimed"))]);
  h.db.pointers = [pointer, { ...pointer, id: "other.H1" }].map(p => ({ ...p }));
  await h.client.load(h.cx);
  assert.equal(h.calls.length, 4);
  assert.deepEqual(h.calls.at(-1), ["hc-team", "human", "mirror", "08c7b6.H2=report.1", "other.H1=report.1", "--json"]);
  await h.flush();
  assert.deepEqual(h.db.sends, [["t5mf", "Decision: report.1"]]);
  const copy = await harness([], h);
  await copy.client.load(copy.cx);
  await copy.flush();
  assert.equal(copy.calls.length, 3);
  assert.equal(h.db.sends.length, 1);
});

test("double click and simultaneous independent clients only dispatch the accepted answer", async () => {
  const h = await harness([open]), peer = await harness([], h);
  const answer = x => x.client.answer(open, { choice: "A" }, x.cx);
  const first = answer(h);
  assert.equal(first, answer(h));
  const results = await Promise.all([first, answer(peer)]);
  assert.deepEqual(results.map(r => r.already).sort(), [false, true]);
  await Promise.all([h.flush(), peer.flush()]);
  assert.deepEqual(h.db.sends, [["t6fr", "Decision: 08c7b6.H1-1"]]);
  const claim = h.calls.find(call => call.includes("claim"));
  assert.deepEqual(claim.slice(0, 7), ["hc-team", "human", "deliver", "claim", "08c7b6.H1-1", "--route", "hc-send"]);
  assert.equal(JSON.parse(claim.at(-1)).created_ms, hc.recipient.created_ms);
  assert.equal(h.db.cards[0].answer.delivery.state, "delivered");
  await peer.client.answer(h.db.cards[0], { text: "다른 답", replace: "08c7b6.H1-1" }, peer.cx);
  await peer.flush();
  assert.equal(h.db.sends.length, 2);
  assert.equal(h.db.sends[1][1], "Decision: 08c7b6.H1-2");
  assert.equal(peer.calls.filter(call => call.includes("claim")).length, 1);
});

test("already, stale, via-agent, superseded and legacy answers never trigger transport", async () => {
  const h = await harness([answered(ade, receipt("unclaimed"))]);
  assert.equal((await h.client.answer(ade, { text: "duplicate" }, h.cx)).already, true);
  await h.flush();
  assert.equal(h.db.sends.length, 0);
  h.db.stale = true;
  await assert.rejects(h.client.answer(ade, { choice: "1" }, h.cx), /stale decision/);
  h.db.cards = [answered(ade, null), { ...answered(hc, receipt("delivered", null)), state: "done" }];
  await h.client.load(h.cx);
  await h.flush();
  assert.equal(h.calls.filter(call => call.includes("claim")).length, 0);
  h.db.cards = [answered(hc, receipt("unclaimed"))];
  h.db.supersede = true;
  await h.client.load(h.cx);
  await h.flush();
  assert.equal(h.calls.filter(call => call.includes("claim")).length, 1);
  assert.deepEqual(h.db.sends, []);
});

test("unclaimed without a live author saves first; retry uses chosen incarnation, not a new ID", async () => {
  const h = await harness([ade]);
  h.db.terminals = [live(hc.recipient)];
  await h.client.answer(ade, { text: "go" }, h.cx);
  await h.flush();
  assert.equal(h.db.writes, 1);
  assert.deepEqual(h.db.sends, []);
  await h.client.retry(h.db.cards[0], h.db.terminals[0], h.cx);
  await h.flush();
  assert.deepEqual(h.db.sends, [["t6fr", "Decision: report.1"]]);
  assert.ok(h.calls.some(call => call.includes("--alternate-recipient")));
});

test("fresh claim: one expiry timer, no status; expired claim reconciles before takeover", async t => {
  t.mock.timers.enable({ apis: ["Date"], now: 100000 });
  const h = await harness([answered(hc, receipt("claimed"))]);
  await h.client.load(h.cx);
  await h.flush();
  assert.equal(h.calls.length, 3);
  assert.deepEqual(h.timers.map(x => x.ms), [59501]);
  h.db.cards[0].answer.delivery.age_ms = 60001;
  t.mock.timers.tick(59501);
  await h.tick(59501);
  assert.equal(h.calls[3][3], "status");
  assert.deepEqual(h.db.sends, [["t6fr", "Decision: 08c7b6.H1-1"]]);
  const expired = await harness([answered(hc, receipt("claimed", hc.recipient, "hc-send", 70000))]);
  await expired.client.load(expired.cx);
  await expired.flush();
  assert.equal(expired.calls[3][3], "status");
  assert.equal(expired.db.sends.length, 1);
});

test("sent hc-send fills only the receipt; missing or ended notice recipients are never guessed", async () => {
  for (const [recipient, route, expected] of [[hc.recipient, "hc-send", "delivered"], [null, "notice-file", "sent"],
    [{ ...hc.recipient, created_ms: 9 }, "notice-file", "sent"]]) {
    const h = await harness([answered(hc, receipt("sent", recipient, route))]);
    await h.client.load(h.cx);
    await h.flush();
    assert.equal(h.db.cards[0].answer.delivery.state, expected);
    assert.equal(h.calls.some(call => call.includes("claim")), false);
    assert.deepEqual(h.db.sends, []);
    if (expected === "sent") assert.equal(h.calls.length, 3);
    if (!recipient) await assert.rejects(h.client.retry(h.db.cards[0], live(ade.recipient), h.cx));
    if (recipient?.created_ms === 9) {
      h.db.writes = 1;
      await h.client.retry(h.db.cards[0], live(ade.recipient), h.cx);
      await h.flush();
      assert.deepEqual(h.db.sends, [["t5mf", "Decision: 08c7b6.H1-2"]]);
    }
  }
});

test("sent notice adopts recorded alternate recipient; drained hook is observed without a second paste", async () => {
  const h = await harness([answered(hc, receipt("sent", ade.recipient, "notice-file"))]);
  h.db.terminals[0].status = "working";
  h.db.notices.set(hc.answer.delivery_id, "message");
  h.client.start(h.cx);
  await h.flush();
  assert.ok(h.calls.some(call => call[0] === "python3" && call[5] === "t5mf"));
  h.db.notices.clear();
  h.watches.get(notices)([notices + "/t5mf.jsonl"]);
  await h.flush();
  assert.deepEqual(h.db.sends, []);
  assert.equal(h.db.cards[0].answer.delivery.state, "delivered");
  h.client.stop();
});

test("ADE and hc-team wake independently when idle; working without hooks costs zero processes", async () => {
  const h = await harness([answered(hc, receipt("unclaimed")), answered(ade, receipt("unclaimed"))]);
  h.db.terminals.forEach(t => t.status = "working");
  await h.client.load(h.cx);
  await h.flush();
  assert.equal(h.calls.length, 3);
  assert.deepEqual(h.timers.map(t => t.ms), [5000, 5000]);
  h.db.terminals.forEach(t => t.status = "idle");
  await h.tick(5000);
  await h.tick(5000);
  assert.deepEqual(h.db.sends.map(s => s[0]).sort(), ["t5mf", "t6fr"]);
  assert.ok(h.db.shared.has("hj-decisions.delivery:hc-team"));
  assert.ok(h.db.shared.has("hj-decisions.delivery:ade"));
  assert.equal(h.db.shared.has("hj-artifacts.delivery:" + store), false);
});

test("working hc-team recipient takes a passive notice; loser retries once after the dead owner's lease", async t => {
  t.mock.timers.enable({ apis: ["Date"], now: Date.now() });
  const h = await harness([answered(hc, receipt("unclaimed"))]);
  h.db.terminals[1].status = "working";
  h.db.hooked = true;
  await h.client.load(h.cx);
  await h.flush();
  assert.equal(h.db.notices.get(hc.answer.delivery_id), "Decision: " + hc.answer.delivery_id);
  assert.deepEqual(h.db.sends, []);
  h.db.terminals[1].status = "idle";
  h.db.busy = true;
  await h.tick(5000);
  assert.equal(h.db.sends.length, 0);
  assert.equal(h.timers.filter(t => t.ms === 60000).length, 1);
  h.db.busy = false;
  t.mock.timers.tick(60000);
  await h.tick(60000);
  assert.equal(h.db.sends.length, 1);
  assert.equal(h.db.cards[0].answer.delivery.state, "delivered");
});

test("expiry status outage cannot spin; recovery after the retry is still claim-gated", async t => {
  t.mock.timers.enable({ apis: ["Date"], now: 100000 });
  const h = await harness([answered(hc, receipt("claimed"))]);
  await h.client.load(h.cx);
  h.db.statusOffline = true;
  h.db.cards[0].answer.delivery.age_ms = 60001;
  t.mock.timers.tick(59501);
  await h.tick(59501);
  assert.equal(h.calls.filter(call => call.includes("status")).length, 1);
  assert.deepEqual(h.db.sends, []);
  h.db.statusOffline = false;
  t.mock.timers.tick(60000);
  await h.tick(60000);
  assert.equal(h.db.sends.length, 1);
});

test("warm sent journal still completes an HC receipt after its terminal has ended", async () => {
  const h = await harness([answered(hc, receipt("sent"))]);
  h.db.terminals = [];
  h.delivery["hc-team"].put("hc-team", {
    id: hc.answer.delivery_id, state: "sent", claimed: true, recipient: hc.recipient,
    claimToken: hc.answer.delivery.token, route: "hc-send",
  });
  await h.client.load(h.cx);
  await h.flush();
  assert.equal(h.db.cards[0].answer.delivery.state, "delivered");
  assert.deepEqual(h.db.sends, []);
});

test("form delivery accepts an alternate target and never re-sends the same submission", async () => {
  const h = await harness([form]);
  await h.client.deliverForm(form, h.cx, live(hc.recipient));
  await h.flush();
  assert.equal((await h.client.deliverForm(form, h.cx, live(hc.recipient))).already, true);
  await h.flush();
  assert.deepEqual(h.db.sends, [["t6fr", "Decision: report.1"]]);
  assert.equal(h.calls.filter(call => call.includes("deliver-form")).length, 2);
});

test("stale hc-team JSON errors surface the reason and preserve the previous snapshot", async () => {
  const h = await harness([open]);
  const snapshot = await h.client.load(h.cx);
  h.db.stale = true;
  await assert.rejects(h.client.answer(open, { text: "정정" }, h.cx), /stale decision/);
  assert.equal(h.client.snapshot(), snapshot);
  assert.equal(h.db.writes, 0);
});

test("a first list that creates the inbox rearms the missing watch before catching up", async () => {
  const h = await harness([open]);
  h.db.listed = false;
  h.client.start(h.cx);
  await h.flush();
  assert.ok(h.watches.has(inbox));
  assert.equal(h.calls.length, 5);
  h.client.stop();
});

test("watch failure retries at 30 seconds and re-arms before catching up", async () => {
  const h = await harness([open]);
  h.db.unwatchable = store;
  h.client.start(h.cx);
  await h.flush();
  assert.equal(h.calls.length, 3);
  h.db.unwatchable = null;
  h.db.cards.push(ade);
  await h.tick(30000);
  assert.equal(h.calls.length, 5);
  assert.ok(h.watches.has(store));
  assert.equal(h.client.snapshot().counts.open, 2);
  h.client.stop();
});

for (const count of [1, 200]) {
  test("working recipient with " + count + " passive notices costs one batch per address, not two reads per ID", async () => {
    const cards = Array.from({ length: count }, (_, i) => ({
      ...answered(hc, receipt("sent", hc.recipient, "notice-file"), "08c7b6.H" + (i + 1) + "-1"),
      key: "hc:08c7b6:H" + (i + 1),
    }));
    const h = await harness(cards);
    h.db.terminals[1].status = "working";
    for (const card of cards) h.db.notices.set(card.answer.delivery_id, "pending");
    h.client.start(h.cx);
    await h.flush();
    const start = h.calls.length;
    h.watches.get(notices)([notices + "/t6fr.jsonl"]);
    await h.flush();
    assert.deepEqual([start, h.calls.length - start], [4, 1]);
    assert.equal(h.calls.filter(call => call.includes("status")).length, 0);
    assert.equal(h.calls.filter(call => call.includes("pending-ids")).length, 2);
    assert.deepEqual(h.db.sends, []);
    // A partial drain must not launch status checks for untouched siblings.
    h.db.notices.delete(cards[0].answer.delivery_id);
    h.watches.get(notices)([notices + "/t6fr.jsonl"]);
    await h.flush();
    assert.equal(h.calls.filter(call => call.includes("status")).length, 1);
    assert.equal(h.db.cards[0].answer.delivery.state, "delivered");
    assert.equal(h.db.notices.size, count - 1);
    assert.deepEqual(h.db.sends, []);
    h.client.stop();
  });
}

test("linked pointer provenance survives author exit and distinguishes reused PO addresses", () => {
  const p1 = { ...pointer, recipient: hc.recipient }, p2 = { ...pointer, id: "old999.H1", run: "old999", parent: "other" };
  const { cards } = mergeLinked([{ ...ade, linked: [] }], { cards: [open], pointers: [p1, p2] });
  assert.deepEqual(cards[0].linkedPointers, [p1, p2]);
  const same = { runIds: [], parent: p1.parent, parentKey: recipientKey(hc.recipient) };
  assert.deepEqual(cardsForParent(cards, same), cards);
  assert.deepEqual(cardsForParent(cards, { ...same, parentKey: "t6fr@10" }), []);
  assert.deepEqual(cardsForParent(cards, { ...same, parentKey: "t6fr@10", runIds: [p1.run] }), cards);
  assert.deepEqual(cardsForParent(cards, { parent: "other" }), [cards[0]]);
  assert.deepEqual(cardsForParent(cards, { parent: "other", parentKey: "other@2" }), []);
  assert.deepEqual(cardsForParent(cards, { parent: null }), []);
});

for (const [kind, owner, target] of [["decision", "hc-team", hc], ["form", "ade", form]]) {
  for (const state of ["unclaimed", "claimed"]) {
    test(kind + " with dead " + state + " recipient becomes retryable once, without polling", async () => {
      const card = answered(target, receipt(state, target.recipient, "hc-send", 61000));
      const h = await harness([card]);
      const alternate = live({ address: "other", created_ms: 22 });
      h.db.terminals = [live({ ...target.recipient, created_ms: 10 }), alternate];
      const id = card.answer.delivery_id;
      const delivery = h.delivery[owner];
      const location = owner === "hc-team" ? { cli: owner, store: owner, protocol: owner } : locations.ade;
      for (let i = 0; i < 2; i++) {
        delivery.adopt(location, [card], h.cx);
        await h.flush();
        const item = delivery.read(location.store)[id];
        assert.equal(item.state, "failed");
        assert.equal(item.code, "recipient-ended");
        assert.equal(h.timers.length, 0);
        const action = deliveryActionState(card, h.db.terminals, item);
        assert.equal(action.retry, "select");
        assert.ok(action.reason.includes("종료"));
      }
      assert.deepEqual(h.db.sends, []);
      const result = await delivery.sendAndWait(location, id, alternate, false, h.cx);
      assert.equal(result.state, "delivered");
      assert.deepEqual(h.db.sends, [["other", "Decision: " + id]]);
      assert.equal(h.db.cards[0].answer.delivery.recipient.created_ms, 22);
    });
  }
}

test("live queue stops checking when recipient dies while waiting for idle or a passive hook", async () => {
  for (const state of ["unclaimed", "sent"]) {
    const h = await harness([answered(hc, receipt(state, hc.recipient, "notice-file"))]);
    h.db.terminals[1].status = "working";
    h.db.notices.set(hc.answer.delivery_id, "pending");
    await h.client.load(h.cx);
    await h.flush();
    h.db.terminals = [];
    await h.tick(5000);
    assert.deepEqual(h.timers, []);
    const item = h.delivery["hc-team"].read("hc-team")[hc.answer.delivery_id];
    const ui = deliveryActionState(h.db.cards[0], [], item);
    assert.equal(ui.retry, state === "sent" ? "resend" : "select");
    assert.deepEqual(h.db.sends, []);
  }
});

test("dead passive notice recipient has no timer and retains the original receipt", async () => {
  const h = await harness([hc]);
  h.db.terminals = [];
  await h.client.load(h.cx);
  await h.flush();
  assert.equal(h.timers.length, 0);
  assert.equal(h.delivery["hc-team"].read("hc-team")[hc.answer.delivery_id].state, "sent");
  assert.equal(h.db.sends.length, 0);
});

test("the delivery action uses both durable receipts and newer journal state", () => {
  const inspect = (record, item) => deliveryActionState(answered(hc, record), [], item);
  const dead = receipt("sent", hc.recipient, "notice-file");
  assert.equal(inspect(dead).retry, "resend");
  assert.equal(inspect({ ...dead, recipient: null }).retry, null);
  assert.equal(inspect(receipt("sent")).retry, null);
  assert.equal(inspect(receipt("sent")).pending, true);
  assert.equal(inspect(receipt("delivered")).pending, false);
  assert.equal(inspect(receipt("claimed")).retry, null);
  assert.equal(inspect(receipt("claimed", hc.recipient, "hc-send", 61000)).retry, "select");
  assert.equal(inspect(receipt("unclaimed"), { state: "claimed", claimedAt: Date.now() }).retry, null);
  assert.equal(inspect(receipt("unclaimed"), { state: "delivered" }).pending, false);
  assert.equal(inspect({ ...dead, comment: { exists: true, resolved: true } }).pending, false);
  assert.equal(deliveryActionState(answered(form, null), []).pending, false);
  assert.equal(deliveryActionState(answered(form, dead), []).retry, null);
});

test("duplicate send cannot overwrite an in-flight journal, and user retries report failures", async () => {
  const card = answered(ade, receipt("unclaimed"));
  const h = await harness([card]);
  const id = card.answer.delivery_id, delivery = h.delivery.ade, location = locations.ade;
  const first = live(ade.recipient), second = live(hc.recipient);
  delivery.send(location, id, first, true, h.cx);
  const before = delivery.read(store)[id];
  assert.equal(delivery.send(location, id, second, false, h.cx), false);
  assert.deepEqual(delivery.read(store)[id], before);
  await assert.rejects(delivery.sendAndWait(location, id, second, false, h.cx), /진행|전달 중/);
  h.db.formatError = "format offline";
  await h.flush();
  await assert.rejects(delivery.sendAndWait(location, id, second, false, h.cx), /format offline/);
  const item = delivery.read(store)[id];
  assert.equal(item.state, "failed");
  assert.match(deliveryActionState(card, h.db.terminals, item).reason, /format offline/);
  assert.deepEqual(h.db.sends, []);
  h.db.formatError = null;
  await delivery.sendAndWait(location, id, second, false, h.cx);
  await assert.rejects(delivery.sendAndWait(location, id, second, false, h.cx));
  assert.deepEqual(h.db.sends, [["t6fr", "Decision: " + id]]);
});

test("local receipt failure never pastes the accepted HC input twice", async t => {
  t.mock.timers.enable({ apis: ["Date"], now: 100000 });
  const h = await harness([answered(hc, receipt("unclaimed"))]);
  h.db.failReceipt = "sent";
  await h.client.load(h.cx);
  await h.flush();
  assert.equal(h.db.sends.length, 1);
  h.db.failReceipt = null;
  h.db.cards[0].answer.delivery.age_ms = 61000;
  t.mock.timers.tick(61000);
  for (const timer of h.timers.splice(0)) timer.fn(h.cx);
  await h.flush();
  assert.equal(h.db.sends.length, 1);
  assert.equal(h.db.cards[0].answer.delivery.state, "delivered");
});

test("decision journals never add legacy comment migration tombstones", async () => {
  const h = await harness();
  const d = h.delivery.ade;
  d.put(store, { id: "report.1", state: "delivered" });
  d.forget(store, ["report.1"]);
  assert.equal(h.db.shared.has("hj-artifacts.delivery-deleted:" + store), false);
  assert.deepEqual(d.read(store), {});
});

test("client retries an expired claim with a new recipient; a rejected claim remains visible and retryable", async () => {
  const card = answered(ade, receipt("claimed", ade.recipient, "hc-send", 61000));
  const h = await harness([card]);
  h.db.terminals = [live(hc.recipient)];
  await h.client.load(h.cx);
  await h.flush();
  assert.equal(deliveryActionState(card, h.db.terminals, h.client.deliveryItem(card)).retry, "select");
  await h.client.retry(card, h.db.terminals[0], h.cx);
  assert.deepEqual(h.db.sends, [["t6fr", "Decision: report.1"]]);

  const unanswered = answered(ade, receipt("unclaimed"));
  const rejected = await harness([unanswered]);
  rejected.db.terminals = [live(hc.recipient)];
  await rejected.client.load(rejected.cx);
  await rejected.flush();
  rejected.db.claimError = "claim refused";
  await assert.rejects(rejected.client.retry(unanswered, rejected.db.terminals[0], rejected.cx), /claim refused/);
  await rejected.flush();
  const item = rejected.client.deliveryItem(unanswered);
  assert.equal(item.state, "failed");
  assert.match(deliveryActionState(unanswered, rejected.db.terminals, item).reason, /claim refused/);
  assert.deepEqual(rejected.timers, []);
  assert.deepEqual(rejected.db.sends, []);
});

test("an HC sent receipt blocks retry while the delivered write recovers, even for a dead agent", async t => {
  t.mock.timers.enable({ apis: ["Date"], now: 100000 });
  const h = await harness([answered(hc, receipt("unclaimed"))]);
  h.db.failReceipt = "delivered";
  await h.client.load(h.cx);
  await h.flush();
  assert.equal(h.db.sends.length, 1);
  const card = h.db.cards[0];
  h.db.terminals = [];
  const state = deliveryActionState(card, [], h.client.deliveryItem(card));
  assert.equal(state.retry, null);
  assert.equal(state.pending, true);
  await assert.rejects(h.client.retry(card, live(ade.recipient), h.cx));
  h.db.failReceipt = null;
  t.mock.timers.tick(60000);
  await h.tick(60000);
  assert.equal(h.db.sends.length, 1);
  assert.equal(card.answer.delivery.state, "delivered");
});

test("a manually rerouted expired claim keeps the queued alternate through the next list and idle transition", async () => {
  const card = answered(ade, receipt("claimed", ade.recipient, "hc-send", 61000));
  const h = await harness([card]);
  h.db.terminals = [live(hc.recipient, "working")];
  await h.client.load(h.cx);
  await h.flush();
  await h.client.retry(card, h.db.terminals[0], h.cx);
  await h.client.load(h.cx);
  await h.flush();
  const item = h.client.deliveryItem(card);
  assert.equal(item.state, "queued");
  assert.equal(item.recipient.address, hc.recipient.address);
  h.db.terminals[0].status = "idle";
  h.client.sync(h.cx);
  await h.flush();
  assert.deepEqual(h.db.sends, [["t6fr", "Decision: report.1"]]);
});

test("both card modes show the recovery action and failed-attempt reason, never on an HC receipt", async () => {
  const { runInNewContext } = await import("node:vm");
  const src = readFileSync(new URL("../../herdr/lib/decision-view.js", import.meta.url), "utf8")
    .replace(/^import .*;$/gm, "").replace("export function", "function");
  const labels = [];
  function element() {
    const node = new Proxy({}, { get: (_, name) => (...args) => {
      if (name === "child" && typeof args[0] === "string") labels.push(args[0]);
      if (name === "when" && args[0]) args[1](node);
      return node;
    } });
    return node;
  }
  const render = runInNewContext(src + "\nrenderDecisionCard", {
    Button: { new: element }, div: element, h_flex: element, v_flex: element,
    terminals: () => [], theme: () => ({}), deliveryActionState,
  });
  for (const mode of ["compact", "full"]) {
    const draw = (record, deliveryItem) => {
      labels.length = 0;
      render(answered(hc, record), { mode, deliveryItem, onRetry() {} });
      return labels.join(" ");
    };
    assert.match(draw(receipt("claimed", hc.recipient, "hc-send", 61000)), /종료.*받을 에이전트 선택/);
    assert.match(draw(receipt("unclaimed"), { state: "failed", reason: "format offline" }), /format offline.*받을 에이전트 선택/);
    assert.match(draw(receipt("sent", hc.recipient, "notice-file")), /다시 보내기/);
    for (const state of ["claimed", "sent", "delivered"]) {
      assert.doesNotMatch(draw(receipt(state)), /다시 보내기|받을 에이전트 선택/);
    }
  }
});

function diskNotices(t, h) {
  const root = mkdtempSync(join(tmpdir(), "decision-retry-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const exec = h.db.noticeExec = (bin, args) => {
    const { status, stdout, stderr } = spawnSync(bin, [...args.slice(0, 3), root, ...args.slice(4)], { encoding: "utf8" });
    return { code: status, stdout, stderr };
  };
  const queue = createAgentNotices({ home, exec });
  const copies = (address, id) => {
    const path = join(root, address + ".jsonl");
    const lines = existsSync(path) ? readFileSync(path, "utf8").split("\n").filter(Boolean) : [];
    return lines.map(JSON.parse).filter(msg => msg.comment_id === id).length +
      Number(existsSync(join(root, ".taken." + address + "." + id)));
  };
  return { queue, copies, root };
}

for (const source of ["queue", "sidecar"]) {
  for (const alternate of [false, true]) for (const status of ["working", "idle"]) {
    test(`manual expired notice retry before adopt: ${source}, ${alternate ? "redirect" : "original"}, ${status}`, async t => {
      const card = answered(ade, receipt("claimed", ade.recipient, "notice-file", 61000));
      const h = await harness([card]), id = card.answer.delivery_id;
      const { queue, copies } = diskNotices(t, h);
      const old = ade.recipient.address, target = live(alternate ? hc.recipient : ade.recipient, status);
      h.db.terminals = [target];
      h.db.hooked = true;
      assert.equal((await queue.append(old, { comment_id: id, text: "original notice" })).code, 0);
      if (source === "sidecar") {
        assert.equal((await queue.take(old, id, "former")).code, 0);
        assert.equal((await queue.release(old, id, "former")).code, 0);
      }
      assert.equal(copies(old, id), 1);
      await h.client.retry(card, target, h.cx);
      await h.flush();
      if (alternate) assert.equal(copies(old, id), 0);
      assert.equal(copies(target.address, id) + h.db.sends.length, 1);
      if (status === "working") {
        target.status = "idle";
        h.client.sync(h.cx);
        await h.flush();
      }
      assert.equal(h.db.sends.length, 1);
      assert.equal(h.db.sends[0][0], target.address);
      assert.equal(copies(old, id) + copies(target.address, id), 0);
      assert.equal(h.db.cards[0].answer.delivery.state, "delivered");
    });
  }
}

test("refused redirect of an expired claim keeps the original notice and the attempted failure", async t => {
  const card = answered(ade, receipt("claimed", ade.recipient, "notice-file", 61000));
  const h = await harness([card]), id = card.answer.delivery_id;
  const { queue, copies } = diskNotices(t, h);
  const alternate = live(hc.recipient);
  h.db.terminals = [alternate];
  await queue.append(ade.recipient.address, { comment_id: id, text: "original" });
  h.db.claimError = "claim refused";
  await assert.rejects(h.client.retry(card, alternate, h.cx), /claim refused/);
  await h.flush();
  const item = h.client.deliveryItem(card);
  assert.equal(item.reason, h.db.claimError);
  assert.equal(item.recipient.address, alternate.address);
  assert.equal(copies(ade.recipient.address, id), 1);
  assert.deepEqual(h.db.sends, []);
});

test("manual recovery rejects unknown or superseded notice stamps instead of guessing a receiver", async () => {
  for (const changed of [{ token: "changed" }, { recipient: null }, { token: null }]) {
    const card = answered(ade, receipt("claimed", ade.recipient, "notice-file", 61000));
    const h = await harness([card]);
    Object.assign(card.answer.delivery, changed);
    await assert.rejects(h.client.retry(card, live(hc.recipient), h.cx), /새로고침/);
    await h.flush();
    assert.ok(!h.calls.some(call => call.includes("claim") || call[0] === "python3"));
    assert.deepEqual(h.db.sends, []);
  }
});

test("a hook that takes the original queue during a redirect needs only the receipt, not a second message", async t => {
  const card = answered(ade, receipt("claimed", ade.recipient, "notice-file", 61000));
  const h = await harness([card]), id = card.answer.delivery_id;
  const { queue, copies, root } = diskNotices(t, h);
  const old = ade.recipient.address;
  await queue.append(old, { comment_id: id, text: "original" });
  const disk = h.db.noticeExec;
  let hook;
  h.db.noticeExec = (bin, args) => {
    if (args[2] === "withdraw") {
      hook = join(root, "drained");
      renameSync(join(root, old + ".jsonl"), hook);
    }
    return disk(bin, args);
  };
  await h.client.retry(card, live(hc.recipient), h.cx);
  await h.flush();
  assert.equal(JSON.parse(readFileSync(hook, "utf8")).comment_id, id);
  assert.deepEqual(h.db.sends, []);
  assert.equal(copies(old, id), 0);
  assert.equal(h.db.cards[0].answer.delivery.recipient.address, old);
  assert.equal(h.db.cards[0].answer.delivery.state, "delivered");
});

test("a stale grid cannot adopt another window's current sent notice under its selected recipient", async () => {
  const card = answered(ade, receipt("claimed", ade.recipient, "notice-file", 61000));
  const h = await harness([card]);
  h.db.cards[0].answer.delivery = receipt("sent", ade.recipient, "notice-file");
  h.db.notices.set(card.answer.delivery_id, "original");
  await assert.rejects(h.client.retry(card, live(hc.recipient), h.cx), /새로고침/);
  await h.flush();
  assert.equal(h.db.cards[0].answer.delivery.state, "sent");
  assert.equal(h.db.notices.size, 1);
  assert.equal(h.db.sends.length, 0);
});

for (const source of ["queue", "sidecar"]) {
  test("redirect retires the old " + source + " even when the new target becomes busy during refresh", async t => {
    const card = answered(ade, receipt("claimed", ade.recipient, "notice-file", 61000));
    const h = await harness([card]), id = card.answer.delivery_id;
    const { queue, copies } = diskNotices(t, h);
    const old = ade.recipient.address, target = live(hc.recipient);
    h.db.terminals = [live(ade.recipient, "working"), target];
    await queue.append(old, { comment_id: id, text: "original" });
    if (source === "sidecar") {
      assert.equal((await queue.take(old, id, "former")).code, 0);
      assert.equal((await queue.release(old, id, "former")).code, 0);
    }
    h.db.onRefresh = () => { target.status = "working"; h.db.onRefresh = null; };
    await h.client.retry(card, target, h.cx);
    await h.flush();
    assert.equal(h.db.cards[0].answer.delivery.state, "unclaimed");
    assert.equal(h.client.deliveryItem(card).state, "queued");
    assert.deepEqual(h.db.sends, []);
    assert.equal(copies(old, id), 0, "the original hook must have nothing to drain before the next attempt");
    target.status = "idle";
    h.client.sync(h.cx);
    await h.flush();
    assert.deepEqual(h.db.sends, [[target.address, "Decision: " + id]]);
    assert.equal(h.db.cards[0].answer.delivery.state, "delivered");
    assert.equal(copies(old, id) + copies(target.address, id), 0);
  });
}

test("redirect preserves the original claim across a withdrawal fault and a journal-free restart", async () => {
  const card = answered(ade, receipt("claimed", ade.recipient, "notice-file", 61000));
  const h = await harness([card]), id = card.answer.delivery_id;
  const target = live(hc.recipient);
  h.db.terminals = [target];
  h.db.notices.set(id, "old message");
  h.db.noticeExec = (_bin, args) => args[2] === "pending" ? ok("pending") : fail("withdraw failed");
  await assert.rejects(h.client.retry(card, target, h.cx), /withdraw failed/);
  await h.flush();
  const record = h.db.cards[0].answer.delivery;
  assert.equal(record.state, "claimed");
  assert.equal(record.route, "notice-file");
  assert.equal(record.recipient.address, ade.recipient.address);
  assert.deepEqual(h.db.sends, []);
  h.db.shared.clear();
  record.age_ms = 61000;
  record.claimed_ms = Date.now() - record.age_ms;
  const next = await harness([], h);
  next.db.noticeExec = (_bin, args) => {
    if (args[2] === "pending") return ok("pending");
    if (args[2] === "withdraw" && args[4] === ade.recipient.address) {
      next.db.notices.delete(id);
      return ok("removed");
    }
    return fail("unexpected notice command");
  };
  await next.client.retry(next.db.cards[0], target, next.cx);
  await next.flush();
  assert.equal(next.db.notices.size, 0);
  assert.deepEqual(next.db.sends, [[target.address, "Decision: " + id]]);
  assert.equal(record.state, "delivered");
});

test("identical expired notice claims do not rewrite shared storage on each list refresh", async () => {
  const card = answered(ade, receipt("claimed", ade.recipient, "notice-file", 61000));
  const h = await harness([card]);
  h.db.terminals = [live(ade.recipient, "working")];
  let writes = 0;
  const d = h.delivery.ade, set = d.storage.setItem;
  d.storage.setItem = (key, value) => { writes++; set(key, value); };
  d.adopt(locations.ade, [card], h.cx);
  await h.flush();
  const before = writes;
  assert.ok(before > 0);
  d.adopt(locations.ade, [structuredClone(card)], h.cx);
  await h.flush();
  assert.equal(writes, before);
});

test("a failed refresh on the new claim cannot release the previous queue to its live hook", async t => {
  const card = answered(ade, receipt("claimed", ade.recipient, "notice-file", 61000));
  const h = await harness([card]), id = card.answer.delivery_id;
  const { queue, copies } = diskNotices(t, h);
  const old = ade.recipient.address, target = live(hc.recipient);
  h.db.terminals = [live(ade.recipient, "working"), target];
  await queue.append(old, { comment_id: id, text: "old" });
  h.db.failReceipt = "refresh";
  await assert.rejects(h.client.retry(card, target, h.cx), /receipt offline/);
  assert.equal(copies(old, id), 0);
  assert.equal(h.db.cards[0].answer.delivery.state, "unclaimed");
  assert.deepEqual(h.db.sends, []);
  h.db.failReceipt = null;
  await h.client.retry(h.db.cards[0], target, h.cx);
  await h.flush();
  assert.deepEqual(h.db.sends, [[target.address, "Decision: " + id]]);
  assert.equal(copies(old, id) + copies(target.address, id), 0);
});

test("another live takeover lease blocks redirect without changing the durable receiver", async t => {
  const card = answered(ade, receipt("claimed", ade.recipient, "notice-file", 61000));
  const h = await harness([card]), id = card.answer.delivery_id;
  const { queue, copies } = diskNotices(t, h);
  const old = ade.recipient.address;
  await queue.append(old, { comment_id: id, text: "old" });
  assert.equal((await queue.take(old, id, "other-mod")).code, 0);
  await assert.rejects(h.client.retry(card, live(hc.recipient), h.cx), /withdraw/);
  await h.flush();
  const record = h.db.cards[0].answer.delivery;
  assert.equal(record.route, "notice-file");
  assert.equal(record.recipient.address, old);
  assert.equal(copies(old, id), 1);
  assert.deepEqual(h.db.sends, []);
  assert.equal((await queue.finish(old, id, "other-mod")).code, 0);
});

for (const source of [ade, hc]) for (const staleTarget of ["original", "redirect"]) {
  test(source.owner + " stale " + staleTarget + " takeover cannot mistake another window's withdrawal for a hook drain", async t => {
    const card = answered(source, receipt("claimed", ade.recipient, "notice-file", 61000));
    const first = await harness(), second = await harness([], first);
    await Promise.all([first.client.load(first.cx), second.client.load(second.cx)]);
    first.db.cards.push(structuredClone(card));
    const { queue, copies } = diskNotices(t, first);
    const old = live(ade.recipient), next = live(hc.recipient), id = card.answer.delivery_id;
    await queue.append(old.address, { comment_id: id, text: "original" });
    const checked = Promise.withResolvers(), removed = Promise.withResolvers();
    const allowStale = Promise.withResolvers(), allowNew = Promise.withResolvers();
    second.exec.beforeClaim = () => { checked.resolve(); return allowStale.promise; };
    first.exec.beforeClaim = args => {
      if (JSON.parse(args[args.indexOf("--recipient") + 1]).address === next.address) {
        removed.resolve();
        return allowNew.promise;
      }
    };
    const stale = second.client.retry(card, staleTarget === "original" ? old : next, second.cx).catch(e => e);
    assert.equal(await Promise.race([checked.promise, stale]), undefined);
    const winner = first.client.retry(card, next, first.cx).catch(e => e);
    assert.equal(await Promise.race([removed.promise, winner]), undefined);
    assert.equal(copies(old.address, id), 0);
    allowStale.resolve();
    const refusal = await stale;
    await second.flush();
    allowNew.resolve();
    const result = await winner;
    await first.flush();
    assert.deepEqual(first.db.sends, [[next.address, "Decision: " + id]]);
    assert.equal(first.db.cards[0].answer.delivery.state, "delivered");
    assert.equal(first.db.cards[0].answer.delivery.recipient.address, next.address);
    assert.equal(result.delivery_id, id);
    assert.match(refusal.message, /comment claim token no longer matches/);
    const claims = first.calls.filter(call => call.includes("claim"));
    assert.equal(claims[0][claims[0].indexOf("--expected-token") + 1], card.answer.delivery.token);
    assert.equal(claims[1].includes("--expected-token"), false);
  });
}
