import { createAgentNotices, supportsNoticeAddress } from "./agent-notice.js";

const ready = (status) => status === "idle" || status === "done";
export const CLAIM_TAKEOVER_MS = 60_000; // ADE's claim expiry.
const TRANSPORT_TIMEOUT_MS = 20_000;
const activeAttempts = new Set();

// D4: an idle hooked agent will not drain a passive notice on its own.
export function deliveryRoute({ status, hooked, live }) {
  if (!live) return "needs-recipient";
  if (ready(status)) return "hc-send";
  if (status === "working" && hooked) return "notice-file";
  return "queue";
}

function addressOf(terminal) {
  const { address, machine } = terminal ?? {};
  if (!address) return null;
  return machine && !address.includes("/") ? `${machine}/${address}` : address;
}

function recipientKey(recipient) {
  const address = addressOf(recipient);
  return address && Number.isSafeInteger(recipient?.created_ms) ? `${address}@${recipient.created_ms}` : null;
}

function statusOf(terminal) {
  const status = terminal?.status;
  // Herdr terminals() returns a word; hc get --json wraps it in a report.
  return typeof status === "string" ? status : status?.state;
}

const stamp = (recipient) => recipient
  ? { address: recipient.address, machine: recipient.machine ?? null, created_ms: recipient.created_ms } : null;

export function beginDelivery(id, recipient, { alternateRecipient = false } = {}) {
  return { id, recipient: stamp(recipient), alternateRecipient, state: "queued", claimed: false, transitions: ["queued"] };
}

const uncertainClaim = new Set(["transport", "receipt", "release", "refresh"]);
const ambiguousResult = new Set(["claim", "already-claimed", "already-sent", "status", "receipt"]);
export const needsDeliveryStatus = (item) => item?.state === "failed" && ambiguousResult.has(item.code);

export function deliveryRecoveryAt(item) {
  // A stale snapshot is permission to ask ADE for a claim, not to send.
  // The store can still have a fresher owner or a permanent sent receipt.
  if (item?.state === "claimed" || (item?.state === "failed" && item.claimed && uncertainClaim.has(item.code))) {
    return (item.claimedAt ?? item.updatedAt ?? 0) + CLAIM_TAKEOVER_MS;
  }
  if (item?.state === "failed" && item.code === "already-claimed") return item.recoverAfter ?? null;
  return null;
}

export function canRetryDelivery(item) {
  // Manual retry cannot override a lease or a recorded receipt.
  return item?.state === "failed" && !item.claimed && !needsDeliveryStatus(item) && deliveryRecoveryAt(item) == null;
}

export function reduceDelivery(item, event) {
  let state = event.type, fields;
  switch (event.type) {
    case "claimed":
      if (item.state !== "queued") return item;
      fields = { claimed: true, route: event.route, claimToken: event.token, recovering: false };
      break;
    case "sent":
      if (item.state !== "claimed") return item;
      break;
    case "delivered":
      if (item.state !== "sent") return item;
      break;
    case "failed":
      if (!["queued", "claimed", "sent"].includes(item.state)) return item;
      fields = { code: event.code, reason: event.reason, recoverAfter: event.recoverAfter ?? null };
      if (event.released && item.state === "claimed") Object.assign(fields, { claimed: false, claimToken: null });
      break;
    case "recover":
    case "requeue":
      if (event.type === "recover" ? deliveryRecoveryAt(item) == null : item.state !== "claimed") return item;
      state = "queued";
      fields = { claimed: false, claimToken: null, claimedAt: null, route: null, code: null, reason: null,
        recovering: event.type === "recover", recoverAfter: null };
      break;
    case "retry": {
      const { recipient = item.recipient, alternateRecipient = item.alternateRecipient } = event;
      if (!canRetryDelivery(item) || !recipientKey(recipient)) return item;
      state = "queued";
      fields = { recipient: stamp(recipient), alternateRecipient,
        claimed: false, claimToken: null, route: null, code: null, reason: null };
      break;
    }
    default: return item;
  }
  return { ...item, ...fields, state, transitions: [...(item.transitions ?? [item.state]), state] };
}

