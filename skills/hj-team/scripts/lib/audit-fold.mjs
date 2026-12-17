/**
 * Incremental byte-offset fold accumulator for hj-team meta-audit.
 * Reads ONLY newly appended bytes `[evOffset, fileSize)` from `events.jsonl`
 * so active multi-MB runs update in O(delta bytes) with bit-for-bit parity.
 */
import { open } from 'node:fs/promises';
import { createIntegrityFold, foldIntegrityEvent } from './audit-integrity.mjs';

export const AUDIT_FOLD_VERSION = 1;

function parseIsoMs(ts) {
  if (!ts) return null;
  const n = Date.parse(ts);
  return Number.isFinite(n) ? n : null;
}

function median(arr) {
  if (!arr.length) return null;
  const s = [...arr].sort((a, b) => a - b);
  const mid = Math.floor(s.length / 2);
  return Number((s.length % 2 ? s[mid] : (s[mid - 1] + s[mid]) / 2).toFixed(1));
}

function p90(arr) {
  if (!arr.length) return null;
  const s = [...arr].sort((a, b) => a - b);
  return Number(s[Math.min(s.length - 1, Math.floor(s.length * 0.9))].toFixed(1));
}

export async function readAppendedEvents(eventsPath, fromOffset) {
  let fh;
  try {
    fh = await open(eventsPath, 'r');
    const st = await fh.stat();
    const start = Number.isInteger(fromOffset) && fromOffset > 0 && fromOffset <= st.size ? fromOffset : 0;
    const len = st.size - start;
    if (len <= 0) return { events: [], nextOffset: start, fileSize: st.size, reset: fromOffset > st.size };
    const buf = Buffer.allocUnsafe(len);
    let totalRead = 0;
    while (totalRead < len) {
      const { bytesRead } = await fh.read(buf, totalRead, len - totalRead, start + totalRead);
      if (bytesRead <= 0) break;
      totalRead += bytesRead;
    }
    const slice = buf.subarray(0, totalRead);
    // Advance nextOffset only up to the last complete newline so partial trailing writes re-read cleanly.
    const lastNl = slice.lastIndexOf(0x0a);
    const completeEnd = lastNl >= 0 ? lastNl + 1 : 0;
    const text = slice.subarray(0, completeEnd).toString('utf8');
    const events = [];
    for (const line of text.split('\n')) {
      const trimmed = line.trim();
      if (!trimmed) continue;
      try { events.push(JSON.parse(trimmed)); } catch { /* ignore corrupt line */ }
    }
    // Also parse a trailing non-newline line for current audit without advancing offset past it
    let trailingEvents = [];
    if (completeEnd < totalRead) {
      const tail = slice.subarray(completeEnd).toString('utf8').trim();
      if (tail) {
        try { trailingEvents.push(JSON.parse(tail)); } catch { /* ignore partial */ }
      }
    }
    return {
      events,
      trailingEvents,
      nextOffset: start + completeEnd,
      fileSize: st.size,
      reset: start === 0 && fromOffset > 0,
    };
  } catch {
    return { events: [], trailingEvents: [], nextOffset: 0, fileSize: 0, reset: false };
  } finally {
    await fh?.close().catch(() => {});
  }
}

export function createAuditFold(presetKey) {
  return {
    version: AUDIT_FOLD_VERSION,
    presetKey,
    evOffset: 0,
    eventCount: 0,
    firstEventTs: null,
    poInboxCount: 0,
    fyiOnlyPoInboxCount: 0,
    inboxCopies: {}, // noticeKey -> 1
    poDeliveries: [], // [{ tsMs, noticeKey|null }] kept bounded when safe, exact total via poDeliveriesDropped
    poDeliveriesDropped: 0,
    observedR1: {}, // sliceId -> 1
    workerDefaultHandoffToPo: 0,
    chatterEligibleCount: 0,
    peerChatCount: 0,
    collisionChatCount: 0,
    ackChatCount: 0,
    nonQueuedNewHandoffs: 0,
    missingBaseTree: 0,
    verifierGroups: {}, // key -> { readyAt, ready:[], pending:[], latest:{}, reviews:[], settlement }
    verifierStats: {}, // role -> { pass, fail, latenciesSec:[] }
    integrity: createIntegrityFold(),
  };
}

