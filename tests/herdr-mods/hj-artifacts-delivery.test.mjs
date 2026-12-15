import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { createAgentNotices } from "../../herdr/lib/agent-notice.js";

const data = (source) => `data:text/javascript;base64,${Buffer.from(source).toString("base64")}`;
const src = new URL("../../herdr/lib/comment-delivery.js", import.meta.url);

async function harness(scenario) {
  const mock = data(`
    export const calls = [], sends = [], received = [], state = { scenario: ${JSON.stringify(scenario)}, terminals: [], fail: false,
      ledger: new Map(), notices: new Map(), taken: new Map(), deleted: new Set(), resolved: new Set(), claims: 0 };
    export const terminals = () => state.terminals, home = () => state.noticeHome ?? "/test";
    export const readTextFile = () => state.hooked ? '{"at":10}' : null;
    const sharedValues = new Map(), ok = (stdout = "") => ({ code: 0, stdout });
    const err = (stderr) => ({ code: 1, stderr });
    function step(name) {
      if (state.stopAt !== name) return;
      state.stopped = true;
      throw new Error("simulated process exit at " + name);
    }
    state.drain = (id) => {
      const text = state.drainFile ? state.drainFile() : state.notices.get(id);
      if (!text) throw new Error("fixture did not append a notice");
      state.notices.delete(id);
      received.push(["hook", text]);
      step("hook-drain");
    };
    export const shared = (k) => sharedValues.get(k), setShared = (k, v) => {
      if (state.stopped) return;
      sharedValues.set(k, v);
      if (state.stopAt?.startsWith("local-") && k.startsWith("hj-artifacts.delivery:")) {
        step("local-" + JSON.parse(v)[state.commentId ?? "report.one"]?.state);
      }
    };
    export const exec = async (bin, args) => {
      if (state.stopped) return err("process has stopped");
      if (bin === "/bin/sh") {
        const call = args.slice(3);
        sends.push(call);
        const result = state.send?.() ?? ok();
        if (result.code === 0 || result.submitted) received.push(call);
        step("hc-send");
        return result;
      }
      calls.push([bin, ...args]);
      if (bin === "python3") {
        const op = args[2], value = args[5];
        if (op === "discard" && state.discardOffline) return err("discard temporarily unavailable");
        if (state.noticeExec) {
          const result = state.noticeExec(args);
          if (result.code === 0) step("notice-" + op);
          return result;
        }
        if (op === "append") {
          const notice = JSON.parse(value);
          state.notices.set(notice.comment_id, notice.text);
          step("notice-append");
        }
        if (op === "pending") return ok(state.notices.has(value) || state.taken.has(value) ? "pending" : "drained");
        if (op === "take") {
          if (state.notices.has(value)) {
            state.taken.set(value, state.notices.get(value));
            state.notices.delete(value);
          }
          step("notice-take");
          return ok(state.taken.get(value));
        }
        if (op === "finish") { state.taken.delete(value); step("notice-finish"); }
        if (op === "discard") { state.notices.delete(value); state.taken.delete(value); }
        return ok();
      }
      if (args[3] === "status") {
        state.beforeStatus?.();
        if (state.statusOffline) return err("status temporarily unavailable");
      }
      if (state.ade) {
        const result = state.ade(args);
        const action = args[3];
        if (result.code === 0) {
          step(action === "sent" || action === "delivered" ? "deliver-" + action : action);
          if (state.loseSent && action === "sent") return err("lost sent response");
        }
        return result;
      }
      if (args[2] === "comment") {
        if (state.fail) { state.fail = false; return err("fixture format failure"); }
        return ok("Message");
      }
      const [, , , action, id, flag, value] = args, record = state.ledger.get(id);
      const age = record ? Math.max(0, Date.now() - record.claimed_ms) : null;
      if (action === "status") {
        step("status");
        return ok(JSON.stringify({
          state: "unclaimed", route: null, token: null, claimed_ms: null, ...record, age_ms: age,
          comment: { exists: !state.deleted.has(id), resolved: state.resolved.has(id), outdated: false },
        }));
      }
      if (state.deleted.has(id)) return err("unknown or deleted comment: " + id);
      if (action === "claim") {
        if (state.claim) return state.claim;
        if (record && record.state !== "claimed") return err("comment already sent: " + id);
        if (record && age <= 60_000) return err("comment already claimed: " + id);
        if (flag !== "--route" || !["hc-send", "notice-file"].includes(value)) return err("expected --route");
        const token = "claim-token-" + (++state.claims);
        state.ledger.set(id, { state: "claimed", token, route: value, claimed_ms: Date.now() });
        step("claim");
        return ok(token);
      }
      if (!record || flag !== "--token" || value !== record.token) return err("comment claim token no longer matches: " + id);
      if (action === "refresh") { record.claimed_ms = Date.now(); step("refresh"); }
      if (action === "release") state.ledger.delete(id);
      if (action === "sent" || action === "delivered") {
        record.state = action;
        step("deliver-" + action);
        if (state.loseSent && action === "sent") return err("lost sent response");
      }
      return ok();
    };
  `);
  const module = data(readFileSync(src, "utf8").replace(/from "([^"]+)"/g, (_m, name) =>
    `from "${name === "herdr" ? mock : new URL(name, src).href}"`));
  const { CommentDelivery } = await import(module);
  const { calls, sends, received, state, home, readTextFile, exec } = await import(mock);
  const notices = createAgentNotices({ home, readTextFile, exec });
  const entries = new Map(), tasks = [];
  let scoped = true;
  const storage = {
    getItem: (key) => scoped ? entries.get(key) : null,
    setItem: (key, value) => { if (scoped) entries.set(key, value); },
  };
  const timers = [];
  const cx = { spawn: (fn) => tasks.push(fn), notify() {}, timer: { after(ms, fn) { timers.push({ ms, fn }); } } };
  const run = async () => {
    scoped = false;
    try { while (tasks.length) await Promise.all(tasks.splice(0).map((fn) => fn(cx))); }
    finally { scoped = true; }
  };
  const location = { cli: "/test/ade", store: "/test/store" };
  const address = { address: "t1", created_ms: 10, name: "Author" };
  const item = () => delivery.read(location.store)["report.one"];
  const delivery = new CommentDelivery(storage);
  function pane(entries) {
    const legacyKey = "hj-artifacts.delivery:" + location.store;
    const values = new Map([[legacyKey, JSON.stringify(entries)]]);
    const legacy = {
      getItem: (key) => values.get(key), setItem: (key, value) => values.set(key, value), removeItem: (key) => values.delete(key),
    };
    return { delivery: new CommentDelivery(legacy), storage: legacy, reopen: () => new CommentDelivery(legacy) };
  }
  async function tick(copy = delivery, loc = location) {
    const i = timers.findIndex(({ ms }) => ms === 1200);
    if (i >= 0) timers.splice(i, 1)[0].fn(cx);
    else copy.sync(loc, cx);
    await run();
  }
  const reopen = () => { timers.length = 0; return new CommentDelivery(storage); };
  return { delivery, cx, location, address, state, run, item, calls, sends, timers, received, pane, tick, reopen, notices };
}

