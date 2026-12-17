import assert from "node:assert/strict";
import { test } from "node:test";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { createAgentNotices } from "../../herdr/lib/agent-notice.js";
import {
  beginDelivery, canRetryDelivery, createAgentDelivery, deliveryRecoveryAt, deliveryRoute, queuedForIdle, reduceDelivery,
} from "../../herdr/lib/agent-delivery.js";

const terminal = { address: "t70", machine: null, created_ms: 50_000, state: "live", status: { state: "idle" } };
const idle = terminal;
const working = { ...terminal, status: { state: "working" } };
const done = { ...terminal, status: { state: "done" } };
const note = "[Artifact pin] 제목\nAt: \"quoted part\"\nExplain this.\n";
const start = () => beginDelivery("report.comment", terminal);
const opts = { cli: "/tmp/ade", store: "/tmp/ade store" };

const ok = (stdout = "") => ({ code: 0, stdout, stderr: "" });
const err = (stderr) => ({ code: 1, stdout: "", stderr });
const hcRefusal = (kind, code) => ({ ...err(JSON.stringify({ error: { kind, message: kind } })), code });

function scenario({ current = idle, hooked = true, show = ok(note), claim = ok("c25\n"), send = ok(), append = ok(), release = ok(), sent = ok(),
  status } = {}) {
  let record;
  const calls = [], files = new Map(), hcOptions = [];
  const engine = createAgentDelivery({
    home: () => "/test/home",
    terminals: () => current ? [current] : [],
    readTextFile: async (path) => path.includes("/.hooked/") ? (hooked ? '{"at":50000}' : null) : files.get(path) ?? null,
    async exec(executable, args) {
      calls.push([executable, ...args]);
      if (executable === "python3") {
        const [, , op, folder, address, value] = args;
        const file = `${folder}/${address}.jsonl`;
        if (op === "append") {
          if (append.code === 0) files.set(file, `${files.get(file) ?? ""}${value}\n`);
          return append;
        }
        const lines = (files.get(file) ?? "").split("\n").filter(Boolean).map(JSON.parse);
        const found = lines.find((line) => line.comment_id === value);
        if (op === "pending") return ok(found ? "pending" : "drained");
        if (op === "take") {
          files.set(file, lines.filter((line) => line !== found).map(JSON.stringify).join("\n"));
          return ok(found?.text);
        }
        if (["finish", "renew", "release"].includes(op)) return ok();
      }
      const [group, action] = args.slice(args[0] === "--store" ? 2 : 0);
      if (group === "comment" && action === "show") return typeof show === "function" ? show() : show;
      if (group === "deliver") {
        const outcomes = { claim, refresh: ok(), release, sent, delivered: ok(),
          status: status ?? (() => ok(JSON.stringify({ ...record,
            comment: { exists: true, resolved: false, outdated: false } }))) };
        if (Object.hasOwn(outcomes, action)) {
          const result = typeof outcomes[action] === "function" ? outcomes[action]() : outcomes[action];
          if (result.code === 0 && action === "claim") record = {
            state: "claimed", token: result.stdout?.trim(), route: args.at(-1), claimed_ms: 1, age_ms: 0,
          };
          if (result.code === 0 && action === "sent") record.state = "sent";
          return result;
        }
      }
      assert.fail(`unexpected exec: ${executable} ${args.join(" ")}`);
    },
    async hc(args, options) { calls.push(["hc", ...args]); hcOptions.push(options); return typeof send === "function" ? send(args) : send; },
  });
  return { engine, calls, files, hcOptions, setTerminal: (next) => { current = next; } };
}

test("D4 route is status-first for every status × hook × live combination", () => {
  const expected = {
    idle: ["hc-send", "hc-send"],
    done: ["hc-send", "hc-send"],
    working: ["queue", "notice-file"],
    blocked: ["queue", "queue"],
    error: ["queue", "queue"],
    unknown: ["queue", "queue"],
    undefined: ["queue", "queue"],
  };
  for (const [status, routes] of Object.entries(expected)) {
    for (const live of [false, true]) {
      for (const hooked of [false, true]) {
        assert.equal(deliveryRoute({ status: status === "undefined" ? undefined : status, hooked, live }), live ? routes[+hooked] : "needs-recipient", `${status}/${hooked}/${live}`);
      }
    }
  }
});

