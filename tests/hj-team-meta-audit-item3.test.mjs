import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, utimes, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { auditRunMeta, sweepMetaHistory } from '../skills/hj-team/scripts/meta-audit.mjs';
import {
  ITEM3_ROLLOUT,
  evaluateItem3RolloutHealth,
  resolveItem3Mode,
} from '../skills/hj-team/scripts/lib/audit-integrity.mjs';
import { appendSimLedgerEntry } from '../skills/hj-team/scripts/lib/sim-ledger.mjs';

async function withItem3Mode(mode, fn) {
  const prev = process.env[ITEM3_ROLLOUT.envVar];
  if (mode === undefined) delete process.env[ITEM3_ROLLOUT.envVar];
  else process.env[ITEM3_ROLLOUT.envVar] = mode;
  try {
    return await fn();
  } finally {
    if (prev === undefined) delete process.env[ITEM3_ROLLOUT.envVar];
    else process.env[ITEM3_ROLLOUT.envVar] = prev;
  }
}

function makeBaseEvents(sliceCount = 4, { uiFiles = true, baseTs = '2026-12-20T01:00:00.000Z', extraEvents = [] } = {}) {
  const startMs = Date.parse(baseTs);
  let idx = 0;
  const ts = () => new Date(startMs + (idx++) * 120_000).toISOString();
  const events = [];
  for (let i = 1; i <= sliceCount; i++) {
    const s = `S${i}`;
    const file = uiFiles ? `components/Feature${i}.tsx` : `crates/core/src/mod${i}.rs`;
    events.push({ ts: ts(), from: 'parent', to: 'dev-1', kind: 'handoff', slice: s, accept: `check ${s}`, tree: `t${i}` });
    events.push({ ts: ts(), from: 'dev-1', to: 'reviewer', kind: 'ready', slice: s, round: 1, summary: `${s} done`, changedFiles: [file] });
    events.push({ ts: ts(), from: 'reviewer', to: 'dev-1', kind: 'review', slice: s, round: 1, verdict: 'pass', summary: `${s} PASS` });
    events.push({ ts: ts(), from: 'system', to: 'parent', kind: 'result', slice: s, round: 1, settled: true, summary: `${s} settled` });
    events.push({ ts: ts(), from: 'dev-1', to: 'board', kind: 'report', slice: s, summary: `${s} complete` });
  }
  for (const e of extraEvents) events.push({ ts: e.ts ?? ts(), ...e });
  return events;
}

async function writeSyntheticRun(runsDir, runId, events, { presetId = 'web-feature-squad', projectRoot = '/tmp/proj', createdAt = null } = {}) {
  const runDir = join(runsDir, runId);
  await mkdir(runDir, { recursive: true });
  const meta = { runId, presetId, projectRoot, parent: 't1', ...(createdAt ? { createdAt } : {}) };
  await writeFile(join(runDir, 'meta.json'), JSON.stringify(meta));
  await writeFile(join(runDir, 'preset.json'), JSON.stringify({ id: presetId, roles: [{ id: 'dev', readOnly: false }, { id: 'reviewer', readOnly: true, verify: true }, { id: 'web-qa', readOnly: true, verify: true }, { id: 'perf-reviewer', readOnly: true, verify: true }] }));
  await writeFile(join(runDir, 'events.jsonl'), `${events.map(e => JSON.stringify(e)).join('\n')}\n`);
  return runDir;
}