test("a queued viewer delivery flushes when the app's flat terminal status turns idle", async () => {
  const { delivery, cx, location, address, state, run, item, calls, sends } = await harness("idle");
  state.terminals = [{ ...address, state: "live", status: "working" }];
  delivery.sync(location, cx);
  delivery.send(location, "report.one", address, true, cx);
  await run();
  assert.equal(item().state, "queued");
  assert.equal(sends.length, 0);
  state.terminals = [{ ...address, state: "live", status: "idle" }];
  delivery.sync(location, cx);
  delivery.sync(location, cx);
  await run();
  assert.deepEqual(item().transitions, ["queued", "claimed", "sent", "delivered"]);
  assert.deepEqual(calls.filter((args) => args[3] === "deliver").map((args) => args[4]), ["claim", "refresh", "status", "sent", "delivered"]);
  assert.equal(sends.length, 1);
});

test("Retry keeps the comment ID, adopts the chosen alternate, and persists the library's full transition history", async () => {
  const { delivery, cx, location, address, state, run, item, calls, sends } = await harness("retry");
  state.terminals = [{ ...address, state: "live", status: "idle" }];
  state.fail = true;
  delivery.sync(location, cx);
  delivery.send(location, "report.one", address, true, cx);
  await run();
  assert.equal(item().state, "failed");
  assert.equal(sends.length, 0);
  const failed = item();
  const alternate = { address: "t2", created_ms: 11, name: "Alternate" };
  state.terminals = [{ ...alternate, state: "live", status: "idle" }];
  delivery.retry(location, failed, alternate, false, cx);
  await run();
  assert.deepEqual(item().transitions, ["queued", "failed", "queued", "claimed", "sent", "delivered"]);
  assert.equal(item().label, "Alternate");
  assert.deepEqual(calls.filter((args) => args[3] === "comment").at(-1).slice(4), ["show", "report.one", "--for-agent", "--alternate-recipient"]);
  assert.deepEqual(sends[0].slice(-2), ["t2", "Message"]);
  delivery.retry(location, failed, alternate, false, cx); // An old rendered Retry button is still on screen.
  await run();
  assert.equal(item().state, "delivered");
  assert.equal(sends.length, 1);
});