test("delivery transitions do not skip claim or accept late outcomes", () => {
  const queued = start();
  const claimed = reduceDelivery(queued, { type: "claimed", route: "notice-file" });
  const sent = reduceDelivery(claimed, { type: "sent" });
  const delivered = reduceDelivery(sent, { type: "delivered" });
  const failed = reduceDelivery(claimed, { type: "failed", reason: "write failed" });
  assert.deepEqual([queued.state, claimed.state, sent.state, delivered.state, failed.state], ["queued", "claimed", "sent", "delivered", "failed"]);
  assert.strictEqual(reduceDelivery(queued, { type: "sent" }), queued);
  assert.strictEqual(reduceDelivery(claimed, { type: "delivered" }), claimed);
  assert.strictEqual(reduceDelivery(delivered, { type: "failed" }), delivered);
  assert.strictEqual(reduceDelivery(failed, { type: "delivered" }), failed);
  assert.equal(failed.reason, "write failed");
  assert.strictEqual(reduceDelivery(failed, { type: "retry" }), failed);
  const released = reduceDelivery(claimed, { type: "failed", released: true });
  const requeued = reduceDelivery(released, { type: "retry" });
  assert.deepEqual(requeued.recipient, queued.recipient);
  assert.deepEqual(requeued.transitions, ["queued", "claimed", "failed", "queued"]);
});

test("flusher selects only queued records for this exact recipient as it becomes ready", () => {
  const queued = start();
  const items = [queued, beginDelivery("other", { ...terminal, created_ms: 60_000 }), reduceDelivery(queued, { type: "claimed", route: "hc-send" })];
  assert.deepEqual(queuedForIdle(items, working, idle), [queued]);
  assert.deepEqual(queuedForIdle(items, working, done), [queued]);
  assert.deepEqual(queuedForIdle(items, idle, done), []);
  assert.deepEqual(queuedForIdle(items, idle, working), []);
  assert.deepEqual(queuedForIdle(items, working, { ...idle, state: "finished" }), []);
  assert.deepEqual(queuedForIdle(items, working, { ...idle, created_ms: 55_000 }), []);
});

for (const [source, snapshot] of [
  ["herdr.terminals()", (t) => ({ ...t, status: t.status.state, report: { app: "claude-code" } })],
  ["hc get --json", (t) => t],
]) {
  test(`${source}: idle and done send CLI wording only after an exclusive claim`, async () => {
    for (const current of [idle, done]) {
      const { engine, calls } = scenario({ current: snapshot(current) });
      const statuses = [];
      const result = await engine.attempt(start(), { ...opts, onChange: (item) => statuses.push(item.state) });
      assert.equal(result.route, "hc-send");
      assert.deepEqual(statuses, ["claimed", "sent", "delivered"]);
      assert.deepEqual(result.delivery.transitions, ["queued", ...statuses]);
      assert.deepEqual(calls, [
        [opts.cli, "--store", opts.store, "comment", "show", "report.comment", "--for-agent"],
        [opts.cli, "--store", opts.store, "deliver", "claim", "report.comment", "--route", "hc-send"],
        [opts.cli, "--store", opts.store, "deliver", "refresh", "report.comment", "--token", "c25"],
        [opts.cli, "--store", opts.store, "deliver", "status", "report.comment", "--json"],
        ["hc", "send", "--json", ...(current === idle ? ["--if", "idle"] : []), "--", "t70", note],
        [opts.cli, "--store", opts.store, "deliver", "sent", "report.comment", "--token", "c25"],
        [opts.cli, "--store", opts.store, "deliver", "delivered", "report.comment", "--token", "c25"],
      ]);
    }
  });

  test(`${source}: working hooked comment is sent but not delivered until its own notice drains`, async () => {
    const { engine, calls, files } = scenario({ current: snapshot(working) });
    const statuses = [];
    const tracked = { ...opts, onChange: (item) => statuses.push(item.state) };
    const { delivery, route } = await engine.attempt(start(), tracked);
    assert.equal(route, "notice-file");
    assert.equal(delivery.state, "sent");
    assert.equal(calls.filter(([program]) => program === "hc").length, 0);
    assert.equal(calls.at(-1)[4], "sent");
    const [path, jsonl] = files.entries().next().value;
    assert.equal(JSON.parse(jsonl).text, note);
    assert.strictEqual(await engine.observe(delivery, tracked), delivery);
    files.set(path, '{"text":"A later notice for someone else in this terminal","comment_id":"other"}\n');
    const delivered = await engine.observe(delivery, tracked);
    assert.equal(delivered.state, "delivered");
    assert.equal(calls.at(-1)[4], "delivered");
    assert.deepEqual(statuses, ["claimed", "sent", "delivered"]);
    assert.deepEqual(delivered.transitions, ["queued", ...statuses]);
  });

  test(`${source}: without a hook, a working agent queues and flushes when ready`, async () => {
    const before = snapshot(working);
    for (const ready of [idle, done]) {
      const after = snapshot(ready);
      const { engine, calls, setTerminal } = scenario({ current: before, hooked: false });
      const item = start();
      assert.deepEqual(await engine.attempt(item, opts), { delivery: item, route: "queue" });
      assert.deepEqual(calls, []);
      setTerminal(after);
      const results = await engine.flush([item], before, after, opts);
      assert.deepEqual(results.map(({ delivery, route }) => [delivery.transitions, route]), [
        [["queued", "claimed", "sent", "delivered"], "hc-send"],
      ]);
      assert.deepEqual(await engine.flush([item], after, snapshot(done), opts), []);
    }
  });
}