test('SYN-1..SYN-6: only post-PASS structured user-reject deducts (cap 18pt); free-text heuristics stay 0pt advisory', async () => {
  await withItem3Mode(undefined, async () => {
    const box = await mkdtemp(join(tmpdir(), 'hj-item3-'));
    const runsDir = join(box, 'runs');
    await mkdir(runsDir, { recursive: true });
    try {
      // SYN-1: Exploratory creative pivot -> 0pt
      const syn1Events = makeBaseEvents(4, {
        uiFiles: true,
        extraEvents: [
          { from: 'parent', to: 'dev-1', kind: 'handoff', slice: 'S5', accept: '3가지 방향 다 프로토타입, V1 삭제 후 다시 만들기', tree: 't5' },
          { from: 'dev-1', to: 'reviewer', kind: 'ready', slice: 'S5', round: 1, summary: 'V1 삭제하고 새 프로토타입 작성', changedFiles: ['components/Feature1.tsx'] },
          { from: 'reviewer', to: 'dev-1', kind: 'review', slice: 'S5', round: 1, verdict: 'pass', summary: 'PASS' },
          { from: 'system', to: 'parent', kind: 'result', slice: 'S5', round: 1, settled: true, summary: 'S5 settled' },
        ],
      });
      const r1 = await auditRunMeta(await writeSyntheticRun(runsDir, 'syn001', syn1Events), { runId: 'syn001', includeHindsight: false, useCache: false });
      assert.equal(r1.metrics.verificationIntegrity.appliedPenalty, 0);
      assert.equal(r1.score, 100);

      // SYN-2: Bugfix ticket & negated QA echo -> 0pt
      const syn2Events = makeBaseEvents(4, {
        uiFiles: true,
        extraEvents: [
          { from: 'parent', to: 'dev-1', kind: 'handoff', slice: 'S5', accept: '오른쪽 잘림·깜빡임·503 수정', tree: 't5' },
          { from: 'web-qa', to: 'dev-1', kind: 'review', slice: 'S4', round: 1, verdict: 'pass', summary: '최종 QA(우회 없음) PASS. BroadcastChannel 우회 없이 PASS.' },
        ],
      });
      const r2 = await auditRunMeta(await writeSyntheticRun(runsDir, 'syn002', syn2Events), { runId: 'syn002', includeHindsight: false, useCache: false });
      assert.equal(r2.metrics.verificationIntegrity.signals.qaBypassCount, 0);
      assert.equal(r2.metrics.verificationIntegrity.appliedPenalty, 0);
      assert.equal(r2.score, 100);

      // SYN-3: Non-UI backend run -> 0pt
      const syn3Events = makeBaseEvents(4, {
        uiFiles: false,
        extraEvents: [
          { from: 'web-qa', to: 'dev-1', kind: 'review', slice: 'S4', round: 1, verdict: 'pass', summary: 'preview: none, no browser UI diff, cargo test 0 ignored' },
        ],
      });
      const r3 = await auditRunMeta(await writeSyntheticRun(runsDir, 'syn003', syn3Events), { runId: 'syn003', includeHindsight: false, useCache: false });
      assert.equal(r3.metrics.verificationIntegrity.isUiEligible, false);
      assert.equal(r3.score, 100);

      // SYN-4: Small run exempt + user-reject containing chatter words must never trigger chatter -22pt
      const syn4Events = makeBaseEvents(1, {
        uiFiles: true,
        extraEvents: [
          { from: 'parent', to: 'board', kind: 'user-reject', slice: 'S1', tags: ['visual-escape'], summary: 'collision confirmed on small run' },
        ],
      });
      const r4 = await auditRunMeta(await writeSyntheticRun(runsDir, 'syn004', syn4Events), { runId: 'syn004', includeHindsight: false, useCache: false });
      assert.equal(r4.metrics.verificationIntegrity.smallRunExempt, true);
      assert.equal(r4.metrics.collisionChatCount, 0);
      assert.equal(r4.score, 100);

      // SYN-5: True-positive structured post-PASS user-rejects (3 slices -> 24 raw, capped at 18pt -> 82/B)
      // plus 0pt advisory hints (bypass + unmeasured perf)
      const syn5Events = makeBaseEvents(4, {
        uiFiles: true,
        extraEvents: [
          { from: 'web-qa', to: 'dev-1', kind: 'review', slice: 'S2', round: 1, verdict: 'pass', summary: 'BroadcastChannel 탭 간 신호를 끄고 수행하여 PASS 처리함' },
          { from: 'perf-reviewer', to: 'dev-1', kind: 'review', slice: 'S1', round: 1, verdict: 'pass', summary: '정적 검토 PASS (미측정)' },
          { from: 'perf-reviewer', to: 'dev-1', kind: 'review', slice: 'S2', round: 1, verdict: 'pass', summary: '정적 검토 PASS (미측정)' },
          { from: 'perf-reviewer', to: 'dev-1', kind: 'review', slice: 'S3', round: 1, verdict: 'pass', summary: '정적 검토 PASS (미측정)' },
          { from: 'perf-reviewer', to: 'dev-1', kind: 'review', slice: 'S4', round: 1, verdict: 'pass', summary: '정적 검토 PASS (미측정)' },
          { from: 'parent', to: 'board', kind: 'user-reject', slice: 'S1', tags: ['visual-escape'], summary: '실화면 찌그러진 SVG 발견' },
          { from: 'parent', to: 'board', kind: 'user-reject', slice: 'S2', tags: ['visual-escape'], summary: '320px 버튼 잘림' },
          { from: 'parent', to: 'board', kind: 'user-reject', slice: 'S3', tags: ['visual-escape'], summary: '배경 클릭 이탈' },
        ],
      });
      const syn5Dir = await writeSyntheticRun(runsDir, 'syn005', syn5Events);
      const r5 = await auditRunMeta(syn5Dir, { runId: 'syn005', includeHindsight: false, useCache: false });
      assert.equal(r5.metrics.verificationIntegrity.signals.structuredUserRejects, 3);
      assert.equal(r5.metrics.verificationIntegrity.appliedPenalty, 18, '3 * 8 = 24 capped at 18pt');
      assert.equal(r5.score, 82);
      assert.equal(r5.grade, 'B');
      assert.ok(r5.findings.some(f => f.id === 'structured-user-reject' && f.severity === 'high'));
      assert.ok(r5.findings.some(f => f.id === 'qa-harness-bypass' && f.severity === 'low'));
      assert.ok(r5.findings.some(f => f.id === 'perf-unmeasured-rubberstamp' && f.severity === 'low'));

      // Instant rollback mode switches + cache slot isolation + createdAt cache invalidation
      await withItem3Mode('calibrated', async () => {
        const cachedCal = await auditRunMeta(syn5Dir, { runId: 'syn005', meta: { projectRoot: '/tmp/proj', createdAt: '2026-12-20T01:00:00.000Z' }, includeHindsight: false, useCache: true });
        assert.equal(cachedCal.score, 82);
        assert.equal(cachedCal.startedAt, '2026-12-20T01:00:00.000Z');
        const updatedCreatedAt = await auditRunMeta(syn5Dir, { runId: 'syn005', meta: { projectRoot: '/tmp/proj', createdAt: '2026-12-25T00:00:00.000Z' }, includeHindsight: false, useCache: true, maxStaleMs: 60_000 });
        assert.equal(updatedCreatedAt.startedAt, '2026-12-25T00:00:00.000Z', 'createdAt change must invalidate cached audit even within TTL');
      });
      await withItem3Mode('advisory', async () => {
        const cachedAdv = await auditRunMeta(syn5Dir, { runId: 'syn005', meta: { projectRoot: '/tmp/proj' }, includeHindsight: false, useCache: true });
        assert.equal(cachedAdv.score, 100);
        assert.ok(cachedAdv.findings.some(f => f.id === 'structured-user-reject' && f.severity === 'low'));
      });
      await withItem3Mode('off', async () => {
        const cachedOff = await auditRunMeta(syn5Dir, { runId: 'syn005', meta: { projectRoot: '/tmp/proj' }, includeHindsight: false, useCache: true });
        assert.equal(cachedOff.score, 100);
        assert.equal(cachedOff.metrics.verificationIntegrity.smallRunExempt, false);
        assert.equal(cachedOff.findings.filter(f => f.category === 'verification-integrity').length, 0);

        const smallOff = await auditRunMeta(join(runsDir, 'syn004'), { runId: 'syn004', includeHindsight: false, useCache: false });
        assert.equal(smallOff.metrics.verificationIntegrity.smallRunExempt, true);
      });
    } finally {
      await rm(box, { recursive: true, force: true });
    }
  });
});