test("M1: an unscoped continuation durably queues a comment before any transport runs", async () => {
  const d = await harness("unscoped");
  d.state.terminals = [{ ...d.address, state: "live", status: "working" }];
  d.cx.spawn(async (cx) => { await Promise.resolve(); d.delivery.send(d.location, "report.one", d.address, true, cx); });
  await d.run();
  assert.equal(d.item()?.state, "queued");
  d.state.terminals[0].status = "idle";
  d.delivery.sync(d.location, d.cx);
  await d.run();
  assert.equal(d.sends.length, 1);
});

test("M9: delivery snapshots keep only 50 terminal entries and parse once for a render", async () => {
  const d = await harness("history");
  const key = "hj-artifacts.delivery:" + d.location.store;
  const items = Object.fromEntries(Array.from({ length: 100 }, (_, i) =>
    ["c." + i, { id: "c." + i, state: "delivered", updatedAt: i }]));
  d.delivery.storage.setItem(key, JSON.stringify(items));
  d.delivery.sync(d.location, d.cx);
  let parses = 0;
  const parse = JSON.parse;
  try {
    JSON.parse = (...args) => { parses++; return parse(...args); };
    const first = d.delivery.read(d.location.store);
    const second = d.delivery.read(d.location.store);
    assert.equal(parses, 0, "sync and the sidebar share the parsed snapshot");
    assert.strictEqual(first, second);
    assert.deepEqual(Object.keys(first), Object.keys(items).slice(-50));
  } finally { JSON.parse = parse; }
});

test("M10: the delivery timer advances pending work without another grid render", async () => {
  const d = await harness("hidden");
  d.state.terminals = [{ ...d.address, state: "live", status: "working" }];
  d.delivery.sync(d.location, d.cx);
  d.delivery.send(d.location, "report.one", d.address, true, d.cx);
  await d.run();
  assert.equal(d.item().state, "queued");
  d.state.terminals[0].status = "idle";
  d.timers.find(({ ms }) => ms === 1200).fn(d.cx);
  await d.run();
  assert.equal(d.item().state, "delivered");
  assert.equal(d.sends.length, 1);
});

test("M13: the first sync after restart recovers expired but not fresh claims", async () => {
  const d = await harness("restart");
  d.state.terminals = [{ ...d.address, state: "live", status: "idle" }];
  for (const [id, age] of [["report.one", 61_000], ["report.fresh", 0]]) {
    d.state.ledger.set(id, { state: "claimed", token: id, route: "hc-send", claimed_ms: Date.now() - age });
    // The stale cache disagrees in both directions. Only the store decides.
    d.delivery.put(d.location.store, { id, recipient: d.address, state: "claimed", claimToken: id, claimed: true, claimedAt: Date.now() - (61_000 - age) });
  }
  d.delivery.sync(d.location, d.cx);
  await d.run();
  assert.equal(d.item().state, "delivered");
  assert.equal(d.delivery.read(d.location.store)["report.fresh"].state, "claimed");
});