test("wrong recipient incarnation never claims; losing a claim never sends", async () => {
  const reused = scenario({ current: { ...idle, created_ms: 55_000 } });
  const missing = await reused.engine.attempt(start(), opts);
  assert.equal(missing.route, "needs-recipient");
  assert.deepEqual(missing.delivery.transitions, ["queued", "failed"]);
  assert.equal(canRetryDelivery(missing.delivery), true);
  assert.deepEqual(reused.calls, []);
  const duplicate = scenario({ claim: err("ade: comment already sent: report.comment") });
  const failed = (await duplicate.engine.attempt(start(), opts)).delivery;
  assert.equal(failed.code, "already-sent");
  assert.equal(canRetryDelivery(failed), false);
  assert.equal(duplicate.calls.length, 2);
  assert.strictEqual((await duplicate.engine.retry(failed, opts)).delivery, failed);
  assert.equal(duplicate.calls.length, 2);
});

test("a rejected claim cannot be retried manually before ADE confirms the lease expired", async () => {
  let age = 59_000, token = "foreign", claim = err("ade: comment already claimed: report.comment");
  const { engine, calls } = scenario({
    claim: () => {
      if (claim.code === 0) { token = claim.stdout.trim(); age = 0; }
      return claim;
    },
    status: () => ok(JSON.stringify({ state: "claimed", token, route: "hc-send",
      claimed_ms: 1, age_ms: age, comment: { exists: true, resolved: false, outdated: false } })),
  });
  const failed = (await engine.attempt(start(), opts)).delivery;
  assert.equal(failed.code, "already-claimed");
  assert.equal(canRetryDelivery(failed), false);
  assert.strictEqual((await engine.retry(failed, opts)).delivery, failed);
  const { delivery: fresh } = await engine.reconcile(failed, opts);
  assert.equal(fresh.state, "claimed");
  assert.equal(fresh.claimToken, "foreign");
  assert.equal(calls.some((call) => call[0] === "hc" || call[4] === "release"), false);
  age = 61_000;
  claim = ok("new-token\n");
  const { delivery: expired } = await engine.reconcile(fresh, opts);
  assert.equal(expired.state, "queued");
  assert.equal((await engine.attempt(expired, opts)).delivery.state, "delivered");
  assert.equal(calls.filter((call) => call[0] === "hc").length, 1);
});

test("alternate recipient context is requested from the CLI; the mod does not rewrite it", async () => {
  const body = `Author: original (ended)\n${note}`;
  const { engine, calls } = scenario({ show: ok(body) });
  const state = beginDelivery("report.comment", terminal, { alternateRecipient: true });
  await engine.attempt(state, opts);
  assert.equal(calls[0].at(-1), "--alternate-recipient");
  assert.equal(calls.find(([program]) => program === "hc").at(-1), body);
});

test("recipient can become ineligible during formatting without consuming a claim", async () => {
  const { engine, calls, setTerminal } = scenario({ hooked: false, show: () => {
    setTerminal(working);
    return ok(note);
  } });
  const item = start();
  assert.deepEqual(await engine.attempt(item, opts), { delivery: item, route: "queue" });
  assert.equal(calls.length, 1);
});

