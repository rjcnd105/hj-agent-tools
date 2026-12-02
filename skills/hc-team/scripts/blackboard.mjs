import { open, readFile, rename, stat, unlink, writeFile } from 'node:fs/promises';
import { randomBytes } from 'node:crypto';
import { join } from 'node:path';

export const BLACKBOARD_VERSION = 1;

export const DEFAULT_DIFF_EXCLUDES = [
  'vendor/**',
  '**/vendor/**',
  'third_party/**',
  '**/third_party/**',
  'node_modules/**',
  '**/node_modules/**',
  'Cargo.lock',
  '**/Cargo.lock',
  'package-lock.json',
  '**/package-lock.json',
  'pnpm-lock.yaml',
  '**/pnpm-lock.yaml',
  'yarn.lock',
  '**/yarn.lock',
  'bun.lock',
  '**/bun.lock',
  'bun.lockb',
  '**/bun.lockb',
];

const PO_GUIDANCE_KINDS = new Set(['handoff', 'review', 'result', 'ask']);
const VERDICT_VALUES = new Set(['pass', 'fail']);
const DECISION_LOG_MIN_IMPORTANCE = 3;

const oneLine = text => String(text ?? '').replace(/\s+/g, ' ').trim();
const normPath = p => String(p ?? '').replace(/\\/g, '/').replace(/^\.\//, '').replace(/\/+$/, '');

// Lightweight POSIX glob matcher supporting **, *, ? and directory prefixes.
export function globToRegex(pattern) {
  const clean = normPath(pattern);
  if (!clean) return /^$/;
  let rx = '^';
  for (let i = 0; i < clean.length; i++) {
    const ch = clean[i];
    if (ch === '*') {
      if (clean[i + 1] === '*') {
        if (clean[i + 2] === '/') {
          rx += '(?:.*/)?';
          i += 2;
        } else {
          rx += '.*';
          i += 1;
        }
      } else {
        rx += '[^/]*';
      }
    } else if (ch === '?') {
      rx += '[^/]';
    } else if (/[.+^${}()|[\]\\]/.test(ch)) {
      rx += `\\${ch}`;
    } else {
      rx += ch;
    }
  }
  rx += '$';
  return new RegExp(rx);
}

export function globMatch(pattern, filePath) {
  const cleanPattern = normPath(pattern);
  const cleanPath = normPath(filePath);
  if (!cleanPattern || !cleanPath) return false;
  if (cleanPattern === cleanPath) return true;
  if (!/[*?]/.test(cleanPattern) && cleanPath.startsWith(`${cleanPattern}/`)) return true;
  return globToRegex(cleanPattern).test(cleanPath);
}

export function matchAnyGlob(patterns, filePath) {
  return (patterns ?? []).some(pattern => globMatch(pattern, filePath));
}

export function isExcludedDiffPath(filePath, excludes = DEFAULT_DIFF_EXCLUDES) {
  return matchAnyGlob(excludes, filePath);
}

// Extract changed file paths from `git diff --numstat` or unified `diff --git` text.
export function extractChangedFilesFromNumstat(numstatText = '') {
  const files = [];
  const seen = new Set();
  for (const line of String(numstatText).split(/\r?\n/)) {
    if (!line.trim()) continue;
    const parts = line.split('\t');
    if (parts.length < 3) continue;
    const raw = parts.slice(2).join('\t').trim();
    // Handle rename syntax: "a/{old => new}/file" or "old => new"
    const normalized = raw.includes(' => ')
      ? raw.replace(/\{[^{}]*? => ([^{}]*?)\}/g, '$1').split(' => ').at(-1).trim()
      : raw;
    const clean = normPath(normalized);
    if (clean && !seen.has(clean)) {
      seen.add(clean);
      files.push(clean);
    }
  }
  return files;
}

// Sparse Verifier Routing (SMoA / AgentPrune):
// Evaluate a role's optional `verifyWhen` rule against a slice's changed files, tags, and diff stats.
export function matchVerifyWhen(roleSpec, { changedFiles = [], tags = [], diffStat = null, hasArtifact = false } = {}) {
  const rule = roleSpec?.verifyWhen;
  if (!rule || typeof rule !== 'object') return { matched: true, reason: 'default' };

  const normFiles = changedFiles.map(normPath).filter(Boolean);
  const tagSet = new Set((tags ?? []).map(t => String(t).trim().toLowerCase()).filter(Boolean));

  if (Array.isArray(rule.tags) && rule.tags.length) {
    const ruleTags = rule.tags.map(t => String(t).trim().toLowerCase()).filter(Boolean);
    if (ruleTags.some(t => tagSet.has(t))) {
      return { matched: true, reason: `tag match (${ruleTags.filter(t => tagSet.has(t)).join(', ')})` };
    }
    // If only tags were specified (no paths), require tag match.
    if (!rule.paths?.length) {
      return { matched: false, reason: `no matching tag (needs one of: ${rule.tags.join(', ')})` };
    }
  }

  if (Number.isInteger(rule.minFiles) && rule.minFiles > 0) {
    const count = normFiles.length || diffStat?.files || 0;
    if (count < rule.minFiles) {
      return { matched: false, reason: `file count ${count} < minFiles ${rule.minFiles}` };
    }
  }

  if (Array.isArray(rule.paths) && rule.paths.length) {
    if (!normFiles.length) {
      if (rule.matchArtifact && hasArtifact) return { matched: true, reason: 'artifact match' };
      return { matched: false, reason: `no changed files matched paths (${rule.paths.join(', ')})` };
    }
    const candidateFiles = Array.isArray(rule.excludePaths) && rule.excludePaths.length
      ? normFiles.filter(f => !matchAnyGlob(rule.excludePaths, f))
      : normFiles;
    const hit = candidateFiles.find(f => matchAnyGlob(rule.paths, f));
    if (!hit) {
      return { matched: false, reason: `no changed file matched (${rule.paths.join(', ')})` };
    }
    return { matched: true, reason: `path match (${hit})` };
  }

  if (Array.isArray(rule.excludePaths) && rule.excludePaths.length && normFiles.length) {
    const remaining = normFiles.filter(f => !matchAnyGlob(rule.excludePaths, f));
    if (!remaining.length) {
      return { matched: false, reason: 'all changed files excluded by verifyWhen.excludePaths' };
    }
  }

  return { matched: true, reason: 'matched' };
}

// Nerveplane proactive disjoint-scope conflict detection:
// Determine whether two path/glob scopes can overlap.
export function scopesOverlap(a, b) {
  const pa = normPath(a);
  const pb = normPath(b);
  if (!pa || !pb) return false;
  if (pa === pb) return true;
  if (globMatch(pa, pb) || globMatch(pb, pa)) return true;
  // Prefix check for glob patterns like "crates/hj-desk/app/**" vs "crates/hj-desk/app/src/desk.rs"
  const prefixA = pa.split(/[*?]/)[0].replace(/\/+$/, '');
  const prefixB = pb.split(/[*?]/)[0].replace(/\/+$/, '');
  if (!prefixA || !prefixB) return true;
  if (prefixA === prefixB) return true;
  if (/[*?]/.test(pa) && (prefixB === prefixA || prefixB.startsWith(`${prefixA}/`))) return true;
  if (/[*?]/.test(pb) && (prefixA === prefixB || prefixA.startsWith(`${prefixB}/`))) return true;
  return false;
}

export function findWriteSetConflicts(slices, candidateOwns = [], { excludeSliceId = null, excludeOwner = null } = {}) {
  const owns = (candidateOwns ?? []).map(normPath).filter(Boolean);
  if (!owns.length) return [];
  const conflicts = [];
  for (const s of slices ?? []) {
    if (!s || s.closed || s.phase === 'done') continue;
    if (excludeSliceId && s.id === excludeSliceId) continue;
    if (excludeOwner && s.owner === excludeOwner) continue;
    if (!Array.isArray(s.owns) || !s.owns.length) continue;
    const overlaps = [];
    for (const a of owns) {
      for (const b of s.owns) {
        if (scopesOverlap(a, b)) overlaps.push({ requested: a, existing: b });
      }
    }
    if (overlaps.length) {
      conflicts.push({ slice: s.id, owner: s.owner, phase: s.phase, overlaps });
    }
  }
  return conflicts;
}

// Stage-0 Write-Set boundary enforcement on `ready`.
export function findOutOfScopeFiles(changedFiles = [], sliceOwns = []) {
  const owns = (sliceOwns ?? []).map(normPath).filter(Boolean);
  if (!owns.length) return [];
  return (changedFiles ?? [])
    .map(normPath)
    .filter(Boolean)
    .filter(file => !matchAnyGlob(owns, file));
}

// Match gate failure output against active Blackboard waivers.
export function matchWaivers(failureText, activeWaivers = []) {
  const text = String(failureText ?? '');
  if (!text.trim() || !activeWaivers.length) return { matched: [], allKnown: false };
  const matched = [];
  for (const w of activeWaivers) {
    if (!w?.active || !w.pattern) continue;
    if (text.includes(w.pattern)) matched.push(w);
  }
  if (!matched.length) return { matched: [], allKnown: false };

  // Extract explicit Rust/Node test failure lines when present; if every failing test name is waived, allKnown=true.
  const failingTests = [];
  for (const line of text.split(/\r?\n/)) {
    const rustFail = /^test\s+([^\s]+)\s+\.\.\.\s+FAILED\b/.exec(line.trim());
    if (rustFail) { failingTests.push(rustFail[1]); continue; }
    const nodeFail = /^✖\s+(.+?)(?:\s+\(\d+(?:\.\d+)?ms\))?$/.exec(line.trim());
    if (nodeFail) { failingTests.push(nodeFail[1].trim()); continue; }
    const failPrefix = /^FAIL(?:ED)?[:\s]+(.+)$/.exec(line.trim());
    if (failPrefix && !/test result:/i.test(line)) failingTests.push(failPrefix[1].trim());
  }
  if (!failingTests.length) {
    // Fail closed: never approve unparsed/compilation failures just because a waived string appeared in output.
    return { matched, allKnown: false, failingTests: [], unwaived: ['unparsed-failure'] };
  }
  const unwaived = failingTests.filter(name => !matched.some(w => name.includes(w.pattern)));
  return { matched, allKnown: unwaived.length === 0, failingTests, unwaived };
}

// Wave DAG helper: find slices in blocked-dep state whose dependencies are now all satisfied.
export function findUnblockedDepSlices(slices) {
  const byId = new Map((slices ?? []).map(s => [s.id, s]));
  const unblocked = [];
  for (const s of slices ?? []) {
    if (s.closed || s.state !== 'blocked-dep') continue;
    const deps = Array.isArray(s.dependsOn) ? s.dependsOn : [];
    if (!deps.length) {
      unblocked.push(s);
      continue;
    }
    const allDone = deps.every(depId => {
      const dep = byId.get(depId);
      return Boolean(dep && (dep.closed || dep.phase === 'done'));
    });
    if (allDone) unblocked.push(s);
  }
  return unblocked;
}

// Format concise inline failure reasons for settled notifications so PO avoids re-parsing events.jsonl.
export function formatVerdictHighlights(verdicts = {}, liveFanned = [], { maxPerRole = 200 } = {}) {
  const parts = [];
  for (const id of liveFanned) {
    const v = verdicts?.[id];
    if (!v || v.verdict !== 'fail') continue;
    const clean = oneLine(v.summary);
    const snippet = clean.length > maxPerRole ? `${clean.slice(0, maxPerRole - 1)}…` : clean;
    parts.push(`${id} ✗: ${snippet || '(no detail)'}`);
  }
  return parts.join(' | ');
}

// Coalesced PO Inbox: deduplicate system-generated status updates and drop superseded items,
// while preserving distinct free-text worker messages (result/handoff/ask/blocked) losslessly.
const DEDUPE_SYSTEM_KINDS = new Set(['ready-fyi', 'settled-pass', 'settled-fail', 'progress']);
export const FYI_ONLY_KINDS = new Set(['settled-pass', 'ready-fyi', 'progress']);

export function coalesceInboxItems(items = [], slices = []) {
  const sliceMap = new Map((slices ?? []).map(s => [s.id, s]));
  const kept = [];
  const seenLatest = new Map(); // dedupe key -> index in kept
  const droppedIds = [];
  let droppedSuperseded = 0;
  let collapsedDuplicates = 0;

  for (let idx = 0; idx < items.length; idx++) {
    const item = items[idx];
    if (!item) continue;
    const itemId = item.id ?? null;
    const sl = item.slice ? sliceMap.get(item.slice) : null;
    // Drop ONLY transient FYI chatter (`ready-fyi`, `progress`) once slice is terminal or moved to a newer round.
    // NEVER silently drop human-authored `ask`, `blocked`, `review`, or `settled-fail` messages; annotate stale context instead.
    let staleContext = null;
    if (sl) {
      const isTerminal = Boolean(sl.closed || sl.phase === 'done');
      const olderRound = Boolean(item.round && sl.round && item.round < sl.round);
      if ((isTerminal || olderRound) && ['ready-fyi', 'progress'].includes(item.kind)) {
        droppedSuperseded++;
        if (itemId) droppedIds.push(itemId);
        continue;
      }
      if (!FYI_ONLY_KINDS.has(item.kind)) {
        if (isTerminal) staleContext = 'slice-closed';
        else if (olderRound) staleContext = `prev-r${item.round}/now-r${sl.round}`;
      }
    }

    // Dedupe ONLY idempotent system/progress updates & duplicate human-need IDs;
    // NEVER overwrite distinct free-text worker result/handoff/ask/blocked messages!
    let dedupeKey = null;
    if (item.kind === 'human-need') {
      dedupeKey = `human:${item.humanId ?? item.summary}`;
    } else if (DEDUPE_SYSTEM_KINDS.has(item.kind)) {
      dedupeKey = `${item.slice ?? '-'}:${item.from ?? '-'}:${item.kind}`;
    }

    const decorated = staleContext ? { ...item, _staleContext: staleContext } : item;
    if (dedupeKey && seenLatest.has(dedupeKey)) {
      const prevIdx = seenLatest.get(dedupeKey);
      const prev = kept[prevIdx];
      const mergedIds = [...(prev._sourceIds ?? (prev.id ? [prev.id] : [])), ...(itemId ? [itemId] : [])];
      kept[prevIdx] = { ...decorated, _sourceIds: mergedIds };
      collapsedDuplicates++;
    } else {
      if (dedupeKey) seenLatest.set(dedupeKey, kept.length);
      kept.push(itemId ? { ...decorated, _sourceIds: [itemId] } : decorated);
    }
  }

  return {
    items: kept,
    rawCount: items.length,
    droppedSuperseded,
    collapsedDuplicates,
    droppedIds,
  };
}

export function formatPoDigestBatch(coalesced, { runId, maxItems = 20, maxBodyChars = 1200, maxDigestBytes = 12000 } = {}) {
  const items = coalesced?.items ?? [];
  const droppedIds = [...(coalesced?.droppedIds ?? [])];
  if (!items.length) return { digest: '', deliveredIds: droppedIds, remainingCount: 0, deliveredItems: [] };
  const priority = {
    'human-need': 0,
    'round-cap': 1,
    blocked: 2,
    'settled-fail': 3,
    ask: 4,
    delivered: 5,
    result: 6,
    handoff: 6,
    review: 6,
    ready: 6,
    'settled-pass': 7,
    'ready-fyi': 8,
    progress: 9,
  };
  const sorted = [...items].sort((a, b) => (priority[a.kind] ?? 6) - (priority[b.kind] ?? 6));
  const actionable = sorted.filter(i => (priority[i.kind] ?? 6) <= 5);
  const fyi = sorted.filter(i => FYI_ONLY_KINDS.has(i.kind));
  const freeTextUpdates = sorted.filter(i => (priority[i.kind] ?? 6) > 5 && !FYI_ONLY_KINDS.has(i.kind));

  const idsOf = item => item._sourceIds ?? (item.id ? [item.id] : []);
  const fmtBody = item => {
    const clean = oneLine(item.summary);
    const body = clean.length > maxBodyChars
      ? `${clean.slice(0, maxBodyChars - 1)}… [full text in events.jsonl${item.id ? ` id=${item.id}` : ''}]`
      : clean;
    const stale = item._staleContext ? ` [${item._staleContext}]` : '';
    const art = item.artifact ? ` [artifact: ${item.artifact}]` : '';
    return `${body}${stale}${art}`;
  };

  const deliveredIds = [...droppedIds];
  const deliveredItems = [];
  const bodyLines = [];
  let bytesUsed = 256;
  let deferredCount = 0;

  const tryAddLine = (item, line) => {
    const lineBytes = Buffer.byteLength(line, 'utf8') + 1;
    if (deliveredItems.length > 0 && bytesUsed + lineBytes > maxDigestBytes) {
      deferredCount++;
      return false;
    }
    bodyLines.push(line);
    bytesUsed += lineBytes;
    deliveredItems.push(item);
    for (const id of idsOf(item)) deliveredIds.push(id);
    return true;
  };

  let actionableShown = 0;
  for (const item of actionable) {
    if (actionableShown >= maxItems) { deferredCount++; continue; }
    const tag = item.slice ? `${item.slice} ${item.kind}` : item.kind;
    if (tryAddLine(item, `- [${tag}] (${item.from ?? 'system'}) ${fmtBody(item)}`)) {
      actionableShown++;
    }
  }
  let updatesShown = 0;
  for (const item of freeTextUpdates) {
    if (actionableShown + updatesShown >= maxItems) { deferredCount++; continue; }
    const tag = item.slice ? `${item.slice} ${item.kind}` : item.kind;
    if (tryAddLine(item, `- [${tag}] (${item.from ?? '?'}) ${fmtBody(item)}`)) {
      updatesShown++;
    }
  }
  const fyiDelivered = [];
  if (fyi.length) {
    const passed = fyi.filter(i => i.kind === 'settled-pass' && i.slice).map(i => `${i.slice} ✓`);
    const readies = fyi.filter(i => i.kind === 'ready-fyi' && i.slice).map(i => `${i.slice} r${i.round ?? 1}`);
    const progress = fyi.filter(i => !(i.kind === 'settled-pass' && i.slice) && !(i.kind === 'ready-fyi' && i.slice));
    const bits = [
      passed.length ? `Passed: ${[...new Set(passed)].join(', ')}` : null,
      readies.length ? `Verifying: ${[...new Set(readies)].join(', ')}` : null,
      progress.length ? `Progress: ${progress.map(o => `${o.from ?? '?'}${o.slice ? `/${o.slice}` : ''}: ${oneLine(o.summary).slice(0, 140)}`).join(' ; ')}` : null,
    ].filter(Boolean);
    const fyiLine = bits.length ? `- FYI: ${bits.join(' | ')}` : '';
    const fyiBytes = fyiLine ? Buffer.byteLength(fyiLine, 'utf8') + 1 : 0;
    if (fyiLine && (deliveredItems.length === 0 || bytesUsed + fyiBytes <= maxDigestBytes)) {
      bodyLines.push(fyiLine);
      bytesUsed += fyiBytes;
      for (const item of fyi) {
        fyiDelivered.push(item);
        deliveredItems.push(item);
        for (const id of idsOf(item)) deliveredIds.push(id);
      }
    } else if (fyiLine) {
      deferredCount += fyi.length;
    }
  }

  if (deferredCount > 0) {
    bodyLines.push(`- … +${deferredCount} remaining in PO inbox (will deliver on next flush or \`hc-team inbox --pop --run ${runId ?? ''}\`)`);
  }

  const header = `[PO Digest${runId ? ` #${runId}` : ''} · ${actionableShown} actionable, ${updatesShown} updates, ${fyiDelivered.length} FYI${coalesced.droppedSuperseded || coalesced.collapsedDuplicates ? ` (dropped ${coalesced.droppedSuperseded} stale, collapsed ${coalesced.collapsedDuplicates} dup)` : ''}]`;
  return {
    digest: [header, ...bodyLines].join('\n'),
    deliveredIds: [...new Set(deliveredIds)],
    remainingCount: deferredCount,
    deliveredItems,
    actionableCount: actionableShown,
    updateCount: updatesShown,
    fyiCount: fyiDelivered.length,
    hasWakeupWork: actionableShown > 0 || updatesShown > 0,
  };
}

export function formatPoDigest(coalesced, opts = {}) {
  return formatPoDigestBatch(coalesced, opts).digest;
}

// Authoritative PO wakeup predicate shared by flush-po, appendRunEvents, board-open.json, and hc-teamd.
// Suppresses 0-actionable FYI wakeups (ready-fyi / progress, and settled-pass while the writer still has open work)
// so routine status chatter piggybacks onto the next real wakeup instead of interrupting the PO PTY.
const ACTIVE_WRITER_PHASES = new Set(['active', 'queued', 'fixing']);

export function poInboxNeedsWakeup(coalesced, slices = [], { poNotify = 'digest' } = {}) {
  const items = coalesced?.items ?? [];
  if (!items.length) return false;
  if (poNotify === 'all') return true;
  const batch = formatPoDigestBatch(coalesced);
  if (batch.hasWakeupWork) return true;
  const openSlices = (slices ?? []).filter(s => s && s.phase !== 'done');
  const passedItems = items.filter(i => i.kind === 'settled-pass');
  if (!passedItems.length) return false;
  if (openSlices.length === 0) return true;
  if (poNotify === 'exceptions') return false;
  // In 'digest' mode, wake on settled-pass if at least one passed slice's owner has no active/queued/fixing work
  // (blocked-dep or reviewing slices do not keep a writer busy). Fail-open when slice/owner metadata is missing.
  const sliceMap = new Map((slices ?? []).map(s => [s.id, s]));
  return passedItems.some(item => {
    const owner = item.slice ? sliceMap.get(item.slice)?.owner : null;
    if (!owner) return true;
    return !openSlices.some(s => s.owner === owner && ACTIVE_WRITER_PHASES.has(s.phase));
  });
}

// Hindsight per-role isolation helpers.
export const HINDSIGHT_MODES = new Set(['off', 'read', 'full']);

export function resolveRoleHindsightMode(roleSpec, meta = null) {
  const explicit = roleSpec?.hindsight;
  if (explicit && HINDSIGHT_MODES.has(explicit)) return explicit;
  const runDefault = meta?.hindsightWorkers;
  if (runDefault && HINDSIGHT_MODES.has(runDefault)) {
    // Advisory / planning / research roles default to read-only recall even when coding workers are off.
    if (runDefault === 'off' && ['advisor', 'planner', 'architect', 'investigator'].includes(roleSpec?.templateId ?? roleSpec?.id)) {
      return 'read';
    }
    return runDefault;
  }
  return null;
}

export function hindsightEnvForMode(mode) {
  if (mode === 'off') return { HINDSIGHT_DISABLE_HOOKS: '1', HINDSIGHT_DISABLED: '1', HINDSIGHT_RETAIN_SESSIONS: '0' };
  if (mode === 'read') return { HINDSIGHT_RETAIN_SESSIONS: '0' };
  return {};
}

export function renderDecisionExportMarkdown({ runId, presetId = null, decisions = [], facts = [] }) {
  const lines = [
    `# Durable Run Memory · #${runId}${presetId ? ` (${presetId})` : ''}`,
    '',
    'Curated durable decisions (importance ≥ 3) and verified run facts exported from hc-team Blackboard (excludes transient coordination chatter).',
    '',
  ];
  if (decisions.length) {
    lines.push('## Decisions', '');
    for (const d of decisions) {
      const meta = [
        d.importance != null ? `imp ${d.importance}/10` : null,
        d.decidedBy ? `by ${d.decidedBy}` : null,
        d.slice ? d.slice : null,
      ].filter(Boolean).join(' · ');
      lines.push(`- **${d.id}** (${meta}): ${oneLine(d.summary)} → **${oneLine(d.decision ?? '(pending)')}**${d.why ? ` — Why: ${oneLine(d.why)}` : ''}`);
    }
    lines.push('');
  }
  const activeFacts = facts.filter(f => f.active !== false);
  if (activeFacts.length) {
    lines.push('## Verified Facts & Constraints', '');
    for (const f of activeFacts) {
      lines.push(`- **${f.id}**${f.key ? ` [${f.key}]` : ''}${f.scope ? ` (${f.scope})` : ''}: ${oneLine(f.summary)}`);
    }
    lines.push('');
  }
  if (!decisions.length && !activeFacts.length) {
    lines.push('_No durable decisions or facts recorded._', '');
  }
  return lines.join('\n');
}

// ---------- Incremental Blackboard Fold Engine ----------

export function createEmptyBlackboard({ runId = null, hasParent = true } = {}) {
  return {
    version: BLACKBOARD_VERSION,
    runId,
    hasParent: Boolean(hasParent),
    eventOffset: 0,
    eventCount: 0,
    lastEvents: [],
    slices: {}, // id -> slice object
    humanItems: {}, // id -> human item object
    decisions: {}, // id -> decision object
    facts: {}, // id -> fact object
    waivers: {}, // id -> waiver object
    poInbox: [], // pending coalesced PO inbox entries
    inboxes: {}, // roleId -> pending peer mailbox entries
    updatedAt: null,
  };
}

function finalizeSlicePhase(s, hasParent) {
  const verdictList = Object.values(s.verdicts ?? {});
  const anyFail = verdictList.some(v => v.verdict === 'fail');
  if (s.closed || s.handedOff) s.phase = 'done';
  else if (s.state === 'blocked-dep') s.phase = 'blocked-dep';
  else if (s.blocked) s.phase = 'needs-human';
  else if (s.state === 'settled') s.phase = anyFail ? 'fixing' : 'done';
  else if (s.state === 'ready') {
    if (anyFail) s.phase = 'fixing';
    else if ((s.verifiers ?? []).length > 0) s.phase = 'reviewing';
    else if ((s.missingReviewers ?? []).length > 0) s.phase = 'awaiting-po';
    else if (s.needsOperator || hasParent === false) s.phase = 'needs-human';
    else s.phase = 'done';
  } else if (s.state === 'active') s.phase = 'active';
  else s.phase = 'queued';
}

export function foldEventIntoBlackboard(state, event) {
  if (!event || typeof event !== 'object') return state;
  state.eventCount = (state.eventCount ?? 0) + 1;
  state.updatedAt = event.ts ?? state.updatedAt;
  state.lastEvents.push(event);
  if (state.lastEvents.length > 30) state.lastEvents.splice(0, state.lastEvents.length - 30);

  // 1. Facts (StackPlanner externalized constraints)
  if (event.kind === 'fact-add' && event.factId) {
    const existing = event.key
      ? Object.values(state.facts).find(f => f.active !== false && f.key === event.key)
      : null;
    if (existing) {
      existing.summary = event.summary ?? existing.summary;
      existing.scope = event.scope ?? existing.scope ?? null;
      existing.updatedAt = event.ts ?? existing.updatedAt;
      existing.from = event.from ?? existing.from;
    } else {
      state.facts[event.factId] = {
        id: event.factId,
        key: event.dedupeKey ?? event.key ?? null,
        dedupeKey: event.dedupeKey ?? event.key ?? null,
        scope: event.scope ?? null,
        summary: event.summary ?? '',
        from: event.from ?? null,
        active: true,
        createdAt: event.ts ?? null,
        updatedAt: event.ts ?? null,
      };
    }
    return state;
  }
  if (event.kind === 'fact-clear') {
    for (const f of Object.values(state.facts)) {
      if ((event.factId && f.id === event.factId) || (event.key && f.key === event.key)) {
        f.active = false;
        f.updatedAt = event.ts ?? f.updatedAt;
      }
    }
    return state;
  }

  // 2. Declarative Gate Waivers
  if (event.kind === 'waive-add' && event.waiverId) {
    state.waivers[event.waiverId] = {
      id: event.waiverId,
      pattern: event.pattern ?? event.summary ?? '',
      ownerSlice: event.ownerSlice ?? event.slice ?? null,
      reason: event.reason ?? event.summary ?? '',
      from: event.from ?? 'parent',
      active: true,
      createdAt: event.ts ?? null,
      updatedAt: event.ts ?? null,
    };
    return state;
  }
  if (event.kind === 'waive-clear') {
    for (const w of Object.values(state.waivers)) {
      if ((event.waiverId && w.id === event.waiverId) || (event.ownerSlice && w.ownerSlice === event.ownerSlice) || (event.pattern && w.pattern === event.pattern)) {
        w.active = false;
        w.clearedReason = event.summary ?? 'cleared';
        w.updatedAt = event.ts ?? w.updatedAt;
      }
    }
    return state;
  }

  // 3. PO Inbox / Peer Mailbox events: immutable item IDs + ID-scoped ACK prevent multi-consumer race!
  if (event.kind === 'po-inbox' && event.item) {
    const item = event.item.id ? event.item : { ...event.item, id: `ev-${state.eventCount}` };
    state.poInbox.push(item);
    return state;
  }
  if (event.kind === 'po-inbox-clear') {
    if (Array.isArray(event.ids)) {
      const ackSet = new Set(event.ids);
      state.poInbox = state.poInbox.filter(item => !item?.id || !ackSet.has(item.id));
    } else if (Number.isInteger(event.count) && event.count >= 0) {
      state.poInbox.splice(0, event.count);
    } else {
      state.poInbox = [];
    }
    return state;
  }
  if (event.kind === 'mailbox-put' && event.to && event.item) {
    const item = event.item.id ? event.item : { ...event.item, id: `ev-${state.eventCount}` };
    (state.inboxes[event.to] ??= []).push(item);
    return state;
  }
  if (event.kind === 'mailbox-clear' && event.role) {
    const box = (state.inboxes[event.role] ??= []);
    if (Array.isArray(event.ids)) {
      const ackSet = new Set(event.ids);
      state.inboxes[event.role] = box.filter(item => !item?.id || !ackSet.has(item.id));
    } else if (Number.isInteger(event.count) && event.count >= 0) {
      box.splice(0, event.count);
    } else {
      state.inboxes[event.role] = [];
    }
    return state;
  }

  // 4. Human items
  if (event.kind === 'human-need' && event.humanId) {
    const id = event.humanId;
    const existing = state.humanItems[id];
    if (existing) {
      if (event.summary) existing.summary = event.summary;
      if (event.slice && !existing.slices.includes(event.slice)) existing.slices.push(event.slice);
      if (event.action) existing.action = event.action;
      if (event.impact) existing.impact = event.impact;
      if (event.url) existing.url = event.url;
      if (event.importance != null) existing.importance = event.importance;
      if (event.context) existing.context = event.context;
      if (Array.isArray(event.options) && event.options.length) existing.options = event.options;
      if (event.recommend) existing.recommend = event.recommend;
      if (event.resume) existing.resume = event.resume;
      if (event.resumeFile) existing.resumeFile = event.resumeFile;
      if (event.artifact) existing.artifact = event.artifact;
      existing.updatedAt = event.ts ?? existing.updatedAt;
      existing.count = (existing.count ?? 1) + 1;
    } else {
      state.humanItems[id] = {
        id,
        category: event.category ?? 'other',
        importance: Number.isInteger(event.importance) ? event.importance : null,
        summary: event.summary ?? '',
        context: event.context ?? null,
        options: Array.isArray(event.options) ? event.options : [],
        recommend: event.recommend ?? null,
        resume: event.resume ?? null,
        resumeFile: event.resumeFile ?? null,
        action: event.action ?? null,
        impact: event.impact ?? null,
        url: event.url ?? null,
        artifact: event.artifact ?? null,
        key: event.dedupeKey ?? event.key ?? null,
        dedupeKey: event.dedupeKey ?? event.key ?? null,
        from: event.from ?? null,
        slices: event.slice ? [event.slice] : [],
        resolved: false,
        dismissed: false,
        choice: null,
        resolution: null,
        resolvedBy: null,
        createdAt: event.ts ?? null,
        updatedAt: event.ts ?? null,
        resolvedAt: null,
        count: 1,
      };
    }
    // Mirror decision-category (imp >= 3 or unset) into decisions map (matching deriveDecisions).
    const h = state.humanItems[id];
    if (h.category === 'decision' && (h.importance == null || h.importance >= DECISION_LOG_MIN_IMPORTANCE)) {
      state.decisions[id] = {
        id,
        source: 'human',
        humanId: id,
        summary: h.summary,
        importance: h.importance,
        decision: h.resolved ? (h.choice ? `${h.choice}${h.resolution ? ` — ${h.resolution}` : ''}` : h.resolution) : null,
        decidedBy: h.resolved ? (h.resolvedBy === 'parent' ? 'human (via po)' : (h.resolvedBy || 'human')) : 'human',
        why: h.context ?? null,
        options: h.options?.length ? h.options.map(o => `${o.id}: ${o.label}${o.detail ? ` — ${o.detail}` : ''}`).join(' | ') : null,
        slice: h.slices[0] ?? null,
        status: h.resolved ? (h.dismissed ? 'dismissed' : 'decided') : 'pending',
        createdAt: h.createdAt,
        updatedAt: h.updatedAt,
      };
    }
    return state;
  }

  if (event.kind === 'human-resolve' && event.humanId) {
    const item = state.humanItems[event.humanId];
    if (item) {
      item.resolved = true;
      item.dismissed = Boolean(event.dismissed);
      item.choice = event.choice ?? item.choice ?? null;
      item.resolution = event.summary ?? '';
      item.resolvedBy = event.from ?? 'human';
      item.resolvedAt = event.ts ?? null;
      item.updatedAt = event.ts ?? item.updatedAt;
      if (state.decisions[event.humanId]) {
        const d = state.decisions[event.humanId];
        const linked = Object.values(state.decisions).some(other => other.source === 'log' && other.humanId === event.humanId);
        if (item.dismissed && linked) {
          delete state.decisions[event.humanId];
        } else if (item.dismissed) {
          d.status = 'dismissed';
          d.decision = item.resolution || null;
          d.decidedBy = item.resolvedBy === 'parent' ? 'po' : (item.resolvedBy || 'po');
          d.updatedAt = item.updatedAt;
        } else {
          d.status = 'decided';
          d.decision = item.choice ? `${item.choice}${item.resolution ? ` — ${item.resolution}` : ''}` : (item.resolution || '(resolved)');
          d.decidedBy = item.resolvedBy === 'parent' ? 'human (via po)' : (item.resolvedBy || 'human');
          d.updatedAt = item.updatedAt;
        }
      }
    }
    return state;
  }

  // 5. Explicit decisions
  if (event.kind === 'decision' && event.decisionId) {
    state.decisions[event.decisionId] = {
      id: event.decisionId,
      source: 'log',
      humanId: event.humanId ?? null,
      summary: event.summary ?? '',
      importance: Number.isInteger(event.importance) ? event.importance : null,
      decision: event.decision ?? '',
      decidedBy: event.decidedBy ?? event.from ?? 'po',
      why: event.why ?? null,
      options: event.options ?? null,
      slice: event.slice ?? null,
      status: 'decided',
      createdAt: event.ts ?? null,
      updatedAt: event.ts ?? null,
    };
    if (event.humanId && state.humanItems[event.humanId]?.dismissed && state.decisions[event.humanId]) {
      delete state.decisions[event.humanId];
    }
    return state;
  }

  // 6. Slices (matches deriveSlices semantics + Wave DAG / owns / tags / changedFiles)
  const id = event.slice;
  if (!id || !/^S[1-9]\d*$/.test(id)) return state;
  let slice = state.slices[id];

  if (event.kind === 'close') {
    if (slice) {
      slice.closed = true;
      slice.outcome = 'closed';
      slice.state = 'settled';
      slice.closeReason = event.summary ?? slice.closeReason;
      slice.blocked = false;
      slice.blockedReason = null;
      slice.needsOperator = false;
      slice.missingReviewers = [];
      slice.updatedAt = event.ts ?? slice.updatedAt;
      finalizeSlicePhase(slice, state.hasParent);
      // Auto-clear waivers owned by this closed slice.
      for (const w of Object.values(state.waivers)) {
        if (w.active && w.ownerSlice === id) {
          w.active = false;
          w.clearedReason = `owner ${id} closed`;
          w.updatedAt = event.ts ?? w.updatedAt;
        }
      }
    }
    return state;
  }

  if (slice?.closed) return state;

  if (event.kind === 'handoff' && event.from === 'parent') {
    if (!slice) {
      const initState = event.waitingDeps ? 'blocked-dep' : event.queued ? 'queued' : 'active';
      slice = {
        id,
        owner: event.to,
        summary: event.summary ?? '',
        accept: event.accept ?? '',
        upstream: event.upstream ?? null,
        input: event.input ?? null,
        dependsOn: Array.isArray(event.dependsOn) ? [...event.dependsOn] : [],
        owns: Array.isArray(event.owns) ? [...event.owns] : [],
        tags: Array.isArray(event.tags) ? [...event.tags] : [],
        changedFiles: [],
        skippedVerifiers: [],
        auto: Boolean(event.auto),
        state: initState,
        phase: initState,
        round: 0,
        roundsSincePo: 0,
        closed: false,
        outcome: null,
        blocked: false,
        blockedReason: null,
        needsOperator: false,
        missingReviewers: [],
        closeReason: null,
        baseTree: event.tree ?? null,
        headTree: null,
        url: null,
        diff: null,
        artifact: event.artifact ?? null,
        nextAccept: null,
        stat: null,
        large: false,
        verifiers: [],
        verdicts: {},
        settledRound: 0,
        handedOff: false,
        createdAt: event.ts ?? null,
        updatedAt: event.ts ?? null,
      };
      state.slices[id] = slice;
    } else if (event.dequeued) {
      slice.state = event.queued ? 'queued' : 'active';
      if (event.tree) slice.baseTree = event.tree;
      slice.updatedAt = event.ts ?? slice.updatedAt;
    } else {
      if (!event.auto) {
        slice.roundsSincePo = 0;
        slice.blocked = false;
        slice.blockedReason = null;
        slice.needsOperator = false;
      }
      if (event.accept) slice.accept = event.accept;
      if (Array.isArray(event.owns) && event.owns.length) slice.owns = [...event.owns];
      if (Array.isArray(event.tags) && event.tags.length) slice.tags = [...event.tags];
      slice.updatedAt = event.ts ?? slice.updatedAt;
    }
    finalizeSlicePhase(slice, state.hasParent);
    return state;
  }

  if (event.from === 'parent' && !event.auto && PO_GUIDANCE_KINDS.has(event.kind) && slice) {
    slice.roundsSincePo = 0;
    slice.blocked = false;
    slice.blockedReason = null;
    slice.needsOperator = false;
    slice.updatedAt = event.ts ?? slice.updatedAt;
    finalizeSlicePhase(slice, state.hasParent);
    return state;
  }

  if (event.kind === 'blocked' && slice) {
    slice.blocked = true;
    slice.blockedReason = event.reason ?? event.summary ?? 'blocked';
    slice.updatedAt = event.ts ?? slice.updatedAt;
    finalizeSlicePhase(slice, state.hasParent);
    return state;
  }

  if (event.kind === 'ready') {
    if (!slice) {
      slice = {
        id,
        owner: event.from,
        summary: event.summary ?? '',
        accept: event.accept ?? '',
        upstream: null,
        input: null,
        dependsOn: [],
        owns: [],
        tags: [],
        changedFiles: [],
        skippedVerifiers: [],
        auto: false,
        state: 'ready',
        phase: 'reviewing',
        round: 0,
        roundsSincePo: 0,
        closed: false,
        outcome: null,
        blocked: false,
        blockedReason: null,
        needsOperator: false,
        missingReviewers: [],
        closeReason: null,
        baseTree: null,
        headTree: null,
        url: null,
        diff: null,
        artifact: null,
        nextAccept: null,
        stat: null,
        large: false,
        verifiers: [],
        verdicts: {},
        settledRound: 0,
        handedOff: false,
        createdAt: event.ts ?? null,
        updatedAt: event.ts ?? null,
      };
      state.slices[id] = slice;
    }
    const r = Number.isInteger(event.round) && event.round > 0 ? event.round : Math.max(1, slice.round);
    if (r > slice.round) {
      // Preserve verifiers that failed the previous round so verifyWhen NEVER skips them on rework!
      slice.priorFailedVerifiers = Object.entries(slice.verdicts ?? {})
        .filter(([, v]) => v?.verdict === 'fail')
        .map(([k]) => k);
      slice.round = r;
      slice.roundsSincePo++;
      slice.verifiers = [];
      slice.verdicts = {};
      slice.state = 'ready';
      slice.blocked = false;
      slice.blockedReason = null;
      slice.needsOperator = false;
      slice.missingReviewers = [];
      slice.skippedVerifiers = [];
      slice.pendingStage2Verifiers = [];
      slice.stage2Meta = null;
    }
    if (event.tree) slice.headTree = event.tree;
    if (event.url !== undefined) slice.url = event.url;
    if (event.diff) slice.diff = event.diff;
    if (event.artifact) slice.artifact = event.artifact;
    if (event.nextAccept) slice.nextAccept = event.nextAccept;
    if (event.stat) slice.stat = event.stat;
    if (Array.isArray(event.changedFiles)) {
      slice.changedFiles = [...event.changedFiles];
      slice.cumulativeChangedFiles = [...new Set([...(slice.cumulativeChangedFiles ?? []), ...event.changedFiles])];
    }
    if (Array.isArray(event.skippedVerifiers)) slice.skippedVerifiers = [...event.skippedVerifiers];
    if (Array.isArray(event.pendingStage2Verifiers)) {
      slice.pendingStage2Verifiers = [...event.pendingStage2Verifiers];
      slice.stage2Meta = {
        summary: event.summary ?? slice.summary ?? '',
        accept: event.accept ?? slice.accept ?? '',
        url: event.url ?? slice.url ?? null,
        diff: event.diff ?? slice.diff ?? null,
        artifact: event.artifact ?? slice.artifact ?? null,
        stat: event.stat ?? slice.stat ?? null,
      };
    }
    if (event.stage2Promoted === true && event.to) {
      slice.pendingStage2Verifiers = (slice.pendingStage2Verifiers ?? []).filter(id => id !== event.to);
    }
    if (event.needsOperator) slice.needsOperator = true;
    if (Array.isArray(event.missingReviewers) && event.missingReviewers.length) {
      slice.missingReviewers = [...event.missingReviewers];
    }
    if (event.handedOff) {
      slice.handedOff = true;
      slice.closed = true;
      slice.outcome = slice.outcome ?? 'delivered';
      slice.needsOperator = false;
      slice.missingReviewers = [];
      slice.state = 'settled';
      slice.settledRound = Math.max(slice.settledRound, r);
      for (const w of Object.values(state.waivers)) {
        if (w.active && w.ownerSlice === id) {
          w.active = false;
          w.clearedReason = `owner ${id} delivered`;
          w.updatedAt = event.ts ?? w.updatedAt;
        }
      }
    }
    if (event.large !== undefined) slice.large = Boolean(event.large);
    if (event.to && event.to !== 'parent' && !slice.verifiers.includes(event.to)) {
      slice.verifiers.push(event.to);
    }
    slice.updatedAt = event.ts ?? slice.updatedAt;
    finalizeSlicePhase(slice, state.hasParent);
    return state;
  }

  if (event.verdict && VERDICT_VALUES.has(event.verdict) && slice && !slice.closed) {
    const r = Number.isInteger(event.round) && event.round > 0 ? event.round : slice.round;
    if (r === slice.round) {
      slice.verdicts[event.from] = { verdict: event.verdict, summary: event.summary ?? '', ts: event.ts ?? null, round: r };
      slice.updatedAt = event.ts ?? slice.updatedAt;
      finalizeSlicePhase(slice, state.hasParent);
    }
    return state;
  }

  if (event.settled === true && slice && !slice.closed) {
    const r = Number.isInteger(event.round) && event.round > 0 ? event.round : slice.round;
    slice.settledRound = Math.max(slice.settledRound, r);
    if (slice.settledRound >= slice.round && slice.round > 0) {
      slice.state = 'settled';
      const vals = Object.values(event.verdicts ?? {});
      if (vals.length > 0 && vals.every(v => v === 'pass')) {
        slice.closed = true;
        slice.outcome = event.outcome || ((event.skippedStage2Verifiers?.length ?? 0) > 0 ? 'passed-s2-skipped' : 'passed');
        for (const w of Object.values(state.waivers)) {
          if (w.active && w.ownerSlice === id) {
            w.active = false;
            w.clearedReason = `owner ${id} passed`;
            w.updatedAt = event.ts ?? w.updatedAt;
          }
        }
      }
    }
    slice.updatedAt = event.ts ?? slice.updatedAt;
    finalizeSlicePhase(slice, state.hasParent);
  }
  return state;
}

async function atomicWriteJson(path, value) {
  const tmp = `${path}.tmp-${process.pid}-${randomBytes(4).toString('hex')}`;
  try {
    await writeFile(tmp, JSON.stringify(value), { mode: 0o600 });
    await rename(tmp, path);
  } catch (error) {
    await unlink(tmp).catch(() => {});
    throw error;
  }
}

// O(1) materialized Blackboard loader with incremental byte-offset delta folding.
async function writeCompactOpenBoard(runDir, state) {
  const views = blackboardViews(state);
  const meta = await readFile(join(runDir, 'meta.json'), 'utf8').then(JSON.parse).catch(() => null);
  const preset = meta?.poNotify ? null : await readFile(join(runDir, 'preset.json'), 'utf8').then(JSON.parse).catch(() => null);
  const openSlices = views.slices.filter(s => s.phase !== 'done');
  const doneCount = views.slices.filter(s => s.phase === 'done' && s.outcome !== 'closed').length;
  const closedCount = views.slices.filter(s => s.outcome === 'closed').length;
  const peerInboxes = Object.fromEntries(
    Object.entries(state.inboxes ?? {}).filter(([, v]) => Array.isArray(v) && v.length > 0),
  );
  const openHumanItems = views.humanItems.filter(h => !h.resolved);
  const poNotify = meta?.poNotify ?? preset?.poNotify ?? 'all';
  const poNeedsFlush = poInboxNeedsWakeup(views.poInbox, views.slices, { poNotify });
  // Ordered keys so Rust hc-teamd can verify eventOffset and poNeedsFlush in O(1) without parsing JSON AST,
  // while matching Node `hc-team board --json` schema 100%!
  const payload = {
    eventOffset: state.eventOffset,
    poNeedsFlush,
    presetId: meta?.presetId ?? null,
    parent: meta?.parent ?? null,
    poNotify,
    peerDelivery: meta?.peerDelivery ?? 'direct',
    hindsightWorkers: meta?.hindsightWorkers ?? 'inherit',
    eventCount: state.eventCount,
    openSliceCount: openSlices.length,
    doneSliceCount: doneCount,
    closedSliceCount: closedCount,
    slices: openSlices,
    facts: views.facts,
    waivers: views.waivers,
    poInbox: views.poInbox,
    peerInboxes,
    openHumanItems,
    decisionCount: views.decisions.length,
  };
  await atomicWriteJson(join(runDir, 'board-open.json'), payload).catch(() => {});
}

export async function loadBlackboard(runDir, { runId = null, hasParent = true, persist = true } = {}) {
  const eventsPath = join(runDir, 'events.jsonl');
  const statePath = join(runDir, 'state.json');

  const eventsStat = await stat(eventsPath).catch(err => (err.code === 'ENOENT' ? null : Promise.reject(err)));
  const fileSize = eventsStat?.size ?? 0;

  let cached = null;
  try {
    const raw = await readFile(statePath, 'utf8');
    const parsed = JSON.parse(raw);
    if (parsed?.version === BLACKBOARD_VERSION && parsed.hasParent === Boolean(hasParent) && Number.isInteger(parsed.eventOffset)) {
      cached = parsed;
    }
  } catch { /* missing or unreadable state.json -> rebuild */ }

  if (cached && cached.eventOffset === fileSize) {
    if (persist) {
      const openSt = await stat(join(runDir, 'board-open.json')).catch(() => null);
      if (!openSt) await writeCompactOpenBoard(runDir, cached);
    }
    return { state: cached, mode: 'cache-hit', deltaEvents: 0 };
  }

  if (cached && cached.eventOffset < fileSize) {
    // Incremental delta read from exact byte offset!
    const deltaSize = fileSize - cached.eventOffset;
    const handle = await open(eventsPath, 'r');
    let deltaText = '';
    try {
      const buf = Buffer.allocUnsafe(deltaSize);
      let readTotal = 0;
      while (readTotal < deltaSize) {
        const { bytesRead } = await handle.read(buf, readTotal, deltaSize - readTotal, cached.eventOffset + readTotal);
        if (bytesRead <= 0) break;
        readTotal += bytesRead;
      }
      deltaText = buf.subarray(0, readTotal).toString('utf8');
    } finally {
      await handle.close();
    }
    // Only fold complete newline-terminated lines so concurrent partial writes never corrupt offset.
    const lastNl = deltaText.lastIndexOf('\n');
    const completeText = lastNl === -1 ? '' : deltaText.slice(0, lastNl + 1);
    const consumedBytes = Buffer.byteLength(completeText, 'utf8');
    let deltaCount = 0;
    for (const line of completeText.split('\n')) {
      if (!line.trim()) continue;
      try {
        foldEventIntoBlackboard(cached, JSON.parse(line));
        deltaCount++;
      } catch { /* ignore malformed tail */ }
    }
    cached.eventOffset += consumedBytes;
    if (persist && consumedBytes > 0) {
      // Never regress state.json / board-open.json if a concurrent writer already persisted a newer offset.
      const latestDisk = await readFile(statePath, 'utf8').then(JSON.parse).catch(() => null);
      if (!latestDisk || !Number.isInteger(latestDisk.eventOffset) || latestDisk.eventOffset <= cached.eventOffset) {
        await atomicWriteJson(statePath, cached).catch(() => {});
        await writeCompactOpenBoard(runDir, cached);
      }
    }
    return { state: cached, mode: 'incremental', deltaEvents: deltaCount };
  }

  // Full rebuild from events.jsonl (first run or truncated log).
  const state = createEmptyBlackboard({ runId, hasParent });
  if (fileSize > 0) {
    const text = await readFile(eventsPath, 'utf8');
    const lastNl = text.lastIndexOf('\n');
    const completeText = lastNl === -1 ? '' : text.slice(0, lastNl + 1);
    const consumedBytes = Buffer.byteLength(completeText, 'utf8');
    for (const line of completeText.split('\n')) {
      if (!line.trim()) continue;
      try {
        foldEventIntoBlackboard(state, JSON.parse(line));
      } catch { /* skip malformed */ }
    }
    state.eventOffset = consumedBytes;
  }
  if (persist) {
    await atomicWriteJson(statePath, state).catch(() => {});
    await writeCompactOpenBoard(runDir, state);
  }
  return { state, mode: 'rebuild', deltaEvents: state.eventCount };
}

export function blackboardViews(state) {
  const slices = Object.values(state.slices ?? {});
  const humanItems = Object.values(state.humanItems ?? {});
  const decisions = Object.values(state.decisions ?? {});
  const facts = Object.values(state.facts ?? {}).filter(f => f.active !== false);
  const waivers = Object.values(state.waivers ?? {}).filter(w => w.active !== false);
  const poInbox = coalesceInboxItems(state.poInbox ?? [], slices);
  return { slices, humanItems, decisions, facts, waivers, poInbox };
}