test("S43 review: HC times out before submitting, then delivers once after expiry and the next idle", async () => {
  const d = await harness("review-timeout");
  d.state.terminals = [{ ...d.address, state: "live", status: "idle" }];
  d.state.send = () => ({ code: 124, stderr: "timed out while waiting for draft input" });
  d.delivery.sync(d.location, d.cx);
  d.delivery.send(d.location, "report.one", d.address, true, d.cx);
  await d.run();
  assert.equal(d.item().code, "transport");
  assert.deepEqual(d.received, []);
  d.delivery.sync(d.location, d.cx);
  await d.run();
  assert.equal(d.sends.length, 1, "a fresh ambiguous claim cannot be retried");

  const old = Date.now() - 61_000;
  d.state.ledger.get("report.one").claimed_ms = old;
  d.delivery.put(d.location.store, { ...d.item(), claimedAt: old });
  d.state.terminals[0].status = "working";
  d.state.send = null;
  await d.tick();
  assert.deepEqual(d.received, []);
  d.state.terminals[0].status = "idle";
  d.delivery.sync(d.location, d.cx);
  await d.run();
  assert.equal(d.item().state, "delivered");
  assert.deepEqual(d.received.map((args) => args.at(-1)), ["Message"]);
});

test("S43 review: recovery keeps a pending failure but does not send again when ADE has a receipt", async () => {
  const d = await harness("review-receipt");
  d.state.terminals = [{ ...d.address, state: "live", status: "idle" }];
  d.state.send = () => ({ code: 124, stderr: "reply lost after submission", submitted: true });
  d.delivery.sync(d.location, d.cx);
  d.delivery.send(d.location, "report.one", d.address, true, d.cx);
  await d.run();
  // A different window later recorded the receipt, but this journal did not see it.
  d.state.ledger.get("report.one").state = "sent";
  d.state.send = null;
  for (let i = 0; i < 52; i++) d.delivery.put(d.location.store, { id: "old." + i, state: "delivered" });
  const copy = d.reopen();
  await d.tick(copy);
  assert.equal(d.item().state, "delivered");
  assert.equal(d.delivery.outstanding(d.location.store).length, 0);
  assert.equal(d.sends.length, 1);
  assert.equal(d.received.length, 1);
});

test("S43 review: a fresher ADE lease defers recovery again without dropping the comment", async () => {
  const d = await harness("review-foreign");
  d.state.terminals = [{ ...d.address, state: "live", status: "idle" }];
  d.delivery.put(d.location.store, { id: "report.one", recipient: d.address, state: "failed", code: "transport",
    claimed: true, claimedAt: Date.now() - 61_000 });
  d.state.ledger.set("report.one", { state: "claimed", token: "foreign", route: "hc-send", claimed_ms: Date.now() });
  await d.tick();
  assert.equal(d.item().claimToken, "foreign");
  assert.equal(d.item().state, "claimed");
  assert.equal(d.delivery.outstanding(d.location.store).length, 1);
  await d.tick();
  assert.equal(d.sends.length, 0, "another claim is still live");
  const old = Date.now() - 61_000;
  d.state.ledger.get("report.one").claimed_ms = old;
  d.delivery.put(d.location.store, { ...d.item(), claimedAt: old });
  await d.tick();
  assert.equal(d.item().state, "delivered");
  assert.equal(d.received.length, 1);
});

