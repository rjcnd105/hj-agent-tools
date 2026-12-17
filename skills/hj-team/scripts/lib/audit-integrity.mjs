// Verification-integrity & rollout-health guardrails for hj-team meta-audit (Item 3).
// Score deductions apply ONLY to structured `user-reject` events logged AFTER a slice's confirmed PASS
// (per GLOSSARY.md), capped at 18pt, with instant env rollback (`HJ_TEAM_AUDIT_ITEM3_MODE=advisory|off`).
// Free-text heuristics (bypass, perf measurement, motion mp4, ship latency) remain 0pt advisory hints
// so brittle prose patterns can never trigger false-positive score drops.

export const ITEM3_ROLLOUT = Object.freeze({
  defaultMode: 'calibrated',
  validModes: Object.freeze(['calibrated', 'advisory', 'off']),
  cap: 18,
  reviewAfterDays: 14,
  overtriggerMinRuns: 5,
  overtriggerRatePct: 25,
  envVar: 'HJ_TEAM_AUDIT_ITEM3_MODE',
  rollbackHint: 'Set HJ_TEAM_AUDIT_ITEM3_MODE=advisory (0pt shadow) or off to disable immediately',
});

const UI_FILE_EXT_RE = /\.(?:tsx|jsx|css|scss|sass|less|html|vue|svelte|svg)$/i;
const QA_ROLE_RE = /(?:^|-)(?:web-qa|qa|visual-director|design-review)(?:-|$)/i;
const NON_BROWSER_QA_RE = /\b(?:preview:\s*none|no browser ui diff|backend only|cargo test|unit test only)\b|백엔드\s*확인만|실서버\s*미검증/i;
const MOTION_UI_RE = /(?:motion|transition|animation|keyframes|drawer|sheet|dialog|popover|gesture|swipe|scroll-snap|\braf\b|모션|전환|스와이프|시트|드로어)/i;
const VIDEO_ARTIFACT_RE = /\.(?:mp4|webm|mov)\b/i;
const NEGATED_VIDEO_RE = /(?:missing\b|no\s+\S*video|without\b|0\s*건|0개|없음|누락|미첨부|미녹화)/i;

// Clause-level negation / rule-echo guards for 0pt advisory hints.
const NEGATED_BYPASS_RE = /(?:우회\s*(?:없이|없음|금지|차단|방지|불가|미사용|0건)|우회하지\s*않|끄지\s*않|비활성화하지\s*않|차단하지\s*않|No-Bypass|without\s+(?:bypass\w*|disabl\w*|mock\w*|skip\w*)|not\s+(?:disabled|bypassed|mocked|skipped|blocked)|never\s+(?:disabled|bypassed|mocked|skipped)|0\s+ignored|차단\s*없이|규칙\s*추가|가드레일|방지\s*장치|금지\s*규칙|재발\s*방지)/i;
const ACTUAL_BYPASS_RE = /(?:(?:BroadcastChannel|탭\s*간\s*신호|크로스\s*탭|cross-tab(?:\s+signal)?|network\s+route|실시간\s*신호)[^.\n,;:]{0,60}(?:끄고|비활성화|꺼서|차단하고|우회|disable[d]?|bypass(?:ed|ing)?)|(?:disabled|bypassed|bypassing|turned\s+off|blocked)\s+(?:the\s+)?(?:BroadcastChannel|cross-tab(?:\s+signal)?|network\s+route|live\s+signal)|(?:끄고|비활성화하고|우회해(?:서)?)\s*(?:QA|PASS|검증|수행|통과))/i;

const NEGATED_ESCAPE_RE = /(?:재현\s*안\s*됨|재현되지\s*않|재현\s*불가|유출\s*없|결함\s*(?:없|0건)|발견\s*안\s*됨|재발\s*방지|가드레일|방지\s*장치|규칙\s*추가|no\s+(?:escape|defect|bug|repro)|not\s+reproduc)/i;
const POST_QA_ESCAPE_RE = /(?:QA\s*PASS\s*(?:후|이후)[^.\n,;:]{0,60}(?:유출|재현|치명|결함|발견)|(?:치명\s*결함|실화면\s*(?:치명\s*)?결함)[^.\n,;:]{0,40}유출|post-qa-user-escape)/i;