test("format failures leave the claim free", async () => {
  const missing = scenario({ show: err("unknown comment") });
  const failed = (await missing.engine.attempt(start(), opts)).delivery;
  assert.deepEqual(failed.transitions, ["queued", "failed"]);
  assert.equal(canRetryDelivery(failed), true);
  assert.equal(missing.calls.length, 1);
});

for (const [kind, code, snapshot] of [
  ["not_found", 3, idle], ["blocked", 9, done], ["status_mismatch", 10, idle], ["finished", 11, done],
]) {
  test(`hc ${kind}: a pre-send refusal releases its own claim and retry preserves the full path`, async () => {
    const second = { ...idle, address: "t71" };
    const { engine, calls, setTerminal } = scenario({ current: snapshot,
      send: (args) => args.includes("t70") ? hcRefusal(kind, code) : ok(),
    });
    const item = start();
    const path = [item.state];
    const tracked = { ...opts, onChange: (next) => path.push(next.state) };
    const failed = (await engine.attempt(item, tracked)).delivery;
    assert.deepEqual(failed.transitions, ["queued", "claimed", "failed"]);
    assert.equal(canRetryDelivery(failed), true);
    assert.equal(failed.claimed, false);
    assert.deepEqual(calls.at(-1).slice(3), ["deliver", "release", item.id, "--token", "c25"]);
    setTerminal(second);
    const result = await engine.retry(failed, { ...tracked, recipient: second, alternateRecipient: true });
    assert.equal(result.delivery.recipient.address, second.address);
    assert.equal(result.delivery.alternateRecipient, true);
    assert.equal(canRetryDelivery(result.delivery), false);
    assert.deepEqual(path, ["queued", "claimed", "failed", "queued", "claimed", "sent", "delivered"]);
    assert.deepEqual(result.delivery.transitions, path);
    assert.equal(calls.filter(([program, ...args]) => program === "hc" && args.includes("t71")).length, 1);
  });
}

test("an ambiguous failure is recoverable after the lease, never by immediate manual retry", async () => {
  for (const [options, releaseCalls] of [
    [{ send: hcRefusal("not_found", 3), release: err("claim token no longer matches") }, 1],
    [{ send: () => { throw new Error("connection lost"); } }, 0],
    [{ send: err("connection closed while reading response") }, 0],
    [{ send: hcRefusal("internal", 1) }, 0],
    [{ send: hcRefusal("finished", 1) }, 0],
    [{ send: { code: 11, stderr: "response lost" } }, 0],
    [{ send: { code: 124, stderr: "transport timed out" } }, 0],
    [{ current: working, append: err("cannot confirm full notice write") }, 0],
    [{ sent: err("receipt is not writable") }, 0],
  ]) {
    const { engine, calls } = scenario(options);
    const { delivery } = await engine.attempt(start(), opts);
    assert.deepEqual(delivery.transitions, ["queued", "claimed", "failed"]);
    assert.equal(deliveryRecoveryAt({ ...delivery, claimedAt: 5000 }), 65_000);
    assert.equal(canRetryDelivery(delivery), false);
    assert.equal(calls.filter((call) => call[4] === "release").length, releaseCalls);
    const count = calls.length;
    assert.strictEqual((await engine.retry(delivery, opts)).delivery, delivery);
    assert.equal(calls.length, count);
  }
});

test("a sent notice stays watched when the exact terminal is temporarily absent", async () => {
  const { engine, calls, setTerminal } = scenario({ current: working });
  const { delivery } = await engine.attempt(start(), opts);
  setTerminal(null);
  const before = calls.length;
  assert.strictEqual(await engine.observe(delivery, opts), delivery);
  assert.deepEqual(calls.slice(before).map((call) => call[4]), ["status"]);
  setTerminal(idle);
  assert.equal((await engine.observe(delivery, opts)).state, "delivered");
  assert.equal(calls.filter(([program]) => program === "hc").length, 1);
});

test("M11: timeout is shorter than takeover and the exclusive token is refreshed before transport", async () => {
  const x = scenario();
  const { delivery } = await x.engine.attempt(start(), opts);
  assert.equal(delivery.state, "delivered");
  const i = x.calls.findIndex(([program]) => program === "hc");
  assert.deepEqual(x.calls.slice(i - 2, i).map((call) => call.slice(3)), [
    ["deliver", "refresh", "report.comment", "--token", "c25"],
    ["deliver", "status", "report.comment", "--json"],
  ]);
  assert.ok(x.hcOptions[0]?.timeout > 0 && x.hcOptions[0].timeout < 60_000);
});