function matrixStore(t, d, binary) {
  let { location } = d;
  let id = "report.one";
  let record = () => ({ state: d.state.ledger.get(id)?.state ?? "unclaimed",
    comment: { exists: !d.state.deleted.has(id), resolved: d.state.resolved.has(id) } });
  let closeComment = (action) => { (action === "delete" ? d.state.deleted : d.state.resolved).add(id); };
  let expire = (at) => { d.state.ledger.get(id).claimed_ms = +at; };
  let expireNotice;
  let noticePending = () => d.state.notices.has(id) || d.state.taken.has(id);
  if (binary) {
    const store = mkdtempSync(join(tmpdir(), "ade-delivery-matrix-"));
    t.after(() => rmSync(store, { recursive: true, force: true }));
    const env = { ...process.env };
    delete env.HC_TERMINAL_ID;
    const exec = (program, args, envOverride = env) => {
      const { status, stdout, stderr, error } = spawnSync(program, args, { cwd: store, env: envOverride, encoding: "utf8" });
      if (error) throw error;
      return { code: status, stdout, stderr };
    };
    const ade = (...args) => {
      const result = exec(binary, ["--store", store, ...args]);
      assert.equal(result.code, 0, result.stderr);
      return result.stdout.trim();
    };
    const fixture = fileURLToPath(new URL("../../crates/ade/tests/fixtures/A-ade2.ade.md", import.meta.url));
    const artifact = ade("publish", fixture).split(/\s/, 1)[0];
    id = ade("comment", "add", "--body=Restart matrix", "--", artifact);
    d.state.commentId = id;
    d.state.ade = (args) => exec(binary, args);
    location = { cli: binary, store };
    record = () => JSON.parse(ade("deliver", "status", id, "--json"));
    closeComment = (action) => ade("comment", action, "--", id);
    expire = (at) => utimesSync(join(store, ".local/claims", id), at, at);
    d.state.noticeHome = join(store, "home");
    const noticeRoot = join(d.state.noticeHome, ".local/state/herdr/agent-notices");
    const address = d.address.address;
    noticePending = () => existsSync(join(noticeRoot, address + ".jsonl")) ||
      existsSync(join(noticeRoot, ".taken." + address + "." + id));
    expireNotice = () => {
      const file = join(noticeRoot, `.lease.${address}.${id}`);
      const lease = JSON.parse(readFileSync(file, "utf8"));
      writeFileSync(file, JSON.stringify({ ...lease, at: Date.now() - 61_000 }));
    };
    d.state.noticeExec = (args) => exec("python3", args);
    d.state.drainFile = () => {
      const hook = fileURLToPath(new URL("../../hooks/agent-notices.sh", import.meta.url));
      const output = exec("/bin/sh", [hook, "drain"], { ...env, HOME: d.state.noticeHome, HC_TERMINAL_ID: address });
      assert.equal(output.code, 0, output.stderr);
      return JSON.parse(output.stdout).hookSpecificOutput.additionalContext;
    };
  }
  return { location, id, record, status: () => record().state, expire, expireNotice, noticePending, closeComment };
}

