// Meta-Cognitive Self-Audit & Retrospective Engine for hj-team (`meta-audit` / `meta-retro`).
// Continuously evaluates live/completed runs AND Hindsight memory telemetry with ZERO LLM tokens,
// produces a 0..100 Meta-Health score, surfaces actionable `[Meta-Health Alert]` prescriptions
// into `po-brief` / `board`, and renders a local retrospective (lessons reach Hindsight through the PO session retain).

import { existsSync } from 'node:fs';
import { mkdir, open, readFile, readdir, rename, stat, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { FYI_ONLY_KINDS, blackboardViews, isExcludedDiffPath, loadBlackboard } from './blackboard.mjs';
import {
  AUDIT_FOLD_VERSION,
  createAuditFold,
  eventTouchesSlices,
  finalizeVerifierRoundsFromFold,
  foldAuditEvent,
  readAppendedEvents,
  slimSliceViews,
} from './lib/audit-fold.mjs';
import {
  evaluateItem3RolloutHealth,
  finalizeIntegrityFold,
  resolveItem3Mode,
} from './lib/audit-integrity.mjs';
import { readSimLedger } from './lib/sim-ledger.mjs';

const AUDIT_SCHEMA_VERSION = 12;

const BOOKKEEPING_KINDS = new Set([
  'ready', 'review', 'close', 'user-reject', 'mailbox-put', 'mailbox-clear', 'po-inbox', 'po-inbox-clear',
  'fact-add', 'fact-clear', 'waive-add', 'waive-clear', 'decision-log', 'human-add', 'human-resolve',
]);
const COLLISION_RE = /\b(shared (?:tree|checkout|file|state|worktree|build)|(?:file|cargo) lock|lock contention|compile break|blocked by|other slice|external failure|waiver|golden|rustfmt|hunk conflict|not touching|my \S+ scope|write-set overlap|file overlap|collision|pre-existing|owned by)\b/i;
const ACK_RE = /\b(acknowledged|ack|thanks|thank you|confirmed|got it|will do|understood|noted|standing by)\b/i;
const MAX_ACK_CHARS = 80;

function stripCodeAndPaths(text) {
  return String(text ?? '')
    .replace(/`[^`]*`/g, ' ')
    .replace(/(?:^|[\s([{"'])[\w.~-]+\/[\w./-]+/g, ' ');
}

function median(arr) {
  if (!arr.length) return null;
  const s = [...arr].sort((a, b) => a - b);
  return Number(s[Math.floor(s.length / 2)].toFixed(1));
}

function p90(arr) {
  if (!arr.length) return null;
  const s = [...arr].sort((a, b) => a - b);
  return Number(s[Math.min(s.length - 1, Math.floor(s.length * 0.9))].toFixed(1));
}

function parseIsoMs(ts) {
  if (!ts) return null;
  const n = Date.parse(ts);
  return Number.isFinite(n) ? n : null;
}

async function readTailUtf8(filePath, maxBytes = 131_072) {
  let fh;
  try {
    fh = await open(filePath, 'r');
    const st = await fh.stat();
    if (!st.size) return '';
    const size = Math.min(st.size, maxBytes);
    const offset = st.size - size;
    const buf = Buffer.allocUnsafe(size);
    const { bytesRead } = await fh.read(buf, 0, size, offset);
    let text = buf.subarray(0, bytesRead).toString('utf8');
    if (offset > 0) {
      const nl = text.indexOf('\n');
      text = nl === -1 ? '' : text.slice(nl + 1);
    }
    return text;
  } catch {
    return '';
  } finally {
    await fh?.close().catch(() => {});
  }
}

async function readFirstLineTs(eventsPath) {
  let fh;
  try {
    fh = await open(eventsPath, 'r');
    const buf = Buffer.allocUnsafe(2048);
    const { bytesRead } = await fh.read(buf, 0, buf.length, 0);
    if (!bytesRead) return null;
    const head = buf.subarray(0, bytesRead).toString('utf8');
    const line = head.split('\n')[0]?.trim();
    if (!line) return null;
    const ev = JSON.parse(line);
    return parseIsoMs(ev?.ts) !== null ? ev.ts : null;
  } catch {
    return null;
  } finally {
    await fh?.close().catch(() => {});
  }
}

// Audit Hindsight runtime health (config, diag.jsonl, usage.jsonl, plugin.log, _tools.md).
export async function auditHindsightHealth({
  home = homedir(),
  projectRoot = null,
  presetsDir = join(home, '.herdr', 'hj-team'),
} = {}) {
  const cfgPath = join(home, '.hindsight', 'coding-agent.json');
  const logDir = join(home, '.hindsight', 'coding-agents-logs');
  const toolsPath = join(presetsDir, '_tools.md');

  const [cfg, toolsText, diagRaw, usageRaw, pluginRaw] = await Promise.all([
    readFile(cfgPath, 'utf8').then(JSON.parse).catch(() => null),
    readFile(toolsPath, 'utf8').catch(() => ''),
    readTailUtf8(join(logDir, 'diag.jsonl'), 196_608),
    readTailUtf8(join(logDir, 'usage.jsonl'), 262_144),
    readTailUtf8(join(logDir, 'plugin.log'), 131_072),
  ]);

  const diagRows = diagRaw.trim().split('\n').filter(Boolean).slice(-400).flatMap(l => { try { return [JSON.parse(l)]; } catch { return []; } });
  const usageRows = usageRaw.trim().split('\n').filter(Boolean).slice(-1000).flatMap(l => { try { return [JSON.parse(l)]; } catch { return []; } });
  const pluginLines = pluginRaw.trim().split('\n').filter(Boolean).slice(-200);

  const retainRows = diagRows.filter(r => r.event === 'retain_ok');
  const recallOk = diagRows.filter(r => r.event === 'inject_recall');
  const recallFail = diagRows.filter(r => r.event === 'inject_recall_failed');
  const pagesZero = diagRows.filter(r => r.event === 'pages_ok' && r.count === 0);
  const injectOk = diagRows.filter(r => r.event === 'inject_ok');

  const filepathRecallQueries = pluginLines.filter(l => /reflect goal.*Read \/Users\/|reflect goal.*hj-team\/runs\//i.test(l)).length;
  const totalRecallLines = pluginLines.filter(l => /reflect goal/.test(l)).length;

  const credited = usageRows.filter(r => r.credited).length;
  const mcpCalled = usageRows.filter(r => Array.isArray(r.calls) && r.calls.length > 0).length;
  const ingestCalls = usageRows.reduce((acc, r) => acc + (r.calls ?? []).filter(c => (c?.tool ?? c?.name ?? c) === 'hindsight_ingest_document').length, 0);

  const mappedBank = projectRoot && cfg?.mapPathToBank
    ? Object.entries(cfg.mapPathToBank)
      .filter(([p]) => projectRoot === p || projectRoot.startsWith(`${p}/`))
      .sort((a, b) => b[0].length - a[0].length)[0]?.[1] ?? null
    : null;
  const noPagesMode = Boolean(cfg && (cfg.pageTriggerType === 'manual' || (cfg.toolGuideExtra ?? '').includes('keeps no pages')));
  const toolsContradictsNoPages = noPagesMode && toolsText.split('\n').some(line =>
    /hindsight_list_pages|hindsight_search_pages/.test(line)
    && !/(호출하지\s*않|쓰지\s*않|사용하지\s*않|skip|do\s+not|don't|never)/i.test(line),
  );

  const findings = [];
  let penalty = 0;

  if (filepathRecallQueries > 0) {
    penalty += 18;
    findings.push({
      id: 'hindsight-filepath-recall',
      severity: 'high',
      metric: `${filepathRecallQueries}/${totalRecallLines} recent recall queries targeted brief filepaths ("Read /Users/.../briefs/...")`,
      fix: 'Keep workers on `--hindsight-workers off` (default for new runs; live run: `hj-team tune <runId> --hindsight-workers off`, applied on the next refresh/spawn) or `read` with a semantic-first kickoff (`Task: <task> — Read <brief>`)',
    });
  }
  if (retainRows.length >= 60) {
    penalty += 15;
    findings.push({
      id: 'hindsight-worker-retain-spam',
      severity: 'high',
      metric: `${retainRows.length}/${diagRows.length} recent diag ops are retain_ok (median ${median(retainRows.map(r => r.ms).filter(Number.isFinite))}ms) — sub-workers pollute long-term repo bank with slice chatter`,
      fix: 'Keep workers on `--hindsight-workers off|read` (`HINDSIGHT_RETAIN_SESSIONS=0`; default for new runs, `hj-team tune <runId> --hindsight-workers off` + refresh for a live one); durable lessons reach Hindsight through the PO session retain',
    });
  }
  if (recallFail.length >= 2) {
    penalty += 10;
    findings.push({
      id: 'hindsight-recall-timeouts',
      severity: 'medium',
      metric: `${recallFail.length}/${recallOk.length + recallFail.length} autoInject recalls hit timeout (median success ${median(recallOk.map(r => r.ms).filter(Number.isFinite))}ms)`,
      fix: 'Several workers recalling one bank at launch is the usual cause: keep workers on `--hindsight-workers off` (`HINDSIGHT_DISABLED=1`); raise `injectTimeoutMs` in hindsight.nix only if a lone session still times out',
    });
  }
  if (toolsContradictsNoPages) {
    penalty += 8;
    findings.push({
      id: 'hindsight-tools-contradiction',
      severity: 'medium',
      metric: '_tools.md instructs agents to call hindsight_list_pages/hindsight_search_pages, but coding-agent.json runs no-pages mode (pagesCount=0)',
      fix: 'Update _tools.md to point run-local queries to `hj-team board` and past failures/decisions to one focused `hindsight_reflect(query)`',
    });
  }
  // Informational only: with recall-only injection a low credit rate is the expected steady state, and the
  // old remedy (manual document ingestion) is no longer allowed, so this carries no penalty.
  if (usageRows.length >= 100 && (credited / usageRows.length) < 0.01) {
    findings.push({
      id: 'hindsight-low-roi',
      severity: 'low',
      metric: `Low memory ROI: ${credited}/${usageRows.length} credited (${((credited * 100) / usageRows.length).toFixed(2)}%), ${mcpCalled} MCP turns`,
      fix: 'Nothing to do per run beyond `--hindsight-workers off` on workers; whether recall injection stays on is a hindsight.nix `autoInject` decision',
    });
  }
  if (projectRoot && cfg && !mappedBank && cfg.autoSeed === false) {
    findings.push({
      id: 'hindsight-unmapped-unseeded-bank',
      severity: 'low',
      metric: `Project ${projectRoot} has no mapPathToBank entry and autoSeed=false (dynamic bank relies solely on uncurated chat retains, 0 gitlog/pages)`,
      fix: 'Add an explicit `mapPathToBank` entry for this project in hindsight.nix so clones and subdirectories share one bank',
    });
  }

  return {
    present: Boolean(cfg),
    apiUrl: cfg?.apiUrl ?? null,
    autoInject: cfg?.autoInject ?? null,
    noPagesMode,
    mappedBank,
    metrics: {
      sampleDiagEntries: diagRows.length,
      retainOkCount: retainRows.length,
      retainMedianMs: median(retainRows.map(r => r.ms).filter(Number.isFinite)),
      recallOkCount: recallOk.length,
      recallTimeoutCount: recallFail.length,
      recallMedianMs: median(recallOk.map(r => r.ms).filter(Number.isFinite)),
      pagesZeroCount: pagesZero.length,
      injectAvgChars: injectOk.length ? Math.round(injectOk.reduce((a, r) => a + (r.chars ?? 0), 0) / injectOk.length) : 0,
      filepathRecallQueries,
      usageTurnsSampled: usageRows.length,
      creditedTurns: credited,
      creditedPct: usageRows.length ? Number(((credited * 100) / usageRows.length).toFixed(2)) : 0,
      mcpTurns: mcpCalled,
      ingestDocCalls: ingestCalls,
    },
    penalty,
    findings,
  };
}

export function summarizeVerifierRounds(events) {
  const groups = new Map();
  const stats = new Map();
  const verifierRounds = {
    comparableRounds: 0, soloFailCount: 0, soloReviewRounds: 0, pendingStage2Rounds: 0, unsettledRounds: 0,
  };
  for (const e of events) {
    if (!e.slice || !(e.kind === 'ready' || e.kind === 'review' || e.settled)) continue;
    const key = `${e.slice}:r${e.round ?? 1}`;
    if (!groups.has(key)) groups.set(key, {
      readyAt: null, ready: new Set(), pending: new Set(), latest: new Map(), reviews: [], settlement: null,
    });
    const g = groups.get(key);
    if (e.kind === 'ready') {
      g.readyAt ??= parseIsoMs(e.ts);
      if (!g.settlement && e.to && e.to !== 'parent') {
        g.ready.add(e.to);
        for (const role of e.pendingStage2Verifiers ?? []) g.pending.add(role);
        g.pending.delete(e.to);
      }
    } else if (e.kind === 'review' && e.verdict && e.from) {
      // Historical rates and latency include resubmissions and late reviews.
      if (!stats.has(e.from)) stats.set(e.from, {
        pass: 0, fail: 0, latenciesSec: [], comparableRounds: 0, soloFailCount: 0,
        soloReviewFailCount: 0, earlyStage2BlockCount: 0, unsettledCount: 0,
      });
      const st = stats.get(e.from);
      if (e.verdict === 'fail') st.fail++;
      else st.pass++;
      const vt = parseIsoMs(e.ts);
      if (g.readyAt !== null && vt !== null && vt >= g.readyAt && vt - g.readyAt <= 7200_000) {
        st.latenciesSec.push((vt - g.readyAt) / 1000);
      }
      if (!g.settlement) {
        g.latest.set(e.from, e.verdict);
        g.reviews.push(e.from);
      }
    } else if (e.settled === true) {
      g.settlement ??= e;
    }
  }

  for (const g of groups.values()) {
    if (!g.settlement) {
      if (g.reviews.length) verifierRounds.unsettledRounds++;
      for (const role of g.reviews) stats.get(role).unsettledCount++;
      continue;
    }
    const votes = g.settlement.verdicts ?? {};
    const roles = Object.keys(votes);
    const fails = roles.filter(role => votes[role] === 'fail');
    // A skipped Stage 2 never received ready, so its roles still appear pending.
    if (!roles.length || g.settlement.skippedStage2Verifiers?.length) continue;
    const solo = fails.length === 1 && roles.every(role => role === fails[0] || votes[role] === 'pass');
    if (g.pending.size) {
      verifierRounds.pendingStage2Rounds++;
      if (solo && stats.has(fails[0])) stats.get(fails[0]).earlyStage2BlockCount++;
      continue;
    }
    if (roles.length === 1) {
      verifierRounds.soloReviewRounds++;
      if (fails.length && stats.has(fails[0])) stats.get(fails[0]).soloReviewFailCount++;
      continue;
    }
    if (g.ready.size !== roles.length
      || !roles.every(role => g.ready.has(role) && g.latest.get(role) === votes[role])) continue;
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
      role, total, ...st,
      soloFailCount: st.comparableRounds ? st.soloFailCount : null,
      catchRatePct: Number(((st.fail * 100) / total).toFixed(1)),
      medianSec: median(latenciesSec),
      p90Sec: p90(latenciesSec),
    };
  }).sort((a, b) => a.catchRatePct - b.catchRatePct);
  return { verifiers, verifierRounds };
}

export function formatVerifierMetrics(v) {
  const solo = v.comparableRounds ? `${v.soloFailCount}/${v.comparableRounds}` : 'n/a';
  return `Solo FAIL ${solo}, single-review FAIL ${v.soloReviewFailCount}, Stage 2 early blocks ${v.earlyStage2BlockCount}, unsettled reviews ${v.unsettledCount}`
    + ` · ${v.fail}/${v.total} fail (${v.catchRatePct}%), median ${v.medianSec ?? '-'}s, p90 ${v.p90Sec ?? '-'}s`;
}

// Meta-Audit a specific hj-team run (plus Hindsight health).
// Caches audit result by (events.jsonl size/mtime + diag.jsonl size) so `po-brief` drops from ~1s to ~40ms!
export async function auditRunMeta(runDir, {
  runId,
  meta = null,
  preset = null,
  includeHindsight = true,
  home = homedir(),
  presetsDir = join(home, '.herdr', 'hj-team'),
  useCache = true,
  maxStaleMs = 0,
} = {}) {
  const eventsPath = join(runDir, 'events.jsonl');
  const cachePath = join(runDir, 'meta-audit-cache.json');
  const item3Mode = resolveItem3Mode();
  const slotKey = includeHindsight ? 'withHs' : 'noHs';
  const [evSt, diagSt, hsCfgSt, cgSt, cachedDisk] = await Promise.all([
    stat(eventsPath).catch(() => null),
    includeHindsight
      ? stat(join(home, '.hindsight', 'coding-agents-logs', 'diag.jsonl')).catch(() => null)
      : Promise.resolve(null),
    includeHindsight
      ? stat(join(home, '.hindsight', 'coding-agent.json')).catch(() => null)
      : Promise.resolve(null),
    meta?.projectRoot ? stat(join(meta.projectRoot, '.codegraph')).catch(() => null) : Promise.resolve(null),
    useCache ? readFile(cachePath, 'utf8').then(JSON.parse).catch(() => null) : Promise.resolve(null),
  ]);
  const cacheKey = [
    `v${AUDIT_SCHEMA_VERSION}`,
    `i3:${item3Mode}`,
    meta?.createdAt ?? '',
    evSt?.size ?? 0,
    Math.trunc(evSt?.mtimeMs ?? 0),
    meta?.projectRoot ?? '',
    preset ? '1' : '0',
    cgSt ? '1' : '0',
    includeHindsight
      ? `${diagSt?.size ?? 0}:${Math.trunc((diagSt?.mtimeMs ?? 0) / 10000)}:${Math.trunc(hsCfgSt?.mtimeMs ?? 0)}`
      : 'noh',
  ].join(':');
  const cachedSlots = cachedDisk?.slots ?? (cachedDisk?.cacheKey ? { [cachedDisk.cacheKey.endsWith(':noh') ? 'noHs' : 'withHs']: cachedDisk } : {});
  const cachedSlot = cachedSlots[slotKey] ?? null;
  if (useCache && evSt && cachedSlot && runId && cachedSlot.audit?.runId === runId) {
    const exactMatch = cachedSlot.cacheKey === cacheKey;
    const withinTtl = cachedSlot.schemaVersion === AUDIT_SCHEMA_VERSION
      && cachedSlot.item3Mode === item3Mode
      && (cachedSlot.createdAt ?? '') === (meta?.createdAt ?? '')
      && cachedSlot.evSize === evSt.size
      && maxStaleMs > 0
      && Number.isFinite(cachedSlot.savedAt)
      && (Date.now() - cachedSlot.savedAt) <= maxStaleMs;
    if (exactMatch || withinTtl) {
      return cachedSlot.audit;
    }
  }
  const prevDiffCache = cachedDisk?.diffCache && typeof cachedDisk.diffCache === 'object' ? cachedDisk.diffCache : {};
  const nextDiffCache = {};

  const writerRoleIds = new Set(
    (preset?.roles ?? []).filter(r => !r.readOnly && !r.verify).map(r => r.id),
  );
  const readOnlyRoleIds = new Set((preset?.roles ?? []).filter(r => r.readOnly).map(r => r.id));
  const presetKey = `${[...writerRoleIds].sort().join(',')}|${[...readOnlyRoleIds].sort().join(',')}`;
  const isWriter = id => {
    if (!id || id === 'parent' || id === 'system') return false;
    if (writerRoleIds.has(id)) return true;
    const base = id.replace(/-\d+$/, '');
    return writerRoleIds.has(base) || id.startsWith('dev') || id === 'perf-bench';
  };
  const isReadOnlyTarget = id => readOnlyRoleIds.has(id) || readOnlyRoleIds.has(String(id ?? '').replace(/-\d+$/, ''));
  const foldHelpers = {
    FYI_ONLY_KINDS,
    BOOKKEEPING_KINDS,
    COLLISION_RE,
    ACK_RE,
    MAX_ACK_CHARS,
    stripCodeAndPaths,
    isWriter,
    isReadOnlyTarget,
  };

  // Incremental byte-offset fold: reuse cached fold when events.jsonl only grew.
  const prevFold = useCache
    && cachedDisk?.fold?.version === AUDIT_FOLD_VERSION
    && cachedDisk?.fold?.presetKey === presetKey
    && evSt
    && cachedDisk.fold.evOffset <= evSt.size
    ? cachedDisk.fold
    : null;

  const fromOffset = prevFold ? prevFold.evOffset : 0;
  const delta = await readAppendedEvents(eventsPath, fromOffset);
  const fold = (prevFold && !delta.reset) ? prevFold : createAuditFold(presetKey);
  for (const e of delta.events) foldAuditEvent(fold, e, foldHelpers);
  fold.evOffset = delta.nextOffset;

  let activeFold = fold;
  if (delta.trailingEvents?.length) {
    activeFold = structuredClone(fold);
    for (const e of delta.trailingEvents) foldAuditEvent(activeFold, e, foldHelpers);
  }

  const allDeltaEvents = [...delta.events, ...(delta.trailingEvents ?? [])];
  const needSliceReload = !prevFold || delta.reset || !Array.isArray(cachedDisk?.slimSlices)
    || allDeltaEvents.some(eventTouchesSlices);
  let viewsSlices;
  if (needSliceReload) {
    const loaded = await loadBlackboard(runDir, { runId, hasParent: meta?.parent !== null, persist: false });
    viewsSlices = slimSliceViews(blackboardViews(loaded.state));
  } else {
    viewsSlices = cachedDisk.slimSlices;
  }
  const views = { slices: viewsSlices };

  // 1. PO queue pressure, FYI-only ratio, & first-pass yield
  const poDeliveriesFiltered = activeFold.poDeliveries.filter(d => !d.k || !activeFold.inboxCopies[d.k]);
  const poDeliveriesCount = activeFold.poDeliveriesDropped + poDeliveriesFiltered.length;
  const recentToParent = poDeliveriesFiltered.slice(-120);
  const poInboxCount = activeFold.poInboxCount;
  const fyiOnlyPoInboxCount = activeFold.fyiOnlyPoInboxCount;
  const fyiOnlyPoInboxPct = poInboxCount ? Number(((fyiOnlyPoInboxCount * 100) / poInboxCount).toFixed(1)) : 0;
  const verifiedSettledSlices = views.slices.filter(
    s => (s.settledRound ?? 0) >= 1 && (s.verifiers?.length ?? 0) > 0 && s.outcome !== 'passed-s2-skipped',
  );
  const r1ObservedSlices = verifiedSettledSlices.filter(s => Boolean(activeFold.observedR1[s.id])).length;
  const r1MissingSlices = verifiedSettledSlices.length - r1ObservedSlices;
  const r1PassSlices = verifiedSettledSlices.filter(s => s.outcome === 'passed' && s.round === 1).length;
  const r1FirstPassYieldPct = verifiedSettledSlices.length ? Number(((r1PassSlices * 100) / verifiedSettledSlices.length).toFixed(1)) : null;
  const codegraphIndexed = meta?.projectRoot ? Boolean(cgSt) : null;
  const poGapsSec = [];
  for (let i = 1; i < recentToParent.length; i++) {
    const t0 = recentToParent[i - 1].tsMs;
    const t1 = recentToParent[i].tsMs;
    if (t0 !== null && t1 !== null && t1 >= t0 && (t1 - t0) < 3600_000) {
      poGapsSec.push((t1 - t0) / 1000);
    }
  }
  const poMedianGapSec = median(poGapsSec);
  const poBurst30Pct = poGapsSec.length
    ? Number(((poGapsSec.filter(g => g <= 30).length * 100) / poGapsSec.length).toFixed(1))
    : 0;
  const workerDefaultHandoffToPo = activeFold.workerDefaultHandoffToPo;

  // 2. Peer collision & ack chatter
  const peerChatCount = activeFold.peerChatCount;
  const collisionChatCount = activeFold.collisionChatCount;
  const ackChatCount = activeFold.ackChatCount;
  const chatterEligibleCount = activeFold.chatterEligibleCount;
  const chatterDenom = Math.max(1, chatterEligibleCount);
  const peerChatPct = chatterEligibleCount ? Number(((peerChatCount * 100) / chatterDenom).toFixed(1)) : 0;
  const collisionPct = chatterEligibleCount ? Number(((collisionChatCount * 100) / chatterDenom).toFixed(1)) : 0;
  const ackPct = chatterEligibleCount ? Number(((ackChatCount * 100) / chatterDenom).toFixed(1)) : 0;

  // 2b. Slice rework, post-settle file re-touch (counter-metric to lax verification), & slowest cycle durations
  const multiRoundSlices = views.slices.filter(s => (s.round ?? 0) >= 2).length;
  const maxSliceRound = views.slices.reduce((m, s) => Math.max(m, s.round ?? 0), 0);
  const passedOrdered = views.slices
    .filter(s => s.outcome === 'passed' && ((s.cumulativeChangedFiles?.length ?? 0) > 0 || (s.changedFiles?.length ?? 0) > 0))
    .sort((a, b) => (parseIsoMs(a.updatedAt) ?? 0) - (parseIsoMs(b.updatedAt) ?? 0));
  const seenSettledFiles = new Set();
  let reopenedFileSlices = 0;
  for (const s of passedOrdered) {
    const files = [...new Set([...(s.cumulativeChangedFiles ?? []), ...(s.changedFiles ?? [])])];
    if (seenSettledFiles.size > 0 && files.some(f => seenSettledFiles.has(f))) reopenedFileSlices++;
    for (const f of files) seenSettledFiles.add(f);
  }
  const reopenedFileDenom = Math.max(0, passedOrdered.length - 1);
  const reopenedFileRatePct = reopenedFileDenom > 0
    ? Number(((reopenedFileSlices * 100) / reopenedFileDenom).toFixed(1))
    : null;
  const slowestSlices = views.slices
    .map(s => {
      const startMs = parseIsoMs(s.createdAt);
      const endMs = parseIsoMs(s.updatedAt);
      if (startMs === null || endMs === null || endMs < startMs) return null;
      const durationSec = Number(((endMs - startMs) / 1000).toFixed(1));
      if (durationSec <= 0 || durationSec > 604800) return null;
      return { id: s.id, owner: s.owner ?? null, round: s.round ?? 0, phase: s.phase ?? null, durationSec };
    })
    .filter(Boolean)
    .sort((a, b) => b.durationSec - a.durationSec)
    .slice(0, 3);

  // 3. Verifier votes and settled rounds
  const { verifiers, verifierRounds } = finalizeVerifierRoundsFromFold(activeFold);

  // 4. Diff hygiene & baseTree missing rate
  const nonQueuedNewHandoffsCount = activeFold.nonQueuedNewHandoffs;
  const missingBaseTree = activeFold.missingBaseTree;
  let totalDiffFiles = 0, totalDiffBytes = 0, vendorDiffBytes = 0, maxDiffBytes = 0, maxDiffName = null;
  const slicesDir = join(runDir, 'slices');
  const slicesDirSt = await stat(slicesDir).catch(() => null);
  const slicesDirMtime = slicesDirSt ? Math.trunc(slicesDirSt.mtimeMs) : null;
  const reuseDiffStats = Boolean(
    prevFold
    && !delta.reset
    && cachedDisk?.diffStats
    && cachedDisk.diffStats.slicesDirMtime === slicesDirMtime
    && !allDeltaEvents.some(e => e.kind === 'ready'),
  );
  if (reuseDiffStats) {
    Object.assign(nextDiffCache, prevDiffCache);
    ({ totalDiffFiles, totalDiffBytes, vendorDiffBytes, maxDiffBytes, maxDiffName } = cachedDisk.diffStats);
  } else {
    const sliceEntries = await readdir(slicesDir).catch(() => []);
    const diffResults = await Promise.all(sliceEntries.map(async sdir => {
      const full = join(slicesDir, sdir);
      const files = (await readdir(full).catch(() => [])).filter(f => f.endsWith('.diff'));
      const out = [];
      for (const df of files) {
        const p = join(full, df);
        const st = await stat(p).catch(() => null);
        if (!st) continue;
        const rel = `${sdir}/${df}`;
        const mtime = Math.trunc(st.mtimeMs);
        const prev = prevDiffCache[rel];
        let vBytes = 0;
        if (prev && prev.size === st.size && prev.mtime === mtime && Number.isFinite(prev.vendorBytes)) {
          vBytes = prev.vendorBytes;
        } else if (st.size > 100_000) {
          const txt = await readFile(p, 'utf8').catch(() => '');
          for (const sec of txt.split(/(?=^diff --git )/m)) {
            const m = /^diff --git a\/(.+?) b\/(.+)$/m.exec(sec);
            if (m && isExcludedDiffPath(m[2])) vBytes += Buffer.byteLength(sec, 'utf8');
          }
        }
        out.push({ rel, size: st.size, mtime, vendorBytes: vBytes });
      }
      return out;
    }));
    for (const entries of diffResults) {
      for (const d of entries) {
        nextDiffCache[d.rel] = { size: d.size, mtime: d.mtime, vendorBytes: d.vendorBytes };
        totalDiffFiles++;
        totalDiffBytes += d.size;
        vendorDiffBytes += d.vendorBytes;
        if (d.size > maxDiffBytes) { maxDiffBytes = d.size; maxDiffName = d.rel; }
      }
    }
  }

  // Compute Meta-Health Score & Prescriptions
  const findings = [];
  let score = 100;

  if (poMedianGapSec !== null && poMedianGapSec < 30 && recentToParent.length >= 15) {
    score -= 22;
    findings.push({
      id: 'po-queue-saturation',
      severity: 'critical',
      metric: `PO median arrival gap ${poMedianGapSec}s (${poBurst30Pct}% <=30s, ${poDeliveriesCount} total PO msgs) — queue saturated (ρ > 1)`,
      fix: 'Set `--po-notify digest` or `exceptions` (live run: `hj-team tune <runId> --po-notify digest`; needs hj-teamd for the idle-boundary flush) and use `hj-team report` for silent progress',
    });
  }
  if (collisionPct >= 15 || peerChatPct >= 15) {
    score -= 22;
    findings.push({
      id: 'shared-tree-collision-chatter',
      severity: 'critical',
      metric: `Collision/lock/waiver chatter ${collisionPct}% (${collisionChatCount} msgs), Dev↔Dev peer chat ${peerChatPct}% (${peerChatCount} msgs)`,
      fix: 'Enable `worktree: true` on scalable writers, `--peer-delivery mailbox`, Wave 0 `--depends-on` + `--owns`, and `hj-team waive add` for shared known-red tests',
    });
  }
  if (vendorDiffBytes > 250_000 || (totalDiffBytes > 0 && (vendorDiffBytes / totalDiffBytes) > 0.2)) {
    score -= 12;
    findings.push({
      id: 'vendor-diff-bloat',
      severity: 'high',
      metric: `${(vendorDiffBytes / 1024 / 1024).toFixed(2)} MB (${((vendorDiffBytes * 100) / Math.max(1, totalDiffBytes)).toFixed(1)}%) of slice diffs are vendored/lock files (max: ${maxDiffName} = ${(maxDiffBytes / 1024 / 1024).toFixed(2)} MB)`,
      fix: 'v2 computeTreeDiff now auto-excludes vendor/** and lockfiles; also pass `--owns` for Stage-0 Write-Set enforcement',
    });
  }
  if (nonQueuedNewHandoffsCount >= 10 && (missingBaseTree / nonQueuedNewHandoffsCount) > 0.25) {
    score -= 8;
    findings.push({
      id: 'missing-basetree',
      severity: 'medium',
      metric: `${missingBaseTree}/${nonQueuedNewHandoffsCount} new writable slices were dispatched without a baseTree snapshot (round-1 diff fell back to git HEAD)`,
      fix: 'The snapshot failed at dispatch: read the `Warning: tree snapshot failed` line that `hj-team send` printed (typically `git add -A` exceeding 15s on a very large or mostly-unhashed checkout); run `git status` once in that checkout to refresh its stat cache',
    });
  }
  if (workerDefaultHandoffToPo >= 10) {
    score -= 6;
    findings.push({
      id: 'worker-handoff-to-parent',
      severity: 'low',
      metric: `${workerDefaultHandoffToPo} worker→parent messages sent as kind=handoff instead of silent report/result`,
      fix: 'Use `hj-team report` (0 PTY interrupts) or `team_report` MCP tool for progress updates',
    });
  }
  if (ackChatCount >= 5 && ackPct >= 8) {
    score -= 8;
    findings.push({
      id: 'ack-chatter',
      severity: 'medium',
      metric: `Pure ACK/pleasantry chatter ${ackPct}% (${ackChatCount}/${activeFold.eventCount} msgs) — violates quiet-work rule`,
      fix: 'Drop pure ACK/thanks messages; send peer messages only when blocked or directly accelerating velocity, and use `hj-team report` for silent progress',
    });
  }

  if (verifiedSettledSlices.length >= 8 && r1FirstPassYieldPct !== null && r1FirstPassYieldPct < 45) {
    score -= 10;
    findings.push({
      id: 'low-r1-first-pass-yield',
      severity: 'medium',
      metric: `R1 first-pass yield ${r1FirstPassYieldPct}% (${r1PassSlices}/${verifiedSettledSlices.length} verified slices passed on r1; ${(100 - r1FirstPassYieldPct).toFixed(1)}% needed rework)`,
      fix: 'Encode recurring reviewer/perf-reviewer catches into project AGENTS.md preflight invariants and enable Stage-2 gating (`verifyStage: 2`) on heavy QA',
    });
  }
  if (codegraphIndexed === false) {
    findings.push({
      id: 'missing-codegraph-index',
      severity: 'low',
      metric: `Project ${meta.projectRoot} has no .codegraph/ index — agents fall back to multi-round grep/read loops`,
      fix: 'Run `codegraph init` once in the project root so Antigravity/Claude/Codex/Pi can use 1-call `codegraph_explore`',
    });
  }

  const verificationIntegrity = finalizeIntegrityFold(activeFold.integrity, {
    views,
    mode: item3Mode,
  });
  if (verificationIntegrity.appliedPenalty > 0) {
    score -= verificationIntegrity.appliedPenalty;
  }
  for (const f of verificationIntegrity.findings) findings.push(f);

  const hindsight = includeHindsight
    ? await auditHindsightHealth({ home, projectRoot: meta?.projectRoot ?? null, presetsDir })
    : null;
  if (hindsight) {
    score -= Math.min(25, Math.round(hindsight.penalty * 0.5));
  }
  score = Math.max(0, Math.min(100, score));

  const grade = score >= 85 ? 'A' : score >= 70 ? 'B' : score >= 50 ? 'C' : score >= 30 ? 'D' : 'F';

  const firstEventTs = activeFold.firstEventTs;
  const startedAt = parseIsoMs(meta?.createdAt) !== null ? meta.createdAt : firstEventTs;

  const result = {
    runId,
    presetId: meta?.presetId ?? null,
    startedAt,
    score,
    grade,
    eventCount: activeFold.eventCount,
    sliceSummary: {
      total: views.slices.length,
      open: views.slices.filter(s => s.phase !== 'done').length,
      done: views.slices.filter(s => s.phase === 'done' && s.outcome !== 'closed').length,
      closed: views.slices.filter(s => s.outcome === 'closed').length,
    },
    metrics: {
      poToParentCount: poDeliveriesCount,
      poMedianGapSec,
      poBurst30Pct,
      poInboxEventCount: poInboxCount,
      fyiOnlyPoInboxCount,
      fyiOnlyPoInboxPct,
      settledSliceCount: verifiedSettledSlices.length,
      r1PassSlices,
      r1ObservedSlices,
      r1MissingSlices,
      r1FirstPassYieldPct,
      codegraphIndexed,
      peerChatCount,
      peerChatPct,
      collisionChatCount,
      collisionPct,
      ackChatCount,
      ackPct,
      chatterEligibleCount,
      multiRoundSlices,
      maxSliceRound,
      reopenedFileSlices,
      reopenedFileDenom,
      reopenedFileRatePct,
      slowestSlices,
      verifiers,
      verifierRounds,
      totalDiffFiles,
      totalDiffBytes,
      vendorDiffBytes,
      maxDiffName,
      maxDiffBytes,
      missingBaseTree,
      nonQueuedNewHandoffs: nonQueuedNewHandoffsCount,
      verificationIntegrity: {
        mode: verificationIntegrity.mode,
        isUiEligible: verificationIntegrity.isUiEligible,
        smallRunExempt: verificationIntegrity.smallRunExempt,
        rawPenalty: verificationIntegrity.rawPenalty,
        appliedPenalty: verificationIntegrity.appliedPenalty,
        cap: verificationIntegrity.cap,
        signals: verificationIntegrity.signals,
      },
    },
    findings,
    ...(hindsight ? { hindsight } : {}),
  };
  if (useCache && evSt && meta?.projectRoot) {
    const tmp = `${cachePath}.${process.pid}.tmp`;
    const mergedSlots = {
      ...cachedSlots,
      [slotKey]: {
        schemaVersion: AUDIT_SCHEMA_VERSION,
        item3Mode,
        createdAt: meta?.createdAt ?? '',
        cacheKey,
        evSize: evSt.size,
        savedAt: Date.now(),
        audit: result,
      },
    };
    const diffStats = {
      slicesDirMtime,
      totalDiffFiles,
      totalDiffBytes,
      vendorDiffBytes,
      maxDiffBytes,
      maxDiffName,
    };
    await writeFile(tmp, JSON.stringify({
      slots: mergedSlots,
      diffCache: nextDiffCache,
      diffStats,
      fold,
      slimSlices: viewsSlices,
    }), { mode: 0o600 })
      .then(() => rename(tmp, cachePath))
      .catch(() => {});
  }
  return result;
}

export function formatMetaAlertBanner(audit) {
  if (!audit || audit.score >= 75) return '';
  const top = [...(audit.findings ?? []), ...(audit.hindsight?.findings ?? [])]
    .filter(f => f.severity === 'critical' || f.severity === 'high')
    .slice(0, 3);
  if (!top.length) return '';
  return [
    `[Meta-Health Alert #${audit.runId} · score ${audit.score}/100 (${audit.grade})]`,
    ...top.map(f => `- (${f.severity}) ${f.metric} → ${f.fix}`),
  ].join('\n');
}

export function renderMetaRetroMarkdown(audit, { telemetry = null, decisions = [], facts = [], slices = [], baseRevision = 'unknown', projectRoot = null } = {}) {
  const lines = [
    `# Meta-Retrospective · #${audit.runId}${audit.presetId ? ` (${audit.presetId})` : ''} · Health ${audit.score}/100 (${audit.grade})`,
    '',
    `- Base: ${baseRevision || 'unknown'}`,
    '',
    'Automated zero-LLM meta-cognitive audit with local CoReMem rework anchors (stored locally; durable cross-session lessons reach Hindsight through the PO session retain).',
    '',
    '## Run Telemetry Summary',
    `- Events: ${audit.eventCount} · Slices: ${audit.sliceSummary.done} done, ${audit.sliceSummary.open} open, ${audit.sliceSummary.closed} closed${audit.metrics.r1FirstPassYieldPct !== null ? ` · R1 first-pass yield: ${audit.metrics.r1FirstPassYieldPct}% (${audit.metrics.r1PassSlices}/${audit.metrics.settledSliceCount})` : ''}`,
    ...(audit.metrics.r1ObservedSlices == null ? [] : [`- R1 observed: ${audit.metrics.r1ObservedSlices}, missing: ${audit.metrics.r1MissingSlices}`]),
    `- PO Pressure: ${audit.metrics.poToParentCount} inbound msgs, median gap ${audit.metrics.poMedianGapSec ?? '-'}s (${audit.metrics.poBurst30Pct}% <= 30s)${audit.metrics.poInboxEventCount ? ` · FYI-only inbox: ${audit.metrics.fyiOnlyPoInboxCount}/${audit.metrics.poInboxEventCount} (${audit.metrics.fyiOnlyPoInboxPct}%)` : ''}`,
    `- CodeGraph indexed: ${audit.metrics.codegraphIndexed === null ? 'unknown' : audit.metrics.codegraphIndexed ? 'yes' : 'no'}`,
    `- Peer / Collision / ACK Chatter: ${audit.metrics.peerChatCount} Dev↔Dev (${audit.metrics.peerChatPct}%), ${audit.metrics.collisionChatCount} collision/lock (${audit.metrics.collisionPct}%), ${audit.metrics.ackChatCount} ACK (${audit.metrics.ackPct ?? 0}%)`,
    ...(audit.metrics.multiRoundSlices || audit.metrics.reopenedFileRatePct != null ? [`- Rework & Post-Settle Churn: ${audit.metrics.multiRoundSlices} slice(s) reached round ≥ 2 (max r${audit.metrics.maxSliceRound})${audit.metrics.reopenedFileRatePct != null ? ` · post-settle file re-touch: ${audit.metrics.reopenedFileRatePct}% (${audit.metrics.reopenedFileSlices}/${audit.metrics.reopenedFileDenom})` : ''}${audit.metrics.slowestSlices?.length ? ` · slowest: ${audit.metrics.slowestSlices.map(s => `${s.id}(${s.owner ?? '?'},r${s.round},${s.durationSec}s)`).join(', ')}` : ''}`] : []),
    `- Diffs: ${audit.metrics.totalDiffFiles} files, ${(audit.metrics.totalDiffBytes / 1024 / 1024).toFixed(2)} MB total (${(audit.metrics.vendorDiffBytes / 1024 / 1024).toFixed(2)} MB vendored/lock bloat)`,
    '',
  ];
  if (telemetry?.roles.length || telemetry?.roundLookups?.total) {
    const { total, found, missing } = telemetry.roundLookups ?? {};
    lines.push('## Run Telemetry (Harness Usage & Lookups)', '',
      `- Round lookups: ${total ?? '-'} (found: ${found ?? '-'}, missing: ${missing ?? '-'})`);
    for (const v of telemetry.roles) {
      lines.push(`- ${v.role} / ${v.harness} [${v.sessionHashes.join(', ')}]: ${v.responses} responses · input ${v.input ?? '-'} · output ${v.output ?? '-'}`
        + ` · cacheRead ${v.cacheRead ?? '-'} · cacheWrite ${v.cacheWrite ?? '-'} · thinking ${v.thinking ?? '-'}`
        + ` · cost USD ${v.costUsd == null ? '-' : v.costUsd.toFixed(6) + ' (' + v.costSource + ')'} · latency p50/p90 (s) ${v.latencyP50Sec ?? '-'}/${v.latencyP90Sec ?? '-'}`);
    }
    lines.push('');
  }
  if (audit.metrics.verifiers.length) {
    lines.push('## Verifier rounds', '');
    for (const v of audit.metrics.verifiers) {
      lines.push(`- \`${v.role}\`: ${formatVerifierMetrics(v)}`);
    }
    lines.push('');
  }
  const allFindings = [...(audit.findings ?? []), ...(audit.hindsight?.findings ?? [])];
  if (allFindings.length) {
    lines.push('## Structural Bottlenecks & Auto-Prescriptions', '');
    for (const f of allFindings) {
      lines.push(`- **[${f.severity.toUpperCase()}] ${f.id}**: ${f.metric}`);
      lines.push(`  - Prescription: ${f.fix}`);
    }
    lines.push('');
  }
  // CoReMem Anchor-First section: local rework hotspot map with existence check only (no accept re-execution).
  const hotspotSlices = (slices ?? [])
    .filter(s => s && s.round >= 2 && ((s.cumulativeChangedFiles?.length ?? 0) > 0 || (s.changedFiles?.length ?? 0) > 0 || s.accept))
    .sort((a, b) => (b.round ?? 0) - (a.round ?? 0))
    .slice(0, 10);
  if (hotspotSlices.length) {
    lines.push('## Code & Verification Anchors (Rework Hotspots)', '');
    for (const s of hotspotSlices) {
      const files = [...new Set([...(s.cumulativeChangedFiles ?? []), ...(s.changedFiles ?? [])])].slice(0, 5);
      const formattedFiles = files.map(f => {
        const missing = projectRoot ? !existsSync(join(projectRoot, f)) : false;
        return missing ? `\`${f}\` (deleted)` : `\`${f}\``;
      });
      const filePart = formattedFiles.length ? `files: ${formattedFiles.join(', ')}` : 'files: (unscoped)';
      const acceptPart = s.accept ? ` · check: ${String(s.accept).replace(/\s+/g, ' ').slice(0, 140)}` : '';
      lines.push(`- **${s.id}** (r${s.round}, ${s.owner ?? '?'}): ${filePart}${acceptPart}`);
    }
    lines.push('');
  }
  if (decisions.length) {
    lines.push('## Decisions Logged (imp >= 3)', '');
    for (const d of decisions) {
      lines.push(`- **${d.id}** (imp ${d.importance ?? '-'}/10, ${d.decidedBy}): ${d.summary} → **${d.decision ?? '(pending)'}**`);
    }
    lines.push('');
  }
  const activeFacts = facts.filter(f => f.active !== false);
  if (activeFacts.length) {
    lines.push('## Run Facts & Constraints', '');
    for (const f of activeFacts) {
      lines.push(`- **${f.id}**${f.key ? ` [${f.key}]` : ''}: ${f.summary}`);
    }
    lines.push('');
  }
  return lines.join('\n');
}

const SEVERITY_WEIGHT = { critical: 4, high: 3, medium: 2, low: 1 };

async function readRunStartedAt(runDir, meta, fallbackMs) {
  if (parseIsoMs(meta?.createdAt) !== null) return meta.createdAt;
  return (await readFirstLineTs(join(runDir, 'events.jsonl'))) ?? new Date(fallbackMs).toISOString();
}

// Zero-LLM cross-run measurement sweep for continuous system optimization (`hj-team meta-sweep`).
export async function sweepMetaHistory({
  runsDir,
  projectRoot = null,
  days = 14,
  limit = 20,
  includeHindsight = true,
  home = homedir(),
  presetsDir = join(home, '.herdr', 'hj-team'),
  save = false,
  stateDir = null,
} = {}) {
  const effectiveRunsDir = runsDir ?? join(home, '.local/state/hj-team/runs');
  const effectiveStateDir = stateDir ?? dirname(effectiveRunsDir);
  const snapshotPath = join(effectiveStateDir, 'meta-sweep-latest.json');
  const normProject = projectRoot ? resolve(projectRoot) : null;
  const nowMs = Date.now();
  const cutoffMs = Number.isFinite(days) && days > 0 ? nowMs - (days * 86400_000) : 0;
  const maxRuns = Number.isInteger(limit) && limit > 0 ? limit : 20;

  const dirNames = (await readdir(effectiveRunsDir).catch(() => [])).filter(n => /^[a-z0-9]{6}$/.test(n));
  const candidates = (await Promise.all(dirNames.map(async runId => {
    const runDir = join(effectiveRunsDir, runId);
    const evSt = await stat(join(runDir, 'events.jsonl')).catch(() => null);
    if (!evSt || evSt.size === 0) return null;
    if (cutoffMs && evSt.mtimeMs < cutoffMs) return null;
    const meta = await readFile(join(runDir, 'meta.json'), 'utf8').then(JSON.parse).catch(() => null);
    if (normProject) {
      const runRoot = meta?.projectRoot ? resolve(meta.projectRoot) : null;
      if (runRoot !== normProject) return null;
    }
    return { runId, runDir, mtimeMs: evSt.mtimeMs, meta };
  }))).filter(Boolean).sort((a, b) => b.mtimeMs - a.mtimeMs).slice(0, maxRuns);

  const [audits, hindsight, simLedger, globalSimLedger, prevSnapRaw] = await Promise.all([
    Promise.all(candidates.map(async c => {
      const [preset, startedAtFallback] = await Promise.all([
        readFile(join(c.runDir, 'preset.json'), 'utf8').then(JSON.parse).catch(() => null),
        readRunStartedAt(c.runDir, c.meta, c.mtimeMs),
      ]);
      const audit = await auditRunMeta(c.runDir, {
        runId: c.runId,
        meta: c.meta,
        preset,
        includeHindsight: false,
        home,
        presetsDir,
      });
      return {
        ...audit,
        startedAt: audit.startedAt ?? startedAtFallback,
        projectRoot: c.meta?.projectRoot ?? null,
        updatedAt: new Date(c.mtimeMs).toISOString(),
      };
    })),
    includeHindsight ? auditHindsightHealth({ home, projectRoot: normProject, presetsDir }) : Promise.resolve(null),
    readSimLedger({ projectRoot: normProject, stateDir: effectiveStateDir, limit: 0 }).catch(() => null),
    normProject
      ? readSimLedger({ projectRoot: null, stateDir: effectiveStateDir, limit: 0 }).catch(() => null)
      : Promise.resolve(null),
    readFile(snapshotPath, 'utf8').then(JSON.parse).catch(() => null),
  ]);
  const rolloutAudits = audits;

  const scores = audits.map(a => a.score);
  const grades = { A: 0, B: 0, C: 0, D: 0, F: 0 };
  let totalEvents = 0, weightedScoreSum = 0, substantialRuns = 0;
  let totalSlices = 0, multiRoundSlices = 0;
  let r1PassSlices = 0, settledSlices = 0;
  let reopenedFileSlices = 0, reopenedFileDenom = 0;
  let peerChatCount = 0, collisionChatCount = 0, ackChatCount = 0, chatterEligibleTotal = 0;
  let poSaturatedRuns = 0;
  const poMedians = [];
  const findingAgg = new Map();
  const verifierAgg = new Map();

  for (const a of audits) {
    grades[a.grade] = (grades[a.grade] ?? 0) + 1;
    const ev = a.eventCount ?? 0;
    totalEvents += ev;
    weightedScoreSum += (a.score ?? 0) * ev;
    if (ev >= 20 || (a.metrics?.settledSliceCount ?? 0) >= 3) substantialRuns++;
    totalSlices += a.sliceSummary?.total ?? 0;
    multiRoundSlices += a.metrics?.multiRoundSlices ?? 0;
    r1PassSlices += a.metrics?.r1PassSlices ?? 0;
    settledSlices += a.metrics?.settledSliceCount ?? 0;
    reopenedFileSlices += a.metrics?.reopenedFileSlices ?? 0;
    reopenedFileDenom += a.metrics?.reopenedFileDenom ?? 0;
    peerChatCount += a.metrics?.peerChatCount ?? 0;
    collisionChatCount += a.metrics?.collisionChatCount ?? 0;
    ackChatCount += a.metrics?.ackChatCount ?? 0;
    chatterEligibleTotal += a.metrics?.chatterEligibleCount ?? ev;
    if (a.metrics?.poMedianGapSec != null) poMedians.push(a.metrics.poMedianGapSec);
    if ((a.findings ?? []).some(f => f.id === 'po-queue-saturation')) poSaturatedRuns++;

    for (const f of a.findings ?? []) {
      const cur = findingAgg.get(f.id) ?? { id: f.id, severity: f.severity, count: 0, runs: [], sampleMetric: f.metric, fix: f.fix };
      cur.count++;
      if (cur.runs.length < 6) cur.runs.push(a.runId);
      if ((SEVERITY_WEIGHT[f.severity] ?? 0) > (SEVERITY_WEIGHT[cur.severity] ?? 0)) cur.severity = f.severity;
      findingAgg.set(f.id, cur);
    }
    for (const v of a.metrics?.verifiers ?? []) {
      const cur = verifierAgg.get(v.role) ?? {
        role: v.role, runs: 0, total: 0, fail: 0, comparableRounds: 0, soloFailCount: 0,
        medians: [], p90s: [],
      };
      cur.runs++;
      cur.total += v.total ?? 0;
      cur.fail += v.fail ?? 0;
      cur.comparableRounds += v.comparableRounds ?? 0;
      cur.soloFailCount += v.soloFailCount ?? 0;
      if (v.medianSec != null) cur.medians.push(v.medianSec);
      if (v.p90Sec != null) cur.p90s.push(v.p90Sec);
      verifierAgg.set(v.role, cur);
    }
  }
  const item3Rollout = evaluateItem3RolloutHealth(rolloutAudits, globalSimLedger ?? simLedger, { nowMs });
  for (const f of item3Rollout.findings) {
    if (!findingAgg.has(f.id)) findingAgg.set(f.id, f);
  }
  for (const f of hindsight?.findings ?? []) {
    if (!findingAgg.has(f.id)) {
      findingAgg.set(f.id, { id: f.id, severity: f.severity, count: 1, runs: ['hindsight'], sampleMetric: f.metric, fix: f.fix });
    }
  }

  const avgScore = scores.length ? Number((scores.reduce((s, n) => s + n, 0) / scores.length).toFixed(1)) : null;
  const eventWeightedScore = totalEvents ? Number((weightedScoreSum / totalEvents).toFixed(1)) : avgScore;
  const medianScore = median(scores);
  const r1FirstPassYieldPct = settledSlices ? Number(((r1PassSlices * 100) / settledSlices).toFixed(1)) : null;
  const reopenedFileRatePct = reopenedFileDenom > 0 ? Number(((reopenedFileSlices * 100) / reopenedFileDenom).toFixed(1)) : null;
  const chatterDenom = Math.max(1, chatterEligibleTotal);
  const peerChatPct = chatterEligibleTotal ? Number(((peerChatCount * 100) / chatterDenom).toFixed(1)) : 0;
  const collisionPct = chatterEligibleTotal ? Number(((collisionChatCount * 100) / chatterDenom).toFixed(1)) : 0;
  const ackPct = chatterEligibleTotal ? Number(((ackChatCount * 100) / chatterDenom).toFixed(1)) : 0;

  const recurringFindings = [...findingAgg.values()]
    .sort((a, b) => (b.count * (SEVERITY_WEIGHT[b.severity] ?? 1)) - (a.count * (SEVERITY_WEIGHT[a.severity] ?? 1)) || b.count - a.count);

  const verifiers = [...verifierAgg.values()].map(v => ({
    role: v.role,
    runs: v.runs,
    total: v.total,
    fail: v.fail,
    catchRatePct: v.total ? Number(((v.fail * 100) / v.total).toFixed(1)) : 0,
    comparableRounds: v.comparableRounds,
    soloFailCount: v.comparableRounds ? v.soloFailCount : null,
    medianSec: median(v.medians),
    p90Sec: p90(v.p90s),
  })).sort((a, b) => b.total - a.total);

  const ledgerCounts = { keep: 0, revert: 0, pending: 0 };
  const pendingItems = [];
  for (const e of simLedger?.entries ?? []) {
    ledgerCounts[e.verdict] = (ledgerCounts[e.verdict] ?? 0) + 1;
    if (e.verdict === 'pending') pendingItems.push({ id: e.id, ts: e.ts, rootCause: e.rootCause });
  }

  const summary = {
    runsScanned: audits.length,
    substantialRuns,
    avgScore,
    eventWeightedScore,
    medianScore,
    grades,
    totalEvents,
    totalSlices,
    multiRoundSlices,
    r1PassSlices,
    settledSlices,
    r1FirstPassYieldPct,
    reopenedFileSlices,
    reopenedFileDenom,
    reopenedFileRatePct,
    peerChatPct,
    collisionPct,
    ackPct,
    poSaturatedRuns,
    medianPoGapSec: median(poMedians),
  };

  const scopeKey = normProject ?? '*';
  const prevScopes = prevSnapRaw?.scopes && typeof prevSnapRaw.scopes === 'object'
    ? prevSnapRaw.scopes
    : (prevSnapRaw?.summary ? { [prevSnapRaw.projectRoot ?? '*']: { generatedAt: prevSnapRaw.generatedAt ?? null, summary: prevSnapRaw.summary } } : {});
  const prevSnap = prevScopes[scopeKey] ?? null;

  const diffNum = (cur, prev) => (cur != null && prev != null ? Number((cur - prev).toFixed(1)) : null);
  const delta = prevSnap?.summary
    ? {
      previousAt: prevSnap.generatedAt ?? null,
      scoreDelta: diffNum(summary.eventWeightedScore ?? summary.avgScore, prevSnap.summary.eventWeightedScore ?? prevSnap.summary.avgScore),
      r1YieldDelta: diffNum(summary.r1FirstPassYieldPct, prevSnap.summary.r1FirstPassYieldPct),
      reopenedFileDelta: diffNum(summary.reopenedFileRatePct, prevSnap.summary.reopenedFileRatePct),
      peerPctDelta: diffNum(summary.peerChatPct, prevSnap.summary.peerChatPct),
      collisionPctDelta: diffNum(summary.collisionPct, prevSnap.summary.collisionPct),
      ackPctDelta: diffNum(summary.ackPct, prevSnap.summary.ackPct),
    }
    : null;

  const result = {
    generatedAt: new Date().toISOString(),
    projectRoot: normProject,
    scopeKey,
    window: { days, limit: maxRuns },
    summary,
    ...(delta ? { delta } : {}),
    recurringFindings,
    verifiers,
    item3Rollout,
    simLedger: simLedger
      ? { path: simLedger.path, total: simLedger.total, counts: ledgerCounts, pendingItems: pendingItems.slice(-5) }
      : null,
    ...(hindsight ? { hindsight } : {}),
    runs: audits.map(a => ({
      runId: a.runId,
      presetId: a.presetId,
      projectRoot: a.projectRoot,
      startedAt: a.startedAt ?? null,
      updatedAt: a.updatedAt,
      score: a.score,
      grade: a.grade,
      eventCount: a.eventCount,
      r1FirstPassYieldPct: a.metrics?.r1FirstPassYieldPct ?? null,
      reopenedFileRatePct: a.metrics?.reopenedFileRatePct ?? null,
      topFinding: a.findings?.[0]?.id ?? null,
    })),
    snapshotPath,
    saved: false,
  };

  if (save) {
    await mkdir(dirname(snapshotPath), { recursive: true });
    const nextScopes = { ...prevScopes, [scopeKey]: { generatedAt: result.generatedAt, summary } };
    const tmp = `${snapshotPath}.${process.pid}.tmp`;
    await writeFile(tmp, `${JSON.stringify({ version: 2, scopes: nextScopes }, null, 2)}\n`, { mode: 0o600 });
    await rename(tmp, snapshotPath);
    result.saved = true;
  }
  return result;
}

export function formatMetaSweepText(sweep) {
  const s = sweep.summary;
  const fmtDelta = (v, unit = '') => (v == null ? '' : ` (${v >= 0 ? '+' : ''}${v}${unit})`);
  const d = sweep.delta;
  const lines = [
    `Meta-Sweep (${sweep.projectRoot ?? 'all projects'} · last ${sweep.window.days}d, ${s.runsScanned} run(s), ${s.substantialRuns} substantial): weighted ${s.eventWeightedScore ?? '-'}/100${fmtDelta(d?.scoreDelta)} · avg ${s.avgScore ?? '-'}/100 · median ${s.medianScore ?? '-'}/100`,
    `R1 first-pass yield: ${s.r1FirstPassYieldPct ?? '-'}% (${s.r1PassSlices}/${s.settledSlices})${fmtDelta(d?.r1YieldDelta, 'pp')} · post-settle file re-touch: ${s.reopenedFileRatePct ?? '-'}% (${s.reopenedFileSlices}/${s.reopenedFileDenom})${fmtDelta(d?.reopenedFileDelta, 'pp')} · multi-round rework: ${s.multiRoundSlices}/${s.totalSlices}`,
    `Chatter: peer ${s.peerChatPct}%${fmtDelta(d?.peerPctDelta, 'pp')} · collision ${s.collisionPct}%${fmtDelta(d?.collisionPctDelta, 'pp')} · ack ${s.ackPct}%${fmtDelta(d?.ackPctDelta, 'pp')} · PO saturated: ${s.poSaturatedRuns}/${s.runsScanned} (median gap ${s.medianPoGapSec ?? '-'}s)`,
  ];
  if (sweep.item3Rollout) {
    const r = sweep.item3Rollout;
    const sincePart = r.appliedAt ? `, since ${r.appliedAt}, d+${r.daysSinceRollout}` : '';
    lines.push(`Item3 Integrity Guard: mode=${r.mode} (cap ${r.cap}pt${sincePart}) · triggers ${r.triggeredRuns}/${r.postRolloutSubstantialRuns} (${r.triggerRatePct}%)${r.pendingSimId ? ` · pending ${r.pendingSimId}` : ''} · rollback: ${r.rollbackEnv}`);
  }
  if (sweep.simLedger) {
    const c = sweep.simLedger.counts;
    lines.push(`SIM Ledger: ${sweep.simLedger.total} entry(s) (keep=${c.keep}, revert=${c.revert}, pending=${c.pending}) · ${sweep.simLedger.path}`);
    for (const p of sweep.simLedger.pendingItems) {
      lines.push(`  [PENDING] ${p.id}: ${p.rootCause}`);
    }
  }
  if (sweep.recurringFindings.length) {
    lines.push('Top Bottlenecks:');
    for (const f of sweep.recurringFindings.slice(0, 6)) {
      lines.push(`  [${f.severity.toUpperCase()} ×${f.count}] ${f.id} (${f.runs.join(',')}): ${f.sampleMetric}\n    → ${f.fix}`);
    }
  }
  if (sweep.verifiers.length) {
    lines.push('Verifiers:');
    for (const v of sweep.verifiers.slice(0, 6)) {
      const solo = v.comparableRounds ? `${v.soloFailCount}/${v.comparableRounds}` : 'n/a';
      lines.push(`  ${v.role}: ${v.fail}/${v.total} fail (${v.catchRatePct}%), Solo FAIL ${solo}, median ${v.medianSec ?? '-'}s, p90 ${v.p90Sec ?? '-'}s (${v.runs} runs)`);
    }
  }
  if (sweep.saved) lines.push(`Saved baseline: ${sweep.snapshotPath}`);
  return lines.join('\n');
}