export function foldAuditEvent(fold, e, helpers) {
  const {
    FYI_ONLY_KINDS,
    BOOKKEEPING_KINDS,
    COLLISION_RE,
    ACK_RE,
    MAX_ACK_CHARS,
    stripCodeAndPaths,
    isWriter,
    isReadOnlyTarget,
  } = helpers;

  const idx = fold.eventCount;
  fold.eventCount++;
  const tsMs = parseIsoMs(e.ts);
  if (fold.firstEventTs === null && tsMs !== null) {
    fold.firstEventTs = e.ts;
  }

  // 1. PO inbox & deliveries
  const noticeKey = (settled, slice, round) => `${settled ? 'settled' : 'ready'}:${slice}:${round}`;
  if (e.kind === 'po-inbox') {
    fold.poInboxCount++;
    if (FYI_ONLY_KINDS.has(e.item?.kind)) fold.fyiOnlyPoInboxCount++;
    if (e.item?.slice && e.item.round && /^(ready-fyi|settled-pass|settled-fail)$/.test(e.item.kind)) {
      fold.inboxCopies[noticeKey(e.item.kind !== 'ready-fyi', e.item.slice, e.item.round)] = 1;
    }
  } else if (e.kind === 'po-inbox-clear' || e.to === 'parent') {
    if (!e.queuedPoInbox) {
      const candidateCopyKey = (e.kind === 'result' && (e.settled === true || Array.isArray(e.verifiers)))
        ? noticeKey(e.settled === true, e.slice, e.round)
        : null;
      if (!candidateCopyKey || !fold.inboxCopies[candidateCopyKey]) {
        fold.poDeliveries.push({ tsMs, k: candidateCopyKey });
      }
    }
  }
  if (e.settled === true && e.round === 1 && e.slice) {
    fold.observedR1[e.slice] = 1;
  }
  if (e.to === 'parent' && e.from !== 'system' && e.kind === 'handoff') {
    fold.workerDefaultHandoffToPo++;
  }

  // 2. Peer / collision / ack chatter
  if (!BOOKKEEPING_KINDS.has(e.kind)) {
    fold.chatterEligibleCount++;
    const raw = String(e.summary ?? '').trim();
    const isSelf = Boolean(e.from && e.from === e.to);
    if (!isSelf && isWriter(e.from) && isWriter(e.to)) fold.peerChatCount++;
    const isLooperReport = e.kind === 'report' && (e.from === 'looper' || String(e.from ?? '').startsWith('looper-'));
    if (!isLooperReport && COLLISION_RE.test(stripCodeAndPaths(raw))) fold.collisionChatCount++;
    if (raw.length > 0 && raw.length <= MAX_ACK_CHARS && ACK_RE.test(raw)) fold.ackChatCount++;
  }

  // 3. Verifier rounds
  if (e.slice && (e.kind === 'ready' || e.kind === 'review' || e.settled)) {
    const key = `${e.slice}:r${e.round ?? 1}`;
    let g = fold.verifierGroups[key];
    if (!g) {
      g = { readyAt: null, ready: [], pending: [], latest: {}, reviews: [], settlement: null };
      fold.verifierGroups[key] = g;
    }
    if (e.kind === 'ready') {
      if (g.readyAt === null) g.readyAt = tsMs;
      if (!g.settlement && e.to && e.to !== 'parent') {
        if (!g.ready.includes(e.to)) g.ready.push(e.to);
        for (const role of e.pendingStage2Verifiers ?? []) {
          if (!g.pending.includes(role)) g.pending.push(role);
        }
        const pi = g.pending.indexOf(e.to);
        if (pi !== -1) g.pending.splice(pi, 1);
      }
    } else if (e.kind === 'review' && e.verdict && e.from) {
      let st = fold.verifierStats[e.from];
      if (!st) {
        st = { pass: 0, fail: 0, latenciesSec: [] };
        fold.verifierStats[e.from] = st;
      }
      if (e.verdict === 'fail') st.fail++;
      else st.pass++;
      if (g.readyAt !== null && tsMs !== null && tsMs >= g.readyAt && tsMs - g.readyAt <= 7200_000) {
        st.latenciesSec.push((tsMs - g.readyAt) / 1000);
      }
      if (!g.settlement) {
        g.latest[e.from] = e.verdict;
        g.reviews.push(e.from);
      }
    } else if (e.settled === true) {
      if (!g.settlement) {
        g.settlement = {
          verdicts: e.verdicts ?? null,
          skippedStage2Verifiers: e.skippedStage2Verifiers ?? null,
        };
      }
    }
  }

  // 4. BaseTree missing rate
  if (e.kind === 'handoff' && e.from === 'parent' && e.slice && e.accept
    && !e.queued && !e.dequeued && !e.waitingDeps && !isReadOnlyTarget(e.to)) {
    fold.nonQueuedNewHandoffs++;
    if (!e.tree) fold.missingBaseTree++;
  }

  // 5. Verification integrity
  foldIntegrityEvent(fold.integrity, e, idx);
}