test("M13 × M14: every persisted cut resumes from the ADE ledger", async (t) => {
  const binary = process.env.ADE_DELIVERY_TEST_BIN;
  const common = ["local-queued", "claim", "local-claimed", "refresh", "status", "deliver-sent", "local-sent",
    "deliver-delivered", "local-delivered", "sent-response-lost", "status-unavailable-on-restart"];
  for (const [route, extra] of [
    ["hc-send", ["hc-send"]],
    ["notice-file", ["notice-append", "hook-drain", "notice-take", "hc-send", "notice-finish", "sent-response-lost-and-drained"]],
  ]) {
    const cases = [...common, ...extra].flatMap((cut) => [
      { cut, action: null, recipient: "idle", running: false },
      ...["delete", "resolve"].flatMap((action) => ["working", "idle"].flatMap((recipient) =>
        [false, true].map((running) => ({ cut, action, recipient, running })))),
    ]);
    for (const { cut, action, recipient, running } of cases) {
      const name = [route, cut, action ?? "open", running ? "running (mod closes)" : "stopped", recipient].join(" / ");
      await t.test(name, async (t) => {
        const d = await harness(name);
        const { location, id, status, expire, expireNotice, noticePending, closeComment, record } = matrixStore(t, d, binary);
        const term = { ...d.address, state: "live", status: route === "notice-file" ? "working" : "idle" };
        const read = () => d.delivery.read(location.store)[id];
        d.state.terminals = [term];
        d.state.hooked = route === "notice-file";
        d.state.loseSent = cut.startsWith("sent-response-lost");
        const statusUnavailable = cut === "status-unavailable-on-restart";
        d.state.stopAt = d.state.loseSent ? null : statusUnavailable ? "deliver-sent" : cut;
        const exit = /simulated process exit at/;
        if (cut === "local-queued") assert.throws(() => d.delivery.send(location, id, d.address, true, d.cx), exit);
        else d.delivery.send(location, id, d.address, true, d.cx);
        await d.run();
        if (route === "notice-file" && !d.state.stopped && !d.state.loseSent) {
          if (cut === "hook-drain") assert.throws(() => d.state.drain(id), exit);
          else {
            term.status = "idle";
            await d.tick(d.delivery, location);
          }
        }
        if (cut === "sent-response-lost-and-drained") d.state.drain(id);
        assert.ok(d.state.stopped || d.state.loseSent, "the requested cut was reached");
        const before = status();
        const queuedAfterCut = noticePending();
        const sendsBefore = d.sends.length;
        const appends = () => d.calls.filter((call) => call[0] === "python3" && call[3] === "append").length;
        if (action) {
          closeComment(action);
          assert.equal(record().comment.exists, action !== "delete");
          assert.equal(record().comment.resolved, action === "resolve");
        }
        d.state.stopAt = null;
        d.state.loseSent = false;
        d.state.stopped = false;
        const copy = running ? d.delivery : d.reopen();
        // Simulate closure at a durable boundary in the same mod instance
        // (the UI knows the action), or externally while the mod was stopped.
        term.status = recipient;
        d.state.statusOffline = statusUnavailable;
        if (action && route === "notice-file") {
          const other = await d.notices.append(term.address, { comment_id: "other.kept", text: "keep for the hook" });
          assert.equal(other.code, 0);
        }
        const appendsAfterFixture = appends();
        if (running) copy.cancel(location, [id], d.cx);
        await d.tick(copy, location);
        if (statusUnavailable) {
          assert.equal(status(), "sent");
          assert.equal(d.sends.length, sendsBefore, "a status read failure cannot authorize transport");
          assert.equal(copy.outstanding(location.store).length, 1, "next poll will reconcile");
          d.state.statusOffline = false;
        }
        if (action) {
          for (let n = 0; n < 3; n++) await d.tick(copy, location);
          assert.equal(d.sends.length, sendsBefore, "no HC input after closure");
          assert.equal(appends(), appendsAfterFixture, "no passive append after closure");
          if (route === "notice-file") {
            assert.equal((await d.notices.pending(term.address, id)).stdout.trim(), "drained");
            const hookText = d.state.drainFile ? d.state.drainFile()
              : (await d.notices.take(term.address, "other.kept")).stdout;
            assert.equal(hookText, "keep for the hook", "only the unrelated notice can reach the hook");
          } else {
            assert.equal(noticePending(), false);
          }
          assert.equal(status(), before, "do not change its ADE receipt");
          assert.deepEqual(copy.read(location.store), {}, "remove the closed journal entry");
          return;
        }
        if (expireNotice && route === "notice-file" && ["notice-take", "hc-send"].includes(cut)) {
          assert.equal(status(), "sent");
          assert.equal(d.sends.length, sendsBefore, "another window still owns the notice");
          assert.equal(noticePending(), true);
          expireNotice();
        }
        if (before === "claimed") {
          assert.equal(d.sends.length, sendsBefore, "did not take over a live lease");
          assert.equal(copy.outstanding(location.store).length, 1, "fresh lease stays recoverable");
          const old = new Date(Date.now() - 61_000);
          expire(old);
          copy.put(location.store, { ...read(), claimedAt: +old });
        }
        for (let n = 0; n < 3; n++) await d.tick(copy, location);
        assert.equal(status(), "delivered", "ADE eventually records delivery");
        assert.equal(read().state, "delivered", "local cache converges");
        assert.equal(copy.outstanding(location.store).length, 0);
        assert.ok(d.received.length > 0, "a terminal receipt requires the recipient to get the text");
        assert.equal(noticePending(), false, "no orphaned notice");
        if (!queuedAfterCut && (before === "sent" || before === "delivered")) {
          assert.equal(d.sends.length, sendsBefore, "HC receipt or drained notice is not sent twice");
        }
      });
    }
  }
});