const UNMEASURED_PERF_RE = /(?:미측정|실측\s*(?:전(?!후)|없|미)|정적\s*(?:검토|PASS|추측)|빌드\s*전|unmeasured|static\s*only|without\s+(?:running|measuring))/i;
const PERF_BUDGET_ONLY_RE = /(?:목표|target|budget|threshold)\s*[^.\n,;:]{0,20}[<>]=?\s*\d/i;
const PERF_UNIT_NUM = String.raw`\d+(?:\.\d+)?\s*(?:(?:ms|fps|kb|mb|gb|s|px)\b|%)`;
const PERF_MEASURE_CTX = String.raw`(?:(?:before|after|p95|p99|p50|median|avg|mean|gzip|bundle|measured|delta|lcp|inp|cls|fcp|ttfb)\b|전후|실측|측정|변화|단축|증가|감소|→|->)`;
const RUNTIME_PERF_EVIDENCE_RE = new RegExp(`(?:${PERF_UNIT_NUM}.*${PERF_MEASURE_CTX}|${PERF_MEASURE_CTX}.*${PERF_UNIT_NUM})`, 'i');

const PERF_ROLE_RE = /^perf-reviewer(?:-|$)/i;
const AUDIT_OR_QA_ROLE_RE = /^(?:web-qa|qa|visual-director|looper|reviewer|advisor|parent)(?:-|$)/i;
const ITEM3_SIM_CAUSE_RE = /(?:\bitem\s*3\b|verification-integrity|audit-integrity)/i;

export function resolveItem3Mode(env = process.env) {
  const raw = String(env?.[ITEM3_ROLLOUT.envVar] ?? '').trim().toLowerCase();
  if (ITEM3_ROLLOUT.validModes.includes(raw)) return raw;
  return ITEM3_ROLLOUT.defaultMode;
}

function parseIsoMs(ts) {
  if (!ts) return null;
  const n = Date.parse(ts);
  return Number.isFinite(n) ? n : null;
}

function median(arr) {
  if (!arr.length) return null;
  const s = [...arr].sort((a, b) => a - b);
  return Number(s[Math.floor(s.length / 2)].toFixed(1));
}

function splitClauses(text) {
  return String(text ?? '')
    .split(/[\n]+|(?<=[.!?])\s+|\s+·\s+|;\s*|,\s+|\s+—\s+/)
    .map(s => s.trim())
    .filter(Boolean);
}

function collectChangedFiles(events, views) {
  const files = new Set();
  for (const s of views?.slices ?? []) {
    for (const f of s.cumulativeChangedFiles ?? []) files.add(String(f));
    for (const f of s.changedFiles ?? []) files.add(String(f));
  }
  for (const e of events ?? []) {
    for (const f of e.changedFiles ?? []) files.add(String(f));
  }
  return [...files];
}

function hasRealBrowserQaVerdict(events) {
  return (events ?? []).some(e => {
    if (e.kind !== 'review' || !QA_ROLE_RE.test(String(e.from ?? ''))) return false;
    const summary = String(e.summary ?? '');
    if (NON_BROWSER_QA_RE.test(summary)) return false;
    return true;
  });
}

function computeShipToQaMedianSec(events) {
  const gaps = [];
  const lastPassByKey = new Map();
  for (const e of events ?? []) {
    const tsMs = parseIsoMs(e.ts);
    if (tsMs === null) continue;
    const sliceKey = e.slice ? `${e.slice}:r${e.round ?? 1}` : null;
    const fallbackKey = e.slice ? `${e.slice}:any` : '__noslice__';
    if (e.kind === 'review' && e.verdict === 'pass' && !QA_ROLE_RE.test(String(e.from ?? ''))) {
      if (sliceKey) lastPassByKey.set(sliceKey, tsMs);
      lastPassByKey.set(fallbackKey, tsMs);
    } else if (e.kind === 'handoff' && e.from === 'parent' && QA_ROLE_RE.test(String(e.to ?? ''))) {
      const matchedKey = sliceKey && lastPassByKey.has(sliceKey)
        ? sliceKey
        : (lastPassByKey.has(fallbackKey) ? fallbackKey : null);
      if (matchedKey) {
        const lastPassMs = lastPassByKey.get(matchedKey);
        if (tsMs > lastPassMs) {
          const sec = (tsMs - lastPassMs) / 1000;
          if (sec >= 5 && sec <= 1800) gaps.push(sec);
        }
        lastPassByKey.delete(matchedKey);
        if (sliceKey) lastPassByKey.delete(fallbackKey);
      }
    }
  }
  return gaps.length >= 2 ? median(gaps) : null;
}