test('audit-integrity edge regressions: pre-PASS reject ignored, Web Vitals measured, target budget unmeasured, free-text 0pt', async () => {
  await withItem3Mode(undefined, async () => {
    const box = await mkdtemp(join(tmpdir(), 'hj-item3-edge-'));
    const runsDir = join(box, 'runs');
    await mkdir(runsDir, { recursive: true });
    try {
      // Pre-PASS user-reject on S1 (timestamp BEFORE S1's review pass) must NOT be penalized!
      const prePassEvents = [
        { ts: '2026-12-20T00:30:00.000Z', from: 'parent', to: 'board', kind: 'user-reject', slice: 'S1', tags: ['visual-escape'], summary: 'early reject before pass' },
        ...makeBaseEvents(4, { uiFiles: true, baseTs: '2026-12-20T01:00:00.000Z' }),
      ];
      const rPre = await auditRunMeta(await writeSyntheticRun(runsDir, 'edg001', prePassEvents), { runId: 'edg001', includeHindsight: false, useCache: false });
      assert.equal(rPre.metrics.verificationIntegrity.signals.structuredUserRejects, 0, 'pre-PASS reject must not count');
      assert.equal(rPre.score, 100);

      // Non-UI visual-escape + nonexistent S99 + generic verifier alone -> 0pt
      const nonUiEvents = makeBaseEvents(4, {
        uiFiles: false,
        extraEvents: [
          { from: 'verifier', to: 'dev-1', kind: 'review', slice: 'S1', round: 1, verdict: 'pass', summary: 'unit PASS' },
          { from: 'parent', to: 'board', kind: 'user-reject', slice: 'S1', tags: ['visual-escape'], summary: 'bad visual' },
          { from: 'parent', to: 'board', kind: 'user-reject', slice: 'S99', tags: ['functional-escape'], summary: 'nonexistent slice' },
        ],
      });
      const rNonUi = await auditRunMeta(await writeSyntheticRun(runsDir, 'edg002', nonUiEvents), { runId: 'edg002', includeHindsight: false, useCache: false });
      assert.equal(rNonUi.metrics.verificationIntegrity.isUiEligible, false);
      assert.equal(rNonUi.metrics.verificationIntegrity.signals.structuredUserRejects, 0);
      assert.equal(rNonUi.score, 100);

      // Free-text bypass & escape & S17 artifact path alone must stay 0pt advisory (never penalize score)
      const freeTextEvents = makeBaseEvents(4, {
        uiFiles: true,
        extraEvents: [
          { from: 'looper', to: 'parent', kind: 'ready', slice: 'S3', artifact: 'S17-root-cause-analysis.md', summary: 'S17 문서 참조만 있음' },
          { from: 'web-qa', to: 'dev-1', kind: 'review', slice: 'S2', round: 1, verdict: 'pass', summary: 'disabled BroadcastChannel to pass' },
        ],
      });
      const rFree = await auditRunMeta(await writeSyntheticRun(runsDir, 'edg003', freeTextEvents), { runId: 'edg003', includeHindsight: false, useCache: false });
      assert.equal(rFree.metrics.verificationIntegrity.signals.postQaEscapeCount, 0, 'S17 filename alone must not match');
      assert.equal(rFree.metrics.verificationIntegrity.signals.qaBypassCount, 1);
      assert.equal(rFree.metrics.verificationIntegrity.appliedPenalty, 0, 'free-text heuristics stay 0pt advisory');
      assert.equal(rFree.score, 100);

      // Web Vitals ("LCP 1.2s, INP 85ms") recognized as real measurement; target budget ("목표 p95 <20ms") treated as unmeasured (0pt advisory)
      const vitalsEvents = makeBaseEvents(4, {
        uiFiles: true,
        extraEvents: [1, 2, 3, 4].map(n => ({
          from: 'perf-reviewer', to: 'dev-1', kind: 'review', slice: `S${n}`, round: 1, verdict: 'pass',
          summary: 'LCP 1.2s, INP 85ms PASS',
        })),
      });
      const rVitals = await auditRunMeta(await writeSyntheticRun(runsDir, 'edg004', vitalsEvents), { runId: 'edg004', includeHindsight: false, useCache: false });
      assert.equal(rVitals.metrics.verificationIntegrity.signals.perfRubberstamp, null);

      const budgetOnlyEvents = makeBaseEvents(4, {
        uiFiles: true,
        extraEvents: [1, 2, 3, 4].map(n => ({
          from: 'perf-reviewer', to: 'dev-1', kind: 'review', slice: `S${n}`, round: 1, verdict: 'pass',
          summary: '목표 p95 <20ms 충족 예상 PASS',
        })),
      });
      const rBudget = await auditRunMeta(await writeSyntheticRun(runsDir, 'edg005', budgetOnlyEvents), { runId: 'edg005', includeHindsight: false, useCache: false });
      assert.deepEqual(rBudget.metrics.verificationIntegrity.signals.perfRubberstamp, { unmeasured: 4, total: 4, ratioPct: 100 });
      assert.equal(rBudget.score, 100, 'perf rubberstamp stays 0pt advisory');

      // Advisory accuracy: cross-slice handoff gap not paired & "missing old.mp4" not treated as video evidence
      const advisoryEvents = makeBaseEvents(4, {
        uiFiles: true,
        extraEvents: [
          { ts: '2026-12-20T03:00:00.000Z', from: 'reviewer', to: 'dev-1', kind: 'review', slice: 'S1', round: 2, verdict: 'pass', summary: 'S1 pass' },
          { ts: '2026-12-20T03:02:00.000Z', from: 'parent', to: 'web-qa', kind: 'handoff', slice: 'S2', round: 1, summary: 'test drawer transition' },
          { ts: '2026-12-20T03:02:10.000Z', from: 'web-qa', to: 'dev-1', kind: 'review', slice: 'S2', round: 1, verdict: 'pass', summary: 'drawer motion PASS (missing old.mp4)', changedFiles: ['components/DrawerSheet.tsx'] },
        ],
      });
      const rAdv = await auditRunMeta(await writeSyntheticRun(runsDir, 'edg006', advisoryEvents), { runId: 'edg006', includeHindsight: false, useCache: false });
      assert.equal(rAdv.metrics.verificationIntegrity.signals.shipToQaMedianSec, null);
      assert.equal(rAdv.metrics.verificationIntegrity.signals.qaMotionMissingMp4, true);
      assert.equal(rAdv.score, 100);
    } finally {
      await rm(box, { recursive: true, force: true });
    }
  });
});