test("S43 review: a closed comment is discarded before a passive retry", async (t) => {
  for (const placement of ["queue", "sidecar-and-queue", "already-watched", "already-watched-resolved",
    "working-delete", "working-resolve", "fresh-claim-delete", "fresh-claim-resolve", "drained-resolve", "cleanup-retry", "via-mod"]) {
    await t.test(placement, async (t) => {
      const d = await harness("deleted/" + placement);
      const { location, id, record, closeComment } = matrixStore(t, d, process.env.ADE_DELIVERY_TEST_BIN);
      const term = { ...d.address, state: "live", status: "working" };
      const append = (comment_id, text) => d.notices.append(term.address, { comment_id, text });
      const pending = async (id) => (await d.notices.pending(term.address, id)).stdout.trim();
      d.state.terminals = [term];
      d.state.hooked = true;
      const freshClaim = placement.startsWith("fresh-claim");
      if (freshClaim) d.state.stopAt = "notice-append";
      d.delivery.send(location, id, term, true, d.cx);
      await d.run();
      const expected = freshClaim ? "claimed" : "sent";
      assert.equal(record().state, expected);
      d.state.stopAt = null;
      d.state.stopped = false;
      assert.equal(await pending(id), "pending");
      assert.equal((await append("other.kept", "keep for the hook")).code, 0);
      if (placement === "sidecar-and-queue") {
        assert.equal((await d.notices.take(term.address, id)).code, 0);
        assert.equal((await append(id, "duplicate of deleted comment")).code, 0);
      }
      const copy = placement === "via-mod" ? d.delivery : d.reopen();
      const staysWorking = placement.startsWith("working-") || freshClaim;
      const drained = placement === "drained-resolve";
      const statusReads = () => d.calls.filter((call) => call.includes("status")).length;
      if (placement.startsWith("already-watched") || staysWorking || drained) {
        const before = statusReads();
        await d.tick(copy, location);
        assert.equal(statusReads() - before, 1, "one status read in the first watch poll");
        if (staysWorking) {
          await d.tick(copy, location);
          assert.equal(statusReads() - before, 2, "one status read in each subsequent watch poll");
        }
      }
      if (drained) {
        assert.equal((await d.notices.take(term.address, id)).code, 0);
        assert.equal((await d.notices.finish(term.address, id)).code, 0);
      }
      const resolved = ["already-watched-resolved", "working-resolve", "fresh-claim-resolve", "drained-resolve"].includes(placement);
      closeComment(resolved ? "resolve" : "delete");
      assert.equal(record().comment.exists, resolved);
      assert.equal(record().comment.resolved, resolved);
      if (placement === "via-mod") {
        copy.cancel(location, [id], d.cx);
        await d.run();
        assert.equal(copy.read(location.store)[id], undefined);
      }
      if (!staysWorking && !drained) term.status = "idle";
      if (placement === "cleanup-retry") {
        d.state.discardOffline = true;
        await d.tick(copy, location);
        assert.equal(d.sends.length, 0);
        assert.equal(copy.outstanding(location.store).length, 1, "retry only the failed cleanup");
        assert.equal(await pending(id), "pending");
        d.state.discardOffline = false;
      }
      const before = statusReads();
      for (let n = 0; n < 3; n++) await d.tick(copy, location);
      if (staysWorking) assert.equal(statusReads() - before, 1, "one final read, none once the journal is empty");
      assert.equal(d.sends.length, 0, "a closed comment must never be sent");
      assert.equal(record().state, expected, "do not write an ADE delivery receipt for a closed comment");
      assert.equal(await pending(id), "drained");
      assert.equal(await pending("other.kept"), "pending", "leave unrelated notices on disk");
      assert.equal(copy.read(location.store)[id], undefined);
      assert.deepEqual(copy.outstanding(location.store), []);
      await d.tick(d.reopen(), location);
      assert.equal(d.sends.length, 0, "a second restart does not retry closed comments");
      const hookText = d.state.drainFile
        ? d.state.drainFile()
        : (await d.notices.take(term.address, "other.kept")).stdout;
      assert.equal(hookText, "keep for the hook");
    });
  }
});