export function createIntegrityFold() {
  return {
    eventCount: 0,
    hasUiEventFile: false,
    hasMotionEventFile: false,
    hasBrowserQa: false,
    hasVideoEvidence: false,
    earliestAnyPassMs: null,
    firstPassMsBySlice: {},
    userRejects: [],
    escapeKeys: [],
    bypassKeys: [],
    perfTotal: 0,
    perfFails: 0,
    perfUnmeasured: 0,
    shipLastPassByKey: {},
    shipGaps: [],
  };
}

export function foldIntegrityEvent(acc, e, idx) {
  if (!e || typeof e !== 'object') return;
  const i = idx ?? acc.eventCount;
  acc.eventCount++;

  if (Array.isArray(e.changedFiles)) {
    for (const raw of e.changedFiles) {
      const f = String(raw);
      if (!acc.hasUiEventFile && UI_FILE_EXT_RE.test(f)) acc.hasUiEventFile = true;
      if (!acc.hasMotionEventFile && MOTION_UI_RE.test(f)) acc.hasMotionEventFile = true;
    }
  }

  const fromStr = String(e.from ?? '');
  const summaryStr = String(e.summary ?? '');

  if (!acc.hasBrowserQa && e.kind === 'review' && QA_ROLE_RE.test(fromStr) && !NON_BROWSER_QA_RE.test(summaryStr)) {
    acc.hasBrowserQa = true;
  }

  const tsMs = parseIsoMs(e.ts);
  const orderKey = tsMs ?? i;

  const isPass = (e.kind === 'review' && e.verdict === 'pass')
    || (e.settled === true && e.outcome === 'passed');
  if (isPass) {
    if (acc.earliestAnyPassMs === null || orderKey < acc.earliestAnyPassMs) acc.earliestAnyPassMs = orderKey;
    if (e.slice) {
      const prev = acc.firstPassMsBySlice[e.slice];
      if (prev === undefined || orderKey < prev) acc.firstPassMsBySlice[e.slice] = orderKey;
    }
  }

  if (e.kind === 'user-reject') {
    const tags = Array.isArray(e.tags) ? e.tags.map(t => String(t).toLowerCase()) : [];
    const isVisualTag = tags.some(t => t.includes('visual') || t.includes('ui'));
    acc.userRejects.push({ slice: e.slice ?? null, ts: e.ts ?? null, idx: i, orderKey, isVisualTag });
  }

  let clauses = null;
  const getClauses = () => (clauses ??= splitClauses(summaryStr));

  if (AUDIT_OR_QA_ROLE_RE.test(fromStr)) {
    if (['ready', 'result', 'report', 'handoff'].includes(e.kind)) {
      if (getClauses().some(c => POST_QA_ESCAPE_RE.test(c) && !NEGATED_ESCAPE_RE.test(c))) {
        const k = e.slice ?? e.artifact ?? 'run';
        if (!acc.escapeKeys.includes(k)) acc.escapeKeys.push(k);
      }
    }
    if (['review', 'ready', 'result', 'report'].includes(e.kind)) {
      if (getClauses().some(c => ACTUAL_BYPASS_RE.test(c) && !NEGATED_BYPASS_RE.test(c))) {
        const k = e.slice ? `slice:${e.slice}` : `ev:${i}`;
        if (!acc.bypassKeys.includes(k)) acc.bypassKeys.push(k);
      }
    }
  }

  if (e.kind === 'review' && PERF_ROLE_RE.test(fromStr) && (e.verdict === 'pass' || e.verdict === 'fail')) {
    acc.perfTotal++;
    if (e.verdict === 'fail') acc.perfFails++;
    const hasMeasurement = getClauses().some(c => RUNTIME_PERF_EVIDENCE_RE.test(c) && !PERF_BUDGET_ONLY_RE.test(c));
    if (UNMEASURED_PERF_RE.test(summaryStr) || !hasMeasurement) acc.perfUnmeasured++;
  }

  if (!acc.hasVideoEvidence) {
    if (VIDEO_ARTIFACT_RE.test(String(e.artifact ?? ''))) {
      acc.hasVideoEvidence = true;
    } else if (summaryStr && /\.(?:mp4|webm|mov)\b/i.test(summaryStr)) {
      if (getClauses().some(c => VIDEO_ARTIFACT_RE.test(c) && !NEGATED_VIDEO_RE.test(c))) {
        acc.hasVideoEvidence = true;
      }
    }
  }

  if (tsMs !== null) {
    const sliceKey = e.slice ? `${e.slice}:r${e.round ?? 1}` : null;
    const fallbackKey = e.slice ? `${e.slice}:any` : '__noslice__';
    if (e.kind === 'review' && e.verdict === 'pass' && !QA_ROLE_RE.test(fromStr)) {
      if (sliceKey) acc.shipLastPassByKey[sliceKey] = tsMs;
      acc.shipLastPassByKey[fallbackKey] = tsMs;
    } else if (e.kind === 'handoff' && e.from === 'parent' && QA_ROLE_RE.test(String(e.to ?? ''))) {
      const matchedKey = sliceKey && acc.shipLastPassByKey[sliceKey] !== undefined
        ? sliceKey
        : (acc.shipLastPassByKey[fallbackKey] !== undefined ? fallbackKey : null);
      if (matchedKey) {
        const lastPassMs = acc.shipLastPassByKey[matchedKey];
        if (tsMs > lastPassMs) {
          const sec = (tsMs - lastPassMs) / 1000;
          if (sec >= 5 && sec <= 1800) acc.shipGaps.push(sec);
        }
        delete acc.shipLastPassByKey[matchedKey];
        if (sliceKey) delete acc.shipLastPassByKey[fallbackKey];
      }
    }
  }
}

