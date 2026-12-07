// Meta-Cognitive Self-Audit & Retrospective Engine for hc-team (`meta-audit` / `meta-retro`).
// Continuously evaluates live/completed runs AND Hindsight memory telemetry with ZERO LLM tokens,
// produces a 0..100 Meta-Health score, surfaces actionable `[Meta-Health Alert]` prescriptions
// into `po-brief` / `board`, and renders a local retrospective (lessons reach Hindsight through the PO session retain).

import { existsSync } from 'node:fs';
import { readFile, readdir, rename, stat, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { FYI_ONLY_KINDS, blackboardViews, isExcludedDiffPath, loadBlackboard } from './blackboard.mjs';

const AUDIT_SCHEMA_VERSION = 3;

const COLLISION_RE = /(shared|lock|compile break|blocked by|other slice|external failure|waiver|golden|rustfmt|hunk|not touching|my .* scope|overlap|collision|pre-existing|owned by)/i;
const ACK_RE = /\b(acknowledged|ack\b|thanks|thank you|confirmed|got it|will do|understood|noted|standing by)\b/i;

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

// Audit Hindsight runtime health (config, diag.jsonl, usage.jsonl, plugin.log, _tools.md).
export async function auditHindsightHealth({
  home = homedir(),
  projectRoot = null,
  presetsDir = join(home, '.herdr', 'hj-team'),
} = {}) {
  const cfgPath = join(home, '.hindsight', 'coding-agent.json');
  const logDir = join(home, '.hindsight', 'coding-agents-logs');
  const toolsPath = join(presetsDir, '_tools.md');

  const cfg = await readFile(cfgPath, 'utf8').then(JSON.parse).catch(() => null);
  const toolsText = await readFile(toolsPath, 'utf8').catch(() => '');
  const diagRaw = await readFile(join(logDir, 'diag.jsonl'), 'utf8').catch(() => '');
  const usageRaw = await readFile(join(logDir, 'usage.jsonl'), 'utf8').catch(() => '');
  const pluginRaw = await readFile(join(logDir, 'plugin.log'), 'utf8').catch(() => '');

  const diagRows = diagRaw.trim().split('\n').filter(Boolean).slice(-400).flatMap(l => { try { return [JSON.parse(l)]; } catch { return []; } });
  const usageRows = usageRaw.trim().split('\n').filter(Boolean).slice(-1000).flatMap(l => { try { return [JSON.parse(l)]; } catch { return []; } });
  const pluginLines = pluginRaw.trim().split('\n').filter(Boolean).slice(-200);

  const retainRows = diagRows.filter(r => r.event === 'retain_ok');
  const recallOk = diagRows.filter(r => r.event === 'inject_recall');
  const recallFail = diagRows.filter(r => r.event === 'inject_recall_failed');
  const pagesZero = diagRows.filter(r => r.event === 'pages_ok' && r.count === 0);
  const injectOk = diagRows.filter(r => r.event === 'inject_ok');

  const filepathRecallQueries = pluginLines.filter(l => /reflect goal.*Read \/Users\/|reflect goal.*hc-team\/runs\//i.test(l)).length;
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
      fix: 'Keep workers on `--hindsight-workers off` (default for new runs; live run: `hc-team tune <runId> --hindsight-workers off`, applied on the next refresh/spawn) or `read` with a semantic-first kickoff (`Task: <task> — Read <brief>`)',
    });
  }
  if (retainRows.length >= 60) {
    penalty += 15;
    findings.push({
      id: 'hindsight-worker-retain-spam',
      severity: 'high',
      metric: `${retainRows.length}/${diagRows.length} recent diag ops are retain_ok (median ${median(retainRows.map(r => r.ms).filter(Number.isFinite))}ms) — sub-workers pollute long-term repo bank with slice chatter`,
      fix: 'Keep workers on `--hindsight-workers off|read` (`HINDSIGHT_RETAIN_SESSIONS=0`; default for new runs, `hc-team tune <runId> --hindsight-workers off` + refresh for a live one); durable lessons reach Hindsight through the PO session retain',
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
      fix: 'Update _tools.md to point run-local queries to `hc-team board` and past failures/decisions to one focused `hindsight_reflect(query)`',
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

// Meta-Audit a specific hc-team run (plus Hindsight health).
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
  if (useCache && evSt && cachedSlot?.audit?.runId === runId) {
    const exactMatch = cachedSlot.cacheKey === cacheKey;
    const withinTtl = cachedSlot.schemaVersion === AUDIT_SCHEMA_VERSION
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
  const rawEventsText = await readFile(eventsPath, 'utf8').catch(() => '');
  const events = rawEventsText.trim().split('\n').filter(Boolean).flatMap(l => { try { return [JSON.parse(l)]; } catch { return []; } });
  const loaded = await loadBlackboard(runDir, { runId, hasParent: meta?.parent !== null, persist: false });
  const views = blackboardViews(loaded.state);

  // 1. PO queue pressure, FYI-only ratio, & first-pass yield
  const toParent = events.filter(e => e.to === 'parent');
  const recentToParent = toParent.slice(-120);
  const poInboxEvents = events.filter(e => e.kind === 'po-inbox');
  const fyiOnlyPoInboxCount = poInboxEvents.filter(e => FYI_ONLY_KINDS.has(e.item?.kind)).length;
  const fyiOnlyPoInboxPct = poInboxEvents.length ? Number(((fyiOnlyPoInboxCount * 100) / poInboxEvents.length).toFixed(1)) : 0;
  // Denominator includes every verified slice that settled at least once (avoids survivorship bias when r1-failed slices are later closed).
  const verifiedSettledSlices = views.slices.filter(
    s => (s.settledRound ?? 0) >= 1 && (s.verifiers?.length ?? 0) > 0 && s.outcome !== 'passed-s2-skipped',
  );
  const r1PassSlices = verifiedSettledSlices.filter(s => s.outcome === 'passed' && s.round === 1).length;
  const r1FirstPassYieldPct = verifiedSettledSlices.length ? Number(((r1PassSlices * 100) / verifiedSettledSlices.length).toFixed(1)) : null;
  const codegraphIndexed = meta?.projectRoot ? Boolean(cgSt) : null;
  const poGapsSec = [];
  for (let i = 1; i < recentToParent.length; i++) {
    const t0 = parseIsoMs(recentToParent[i - 1].ts);
    const t1 = parseIsoMs(recentToParent[i].ts);
    if (t0 !== null && t1 !== null && t1 >= t0 && (t1 - t0) < 3600_000) {
      poGapsSec.push((t1 - t0) / 1000);
    }
  }
  const poMedianGapSec = median(poGapsSec);
  const poBurst30Pct = poGapsSec.length
    ? Number(((poGapsSec.filter(g => g <= 30).length * 100) / poGapsSec.length).toFixed(1))
    : 0;
  const workerDefaultHandoffToPo = toParent.filter(e => e.from !== 'system' && e.kind === 'handoff').length;

  // 2. Peer collision & ack chatter
  const writerRoleIds = new Set(
    (preset?.roles ?? []).filter(r => !r.readOnly && !r.verify).map(r => r.id),
  );
  const isWriter = id => {
    if (!id || id === 'parent' || id === 'system') return false;
    if (writerRoleIds.has(id)) return true;
    const base = id.replace(/-\d+$/, '');
    return writerRoleIds.has(base) || id.startsWith('dev') || id === 'perf-bench';
  };
  let peerChatCount = 0;
  let collisionChatCount = 0;
  let ackChatCount = 0;
  for (const e of events) {
    const s = String(e.summary ?? '');
    const peer = isWriter(e.from) && isWriter(e.to);
    if (peer) peerChatCount++;
    if (COLLISION_RE.test(s) && !['ready', 'review', 'close'].includes(e.kind)) collisionChatCount++;
    if (ACK_RE.test(s) && !['ready', 'review', 'close'].includes(e.kind)) ackChatCount++;
  }
  const peerChatPct = events.length ? Number(((peerChatCount * 100) / events.length).toFixed(1)) : 0;
  const collisionPct = events.length ? Number(((collisionChatCount * 100) / events.length).toFixed(1)) : 0;

  // 3. Verifier ROI (catch rate & latency)
  const readyTimes = new Map(); // "S1:r1" -> ms
  const verifierStats = new Map(); // role -> { pass, fail, latenciesSec: [] }
  for (const e of events) {
    if (e.kind === 'ready' && e.slice) {
      const k = `${e.slice}:r${e.round ?? 1}`;
      const t = parseIsoMs(e.ts);
      if (t !== null && !readyTimes.has(k)) readyTimes.set(k, t);
    } else if (e.kind === 'review' && e.verdict && e.slice && e.from) {
      const st = verifierStats.get(e.from) ?? { pass: 0, fail: 0, latenciesSec: [] };
      if (e.verdict === 'fail') st.fail++;
      else st.pass++;
      const rt = readyTimes.get(`${e.slice}:r${e.round ?? 1}`);
      const vt = parseIsoMs(e.ts);
      if (rt !== null && vt !== null && vt >= rt && (vt - rt) <= 7200_000) {
        st.latenciesSec.push((vt - rt) / 1000);
      }
      verifierStats.set(e.from, st);
    }
  }
  const verifiers = [...verifierStats.entries()].map(([role, st]) => {
    const total = st.pass + st.fail;
    return {
      role,
      total,
      pass: st.pass,
      fail: st.fail,
      catchRatePct: total ? Number(((st.fail * 100) / total).toFixed(1)) : 0,
      medianSec: median(st.latenciesSec),
      p90Sec: p90(st.latenciesSec),
    };
  }).sort((a, b) => a.catchRatePct - b.catchRatePct);

  // 4. Diff hygiene & baseTree missing rate
  // Only dispatches that take a baseline: a NEW slice (`accept`) launched now on a writable role.
  // Follow-ups (`--slice`), read-only roles and dependency-waiting slices never carry a tree by design.
  const readOnlyRoleIds = new Set((preset?.roles ?? []).filter(r => r.readOnly).map(r => r.id));
  const isReadOnlyTarget = id => readOnlyRoleIds.has(id) || readOnlyRoleIds.has(String(id ?? '').replace(/-\d+$/, ''));
  const nonQueuedNewHandoffs = events.filter(e => e.kind === 'handoff' && e.from === 'parent' && e.slice && e.accept
    && !e.queued && !e.dequeued && !e.waitingDeps && !isReadOnlyTarget(e.to));
  const missingBaseTree = nonQueuedNewHandoffs.filter(e => !e.tree).length;
  let totalDiffFiles = 0, totalDiffBytes = 0, vendorDiffBytes = 0, maxDiffBytes = 0, maxDiffName = null;
  const slicesDir = join(runDir, 'slices');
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

  // Compute Meta-Health Score & Prescriptions
  const findings = [];
  let score = 100;

  if (poMedianGapSec !== null && poMedianGapSec < 30 && recentToParent.length >= 15) {
    score -= 22;
    findings.push({
      id: 'po-queue-saturation',
      severity: 'critical',
      metric: `PO median arrival gap ${poMedianGapSec}s (${poBurst30Pct}% <=30s, ${toParent.length} total PO msgs) — queue saturated (ρ > 1)`,
      fix: 'Set `--po-notify digest` or `exceptions` (live run: `hc-team tune <runId> --po-notify digest`; needs hc-teamd for the idle-boundary flush) and use `hc-team report` for silent progress',
    });
  }
  if (collisionPct >= 15 || peerChatPct >= 15) {
    score -= 22;
    findings.push({
      id: 'shared-tree-collision-chatter',
      severity: 'critical',
      metric: `Collision/lock/waiver chatter ${collisionPct}% (${collisionChatCount} msgs), Dev↔Dev peer chat ${peerChatPct}% (${peerChatCount} msgs)`,
      fix: 'Enable `worktree: true` on scalable writers, `--peer-delivery mailbox`, Wave 0 `--depends-on` + `--owns`, and `hc-team waive add` for shared known-red tests',
    });
  }
  for (const v of verifiers) {
    if (v.total >= 10 && v.catchRatePct < 5) {
      score -= 14;
      findings.push({
        id: `low-roi-verifier-${v.role}`,
        severity: 'high',
        metric: `Verifier ${v.role}: ${v.fail}/${v.total} fails (${v.catchRatePct}% catch rate), p90 latency ${v.p90Sec}s`,
        fix: `Add \`verifyWhen: { paths: [...], tags: ["visual"] }\` on role \`${v.role}\` (SMoA sparse routing) to eliminate ~70–90% wasted reviews`,
      });
    }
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
  if (nonQueuedNewHandoffs.length >= 10 && (missingBaseTree / nonQueuedNewHandoffs.length) > 0.25) {
    score -= 8;
    findings.push({
      id: 'missing-basetree',
      severity: 'medium',
      metric: `${missingBaseTree}/${nonQueuedNewHandoffs.length} new writable slices were dispatched without a baseTree snapshot (round-1 diff fell back to git HEAD)`,
      fix: 'The snapshot failed at dispatch: read the `Warning: tree snapshot failed` line that `hc-team send` printed (typically `git add -A` exceeding 15s on a very large or mostly-unhashed checkout); run `git status` once in that checkout to refresh its stat cache',
    });
  }
  if (workerDefaultHandoffToPo >= 10) {
    score -= 6;
    findings.push({
      id: 'worker-handoff-to-parent',
      severity: 'low',
      metric: `${workerDefaultHandoffToPo} worker→parent messages sent as kind=handoff instead of silent report/result`,
      fix: 'Use `hc-team report` (0 PTY interrupts) or `team_report` MCP tool for progress updates',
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

  const hindsight = includeHindsight
    ? await auditHindsightHealth({ home, projectRoot: meta?.projectRoot ?? null, presetsDir })
    : null;
  if (hindsight) {
    score -= Math.min(25, Math.round(hindsight.penalty * 0.5));
  }
  score = Math.max(0, Math.min(100, score));

  const grade = score >= 85 ? 'A' : score >= 70 ? 'B' : score >= 50 ? 'C' : score >= 30 ? 'D' : 'F';

  const result = {
    runId,
    presetId: meta?.presetId ?? null,
    score,
    grade,
    eventCount: events.length,
    sliceSummary: {
      total: views.slices.length,
      open: views.slices.filter(s => s.phase !== 'done').length,
      done: views.slices.filter(s => s.phase === 'done' && s.outcome !== 'closed').length,
      closed: views.slices.filter(s => s.outcome === 'closed').length,
    },
    metrics: {
      poToParentCount: toParent.length,
      poMedianGapSec,
      poBurst30Pct,
      poInboxEventCount: poInboxEvents.length,
      fyiOnlyPoInboxCount,
      fyiOnlyPoInboxPct,
      settledSliceCount: verifiedSettledSlices.length,
      r1PassSlices,
      r1FirstPassYieldPct,
      codegraphIndexed,
      peerChatCount,
      peerChatPct,
      collisionChatCount,
      collisionPct,
      ackChatCount,
      verifiers,
      totalDiffFiles,
      totalDiffBytes,
      vendorDiffBytes,
      maxDiffName,
      maxDiffBytes,
      missingBaseTree,
      nonQueuedNewHandoffs: nonQueuedNewHandoffs.length,
    },
    findings,
    ...(hindsight ? { hindsight } : {}),
  };
  if (useCache && evSt && meta?.projectRoot) {
    const tmp = `${cachePath}.${process.pid}.tmp`;
    const mergedSlots = {
      ...cachedSlots,
      [slotKey]: { schemaVersion: AUDIT_SCHEMA_VERSION, cacheKey, evSize: evSt.size, savedAt: Date.now(), audit: result },
    };
    await writeFile(tmp, JSON.stringify({ slots: mergedSlots, diffCache: nextDiffCache }), { mode: 0o600 })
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

export function renderMetaRetroMarkdown(audit, { decisions = [], facts = [], slices = [], baseRevision = 'unknown', projectRoot = null } = {}) {
  const lines = [
    `# Meta-Retrospective · #${audit.runId}${audit.presetId ? ` (${audit.presetId})` : ''} · Health ${audit.score}/100 (${audit.grade})`,
    '',
    `- Base: ${baseRevision || 'unknown'}`,
    '',
    'Automated zero-LLM meta-cognitive audit with local CoReMem rework anchors (stored locally; durable cross-session lessons reach Hindsight through the PO session retain).',
    '',
    '## Run Telemetry Summary',
    `- Events: ${audit.eventCount} · Slices: ${audit.sliceSummary.done} done, ${audit.sliceSummary.open} open, ${audit.sliceSummary.closed} closed${audit.metrics.r1FirstPassYieldPct !== null ? ` · R1 first-pass yield: ${audit.metrics.r1FirstPassYieldPct}% (${audit.metrics.r1PassSlices}/${audit.metrics.settledSliceCount})` : ''}`,
    `- PO Pressure: ${audit.metrics.poToParentCount} inbound msgs, median gap ${audit.metrics.poMedianGapSec ?? '-'}s (${audit.metrics.poBurst30Pct}% <= 30s)${audit.metrics.poInboxEventCount ? ` · FYI-only inbox: ${audit.metrics.fyiOnlyPoInboxCount}/${audit.metrics.poInboxEventCount} (${audit.metrics.fyiOnlyPoInboxPct}%)` : ''}`,
    `- CodeGraph indexed: ${audit.metrics.codegraphIndexed === null ? 'unknown' : audit.metrics.codegraphIndexed ? 'yes' : 'no'}`,
    `- Peer / Collision Chatter: ${audit.metrics.peerChatCount} Dev↔Dev (${audit.metrics.peerChatPct}%), ${audit.metrics.collisionChatCount} collision/lock (${audit.metrics.collisionPct}%)`,
    `- Diffs: ${audit.metrics.totalDiffFiles} files, ${(audit.metrics.totalDiffBytes / 1024 / 1024).toFixed(2)} MB total (${(audit.metrics.vendorDiffBytes / 1024 / 1024).toFixed(2)} MB vendored/lock bloat)`,
    '',
  ];
  if (audit.metrics.verifiers.length) {
    lines.push('## Verifier ROI', '');
    for (const v of audit.metrics.verifiers) {
      lines.push(`- \`${v.role}\`: ${v.fail}/${v.total} fails (${v.catchRatePct}% catch rate), median ${v.medianSec ?? '-'}s, p90 ${v.p90Sec ?? '-'}s`);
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
