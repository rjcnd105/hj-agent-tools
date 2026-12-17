import { sha256 } from './core.mjs';

export const CLAIM_MS = 60_000;

export function recipientOf(terminal) {
  if (!terminal?.address || !Number.isSafeInteger(terminal.created_ms)) return null;
  const { address, machine = null, created_ms, name = null } = terminal;
  return { address, machine, created_ms, name };
}

export function sameRecipient(a, b) {
  return Boolean(a && b && a.address === b.address && a.created_ms === b.created_ms &&
    (a.machine ?? null) === (b.machine ?? null));
}

export function revision(item) {
  return sha256(JSON.stringify([item.summary, item.options.map(o => [o.id, o.label])])).slice(0, 16);
}

// A human-resolve is an answer, NOT a transport receipt. Replay by answer ID,
// not by H number: a late receipt must never close the replacement.
export function deliveryRecords(events) {
  const records = new Map();
  for (const e of events) {
    if (!e.deliveryId) continue;
    if (e.kind === 'human-resolve') {
      const old = records.get(e.replaces);
      if (old) old.comment.resolved = true;
      records.set(e.deliveryId, {
        state: e.viaAgent ? 'delivered' : 'unclaimed', recipient: null,
        token: null, route: null, claimed_ms: null,
        comment: { exists: true, outdated: false, resolved: Boolean(e.viaAgent || e.dismissed) },
      });
    } else if (e.kind === 'human-delivery') {
      const r = records.get(e.deliveryId);
      if (!r) continue;
      switch (e.op) {
        case 'claim':
          Object.assign(r, { state: 'claimed', token: e.token, route: e.route ?? null, recipient: e.recipient ?? null, claimed_ms: Date.parse(e.ts) });
          break;
        case 'refresh': r.claimed_ms = Date.parse(e.ts); break;
        case 'release': Object.assign(r, { state: 'unclaimed', recipient: null, token: null, route: null, claimed_ms: null }); break;
        case 'sent': r.state = 'sent'; break;
        case 'delivered': r.state = 'delivered'; break;
        case 'applied':
        case 'ack':
          if (e.op === 'applied') r.applied = true;
          r.comment.resolved = true;
          r.state = 'delivered';
          break;
      }
    }
  }
  for (const r of records.values()) updateAge(r);
  return records;
}

export function updateAge(record) {
  record.age_ms = record.claimed_ms == null ? null : Math.max(0, Date.now() - record.claimed_ms);
}

export function deliveryStatus(events, id) {
  return deliveryRecords(events).get(id) ?? {
    recipient: null, age_ms: null,
    state: 'unclaimed', token: null, route: null, claimed_ms: null,
    comment: { exists: false, outdated: false, resolved: false },
  };
}

export function recommendation(item) {
  if (!item.recommend) return null;
  const [id, why] = item.recommend.split(/\s+(?:—|--|::)\s+(.+)/);
  const option = item.options?.find(o => o.id.toLowerCase() === id.toLowerCase());
  return { id: option?.id ?? id, why: item.why || why || null };
}

export function humanCard(runId, meta, item, records) {
  const run = runId === 'inbox' ? null : runId;
  const parent = item.parent ?? meta?.parent ?? null;
  const slice = item.slice ?? null;
  const recipient = item.recipient ?? null;
  if (item.link) {
    return { id: runId + '.' + item.id, link: item.link, state: item.dismissed ? 'dismissed' : item.resolved ? 'done' : 'open', run, slice, parent, recipient };
  }
  const delivery = item.dismissed ? null : records.get(item.deliveryId) ?? null;
  const answer = item.resolved ? {
    choice: item.choice, text: item.resolution, at_ms: Date.parse(item.resolvedAt) || 0, by: item.resolvedBy,
    delivery_id: item.deliveryId ?? null, delivery,
  } : null;
  const state = !answer ? 'open' : item.dismissed ? 'dismissed' : !delivery || delivery.state === 'delivered' ? 'done' : 'answered';
  return {
    v: 1, key: 'hc:' + runId + ':' + item.id, owner: 'hj-team',
    kind: item.category === 'decision' ? 'decision' : 'action', category: item.category, state,
    rev: revision(item), question: item.summary, context: item.context ?? item.action,
    options: item.options.map(({ id, label, detail = null, gain = null, cost = null, next = null, revert = null }) =>
      ({ id, label, summary: detail, gain, cost, next, revert })),
    recommend: recommendation(item),
    while_pending: item.whilePending ?? 'hold', proceed_with: item.proceedWith ?? null,
    defer: item.impact ? { when: null, what: item.impact } : null,
    reason: item.reason ?? null, importance: item.importance,
    source: { run, slice, project_root: item.projectRoot ?? meta?.projectRoot ?? null, parent, from: item.from },
    recipient,
    report: item.report ? { id: item.report, block: null, title: null, version: null } : null,
    url: item.url, artifact: item.artifact,
    created_ms: Date.parse(item.createdAt) || 0, updated_ms: Date.parse(item.updatedAt) || 0, answer, linked: [],
  };
}
