import { exec, home, readTextFile, setShared, shared, terminals } from "herdr";
import { adoptStatus, beginDelivery, canRetryDelivery, CLAIM_TAKEOVER_MS, createAgentDelivery, deliveryRecoveryAt,
  needsDeliveryStatus, queuedForIdle, recipientKey, reduceDelivery } from "./agent-delivery.js";

const key = (store) => `hj-artifacts.delivery:${store}`;
const deletedKey = (store) => `hj-artifacts.delivery-deleted:${store}`;
const pending = (item) => item?.state === "queued" || item?.state === "sent" ||
  deliveryRecoveryAt(item) != null || needsDeliveryStatus(item);
const terminal = (item) => item?.state === "delivered" || (item?.state === "failed" && !pending(item));
// The journal is shared across panes; reconcile and dispatch one comment at a time.
const inFlight = new Set();
const KEEP_TERMINAL = 50;

export function createDecisionDeliveries() {
  const create = owner => new CommentDelivery(null, {
    journal: "hj-decisions.delivery:" + owner, history: false, recordRecipient: true,
  });
  return { ade: create("ade"), "hc-team": create("hc-team") };
}
export { canRetryDelivery, deliveryRecoveryAt, needsDeliveryStatus };

function readObject(raw) {
  try {
    const parsed = JSON.parse(raw ?? "{}");
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) return parsed;
  } catch { /* An unreadable journal does not poison the UI. */ }
  return {};
}