export function queuedForIdle(items, before, after) {
  const key = recipientKey(after);
  if (!key || after.state !== "live" || !ready(statusOf(after))) return [];
  if (recipientKey(before) === key && before.state === "live" && ready(statusOf(before))) return [];
  return items.filter((item) => item.state === "queued" && recipientKey(item.recipient) === key);
}

function readDeliveryStatus(raw) {
  const value = JSON.parse(raw);
  const { state, token, claimed_ms, age_ms, route, comment } = value ?? {};
  if (!["unclaimed", "claimed", "sent", "delivered"].includes(state) ||
      !(token === null || typeof token === "string") ||
      !(route === null || ["hc-send", "notice-file"].includes(route)) ||
      ![claimed_ms, age_ms].every((ms) => ms === null || (Number.isSafeInteger(ms) && ms >= 0)) ||
      !comment || !["exists", "resolved", "outdated"].every((key) => typeof comment[key] === "boolean") ||
      (state === "unclaimed" && [token, claimed_ms, age_ms, route].some((field) => field !== null))) {
    throw new Error("Invalid ADE delivery status");
  }
  return value;
}

function adoptStatus(item, record) {
  const expired = record.state === "claimed" && record.age_ms > CLAIM_TAKEOVER_MS;
  const queued = record.state === "unclaimed" || expired;
  const state = queued ? "queued" : record.state;
  // Older records lack a route. Only trust a cached route from this claim.
  const route = record.route ?? (record.token && record.token === item.claimToken ? item.route ?? null : null);
  const fields = { state, route, claimed: !queued, claimToken: queued ? null : record.token,
    claimedAt: queued ? null : record.claimed_ms, code: null, reason: null,
    recovering: expired, recoverAfter: null };
  if (Object.entries(fields).every(([key, value]) => item[key] === value)) return item;
  return { ...item, ...fields, transitions: state === item.state ? item.transitions : [...(item.transitions ?? [item.state]), state] };
}

function checked(result, fallback) {
  if (result?.code === 0) return result;
  throw new Error(result?.stderr?.trim().split("\n")[0] || fallback);
}

// hc --skill documents these exit codes and JSON error kinds for send refusals.
const preSendRefusals = new Map([[3, "not_found"], [9, "blocked"], [10, "status_mismatch"], [11, "finished"]]);

function hcRefusedBeforeSend(result) {
  const expectedKind = preSendRefusals.get(result?.code);
  if (!expectedKind) return false;
  try {
    return JSON.parse(result.stderr)?.error?.kind === expectedKind;
  } catch {
    return false;
  }
}