export function finalizeVerifierRoundsFromFold(fold) {
  const stats = new Map();
  for (const [role, st] of Object.entries(fold.verifierStats)) {
    stats.set(role, {
      pass: st.pass,
      fail: st.fail,
      latenciesSec: st.latenciesSec,
      comparableRounds: 0,
      soloFailCount: 0,
      soloReviewFailCount: 0,
      earlyStage2BlockCount: 0,
      unsettledCount: 0,
    });
  }
  const verifierRounds = {
    comparableRounds: 0,
    soloFailCount: 0,
    soloReviewRounds: 0,
    pendingStage2Rounds: 0,
    unsettledRounds: 0,
  };
  for (const g of Object.values(fold.verifierGroups)) {
    if (!g.settlement) {
      if (g.reviews.length) verifierRounds.unsettledRounds++;
      for (const role of g.reviews) {
        if (stats.has(role)) stats.get(role).unsettledCount++;
      }
      continue;
    }
    const votes = g.settlement.verdicts ?? {};
    const roles = Object.keys(votes);
    const fails = roles.filter(role => votes[role] === 'fail');
    if (!roles.length || g.settlement.skippedStage2Verifiers?.length) continue;
    const solo = fails.length === 1 && roles.every(role => role === fails[0] || votes[role] === 'pass');
    if (g.pending.length) {
      verifierRounds.pendingStage2Rounds++;
      if (solo && stats.has(fails[0])) stats.get(fails[0]).earlyStage2BlockCount++;
      continue;
    }
    if (roles.length === 1) {
      verifierRounds.soloReviewRounds++;
      if (fails.length && stats.has(fails[0])) stats.get(fails[0]).soloReviewFailCount++;
      continue;
    }
    const readySet = new Set(g.ready);
    if (readySet.size !== roles.length
      || !roles.every(role => readySet.has(role) && g.latest[role] === votes[role])) continue;
    verifierRounds.comparableRounds++;
    for (const role of roles) stats.get(role).comparableRounds++;
    if (solo) {
      verifierRounds.soloFailCount++;
      stats.get(fails[0]).soloFailCount++;
    }
  }
  const verifiers = [...stats].map(([role, { latenciesSec, ...st }]) => {
    const total = st.pass + st.fail;
    return {
      role,
      total,
      ...st,
      soloFailCount: st.comparableRounds ? st.soloFailCount : null,
      catchRatePct: Number(((st.fail * 100) / total).toFixed(1)),
      medianSec: median(latenciesSec),
      p90Sec: p90(latenciesSec),
    };
  }).sort((a, b) => a.catchRatePct - b.catchRatePct);
  return { verifiers, verifierRounds };
}

export function eventTouchesSlices(e) {
  if (!e || typeof e !== 'object') return false;
  if (e.slice) return true;
  return ['handoff', 'ready', 'review', 'result', 'close', 'reopen', 'waive', 'waive-clear'].includes(e.kind);
}

export function slimSliceViews(views) {
  return (views?.slices ?? []).map(s => ({
    id: s.id,
    owner: s.owner ?? null,
    round: s.round ?? 0,
    phase: s.phase ?? null,
    outcome: s.outcome ?? null,
    settledRound: s.settledRound ?? null,
    verifiers: s.verifiers ?? [],
    cumulativeChangedFiles: s.cumulativeChangedFiles ?? [],
    changedFiles: s.changedFiles ?? [],
    createdAt: s.createdAt ?? null,
    updatedAt: s.updatedAt ?? null,
    goal: s.goal ?? null,
    accept: s.accept ?? null,
  }));
}