test("M12: a recycled terminal after a successful claim is never sent to", async () => {
  const x = scenario({ claim: () => { x.setTerminal({ ...idle, created_ms: 90000 }); return ok("c25"); } });
  const { delivery } = await x.engine.attempt(start(), opts);
  assert.equal(delivery.code, "recipient-ended");
  assert.equal(x.calls.filter(([program]) => program === "hc").length, 0);
  assert.equal(x.calls.at(-1)[4], "release");
});

test("M14: an undrained working notice falls back to HC when that recipient becomes idle", async () => {
  const x = scenario({ current: working });
  let { delivery } = await x.engine.attempt(start(), opts);
  x.setTerminal(idle);
  delivery = await x.engine.observe(delivery, opts);
  assert.equal(delivery.state, "delivered");
  assert.equal(x.calls.find(([program]) => program === "hc")?.at(-1), note);
  assert.ok(![...x.files.values()].some((text) => text.includes(delivery.id)));
});

test("M15: deliver the new CLI patch and reply instructions without changes", async () => {
  const text = [
    "[Artifact pin] report (v2)", "Comment: report.comment",
    "Patch: ade patch report --version 2 --block b1 -",
    "Reply: ade comment reply report.comment --body '<what changed>'",
    "", "Body with its exact final newline", "",
  ].join("\n");
  const x = scenario({ show: ok(text) });
  await x.engine.attempt(start(), opts);
  assert.equal(x.calls.find(([program]) => program === "hc").at(-1), text);
});

test("M11: a second local window cannot start transport while the first owns an attempt", async () => {
  let resume, entered;
  const inSend = new Promise((resolve) => { entered = resolve; });
  const x = scenario({ send: () => new Promise((resolve) => { resume = resolve; entered(); }) });
  const first = x.engine.attempt(start(), opts);
  await inSend;
  const second = await scenario().engine.attempt(start(), opts);
  resume(ok());
  assert.equal((await first).delivery.state, "delivered");
  assert.equal(second.delivery.state, "queued");
});