test("S52 review: a failed terminal-history lookup is retried without dispatch", async (t) => {
  const d = await harness("terminal-history-retry");
  const { location, id, record, closeComment } = matrixStore(t, d, process.env.ADE_DELIVERY_TEST_BIN);
  d.state.terminals = [{ ...d.address, state: "live", status: "idle" }];
  d.delivery.send(location, id, d.address, true, d.cx);
  await d.run();
  assert.equal(record().state, "delivered");
  const copy = d.reopen();
  closeComment("resolve");
  d.state.statusOffline = true;
  await d.tick(copy, location);
  const retryScheduled = d.timers.some(({ ms }) => ms === 1200);
  assert.equal(copy.read(location.store)[id].state, "delivered", "transient status failure proves nothing");
  assert.deepEqual(copy.outstanding(location.store), [], "history is not a dispatch queue");
  d.state.statusOffline = false;
  for (let n = 0; n < 4; n++) await d.tick(copy, location);
  assert.deepEqual(copy.read(location.store), {}, "closed history is removed after a successful retry");
  assert.equal(retryScheduled, true, "the lookup retries even with no render or dispatch pending");
  assert.equal(record().state, "delivered", "the old receipt is unchanged");
  assert.equal(d.sends.length, 1, "never re-send delivered history");
  assert.equal(d.calls.filter((call) => call.includes("status")).length, 3, "stop polling after cleanup");
});

test("S43 review: closure immediately before fresh transport blocks both routes", async (t) => {
  for (const status of ["idle", "working"]) {
    for (const action of ["delete", "resolve"]) {
      await t.test(status + "/" + action, async (t) => {
        const d = await harness("before-transport/" + status + "/" + action);
        const { location, id, record, closeComment, noticePending } = matrixStore(t, d, process.env.ADE_DELIVERY_TEST_BIN);
        d.state.hooked = status === "working";
        d.state.terminals = [{ ...d.address, state: "live", status }];
        d.state.beforeStatus = () => {
          d.state.beforeStatus = null;
          assert.equal(record().state, "claimed");
          closeComment(action);
        };
        d.delivery.send(location, id, d.address, true, d.cx);
        await d.run();
        assert.equal(d.state.beforeStatus, null, "transport inspected the current comment status");
        assert.equal(d.sends.length, 0);
        assert.equal(noticePending(), false);
        assert.equal(record().state, "claimed", "no send receipt for a closed comment");
        assert.deepEqual(d.delivery.read(location.store), {});
      });
    }
  }
});

test("S43 review: each pane contributes its legacy queue once without reviving forgotten comments", async () => {
  const d = await harness("review-legacy");
  const key = "hj-artifacts.delivery:" + d.location.store;
  const a = d.pane({ "report.one": { id: "report.one", state: "queued" },
    "report.deleted": { id: "report.deleted", state: "queued" } });
  const b = d.pane({ "report.two": { id: "report.two", state: "queued" },
    "report.deleted": { id: "report.deleted", state: "queued" },
    "report.one": { id: "report.one", state: "sent" } });
  assert.deepEqual(a.delivery.outstanding(d.location.store).map(({ id }) => id), ["report.one", "report.deleted"]);
  a.delivery.forget(d.location.store, ["report.deleted"]);
  const merged = b.delivery.read(d.location.store);
  assert.deepEqual(Object.keys(merged).sort(), ["report.one", "report.two"]);
  assert.equal(merged["report.one"].state, "queued", "the shared entry is authoritative");
  assert.equal(a.storage.getItem(key), undefined);
  assert.equal(b.storage.getItem(key), undefined);
  b.delivery.forget(d.location.store, ["report.two"]);
  assert.deepEqual(Object.keys(b.reopen().read(d.location.store)), ["report.one"]);
});