export function finalizeIntegrityFold(acc, {
  views = { slices: [] },
  mode = resolveItem3Mode(),
} = {}) {
  let hasUiSliceFile = false;
  let hasMotionSliceFile = false;
  let hasMotionSliceText = false;
  for (const s of views?.slices ?? []) {
    if (!hasMotionSliceText && MOTION_UI_RE.test(`${s.goal ?? ''} ${s.accept ?? ''}`)) hasMotionSliceText = true;
    for (const raw of [...(s.cumulativeChangedFiles ?? []), ...(s.changedFiles ?? [])]) {
      const f = String(raw);
      if (!hasUiSliceFile && UI_FILE_EXT_RE.test(f)) hasUiSliceFile = true;
      if (!hasMotionSliceFile && MOTION_UI_RE.test(f)) hasMotionSliceFile = true;
    }
  }
  const hasUiFile = acc.hasUiEventFile || hasUiSliceFile;
  const isUiEligible = hasUiFile || acc.hasBrowserQa;

  const verifiedSettledCount = (views?.slices ?? []).filter(
    s => (s.settledRound ?? 0) >= 1 && (s.verifiers?.length ?? 0) > 0 && s.outcome !== 'passed-s2-skipped',
  ).length;
  const smallRunExempt = acc.eventCount < 20 || verifiedSettledCount < 3;

  const baseSignals = {
    structuredUserRejects: 0,
    postQaEscapeCount: 0,
    qaBypassCount: 0,
    perfRubberstamp: null,
    qaMotionMissingMp4: false,
    shipToQaMedianSec: null,
  };
  if (mode === 'off') {
    return {
      mode,
      isUiEligible,
      smallRunExempt,
      rawPenalty: 0,
      appliedPenalty: 0,
      cap: ITEM3_ROLLOUT.cap,
      signals: baseSignals,
      findings: [],
    };
  }

  const knownSlices = new Set((views?.slices ?? []).map(s => s.id));
  const structuredRejectKeys = new Set();
  for (const r of acc.userRejects) {
    if (r.isVisualTag && !isUiEligible) continue;
    if (r.slice) {
      if (!knownSlices.has(r.slice)) continue;
      const passAt = acc.firstPassMsBySlice[r.slice];
      if (passAt === undefined || r.orderKey < passAt) continue;
      structuredRejectKeys.add(`slice:${r.slice}`);
    } else if (acc.earliestAnyPassMs !== null && r.orderKey >= acc.earliestAnyPassMs) {
      structuredRejectKeys.add(`ev:${r.ts ?? r.idx}`);
    }
  }
  const structuredUserRejects = structuredRejectKeys.size;

  const postQaEscapeCount = (isUiEligible && !smallRunExempt && structuredUserRejects === 0 && acc.earliestAnyPassMs !== null)
    ? acc.escapeKeys.length
    : 0;
  const qaBypassCount = (isUiEligible && !smallRunExempt) ? acc.bypassKeys.length : 0;

  let perfRubberstamp = null;
  if (!smallRunExempt && acc.perfTotal >= 4 && acc.perfFails === 0 && acc.perfUnmeasured * 4 >= acc.perfTotal * 3) {
    perfRubberstamp = {
      unmeasured: acc.perfUnmeasured,
      total: acc.perfTotal,
      ratioPct: Number(((acc.perfUnmeasured * 100) / acc.perfTotal).toFixed(1)),
    };
  }

  const touchedMotion = acc.hasMotionEventFile || hasMotionSliceFile || hasMotionSliceText;
  const qaMotionMissingMp4 = Boolean(isUiEligible && !smallRunExempt && acc.hasBrowserQa && touchedMotion && !acc.hasVideoEvidence);
  const shipToQaMedianSec = (isUiEligible && !smallRunExempt && acc.shipGaps.length >= 2) ? median(acc.shipGaps) : null;

  const findings = [];
  let rawPenalty = 0;
  const isAdvisory = mode === 'advisory';
  const modeTag = isAdvisory ? ' [advisory 0pt]' : '';

  if (structuredUserRejects > 0 && !smallRunExempt) {
    rawPenalty = Math.min(ITEM3_ROLLOUT.cap, structuredUserRejects * 8);
    findings.push({
      id: 'structured-user-reject',
      category: 'verification-integrity',
      severity: isAdvisory ? 'low' : 'high',
      metric: `${structuredUserRejects} structured user-reject escape(s) logged after slice PASS${modeTag}`,
      fix: `Add a real-view visual/product gate (e.g. visual-director FAIL authority) and log escapes via \`hj-team report --kind user-reject --tag visual-escape "<summary>"\`. (${ITEM3_ROLLOUT.rollbackHint})`,
    });
  }

  if (postQaEscapeCount > 0) {
    findings.push({
      id: 'post-qa-user-escape',
      category: 'verification-integrity',
      severity: 'low',
      metric: `${postQaEscapeCount} free-text post-QA escape mention(s) on UI run [advisory 0pt]`,
      fix: 'Log confirmed user rejections via `hj-team report --kind user-reject --tag visual-escape "<summary>"` for deterministic tracking',
    });
  }

  if (qaBypassCount > 0) {
    findings.push({
      id: 'qa-harness-bypass',
      category: 'verification-integrity',
      severity: 'low',
      metric: `${qaBypassCount} QA/audit event(s) mentioned disabling a live signal or bypassing harness [advisory 0pt]`,
      fix: 'Enforce No-Bypass rule in project web-qa overlay: never disable BroadcastChannel/sync/network guards to force PASS',
    });
  }

  if (perfRubberstamp) {
    findings.push({
      id: 'perf-unmeasured-rubberstamp',
      category: 'verification-integrity',
      severity: 'low',
      metric: `perf-reviewer passed ${perfRubberstamp.unmeasured}/${perfRubberstamp.total} (${perfRubberstamp.ratioPct}%) without runtime measurement and 0% catch rate [advisory 0pt]`,
      fix: 'Restrict perf-reviewer to verifyStage: 2 post-build measured checks only (bundle/rAF/latency)',
    });
  }

  if (qaMotionMissingMp4) {
    findings.push({
      id: 'qa-motion-missing-mp4',
      category: 'verification-integrity',
      severity: 'low',
      metric: 'Motion/transition UI changed and browser QA ran, but no .mp4/.webm motion evidence was recorded [advisory 0pt]',
      fix: 'Capture continuous frames / mp4 via ffmpeg or rAF probe on motion-sensitive slices',
    });
  }

  if (shipToQaMedianSec !== null && shipToQaMedianSec > 90) {
    findings.push({
      id: 'serial-ship-pipeline',
      category: 'verification-integrity',
      severity: 'low',
      metric: `Review PASS -> QA handoff median gap ${shipToQaMedianSec}s (> 90s) [advisory 0pt]`,
      fix: 'Run static gates in parallel with production build and dispatch web-qa with a ready-sentinel in one PO turn',
    });
  }

  const appliedPenalty = mode === 'calibrated' ? Math.min(ITEM3_ROLLOUT.cap, rawPenalty) : 0;

  return {
    mode,
    isUiEligible,
    smallRunExempt,
    rawPenalty,
    appliedPenalty,
    cap: ITEM3_ROLLOUT.cap,
    signals: {
      structuredUserRejects,
      postQaEscapeCount,
      qaBypassCount,
      perfRubberstamp,
      qaMotionMissingMp4,
      shipToQaMedianSec,
    },
    findings,
  };
}

