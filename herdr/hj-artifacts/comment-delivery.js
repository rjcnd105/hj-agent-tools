import { exec, home, readTextFile, setShared, shared, terminals } from "herdr";
import { beginDelivery, canRetryDelivery, createAgentDelivery, deliveryRecoveryAt, needsDeliveryStatus, queuedForIdle } from "./agent-delivery.js";
import { authorKey } from "./model.js";

const key = (store) => `hj-artifacts.delivery:${store}`;
const deletedKey = (store) => `hj-artifacts.delivery-deleted:${store}`;
const pending = (item) => item?.state === "queued" || item?.state === "sent" ||
  deliveryRecoveryAt(item) != null || needsDeliveryStatus(item);
const terminal = (item) => item?.state === "delivered" || (item?.state === "failed" && !pending(item));
// The journal is shared across panes; reconcile and dispatch one comment at a time.
const inFlight = new Set();
const KEEP_TERMINAL = 50;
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
  constructor(legacyStorage) {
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
    const raw = this.storage.getItem(key(store));
    const legacy = this.legacyStorage?.getItem(key(store));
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
      this.legacyStorage.removeItem(key(store));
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
    this.storage.setItem(key(store), raw);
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
    const deleted = readObject(this.storage.getItem(deletedKey(store)));
    for (const id of ids) {
      delete items[id];
      this.historyPending.get(store)?.delete(id);
      this.reconciled.delete(JSON.stringify([store, id]));
      deleted[id] = true;
    }
    this.storage.setItem(deletedKey(store), JSON.stringify(deleted));
    this.write(store, items);
  }
  cancel(location, ids, cx) {
    const items = this.read(location.store);
    const done = [];
    for (const id of ids) {
      if (!pending(items[id])) { done.push(id); continue; }
      // Keep the journal until the passive notice is removed, even if cleanup
      // fails or the app stops between the ADE deletion and the disk write.
      this.reconciled.delete(JSON.stringify([location.store, id]));
      this.run(location, items[id], cx, { reconcile: true });
    }
    this.forget(location.store, done);
    this.schedule(location, cx);
  }
  send(location, id, recipient, isAuthor, cx) {
    const item = { ...beginDelivery(id, recipient, { alternateRecipient: !isAuthor }), label: recipient?.name || recipient?.address };
    this.put(location.store, item);
    this.reconciled.add(JSON.stringify([location.store, id])); // Newly created comment has no prior receipt.
    this.location ??= location;
    this.run(location, item, cx);
    this.schedule(location, cx);
  }
  run(location, item, cx, { reconcile = false, inspectOnly = false, retry } = {}) {
    const ticket = JSON.stringify([location.store, item.id]);
    if (inFlight.has(ticket)) return;
    inFlight.add(ticket);
    cx.spawn(async (cx) => {
      let current = item;
      const onChange = (next) => {
        const stored = this.read(location.store)[item.id];
        if (!stored || (stored.claimed && stored.claimToken !== current.claimToken) ||
          stored.state === "delivered") return;
        const label = retry?.recipient.name || retry?.recipient.address || current.label;
        const claimedAt = next.claimed ? next.claimedAt ?? current.claimedAt ?? Date.now() : null;
        current = { ...next, label, claimedAt };
        this.put(location.store, current);
        if (next.state === "claimed") cx.timer.after(3000, (cx) => cx.notify());
        cx.notify();
      };
      const options = { ...location, onChange, onRenew: () => onChange({ ...current, claimedAt: Date.now() }) };
      const fromStore = async (cached) => {
        try {
          const result = await this.service.reconcile(cached, inspectOnly ? location : options);
          if (result.delivery === null) this.forget(location.store, [item.id]);
          else if (inspectOnly) this.historyPending.get(location.store)?.delete(item.id);
          else this.reconciled.add(ticket);
          return result;
        } catch {
          // A read failure proves nothing about transport. Keep the journal
          // and retry reconciliation on the next scheduled poll.
          this.reconciled.delete(ticket);
          return null;
        }
      };
      const observe = async (sent, record) => {
        // A passive takeover needs its status after the disk read. If this
        // poll just found a receipt, leave it to the next scheduled poll.
        if (record && sent.route !== "hc-send") return;
        if (await this.service.observe(sent, { ...options, record }) === null) this.forget(location.store, [item.id]);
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
          if (result.route === "queue") this.previous.delete(authorKey(result.delivery.recipient));
          if (needsDeliveryStatus(result.delivery)) {
            const stored = await fromStore(result.delivery);
            if (stored?.delivery?.state === "sent") await observe(stored.delivery, stored.record);
          }
        }
      } catch {
        // An interrupted local write does not change the store's receipt.
        this.reconciled.delete(ticket);
      } finally {
        inFlight.delete(ticket);
        if (terminal(current)) this.reconciled.delete(ticket);
        cx.notify();
      }
    });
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
  schedule(location, cx, items = this.outstanding(location.store)) {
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
    const now = new Map(terminals().filter((term) => term.state === "live").map((term) => [authorKey(term), term]));
    this.previous = now;
    for (const item of items) {
      const ticket = JSON.stringify([location.store, item.id]);
      const to = authorKey(item.recipient);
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