for (const [id, count, setup] of [
  ["inbox.H7-1", 2, "race"], ["report.comment", 2, "race"],
  ["08c7b6.H9-1", 4, "race"], ["report.comment", 4, "race"],
  ["inbox.H7-1", 2, "refusal"], ["report.comment", 2, "crash"],
]) test(`${count} independent mod runtimes paste one sent notice once: ${id} / ${setup}`, async (t) => {
  const root = mkdtempSync(join(tmpdir(), "notice-takeover-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const location = id.startsWith("report.") ? opts : { cli: "hj-team", protocol: "hj-team", store: "hj-team" };
  const sent = { ...beginDelivery(id, idle), state: "sent", route: "notice-file", claimToken: "token" };
  const record = { state: "sent", token: "token", route: "notice-file", claimed_ms: 1, age_ms: 1,
    comment: { exists: true, resolved: false, outdated: false } };
  const sends = [];
  let refuse = setup === "refusal";
  const io = {
    home: () => root, terminals: () => [idle],
    exec(bin, args) {
      if (bin === "python3") {
        const { status, stdout, stderr } = spawnSync(bin, args, { encoding: "utf8" });
        return { code: status, stdout, stderr };
      }
      if (args.includes("status")) return ok(JSON.stringify(record));
      if (args.includes("delivered")) { record.state = "delivered"; return ok(); }
      throw new Error("Unexpected command: " + args);
    },
    async hc(args) {
      if (refuse) { refuse = false; return hcRefusal("blocked", 9); }
      sends.push(args.at(-1));
      await new Promise(resolve => setTimeout(resolve, 350));
      return ok();
    },
  };
  const notices = createAgentNotices(io);
  assert.equal((await notices.append(idle.address, { comment_id: id, text: note })).code, 0);
  const copies = await Promise.all(Array.from({ length: count }, (_, index) => import("../../herdr/lib/agent-delivery.js?mod=" + index)));
  const observe = () => Promise.all(copies.map(mod => mod.createAgentDelivery(io).observe(sent, location)));
  if (setup === "crash") {
    assert.equal((await notices.take(idle.address, id, "dead")).stdout, note);
    await observe();
    assert.deepEqual(sends, []);
    assert.equal((await notices.finish(idle.address, id, "other")).code, 3);
    const lease = join(notices.folder(), ".lease." + idle.address + "." + id);
    writeFileSync(lease, JSON.stringify({ owner: "dead", at: Date.now() - 61000 }));
    assert.equal((await notices.renew(idle.address, id, "dead")).code, 3);
    assert.equal((await notices.finish(idle.address, id, "dead")).code, 3);
  }
  if (setup === "refusal") {
    await copies[0].createAgentDelivery(io).observe(sent, location);
    assert.equal(record.state, "sent");
    assert.deepEqual(sends, []);
  }
  await observe();
  assert.deepEqual(sends, [note]);
  assert.equal(record.state, "delivered");
  assert.equal((await notices.pending(idle.address, id)).stdout.trim(), "drained");
});

test("M14: the real targeted take-back preserves a concurrent append and yields to a hook that renames first", async () => {
  const root = mkdtempSync(join(tmpdir(), "ade-notice-race-"));
  try {
    let race = "", hookText = "";
    const address = "t70", id = "report.comment";
    const hook = fileURLToPath(new URL("../../hooks/agent-notices.sh", import.meta.url));
    const service = createAgentNotices({
      home: () => root, readTextFile: () => null,
      exec(bin, args) {
        const code = race && args[2] === "take" ? `
from pathlib import Path
import os, subprocess, sys
rename = Path.rename
def race(self, dest):
    if ${JSON.stringify(race)} == "hook":
        hook = subprocess.run(["/bin/sh", ${JSON.stringify(hook)}, "drain", "UserPromptSubmit"],
                              check=True, capture_output=True, text=True)
        sys.stderr.write(hook.stdout)
        return rename(self, dest)
    result = rename(self, dest)
    with self.open("ab") as f:
        f.write(b'{"comment_id":"report.late","text":"late"}\\n')
    return result
Path.rename = race
` + args[1] : args[1];
        const result = spawnSync(bin, ["-c", code, ...args.slice(2)], {
          env: { ...process.env, HOME: root, HC_TERMINAL_ID: address }, encoding: "utf8",
        });
        hookText += result.stderr ?? "";
        if (result.error) throw result.error;
        return { code: result.status, stdout: result.stdout, stderr: result.stderr };
      },
    });
    for (const [comment_id, text] of [[id, "selected"], ["report.other", "other"]]) {
      assert.equal((await service.append(address, { comment_id, text })).code, 0);
    }
    race = "append";
    assert.equal((await service.take(address, id)).stdout, "selected");
    const pending = readFileSync(join(service.folder(), address + ".jsonl"), "utf8").trim().split("\n").map(JSON.parse);
    assert.deepEqual(pending.map((row) => row.comment_id).sort(), ["report.late", "report.other"]);
    assert.equal((await service.pending(address, id)).stdout.trim(), "pending", "restarts can still retrieve taken text");
    assert.equal((await service.finish(address, id)).code, 0);
    assert.equal((await service.pending(address, id)).stdout.trim(), "drained");

    assert.equal((await service.append(address, { comment_id: id, text: "hook wins" })).code, 0);
    race = "hook";
    const taken = await service.take(address, id);
    assert.equal(taken.code, 2);
    assert.equal(taken.stdout, "");
    assert.deepEqual(JSON.parse(hookText).hookSpecificOutput.additionalContext.split("\n").sort(), ["hook wins", "late", "other"]);
    assert.equal((await service.pending(address, id)).stdout.trim(), "drained");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("passive notice batch reads the queue and parked sidecars under the same address lock", async t => {
  const root = mkdtempSync(join(tmpdir(), "notice-batch-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const notices = createAgentNotices({
    home: () => root,
    exec(bin, args) {
      const { status, stdout, stderr } = spawnSync(bin, args, { encoding: "utf8" });
      return { code: status, stdout, stderr };
    },
  });
  for (const [address, comment_id] of [["t1", "report.one"], ["t1", "inbox.H7-1"], ["t2", "report.two"]]) {
    assert.equal((await notices.append(address, { comment_id, text: note })).code, 0);
  }
  assert.equal((await notices.take("t1", "report.one", "owner")).stdout, note);
  assert.deepEqual(await notices.pendingIds("t1"), new Set(["report.one", "inbox.H7-1"]));
  assert.deepEqual(await notices.pendingIds("t2"), new Set(["report.two"]));
  assert.equal((await notices.finish("t1", "report.one", "owner")).code, 0);
  assert.deepEqual(await notices.pendingIds("t1"), new Set(["inbox.H7-1"]));
});