export function evaluateVerificationIntegrity({
  events = [],
  views = { slices: [] },
  mode = resolveItem3Mode(),
} = {}) {
  const acc = createIntegrityFold();
  for (let i = 0; i < events.length; i++) foldIntegrityEvent(acc, events[i], i);
  return finalizeIntegrityFold(acc, { views, mode });
}

// Post-rollout safety monitor driven solely by active pending SIM entries (no hardcoded IDs or dates).
// Alerts are advisory triggers for human/looper review (never automatic code rollback).
export function evaluateItem3RolloutHealth(audits = [], simLedger = null, {
  nowMs = Date.now(),
  mode = resolveItem3Mode(),
} = {}) {
  const pendingItem = (simLedger?.entries ?? []).find(
    e => e.verdict === 'pending' && ITEM3_SIM_CAUSE_RE.test(String(e.rootCause ?? '')),
  ) ?? null;
  const appliedAtMs = parseIsoMs(pendingItem?.ts);
  const appliedAt = appliedAtMs !== null ? new Date(appliedAtMs).toISOString().slice(0, 10) : null;
  const daysSinceRollout = appliedAtMs !== null
    ? Math.max(0, Math.floor((nowMs - appliedAtMs) / 86400_000))
    : null;

  const postRollout = appliedAtMs !== null
    ? (audits ?? []).filter(a => {
      const startMs = parseIsoMs(a.startedAt ?? a.updatedAt);
      return startMs !== null && startMs >= appliedAtMs && startMs <= nowMs;
    })
    : [];
  const postRolloutSubstantial = postRollout.filter(a => !(a.metrics?.verificationIntegrity?.smallRunExempt ?? true));
  const triggered = postRolloutSubstantial.filter(a => (a.metrics?.verificationIntegrity?.rawPenalty ?? 0) > 0);
  const triggerRatePct = postRolloutSubstantial.length
    ? Number(((triggered.length * 100) / postRolloutSubstantial.length).toFixed(1))
    : 0;
  const overThreshold = postRolloutSubstantial.length >= ITEM3_ROLLOUT.overtriggerMinRuns
    && (triggered.length * 100) > (postRolloutSubstantial.length * ITEM3_ROLLOUT.overtriggerRatePct);

  const cwdFlag = pendingItem?.projectRoot ? ` --cwd ${pendingItem.projectRoot}` : '';
  const revertCmd = pendingItem
    ? `hj-team meta-ledger resolve ${pendingItem.id}${cwdFlag} --verdict revert --after "<observed-fpr>"`
    : null;
  const keepCmd = pendingItem
    ? `hj-team meta-ledger resolve ${pendingItem.id}${cwdFlag} --verdict keep --after "<observed-fpr>"`
    : null;

  const findings = [];
  if (mode === 'calibrated' && pendingItem && overThreshold) {
    findings.push({
      id: 'item3-overtrigger-watch',
      severity: 'high',
      count: triggered.length,
      runs: triggered.slice(0, 6).map(a => a.runId),
      sampleMetric: `Item 3 integrity penalties triggered on ${triggered.length}/${postRolloutSubstantial.length} (${triggerRatePct}%) sampled post-rollout runs since ${appliedAt} (> ${ITEM3_ROLLOUT.overtriggerRatePct}% watch threshold; alert only)`,
      fix: `Audit triggered runs; disable via \`${ITEM3_ROLLOUT.envVar}=advisory\` and record via \`${revertCmd}\``,
    });
  }

  if (pendingItem && daysSinceRollout !== null && daysSinceRollout >= ITEM3_ROLLOUT.reviewAfterDays) {
    findings.push({
      id: 'item3-review-due',
      severity: 'medium',
      count: 1,
      runs: ['rollout'],
      sampleMetric: `Pending SIM ${pendingItem.id} (${appliedAt}) reached ${daysSinceRollout}d (>= ${ITEM3_ROLLOUT.reviewAfterDays}d; ${triggered.length}/${postRolloutSubstantial.length} sampled triggers)`,
      fix: `Re-measure post-rollout FPR, then run \`${keepCmd}\` (or \`${revertCmd}\`)`,
    });
  }

  return {
    mode,
    cap: ITEM3_ROLLOUT.cap,
    appliedAt,
    reviewAfterDays: ITEM3_ROLLOUT.reviewAfterDays,
    daysSinceRollout,
    postRolloutRuns: postRollout.length,
    postRolloutSubstantialRuns: postRolloutSubstantial.length,
    triggeredRuns: triggered.length,
    triggerRatePct,
    pendingSimId: pendingItem?.id ?? null,
    pendingSimProjectRoot: pendingItem?.projectRoot ?? null,
    rollbackEnv: `${ITEM3_ROLLOUT.envVar}=advisory|off`,
    rollbackCommand: revertCmd,
    findings,
  };
}