// Unlike pane localStorage, shared storage is available to exec continuations
// and to timers running while the pane is hidden. Migrate the prior local queue
// on first sync; all later transitions use the same durable journal.
export class CommentDelivery {
  constructor(legacyStorage, { journal, history = true, recordRecipient = false } = {}) {
    this.key = journal ? () => journal : key;
    this.history = history;
    this.recordRecipient = recordRecipient;
    this.legacyStorage = legacyStorage;
    this.storage = { getItem: shared, setItem: setShared };
    this.snapshots = new Map();
    this.reconciled = new Set();
    this.historyPending = new Map();
    this.service = createAgentDelivery({ home, readTextFile, exec, terminals,
      hc: (args, options) => exec("/bin/sh", ["-c", 'if command -v hc >/dev/null; then exec hc "$@"; else exec "$HOME/.local/bin/hc" "$@"; fi', "hc", ...args], options) });
    this.previous = new Map();
  }
  read(store) {
    const raw = this.storage.getItem(this.key(store));
    const legacy = this.legacyStorage?.getItem(this.key(store));
    const saved = this.snapshots.get(store);
    if (!legacy && saved && saved.raw === raw) return saved.items;
    const items = saved && saved.raw === raw ? { ...saved.items } : readObject(raw);
    if (legacy) {
      const deleted = readObject(this.storage.getItem(deletedKey(store)));
      for (const [id, item] of Object.entries(readObject(legacy))) {
        if (!Object.hasOwn(items, id) && !Object.hasOwn(deleted, id)) items[id] = item;
      }
      this.write(store, items);
      // Each props scope owns a different legacy queue. Consume that copy
      // only after the merge is durable, even if another pane migrated first.
      this.legacyStorage.removeItem(this.key(store));
      return items;
    }
    if (this.prune(items)) return this.write(store, items);
    this.snapshots.set(store, { raw, items });
    return items;
  }
  prune(items) {
    const complete = Object.entries(items).filter(([, item]) => terminal(item));
    if (complete.length <= KEEP_TERMINAL) return false;
    complete.sort(([, a], [, b]) => (a.updatedAt ?? 0) - (b.updatedAt ?? 0));
    for (const [id] of complete.slice(0, -KEEP_TERMINAL)) delete items[id];
    return true;
  }
  write(store, items) {
    this.prune(items);
    const raw = JSON.stringify(items);
    this.storage.setItem(this.key(store), raw);
    this.snapshots.set(store, { raw, items });
    return items;
  }
  put(store, item) {
    const items = { ...this.read(store) };
    delete items[item.id]; // Preserve completion order when the clock ties.
    items[item.id] = { ...item, updatedAt: Date.now() };
    this.write(store, items);
  }
  forget(store, ids) {
    if (!ids.length) return;
    const items = { ...this.read(store) };
    // A different pane may still hold a pre-migration copy of a deleted ID.
    // Keep these tombstones out of the journal's hot read/parse path.
    const deleted = this.legacyStorage && readObject(this.storage.getItem(deletedKey(store)));
    for (const id of ids) {
      delete items[id];
      this.historyPending.get(store)?.delete(id);
      this.reconciled.delete(JSON.stringify([store, id]));
      this.deadlines?.delete(id);
      if (deleted) deleted[id] = true;
    }
    if (deleted) this.storage.setItem(deletedKey(store), JSON.stringify(deleted));
    this.write(store, items);
  }
  cancel(location, ids, cx) {
    const items = this.read(location.store);
    const done = [];
    for (const id of ids) {
      if (!items[id]) continue;
      if (!pending(items[id])) { done.push(id); continue; }
      // Keep the journal until the passive notice is removed, even if cleanup
      // fails or the app stops between the ADE deletion and the disk write.
      this.reconciled.delete(JSON.stringify([location.store, id]));
      this.run(location, items[id], cx, { reconcile: true });
    }
    this.forget(location.store, done);
    this.schedule(location, cx);
  }
  send(location, id, recipient, isAuthor, cx, wait = false, receipt) {
    // Don't erase an in-flight token before run() can arbitrate the attempt.
    const ticket = JSON.stringify([location.store, id]);
    if (inFlight.has(ticket)) return false;
    const stored = this.read(location.store)[id];
    const due = deliveryRecoveryAt(stored);
    if (stored?.state === "sent" || stored?.state === "delivered" || needsDeliveryStatus(stored) ||
        (due != null && Date.now() <= due)) return false;
    const item = { ...beginDelivery(id, recipient, { alternateRecipient: !isAuthor }), label: recipient?.name || recipient?.address };
    if (wait && receipt?.state === "claimed" && receipt.route === "notice-file") {
      item.noticeClaim = { token: receipt.token, recipient: receipt.recipient };
    }
    this.put(location.store, item);
    this.reconciled.add(ticket);
    // Sending from another window does not transfer background recovery.
    if (!this.ownsRecovery || this.ownsRecovery()) this.location ??= location;
    const started = this.run(location, item, cx, { wait, reconcile: wait });
    this.schedule(location, cx);
    return started;
  }
  async sendAndWait(location, id, recipient, isAuthor, cx, receipt) {
    const started = this.send(location, id, recipient, isAuthor, cx, true, receipt);
    if (!started) throw new Error("이미 전달 중이거나 완료된 답변입니다.");
    await started;
    const item = this.read(location.store)[id];
    if (!item) throw new Error("전달 대상이 닫혔습니다.");
    if (item.state === "failed") throw new Error(item.reason || "답변을 전달하지 못했습니다.");
    if (item.state === "claimed") throw new Error("다른 창에서 전달 중입니다.");
    return item;
  }
  run(location, item, cx, { reconcile = false, inspectOnly = false, noticeDrained = false, retry, wait = false } = {}) {
    const ticket = JSON.stringify([location.store, item.id]);
    if (inFlight.has(ticket)) return false;
    inFlight.add(ticket);
    const execute = async cx => {
      let current = item, unavailable = false;
      const onChange = (next) => {
        const stored = this.read(location.store)[item.id];
        if (!stored || (stored.claimed && stored.claimToken !== current.claimToken) ||
          stored.state === "delivered") return;
        const label = retry?.recipient.name || retry?.recipient.address || current.label;
        const claimedAt = next.claimed ? next.claimedAt ?? current.claimedAt ?? Date.now() : null;
        current = { ...next, label, claimedAt };
        this.put(location.store, current);
        if (this.history && next.state === "claimed") cx.timer.after(3000, (cx) => cx.notify());
        cx.notify();
      };
      const options = { ...location, manual: wait, recordRecipient: this.recordRecipient, onChange, onRenew: () => onChange({ ...current, claimedAt: Date.now() }) };
      const fromStore = async (cached) => {
        try {
          const result = await this.service.reconcile(cached, inspectOnly ? location : options);
          if (result.delivery === null) this.forget(location.store, [item.id]);
          else if (inspectOnly) this.historyPending.get(location.store)?.delete(item.id);
          else this.reconciled.add(ticket);
          return result;
        } catch (error) {
          if (wait && cached.state === "queued") {
            onChange(reduceDelivery(cached, { type: "failed", code: "prepare", reason: error.message }));
            throw error;
          }
          // A read failure proves nothing about transport. Keep the journal
          // and retry reconciliation on the next scheduled poll.
          this.reconciled.delete(ticket);
          unavailable = true;
          return null;
        }
      };
      const observe = async (sent, record) => {
        // A passive takeover needs its status after the disk read. If this
        // poll just found a receipt, leave it to the next scheduled poll.
        if (record && sent.route !== "hc-send") return;
        if (await this.service.observe(sent, { ...options, record, noticeDrained }) === null) this.forget(location.store, [item.id]);
      };
      try {
        const loaded = reconcile ? await fromStore(item) : { delivery: item };
        const initial = loaded?.delivery;
        if (!initial || inspectOnly) return;
        if (initial.state === "sent") await observe(initial, loaded.record);
        else if (initial.state === "queued" || retry) {
          const result = retry ? await this.service.retry(initial, { ...options, ...retry }) : await this.service.attempt(initial, options);
          if (result.delivery === null) {
            this.forget(location.store, [item.id]);
            return;
          }
          // A status change can land while this attempt owns the in-flight slot.
          if (result.route === "queue") this.previous.delete(recipientKey(result.delivery.recipient));
          if (needsDeliveryStatus(result.delivery)) {
            const stored = await fromStore(result.delivery);
            if (stored?.delivery?.state === "sent") await observe(stored.delivery, stored.record);
          }
          if (wait && result.delivery.state === "failed" && current.state !== "delivered") {
            throw new Error(result.delivery.reason || "답변을 전달하지 못했습니다.");
          }
        }
      } catch (error) {
        // An interrupted local write does not change the store's receipt.
        this.reconciled.delete(ticket);
        if (wait) throw error;
      } finally {
        inFlight.delete(ticket);
        if (terminal(current)) this.reconciled.delete(ticket);
        if (!this.history && this.location === location) {
          if (unavailable) this.wakeAt(location, item, Date.now() + CLAIM_TAKEOVER_MS, cx);
          else this.afterAttempt(location, item, cx);
        }
        cx.notify();
      }
    };
    if (wait) return execute(cx);
    cx.spawn(execute);
    return true;
  }
  retry(location, item, recipient, isAuthor, cx) {
    const current = this.read(location.store)[item.id];
    if (!canRetryDelivery(current) || !recipient) return;
    this.run(location, current, cx, { retry: { recipient, alternateRecipient: !isAuthor } });
    this.schedule(location, cx);
  }
  outstanding(store) {
    return Object.values(this.read(store)).filter(pending);
  }
  // Decisions have a batch projection. Never scan terminal history with
  // deliver status, nor let a missing local journal hide an outstanding answer.
  adopt(location, cards, cx, skip = new Set()) {
    const first = this.location !== location;
    this.location = location;
    const { store } = location, journal = this.read(store), items = { ...journal };
    const active = new Set(), wake = new Set();
    let changed = false;
    for (const { answer, state, recipient: original } of cards) {
      const id = answer?.delivery_id, record = answer?.delivery;
      if (!id || !record || !record.comment.exists || record.comment.resolved || state !== "answered") continue;
      active.add(id);
      const previous = journal[id];
      if (skip.has(id) || inFlight.has(JSON.stringify([store, id]))) continue;
      if (record.state === "delivered" && !previous) continue;
      if (previous?.state === "delivered") continue; // list may predate our receipt
      const recipient = record.recipient ?? previous?.recipient ?? original;
      const base = previous ?? beginDelivery(id, recipient);
      // No actual recipient stamp: never infer a passive takeover from the author.
      if (record.state === "sent" && !recipientKey(record.recipient)) {
        if (previous) { delete items[id]; changed = true; }
        continue;
      }
      if (previous?.code === "receipt" && record.state === "claimed" && previous.claimToken === record.token) continue;
      const next = adoptStatus(base, record);
      if (canRetryDelivery(previous) && next.state === "queued") continue;
      if (!previous || previous !== next) {
        const alternateRecipient = recipientKey(next.recipient) !== recipientKey(original);
        const label = recipientKey(next.recipient) === recipientKey(previous?.recipient) ? previous?.label : recipient?.name;
        items[id] = { ...next, label: label ?? next.recipient?.address, alternateRecipient, updatedAt: Date.now() };
        changed = true;
      }
      if (next.state === "queued" || (next.state === "sent" && (first || previous?.state !== "sent"))) wake.add(id);
    }
    if (changed) this.write(store, items);
    // Disappeared answers may have undrained notices. Only reconcile work
    // that was in progress, never terminal or pruned history.
    const absent = Object.values(journal).filter(item => pending(item) && !active.has(item.id));
    if (absent.length) this.cancel(location, absent.map(item => item.id), cx);
    this.syncDecisions(location, cx, wake, [], skip);
  }
  syncDecisions(location, cx, wake, paths = [], skip) {
    if (this.location !== location) return;
    const items = this.outstanding(location.store);
    if (!items.length) {
      this.previous.clear();
      this.deadlines?.clear();
      this.terminalTimer = null;
      return;
    }
    const now = new Map(terminals().filter(t => t.state === "live").map(t => [recipientKey(t), {
      ...t, status: typeof t.status === "string" ? t.status : t.status?.state,
    }]));
    const passive = new Map();
    let checkTerminals = false, ended;
    for (const item of items) {
      if (skip?.has(item.id)) continue;
      const key = recipientKey(item.recipient), live = now.get(key);
      const due = deliveryRecoveryAt(item);
      if (due != null) {
        if (this.deadlines?.get(item.id) > Date.now() && Date.now() > due) continue;
        if (Date.now() > due) this.run(location, item, cx, { reconcile: true });
        else this.wakeAt(location, item, due + 1, cx);
        continue;
      }
      if (needsDeliveryStatus(item)) {
        this.wakeAt(location, item, item.updatedAt + CLAIM_TAKEOVER_MS, cx);
        continue;
      }
      if (!live && item.state === "queued" && !inFlight.has(JSON.stringify([location.store, item.id]))) {
        // Missing or reused address: there is no future idle transition for
        // this incarnation. Keep the answer, make rerouting explicit.
        this.reconciled.delete(JSON.stringify([location.store, item.id]));
        ended ??= { ...this.read(location.store) };
        ended[item.id] = { ...reduceDelivery(item, { type: "failed", code: "recipient-ended",
          reason: "받을 에이전트가 종료됐습니다." }), updatedAt: Date.now() };
        continue;
      }
      if (!key) continue;
      const ready = queuedForIdle([{ ...item, state: "queued" }], this.previous.get(key), live).length > 0;
      const noticeChanged = paths.some(path => path.endsWith("/" + item.recipient.address + ".jsonl"));
      checkTerminals ||= Boolean(live && (item.state === "queued" || item.route === "notice-file"));
      if (!ready && !noticeChanged && !wake?.has(item.id)) continue;
      if (item.state === "sent" && item.route === "notice-file" && live && !["idle", "done"].includes(live.status)) {
        if (!passive.has(live.address)) passive.set(live.address, []);
        passive.get(live.address).push(item);
      } else if (item.state === "sent" && (live || item.route === "hc-send")) this.run(location, item, cx);
      if (item.state === "queued" && live) this.run(location, item, cx, { reconcile: item.recovering });
    }
    if (ended) this.write(location.store, ended);
    for (const [address, batch] of passive) this.checkQueue(location, address, batch, cx);
    this.previous = now;
    if (!checkTerminals) this.terminalTimer = null;
    if (checkTerminals && !this.terminalTimer) {
      const token = this.terminalTimer = {};
      cx.timer.after(5000, cx => {
        if (this.terminalTimer !== token) return;
        this.terminalTimer = null;
        this.syncDecisions(location, cx);
      });
    }
  }
  checkQueue(location, address, batch, cx) {
    // A queue change concerns the address, not each ID. Only an actual
    // drain warrants rechecking its store receipt and marking it delivered.
    cx.spawn(async cx => {
      let ids;
      try { ids = await this.service.pendingIds(address); }
      catch { return; } // An unreadable queue is not evidence of a drain.
      if (this.location !== location) return;
      const current = this.read(location.store);
      for (const item of batch) {
        const saved = current[item.id];
        if (!ids.has(item.id) && saved?.state === "sent" && saved.claimToken === item.claimToken) {
          this.run(location, saved, cx, { noticeDrained: true });
        }
      }
    });
  }
  wakeAt(location, item, at, cx) {
    this.deadlines ??= new Map();
    if (this.deadlines.get(item.id) === at) return;
    this.deadlines.set(item.id, at);
    cx.timer.after(Math.max(1, at - Date.now()), cx => {
      if (this.location !== location || this.deadlines.get(item.id) !== at) return;
      this.deadlines.delete(item.id);
      const current = this.read(location.store)[item.id];
      if (!pending(current)) return;
      const due = deliveryRecoveryAt(current);
      if (due != null && due >= Date.now()) this.wakeAt(location, current, due + 1, cx);
      else if (current.state === "sent") this.syncDecisions(location, cx, new Set([current.id]));
      else this.run(location, current, cx, { reconcile: true });
    });
  }
  afterAttempt(location, item, cx) {
    if (this.location !== location) return;
    const current = this.read(location.store)[item.id];
    if (current?.state === "sent") {
      const recipient = terminals().find(t => recipientKey(t) === recipientKey(current.recipient));
      if (current.route === "hc-send" || queuedForIdle([{ ...current, state: "queued" }], null, recipient).length) {
        this.wakeAt(location, current, Date.now() + CLAIM_TAKEOVER_MS, cx);
      }
    }
    if (current?.state !== item.state) this.onTransition?.(cx);
    this.syncDecisions(location, cx);
  }
  stop() {
    this.location = null;
    this.terminalTimer = null;
    this.deadlines?.clear();
    this.previous.clear();
  }
  schedule(location, cx, items = this.outstanding(location.store)) {
    if (!this.history) return;
    if (this.scheduled === location || (!items.length && !this.historyPending.get(location.store)?.size)) return;
    this.scheduled = location;
    cx.timer.after(1200, (cx) => {
      if (this.scheduled !== location) return;
      this.scheduled = null;
      if (this.location === location) this.sync(location, cx);
    });
  }
  sync(location, cx) {
    if (!location?.store) return;
    if (!this.history) return this.syncDecisions(location, cx);
    const journal = this.read(location.store);
    const entries = Object.values(journal);
    const items = entries.filter(pending);
    const before = this.location === location ? this.previous : new Map();
    this.location = location;
    const poll = this.scheduled !== location;
    // Inspect bounded startup history separately. A failed lookup stays on
    // this list until it succeeds, but cannot reopen any delivery work.
    let history = this.historyPending.get(location.store);
    if (!history) {
      history = new Set(entries.filter((item) => terminal(item) && item.recipient).map((item) => item.id));
      this.historyPending.set(location.store, history);
    }
    if (poll) {
      for (const id of history) {
        if (terminal(journal[id])) this.run(location, journal[id], cx, { reconcile: true, inspectOnly: true });
        else history.delete(id);
      }
    }
    this.schedule(location, cx, items);
    if (!items.length) { this.previous = new Map(); return; }
    const now = new Map(terminals().filter((term) => term.state === "live").map((term) => [recipientKey(term), term]));
    this.previous = now;
    for (const item of items) {
      const ticket = JSON.stringify([location.store, item.id]);
      const to = recipientKey(item.recipient);
      const recoverAt = deliveryRecoveryAt(item);
      const due = recoverAt != null && Date.now() > recoverAt;
      const after = now.get(to);
      const becameReady = queuedForIdle([{ ...item, state: "queued" }], before.get(to), after).length > 0;
      if (item.state === "sent") {
        if (poll || becameReady) this.run(location, item, cx);
      } else if (!this.reconciled.has(ticket) || due || needsDeliveryStatus(item) || item.route === "notice-file") {
        // An append may have succeeded without its sent receipt. Check for
        // closure even while a foreign or interrupted notice claim is fresh.
        if (poll || becameReady) this.run(location, item, cx, { reconcile: true });
      } else if (item.state === "queued") {
        const retryQueued = poll && (item.recovering || !after || queuedForIdle([item], null, after).length);
        if (becameReady || retryQueued) this.run(location, item, cx);
      }
    }
  }
}