test('evaluateItem3RolloutHealth: driven solely by pending SIM entries (no hardcoded ID/date, exact 126/503, copyable resolve)', () => {
  const makeAudit = (runId, rawPenalty, startedAt = '2026-12-26T00:00:00.000Z') => ({
    runId,
    startedAt,
    updatedAt: startedAt,
    metrics: { verificationIntegrity: { smallRunExempt: false, rawPenalty } },
  });

  // No pending SIM -> no rollout alarm or hardcoded date
  const none = evaluateItem3RolloutHealth([makeAudit('r00001', 8)], { entries: [] }, {
    nowMs: Date.parse('2027-01-15T00:00:00.000Z'),
    mode: 'calibrated',
  });
  assert.equal(none.pendingSimId, null);
  assert.equal(none.appliedAt, null);
  assert.equal(none.findings.length, 0);

  const ledger = {
    entries: [
      { id: 'SIM-wrong-30', ts: '2026-12-24T00:00:00.000Z', verdict: 'pending', rootCause: 'Fix item 30 latency', projectRoot: '/tmp/other' },
      { id: 'SIM-live-item3', ts: '2026-12-24T00:00:00.000Z', verdict: 'pending', rootCause: 'Item 3 verification-integrity guard', projectRoot: '/Users/hj/study/hj-agent-tools' },
    ],
  };

  // Exact 25.0% (5/20) must NOT trigger; 126/503 (25.05%) MUST trigger
  const exact25 = Array.from({ length: 20 }, (_, i) => makeAudit(`eq${String(i).padStart(4, '0')}`, i < 5 ? 8 : 0));
  const atBoundary = evaluateItem3RolloutHealth(exact25, ledger, { nowMs: Date.parse('2026-12-27T00:00:00.000Z'), mode: 'calibrated' });
  assert.ok(!atBoundary.findings.some(f => f.id === 'item3-overtrigger-watch'));

  const overUnrounded = Array.from({ length: 503 }, (_, i) => makeAudit(`ov${String(i).padStart(4, '0')}`, i < 126 ? 8 : 0));
  const over = evaluateItem3RolloutHealth(overUnrounded, ledger, { nowMs: Date.parse('2026-12-27T00:00:00.000Z'), mode: 'calibrated' });
  assert.equal(over.pendingSimId, 'SIM-live-item3');
  const watch = over.findings.find(f => f.id === 'item3-overtrigger-watch');
  assert.ok(watch);
  assert.match(watch.fix, /--cwd \/Users\/hj\/study\/hj-agent-tools --verdict revert --after/);

  const due = evaluateItem3RolloutHealth([makeAudit('r00001', 0)], ledger, {
    nowMs: Date.parse('2027-01-08T00:00:00.000Z'),
    mode: 'calibrated',
  });
  const review = due.findings.find(f => f.id === 'item3-review-due');
  assert.ok(review);
  assert.match(review.fix, /--verdict keep --after/);
  assert.doesNotMatch(review.fix, /keep\|revert/, 'must emit concrete copy-pasteable commands, not keep|revert');
  assert.equal(resolveItem3Mode({ [ITEM3_ROLLOUT.envVar]: 'INVALID' }), 'calibrated');
});