// The caller persists delivery snapshots via onChange (and may subscribe to the
// notice folder). No product UI or mutable in-memory queue lives here.
export function createAgentDelivery({ home, readTextFile, exec, hc, terminals }) {
  const notices = createAgentNotices({ home, readTextFile, exec });

  async function liveRecipient(recipient) {
    const key = recipientKey(recipient);
    return key ? (await terminals()).find((t) => t?.state === "live" && recipientKey(t) === key) : null;
  }

  async function plan(recipient) {
    const target = await liveRecipient(recipient);
    const status = statusOf(target);
    const address = addressOf(target);
    // Remote addresses and non-hooked locals cannot receive passive notices.
    const hooked = status === "working" && await notices.isHooked(address, target.created_ms);
    return { route: deliveryRoute({ status, hooked, live: Boolean(target) }), status, address };
  }

  const ade = ({ cli, store }, ...args) => exec(cli, [...(store ? ["--store", store] : []), ...args], { timeout: 5000 });
  const updateClaim = async (options, action, item) => checked(
    await ade(options, "deliver", action, item.id, ...(item.claimToken ? ["--token", item.claimToken] : [])),
    `Could not record delivery ${action}`,
  );

  async function deliveryStatus(item, options) {
    const result = await ade(options, "deliver", "status", item.id, "--json");
    return readDeliveryStatus(checked(result, "Could not inspect delivery status").stdout);
  }

  async function discardIfClosed(item, record) {
    if (record.comment.exists && !record.comment.resolved) return false;
    const address = addressOf(item.recipient);
    if (supportsNoticeAddress(address)) {
      checked(await notices.discard(address, item.id), "Could not discard closed comment notice");
    }
    return true;
  }

  async function reconcile(item, options = {}) {
    const record = await deliveryStatus(item, options);
    if (await discardIfClosed(item, record)) return { delivery: null, record };
    const next = adoptStatus(item, record);
    if (next !== item) options.onChange?.(next);
    return { delivery: next, record };
  }

  async function attempt(item, options = {}) {
    if (item.state !== "queued") return { delivery: item, route: item.route ?? null };
    const ticket = JSON.stringify([options.store, item.id]);
    // Copies in the same mod runtime can wake together. ADE arbitrates between
    // runtimes; don't contend with an attempt this runtime already owns.
    if (activeAttempts.has(ticket)) return { delivery: item, route: "queue" };
    activeAttempts.add(ticket);
    let delivery = item, route = null, phase = "prepare", rejected = false;
    const emit = (event) => {
      delivery = reduceDelivery(delivery, event);
      options.onChange?.(delivery);
    };
    const eligible = (target) => {
      route = target.route;
      if (route === "needs-recipient") emit({ type: "failed", code: "recipient-ended", reason: "Recipient ended" });
      return route !== "queue" && route !== "needs-recipient";
    };
    try {
      const target = await plan(item.recipient);
      // A killed append (or a lost response) can leave a notice even without a
      // sent receipt. Adopt that notice under a fresh claim instead of adding
      // another copy or switching routes and leaving the first one behind.
      let existingNotice = false;
      if (item.recovering && item.route === "notice-file" && supportsNoticeAddress(target.address)) {
        try { existingNotice = await noticePending(target.address, item.id); }
        catch { return { delivery, route: "queue" }; }
      }
      let text;
      if (existingNotice) route = "notice-file";
      else {
        if (!eligible(target)) return { delivery, route };
        const alternate = item.alternateRecipient ? ["--alternate-recipient"] : [];
        text = checked(await ade(options, "comment", "show", item.id, "--for-agent", ...alternate), "Could not format comment").stdout;
        if (!text.trim()) throw new Error("No comment text to deliver");
        // Formatting awaited the CLI; recheck liveness and readiness before claiming.
        if (!eligible(await plan(item.recipient))) return { delivery, route };
      }
      phase = "claim";
      const token = checked(await ade(options, "deliver", "claim", item.id, "--route", route), "Could not claim comment").stdout?.trim();
      emit({ type: "claimed", route, token });
      if (!token) throw new Error("Claim token missing from ADE");
      phase = "refresh";
      await updateClaim(options, "refresh", delivery);
      options.onRenew?.();
      phase = "status";
      const record = await deliveryStatus(delivery, options);
      if (await discardIfClosed(delivery, record)) return { delivery: null, route };
      if (record.state !== "claimed" || record.token !== token) throw new Error("ADE delivery claim changed before transport");
      if (!existingNotice) {
        const current = await liveRecipient(item.recipient);
        const status = statusOf(current);
        if (!current || (route === "hc-send" ? !ready(status) : status !== "working")) {
          phase = "release";
          await updateClaim(options, "release", delivery);
          if (!current) emit({ type: "failed", code: "recipient-ended", reason: "Recipient ended", released: true });
          else { route = "queue"; emit({ type: "requeue" }); }
          return { delivery, route };
        }
        phase = "transport";
        const result = route === "hc-send"
          ? await sendTo(current, text)
          : await notices.append(addressOf(current), { ts: Date.now(), event: "artifact_comment", comment_id: item.id, text });
        // I/O failures can occur after hc submits input or a notice is partly written.
        rejected = route === "hc-send" && hcRefusedBeforeSend(result);
        checked(result, route === "hc-send" ? "Delivery not confirmed by hc" : "Could not append notice");
      }
      phase = "receipt";
      await updateClaim(options, "sent", delivery);
      emit({ type: "sent" });
      if (route === "hc-send") {
        await updateClaim(options, "delivered", delivery);
        emit({ type: "delivered" });
      }
    } catch (error) {
      if (delivery.state === "sent") return { delivery, route }; // ADE has already recorded submission.
      let reason = error instanceof Error ? error.message : String(error);
      let code = phase, released = false;
      if (phase === "claim") {
        if (reason.includes("comment already claimed:")) code = "already-claimed";
        if (reason.includes("comment already sent:")) code = "already-sent";
      } else if (phase === "refresh" || (phase === "transport" && rejected)) {
        try {
          await updateClaim(options, "release", delivery);
          released = true;
        } catch (releaseError) {
          code = "release";
          reason += `; claim not released: ${releaseError.message ?? releaseError}`;
        }
      }
      const recoverAfter = item.recovering && code === "already-claimed" ? Date.now() + CLAIM_TAKEOVER_MS : null;
      emit({ type: "failed", code, reason, released, recoverAfter });
    } finally {
      activeAttempts.delete(ticket);
    }
    return { delivery, route };
  }

  function sendTo(target, text) {
    // `hc send --timeout` only bounds --wait, not the wait to paste input.
    const condition = statusOf(target) === "idle" ? ["--if", "idle"] : [];
    return hc(["send", "--json", ...condition, "--", addressOf(target), text], { timeout: TRANSPORT_TIMEOUT_MS });
  }

  async function retry(item, { recipient = item.recipient, alternateRecipient = item.alternateRecipient, ...options } = {}) {
    const queued = reduceDelivery(item, { type: "retry", recipient, alternateRecipient });
    if (queued === item) return { delivery: item, route: item.route ?? null };
    options.onChange?.(queued);
    return attempt(queued, options);
  }

  async function noticePending(address, id) {
    const { stdout } = checked(await notices.pending(address, id), "Could not inspect notice");
    const status = stdout?.trim();
    if (status !== "pending" && status !== "drained") throw new Error("Invalid notice status");
    return status === "pending";
  }

  async function observe(item, options = {}) {
    if (item.state !== "sent") return item;
    const ticket = JSON.stringify([options.store, item.id]);
    if (activeAttempts.has(ticket)) return item;
    activeAttempts.add(ticket);
    let next = item;
    try {
      // Preparing a takeover only parks the notice in a durable sidecar. Look
      // up ADE afterwards so this single read gates both waiting and sending.
      const notice = item.route === "hc-send" ? null : await inspectNotice(item).catch(() => null);
      const record = options.record ?? await deliveryStatus(item, options);
      if (await discardIfClosed(item, record)) return null;
      const sameReceipt = record.state === "sent" && record.token === item.claimToken &&
        (record.route ?? item.route) === item.route;
      if (!sameReceipt) {
        next = adoptStatus(item, record);
      } else {
        if (next.route !== "hc-send") {
          if (!notice || (!notice.drained && !notice.text)) return next;
          if (notice.text) {
            const current = await liveRecipient(next.recipient);
            if (!ready(statusOf(current))) return next;
            checked(await sendTo(current, notice.text), "Delivery not confirmed by hc");
            checked(await notices.finish(notice.address, item.id), "Could not finish notice takeover");
          }
        }
        await updateClaim(options, "delivered", next);
        next = reduceDelivery(next, { type: "delivered" });
      }
    } catch {
      // A failed lookup, cleanup, or receipt is retried. Any taken text
      // stays parked until HC accepts it or ADE confirms closure.
    } finally {
      activeAttempts.delete(ticket);
      if (next !== item) options.onChange?.(next);
    }
    return next;
  }

  async function inspectNotice(item) {
    const target = await liveRecipient(item.recipient);
    if (!target) return null;
    const address = addressOf(target);
    // A legacy receipt without a route may still own a local notice.
    if (!supportsNoticeAddress(address)) return item.route === "notice-file" ? null : { drained: true };
    if (!await noticePending(address, item.id)) return { drained: true };
    if (!ready(statusOf(target))) return null;
    const take = await notices.take(address, item.id);
    // If the hook won the rename, check the queue again on the next poll.
    if (take.code === 2) return null;
    return { address, text: checked(take, "Could not take back notice").stdout };
  }

  async function flush(items, before, after, options) {
    const results = [];
    for (const item of queuedForIdle(items, before, after)) results.push(await attempt(item, options));
    return results;
  }

  return { attempt, retry, observe, reconcile, flush, noticeFolder: notices.folder };
}