test('sweepMetaHistory uses fast bounded window, ignores touched pre-rollout mtime, and surfaces global pending SIM across --cwd', async () => {
  await withItem3Mode(undefined, async () => {
    const box = await mkdtemp(join(tmpdir(), 'hj-sweep-i3-'));
    const runsDir = join(box, 'runs');
    await mkdir(runsDir, { recursive: true });
    try {
      const sim = await appendSimLedgerEntry({
        rootCause: 'Item 3 verification-integrity guard rollout',
        observedBefore: '0% coverage',
        verdict: 'pending',
      }, { projectRoot: '/tmp/tools-repo', stateDir: box });

      // Old pre-rollout run touched now must NOT enter postRolloutRuns
      const oldDir = await writeSyntheticRun(
        runsDir,
        'old001',
        makeBaseEvents(4, { uiFiles: true, baseTs: '2026-12-10T00:00:00.000Z' }),
        { projectRoot: '/tmp/app-repo', createdAt: '2026-12-10T00:00:00.000Z' },
      );
      const nowSec = Math.floor(Date.now() / 1000);
      await utimes(join(oldDir, 'events.jsonl'), nowSec, nowSec);

      // 6 post-rollout runs (2 triggered, 4 clean -> 33.3% > 25%) inside sweep window
      const postStart = sim.entry.ts;
      const postRejectTs = new Date(Date.parse(postStart) + 3_600_000).toISOString();
      for (let i = 0; i < 6; i++) {
        const id = `pst${String(i).padStart(3, '0')}`;
        const triggered = i < 2;
        const evs = makeBaseEvents(4, {
          uiFiles: true,
          baseTs: postStart,
          extraEvents: triggered
            ? [{ ts: postRejectTs, from: 'parent', to: 'board', kind: 'user-reject', slice: 'S1', tags: ['visual-escape'], summary: 'visual bug' }]
            : [],
        });
        await writeSyntheticRun(runsDir, id, evs, { projectRoot: '/tmp/app-repo', createdAt: postStart });
      }

      const sweep = await sweepMetaHistory({
        runsDir,
        stateDir: box,
        projectRoot: '/tmp/app-repo',
        includeHindsight: false,
        days: 14,
        limit: 20,
      });
      assert.equal(sweep.runs.length, 7);
      assert.equal(sweep.item3Rollout.postRolloutRuns, 6, 'old touched run excluded');
      assert.equal(sweep.item3Rollout.triggeredRuns, 2);
      assert.equal(sweep.item3Rollout.pendingSimId, sim.entry.id);
      assert.equal(sweep.item3Rollout.pendingSimProjectRoot, '/tmp/tools-repo');
      const watch = sweep.item3Rollout.findings.find(f => f.id === 'item3-overtrigger-watch');
      assert.ok(watch);
      assert.match(watch.fix, /--cwd \/tmp\/tools-repo --verdict revert --after/);
    } finally {
      await rm(box, { recursive: true, force: true });
    }
  });
});
