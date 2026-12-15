import { join, resolve } from 'node:path';
import {
  CliError,
  DECISION_LOG_MIN_IMPORTANCE,
  atomicWrite,
  decisionIdPattern,
  humanCategories,
  humanIdPattern,
  oneLine,
  runPath,
  sliceIdPattern,
  statFile,
  verdictValues,
} from './core.mjs';

export function parseDiffNumstat(text = '') {
  let files = 0;
  let insertions = 0;
  let deletions = 0;
  for (const line of String(text).split(/\r?\n/)) {
    if (!line.trim()) continue;
    const parts = line.split('\t');
    if (parts.length < 3) continue;
    files++;
    if (parts[0] !== '-') insertions += Number(parts[0]) || 0;
    if (parts[1] !== '-') deletions += Number(parts[1]) || 0;
  }
  const large = files > 8 || (insertions + deletions) > 300;
  const summary = `${files} ${files === 1 ? 'file' : 'files'}, +${insertions}/-${deletions}`;
  return { files, insertions, deletions, summary, large };
}

export function parseGitPatchStat(diffText = '') {
  const files = new Set();
  let insertions = 0;
  let deletions = 0;
  let inHunk = false;
  for (const line of String(diffText).split(/\r?\n/)) {
    if (line.startsWith('diff --git ')) {
      inHunk = false;
      const match = /^diff --git a\/(.+?) b\/(.+)$/.exec(line);
      if (match) files.add(match[2]);
    } else if (line.startsWith('@@ ')) {
      inHunk = true;
    } else if (inHunk) {
      if (line.startsWith('+') && !line.startsWith('+++')) insertions++;
      else if (line.startsWith('-') && !line.startsWith('---')) deletions++;
    }
  }
  const fileCount = files.size;
  const large = fileCount > 8 || (insertions + deletions) > 300;
  const summary = `${fileCount} ${fileCount === 1 ? 'file' : 'files'}, +${insertions}/-${deletions}`;
  return { files: fileCount, insertions, deletions, summary, large };
}

export function parseHumanOptions(raw) {
  if (raw == null) return [];
  const list = [];
  const normalizeEntry = (entry, idx) => {
    const fallbackId = String.fromCharCode(65 + (idx % 26));
    if (entry && typeof entry === 'object') {
      const label = String(entry.label ?? entry.title ?? entry.name ?? '').trim();
      if (!label) return null;
      const id = String(entry.id ?? fallbackId).trim() || fallbackId;
      const option = { id, label };
      for (const field of ['detail', 'gain', 'cost', 'next', 'revert']) {
        const value = entry[field] ?? (field === 'detail' ? entry.summary : null);
        if (typeof value === 'string' && value.trim()) option[field] = value.trim();
      }
      return option;
    }
    const text = String(entry ?? '').trim();
    if (!text) return null;
    const idMatch = /^([A-Za-z0-9]{1,8})\s*[:)]\s+(.+)$/.exec(text);
    const id = idMatch ? idMatch[1] : fallbackId;
    const body = (idMatch ? idMatch[2] : text).trim();
    const sepMatch = /\s+(?:—|--|::)\s+/.exec(body);
    const label = (sepMatch ? body.slice(0, sepMatch.index) : body).trim();
    const detail = sepMatch ? body.slice(sepMatch.index + sepMatch[0].length).trim() : null;
    if (!label) return null;
    return { id, label, ...(detail ? { detail } : {}) };
  };
  if (Array.isArray(raw)) {
    raw.forEach((entry, idx) => {
      const norm = normalizeEntry(entry, idx);
      if (norm) list.push(norm);
    });
    return list;
  }
  const str = String(raw).trim();
  if (!str) return [];
  if (str.startsWith('[')) {
    let parsed;
    try { parsed = JSON.parse(str); } catch { throw new CliError('Invalid JSON in --options'); }
    if (!Array.isArray(parsed)) throw new CliError('--options JSON must be an array');
    return parseHumanOptions(parsed);
  }
  str.split(/\s*\|\s*/).forEach((chunk, idx) => {
    const norm = normalizeEntry(chunk, idx);
    if (norm) list.push(norm);
  });
  return list;
}

// A retry can add a gate but cannot remove one. Preserve the cause, not
// just this event's mode: the next retry must see the same restriction.
export function humanHold(existing, incoming) {
  const category = [existing?.category, incoming.category].find(c => ['auth', 'permission', 'secret'].includes(c));
  const reason = [existing?.reason, incoming.reason].find(r => ['access', 'authority', 'irreversible'].includes(r));
  if (!category && !reason) return null;
  return { ...(category && { category }), ...(reason && { reason }), whilePending: 'hold', proceedWith: null };
}

// Both full replay and incremental blackboard updates use this transition.
// A null result means the event is invalid or superseded.
export function foldHumanItem(existing, event) {
  if (!event || typeof event.humanId !== 'string' || !humanIdPattern.test(event.humanId)) return null;
  if (event.kind === 'human-need') {
    const sliceVal = typeof event.slice === 'string' && sliceIdPattern.test(event.slice) ? event.slice : null;
    const opts = Array.isArray(event.options) ? parseHumanOptions(event.options) : [];
    const extra = {};
    for (const key of ['reason', 'whilePending', 'proceedWith', 'why', 'report', 'link', 'session', 'projectRoot', 'recipient', 'parent', 'nativeScope']) {
      if (Object.hasOwn(event, key)) extra[key] = event[key];
    }
    if (existing && !existing.resolved) {
      const hold = humanHold(existing, event);
      if (sliceVal && !existing.slices.includes(sliceVal)) existing.slices.push(sliceVal);
      if (!existing.slice && sliceVal) existing.slice = sliceVal;
      if (event.summary) existing.summary = event.summary;
      if (humanCategories.has(event.category) && (event.category !== 'other' || existing.category === 'other')) {
        existing.category = event.category;
      }
      Object.assign(existing, extra, hold);
      if (event.context) existing.context = event.context;
      if (opts.length) existing.options = opts;
      if (event.recommend) existing.recommend = event.recommend;
      if (event.resume) existing.resume = event.resume;
      if (event.resumeFile) existing.resumeFile = event.resumeFile;
      if (event.action) existing.action = event.action;
      if (event.impact) existing.impact = event.impact;
      if (event.url) existing.url = event.url;
      if (event.artifact) existing.artifact = event.artifact;
      if (Number.isInteger(event.importance)) existing.importance = event.importance;
      if (event.dedupeKey) existing.dedupeKey = event.dedupeKey;
      existing.updatedAt = event.ts ?? existing.updatedAt;
      return existing;
    }
    return {
      ...extra,
      id: event.humanId,
      category: humanCategories.has(event.category) ? event.category : 'other',
      importance: Number.isInteger(event.importance) ? event.importance : null,
      summary: event.summary ?? event.link ?? '',
      context: event.context ?? null,
      options: opts,
      recommend: event.recommend ?? null,
      resume: event.resume ?? null,
      resumeFile: event.resumeFile ?? null,
      action: event.action ?? null,
      impact: event.impact ?? null,
      from: event.from ?? null,
      slice: sliceVal,
      slices: sliceVal ? [sliceVal] : [],
      dedupeKey: typeof event.dedupeKey === 'string' && event.dedupeKey.trim() ? event.dedupeKey.trim() : null,
      url: event.url ?? null,
      artifact: event.artifact ?? null,
      createdAt: event.ts ?? null,
      updatedAt: event.ts ?? null,
      resolved: false,
      dismissed: false,
      resolvedAt: null,
      resolvedBy: null,
      choice: null,
      resolution: null,
    };
  }
  if (event.kind === 'human-resolve' && existing &&
      (!existing.resolved || (event.replaces && event.replaces === existing.deliveryId))) {
    const item = existing;
    item.resolved = true;
    if (event.deliveryId) {
      item.deliveryId = event.deliveryId;
      item.replaces = event.replaces ?? null;
      item.viaAgent = Boolean(event.viaAgent);
      if (event.trackApplication) item.trackApplication = true;
    }
    item.dismissed = Boolean(event.dismissed);
    item.resolvedAt = event.ts ?? null;
    item.resolvedBy = event.from ?? 'human';
    item.choice = typeof event.choice === 'string' && event.choice.trim() ? event.choice.trim() : null;
    item.resolution = event.summary ?? null;
    item.updatedAt = event.ts ?? item.updatedAt;
    return item;
  }
  return null;
}

export function deriveHumanItems(events = []) {
  const map = new Map();
  for (const event of events) {
    const item = foldHumanItem(map.get(event?.humanId), event);
    if (item) map.set(item.id, item);
  }
  return [...map.values()];
}

export function isLoggedHuman(item) {
  return !item.link && item.category === 'decision' &&
    (item.importance == null || item.importance >= DECISION_LOG_MIN_IMPORTANCE);
}

function nextHumanId(items) {
  let max = 0;
  for (const item of items) {
    const num = Number(item.id.slice(1));
    if (Number.isInteger(num) && num > max) max = num;
  }
  return `H${max + 1}`;
}

export function parseImportance(raw, { required = false } = {}) {
  if (raw === undefined || raw === null || String(raw).trim() === '') {
    if (required) throw new CliError('Decision requires --importance <0-10>');
    return null;
  }
  const text = String(raw).trim();
  if (!/^\d+$/.test(text)) throw new CliError(`Invalid --importance: ${raw}; expected integer 0..10`);
  const n = Number(text);
  if (!Number.isInteger(n) || n < 0 || n > 10) {
    throw new CliError(`Invalid --importance: ${raw}; expected integer 0..10`);
  }
  return n;
}

export function decisionRoutingFor(roles = []) {
  const hasAdvisor = Array.isArray(roles) && roles.some(r => {
    if (!r) return false;
    if (typeof r === 'object') {
      if (r.quotaExhausted) return false;
      if (r.state && r.state !== 'live') return false;
    }
    const id = typeof r === 'string' ? r : (r.templateId ?? r.id);
    return id === 'advisor' || (typeof r === 'object' && r.id === 'advisor');
  });
  return hasAdvisor
    ? { hasAdvisor: true, poMax: 3, advisorMin: 4, advisorMax: 8, userMin: 9, logMin: DECISION_LOG_MIN_IMPORTANCE }
    : { hasAdvisor: false, poMax: 7, advisorMin: null, advisorMax: null, userMin: 8, logMin: DECISION_LOG_MIN_IMPORTANCE };
}

export function formatDecisionTierSummary(roles) {
  const r = decisionRoutingFor(roles);
  return r.hasAdvisor
    ? `imp 0–${r.poMax} PO · ${r.advisorMin}–${r.advisorMax} \`advisor\` · ${r.userMin}–10 user`
    : `imp 0–${r.poMax} PO · ${r.userMin}–10 user`;
}

export const HUMAN_POLICY = 'team_human ask: preference/scope/authority/irreversible/access at any score. Continue independently; hold sensitive steps, proceed if reversible. Log clear technical choices.';

export function formatDecisionPolicyLine(roles, runId, { withCommand = true, conditional = false } = {}) {
  const r = decisionRoutingFor(roles);
  if (conditional) {
    return `${HUMAN_POLICY} Technical: with live \`advisor\`, 0–3 PO / 4–8 \`advisor\` / 9–10 user; without \`advisor\`, 0–7 PO / 8–10 user. Owner logs imp ≥3 once; user choices auto-log.`;
  }
  const tierPrefix = r.hasAdvisor
    ? `Decisions (advisor live): ${formatDecisionTierSummary(roles)}`
    : `Decisions (no advisor): ${formatDecisionTierSummary(roles)}`;
  const logPart = withCommand
    ? ` Settling owner logs imp ≥3 once via \`hc-team decision log "<topic>" --importance <3-${r.userMin - 1}> --decision "<chosen>" --why "<reason>" --run ${runId}\` (\`decisions.md\`).`
    : ' Settling owner logs imp ≥3 once (`hc-team decision log` → `decisions.md`).';
  return `${HUMAN_POLICY} ${tierPrefix} (\`hc-team human add\`).${logPart}`;
}

export function deriveDecisions(events = []) {
  const explicit = [];
  const linkedHumanIds = new Set();
  let seq = 0;
  for (const event of events) {
    if (!event || typeof event !== 'object') continue;
    if (event.kind === 'decision' && typeof event.decisionId === 'string' && decisionIdPattern.test(event.decisionId)) {
      const imp = Number.isInteger(event.importance) ? event.importance : DECISION_LOG_MIN_IMPORTANCE;
      if (imp < DECISION_LOG_MIN_IMPORTANCE) continue;
      const humanId = typeof event.humanId === 'string' && humanIdPattern.test(event.humanId) ? event.humanId : null;
      if (humanId) linkedHumanIds.add(humanId);
      const fromNorm = event.from === 'parent' ? 'po' : (event.from ?? 'po');
      const decidedBy = typeof event.decidedBy === 'string' && event.decidedBy.trim() ? event.decidedBy.trim() : fromNorm;
      explicit.push({
        id: event.decisionId,
        source: 'decision',
        importance: imp,
        decidedBy,
        loggedBy: fromNorm,
        status: 'decided',
        summary: event.summary ?? '',
        decision: event.decision ?? '',
        rationale: event.rationale ?? null,
        options: event.options ?? null,
        slice: typeof event.slice === 'string' && sliceIdPattern.test(event.slice) ? event.slice : null,
        humanId,
        from: event.from ?? null,
        ts: event.ts ?? null,
        _order: seq++,
      });
    }
  }
  const humanItems = deriveHumanItems(events);
  const fromHuman = [];
  for (const item of humanItems) {
    if (linkedHumanIds.has(item.id) && item.dismissed) continue;
    if (!isLoggedHuman(item)) continue;
    const chosenOpt = item.choice && Array.isArray(item.options)
      ? item.options.find(o => o.id.toLowerCase() === String(item.choice).toLowerCase())
      : null;
    const decisionText = !item.resolved
      ? null
      : item.dismissed
        ? (item.resolution ?? null)
        : chosenOpt
          ? `[${chosenOpt.id}] ${chosenOpt.label}${item.resolution && item.resolution !== `${chosenOpt.id}: ${chosenOpt.label}` && item.resolution !== chosenOpt.label ? ` — ${item.resolution}` : ''}`
          : item.choice
            ? `[${item.choice}] ${item.resolution ?? ''}`.trim()
            : (item.resolution ?? null);
    const decidedBy = item.dismissed
      ? (item.resolvedBy === 'parent' ? 'po' : (item.resolvedBy ?? 'po'))
      : (item.resolved && item.resolvedBy === 'parent')
        ? 'human (via po)'
        : 'human';
    const rationaleParts = [
      item.context ? item.context : null,
      item.recommend ? `recommend: ${item.recommend}` : null,
    ].filter(Boolean);
    fromHuman.push({
      id: item.id,
      source: 'human',
      importance: Number.isInteger(item.importance) ? item.importance : null,
      decidedBy,
      loggedBy: item.from === 'parent' ? 'po' : (item.from ?? 'po'),
      status: item.resolved ? (item.dismissed ? 'dismissed' : 'decided') : 'pending',
      summary: item.summary ?? '',
      decision: decisionText,
      rationale: rationaleParts.length ? rationaleParts.join(' · ') : null,
      options: item.options?.length ? item.options.map(o => `${o.id}: ${o.label}${o.detail ? ` — ${o.detail}` : ''}`).join(' | ') : null,
      slice: item.slice ?? null,
      humanId: item.id,
      from: item.from ?? null,
      ts: item.resolvedAt ?? item.createdAt ?? null,
      _order: seq++,
    });
  }
  const parseTs = ts => {
    if (!ts) return 0;
    const ms = Date.parse(ts);
    return Number.isFinite(ms) ? ms : 0;
  };
  return [...explicit, ...fromHuman]
    .sort((a, b) => (parseTs(a.ts) - parseTs(b.ts)) || (a._order - b._order))
    .map(({ _order, ...entry }) => entry);
}

export function nextDecisionId(events) {
  let max = 0;
  for (const event of events) {
    if (event?.kind === 'decision' && typeof event.decisionId === 'string' && decisionIdPattern.test(event.decisionId)) {
      const n = Number(event.decisionId.slice(1));
      if (Number.isInteger(n) && n > max) max = n;
    }
  }
  return `D${max + 1}`;
}

export function renderDecisionsMarkdown(decisions, { runId, presetId = null } = {}) {
  const esc = s => oneLine(String(s ?? '')).replaceAll('|', '\\|');
  const shortTime = ts => {
    if (!ts) return '-';
    const d = new Date(ts);
    if (Number.isNaN(d.getTime())) return String(ts);
    return d.toISOString().slice(0, 16).replace('T', ' ');
  };
  const statusKo = st => (st === 'pending' ? '대기 중' : st === 'dismissed' ? '철회' : '확정');
  const impText = imp => (Number.isInteger(imp) ? `${imp}/10` : '-');
  const actorLabel = d => (d.source === 'decision' && d.loggedBy && d.loggedBy !== d.decidedBy
    ? `${d.decidedBy} (logged by ${d.loggedBy})`
    : d.decidedBy);
  const decisionDisplay = d => {
    if (d.decision) return d.decision;
    if (d.status === 'pending') return '(사용자 결정 대기)';
    if (d.status === 'dismissed') return '철회됨';
    return '확정';
  };
  const lines = [
    `# Decision Log · ${presetId ?? 'team'} · #${runId}`,
    '',
    '> 중요도 3 이상 결정 로그 (단일 원본: `events.jsonl`, UTC)',
    '',
    '| ID | 시각 (UTC) | 중요도 | 결정 주체 | 상태 | 슬라이스 | 안건 | 결정 내용 |',
    '| --- | --- | --- | --- | --- | --- | --- | --- |',
    ...decisions.map(d => `| ${d.id} | ${shortTime(d.ts)} | ${impText(d.importance)} | ${esc(actorLabel(d))} | ${statusKo(d.status)} | ${d.slice ?? '-'} | ${esc(d.summary)} | ${esc(decisionDisplay(d))} |`),
    '',
    '## 상세 내역',
    '',
  ];
  for (const d of decisions) {
    lines.push(`### ${d.id} · [중요도 ${impText(d.importance)} · ${actorLabel(d)} · ${statusKo(d.status)}] ${oneLine(d.summary)}`);
    lines.push(`- **결정**: ${oneLine(decisionDisplay(d))}`);
    if (d.rationale) lines.push(`- **근거/맥락**: ${oneLine(d.rationale)}`);
    if (d.options) lines.push(`- **검토 선택지**: ${oneLine(d.options)}`);
    const metaBits = [
      d.slice ? `**슬라이스**: ${d.slice}` : null,
      d.humanId && d.source !== 'human' ? `**연결 안건**: ${d.humanId}` : null,
      d.ts ? `**시각**: ${d.ts}` : null,
    ].filter(Boolean);
    if (metaBits.length) lines.push(`- ${metaBits.join(' · ')}`);
    lines.push('');
  }
  return `${lines.join('\n')}\n`;
}

export async function syncDecisionsMarkdown(runDir, allEvents, { runId, presetId = null, onlyIfMissing = false } = {}) {
  const decisions = deriveDecisions(allEvents);
  if (!decisions.length) return null;
  const logPath = join(runDir, 'decisions.md');
  if (onlyIfMissing && await statFile(logPath).catch(() => null)) return logPath;
  await atomicWrite(logPath, renderDecisionsMarkdown(decisions, { runId, presetId }), { replace: true });
  return logPath;
}

export function buildHumanNeedRecord(existingItems, {
  summary, category = 'other', importance = null, context, options, recommend, resume, resumeFile, action, impact, slice, url, artifact, key, from,
}) {
  const cleanSummary = String(summary ?? '').trim();
  if (!cleanSummary) throw new CliError('Human action summary must not be empty');
  const cleanCat = String(category ?? 'other').trim().toLowerCase();
  if (!humanCategories.has(cleanCat)) {
    throw new CliError(`Invalid category: ${cleanCat}; expected one of ${[...humanCategories].join(', ')}`);
  }
  const imp = importance === null || importance === undefined ? null : parseImportance(importance);
  const sliceOpt = slice?.trim();
  if (sliceOpt && !sliceIdPattern.test(sliceOpt)) {
    throw new CliError(`Invalid slice ID: ${sliceOpt}; expected S1, S2, ...`);
  }
  const cleanUrl = url?.trim();
  if (cleanUrl && (!/^https?:\/\/[^\s\\]+$/i.test(cleanUrl) || !URL.canParse(cleanUrl))) {
    throw new CliError('Invalid --url: expected an HTTP(S) URL');
  }
  const parsedOptions = parseHumanOptions(options);
  const dedupeKey = key?.trim() || null;
  const openMatch = dedupeKey ? existingItems.find(i => !i.resolved && i.dedupeKey === dedupeKey) : null;
  const humanId = openMatch ? openMatch.id : nextHumanId(existingItems);
  const event = {
    ts: new Date().toISOString(),
    from,
    to: 'human',
    kind: 'human-need',
    humanId,
    category: cleanCat,
    ...(imp !== null ? { importance: imp } : {}),
    summary: cleanSummary,
    ...(dedupeKey ? { dedupeKey } : {}),
    ...(context?.trim() ? { context: context.trim() } : {}),
    ...(parsedOptions.length ? { options: parsedOptions } : {}),
    ...(recommend?.trim() ? { recommend: recommend.trim() } : {}),
    ...(resume?.trim() ? { resume: resume.trim() } : {}),
    ...(resumeFile?.trim() ? { resumeFile: resolve(resumeFile.trim()) } : {}),
    ...(action?.trim() ? { action: action.trim() } : {}),
    ...(impact?.trim() ? { impact: impact.trim() } : {}),
    ...(sliceOpt ? { slice: sliceOpt } : {}),
    ...(cleanUrl ? { url: cleanUrl } : {}),
    ...(artifact?.trim() ? { artifact: resolve(artifact.trim()) } : {}),
  };
  return { event, humanId, merged: Boolean(openMatch) };
}

const PO_GUIDANCE_KINDS = new Set(['handoff', 'review', 'result', 'ask']);

const NON_SLICE_EVENT_KINDS = new Set([
  'human-need', 'human-resolve', 'human-delivery', 'decision',
  'fact-add', 'fact-clear', 'waive-add', 'waive-clear',
  'po-inbox', 'po-inbox-clear', 'mailbox-put', 'mailbox-clear', 'report',
]);

export function deriveSlices(events = [], { hasParent = null } = {}) {
  const map = new Map();
  for (const event of events) {
    if (!event || typeof event.slice !== 'string' || !sliceIdPattern.test(event.slice)) continue;
    // Human queue, decision log, and blackboard meta events never alter slice state or clear round-cap blocks.
    if (NON_SLICE_EVENT_KINDS.has(event.kind)) continue;
    const id = event.slice;
    let slice = map.get(id);
    if (event.kind === 'close' && slice) {
      if (!slice.closed) {
        slice.closed = true;
        slice.outcome = 'closed';
        slice.blocked = false;
        slice.blockedReason = null;
        slice.needsOperator = false;
        slice.missingReviewers = [];
        slice.state = 'settled';
        slice.closeReason = event.summary ?? null;
        slice.updatedAt = event.ts ?? slice.updatedAt;
      }
      continue;
    }
    if (slice?.closed) continue;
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
        map.set(id, slice);
      } else if (event.dequeued) {
        slice.state = event.queued ? 'queued' : 'active';
        if (event.tree) slice.baseTree = event.tree;
        slice.updatedAt = event.ts ?? slice.updatedAt;
      } else {
        // Explicit PO guidance on an existing slice resets the round cap and clears blocked state.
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
      continue;
    }
    if (event.from === 'parent' && !event.auto && PO_GUIDANCE_KINDS.has(event.kind) && slice) {
      slice.roundsSincePo = 0;
      slice.blocked = false;
      slice.blockedReason = null;
      slice.needsOperator = false;
      slice.updatedAt = event.ts ?? slice.updatedAt;
      continue;
    }
    if (event.kind === 'blocked' && slice) {
      slice.blocked = true;
      slice.blockedReason = event.reason ?? event.summary ?? 'blocked';
      slice.updatedAt = event.ts ?? slice.updatedAt;
      continue;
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
        map.set(id, slice);
      }
      const r = Number.isInteger(event.round) && event.round > 0 ? event.round : Math.max(1, slice.round);
      if (r > slice.round) {
        slice.round = r;
        slice.roundsSincePo++;
        slice.verifiers = [];
        slice.verdicts = {};
        slice.state = 'ready';
        slice.blocked = false;
        slice.blockedReason = null;
        slice.needsOperator = false;
        slice.missingReviewers = [];
      }
      if (event.tree) slice.headTree = event.tree;
      if (event.url !== undefined) slice.url = event.url;
      if (event.diff) slice.diff = event.diff;
      if (event.artifact) slice.artifact = event.artifact;
      if (event.nextAccept) slice.nextAccept = event.nextAccept;
      if (event.stat) slice.stat = event.stat;
      if (Array.isArray(event.changedFiles)) slice.changedFiles = [...event.changedFiles];
      if (Array.isArray(event.skippedVerifiers)) slice.skippedVerifiers = [...event.skippedVerifiers];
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
      }
      slice.large = Boolean(event.large);
      if (event.to && event.to !== 'parent' && !slice.verifiers.includes(event.to)) {
        slice.verifiers.push(event.to);
      }
      slice.updatedAt = event.ts ?? slice.updatedAt;
      continue;
    }
    if (event.verdict && verdictValues.has(event.verdict) && slice && !slice.closed) {
      const r = Number.isInteger(event.round) && event.round > 0 ? event.round : slice.round;
      if (r === slice.round) {
        slice.verdicts[event.from] = { verdict: event.verdict, summary: event.summary ?? '', ts: event.ts ?? null, round: r };
        slice.updatedAt = event.ts ?? slice.updatedAt;
      }
      continue;
    }
    if (event.settled === true && slice && !slice.closed) {
      const r = Number.isInteger(event.round) && event.round > 0 ? event.round : slice.round;
      slice.settledRound = Math.max(slice.settledRound, r);
      if (slice.settledRound >= slice.round && slice.round > 0) {
        slice.state = 'settled';
        const vals = Object.values(event.verdicts ?? {});
        if (vals.length > 0 && vals.every(v => v === 'pass')) {
          slice.closed = true;
          slice.outcome = 'passed';
        }
      }
      slice.updatedAt = event.ts ?? slice.updatedAt;
    }
  }
  for (const s of map.values()) {
    const verdictList = Object.values(s.verdicts);
    const anyFail = verdictList.some(v => v.verdict === 'fail');
    if (s.closed || s.handedOff) s.phase = 'done';
    else if (s.state === 'blocked-dep') s.phase = 'blocked-dep';
    else if (s.blocked) s.phase = 'needs-human';
    else if (s.state === 'settled') s.phase = anyFail ? 'fixing' : 'done';
    else if (s.state === 'ready') {
      if (anyFail) s.phase = 'fixing';
      else if (s.verifiers.length > 0) s.phase = 'reviewing';
      else if (s.missingReviewers.length > 0) s.phase = 'awaiting-po';
      else if (s.needsOperator || hasParent === false) s.phase = 'needs-human';
      else s.phase = 'done';
    } else if (s.state === 'active') s.phase = 'active';
    else s.phase = 'queued';
  }
  return [...map.values()];
}

export function formatSliceLine(slice) {
  if (slice.outcome === 'closed') {
    return `${slice.id} closed${slice.closeReason ? ` (${oneLine(slice.closeReason)})` : ''}`;
  }
  if (slice.phase === 'awaiting-po') {
    return `${slice.id} r${slice.round} awaiting-po (missing: ${(slice.missingReviewers ?? []).join(', ') || 'reviewer'})`;
  }
  if (slice.state === 'blocked-dep') return `${slice.id} waiting (${slice.owner}; deps: ${(slice.dependsOn ?? []).join(',')})`;
  if (slice.state === 'queued') return `${slice.id} queued (${slice.owner})`;
  if (slice.state === 'active') return `${slice.id} active (${slice.owner})`;
  const checks = slice.verifiers.map(roleId => {
    const v = slice.verdicts?.[roleId]?.verdict;
    return `${roleId} ${v === 'pass' ? '✓' : v === 'fail' ? '✗' : '…'}`;
  });
  const stateLabel = slice.phase === 'fixing'
    ? `fixing (${slice.owner})`
    : slice.phase === 'needs-human'
      ? `needs-human (${slice.owner}${slice.blockedReason ? `: ${oneLine(slice.blockedReason)}` : ''})`
      : slice.state;
  const parts = [
    `${slice.id} r${slice.round} ${stateLabel}`,
    ...checks,
    ...(slice.url ? [slice.url] : []),
    ...(slice.large ? ['large'] : []),
  ];
  return parts.join(' · ');
}

export function nextSliceId(slices) {
  let max = 0;
  for (const s of slices) {
    const num = Number(s.id.slice(1));
    if (Number.isInteger(num) && num > max) max = num;
  }
  return `S${max + 1}`;
}

export function formatPoBrief(liveRuns, parentAddr = null) {
  if (!Array.isArray(liveRuns) || !liveRuns.length) return '';
  const runList = liveRuns.map(r => `#${r.runId} (${r.presetId ?? 'team'})`).join(', ');
  const runFlag = liveRuns.length === 1 ? liveRuns[0].runId : '<runId>';
  const lines = [
    `[Herdr Teams PO Anchor${parentAddr ? ` · parent ${parentAddr}` : ''}]`,
    `Active PO for live run(s): ${runList} (role persists across compactions).`,
  ];
  for (const run of liveRuns) {
    const poGuidePath = join(runPath(run.runId), 'PO.md');
    lines.push('', `### Run #${run.runId} (${run.presetId ?? 'team'}) · PO.md: ${poGuidePath}`);
    if (run.workflow?.lines?.length) lines.push(`- Workflow: ${run.workflow.lines.join(' | ')}`);
    if (run.poProtocol) {
      const proto = oneLine(run.poProtocol);
      lines.push(`- Preset PO protocol: ${proto.length > 260 ? `${proto.slice(0, 240)}… (full protocol in PO.md)` : proto}`);
    }
    const roleSummary = run.roles.map(r => {
      const st = typeof r.status === 'string' ? r.status : (r.status?.state ?? r.state);
      const ctxBits = [
        r.contextPct != null ? `${r.contextPct}%` : null,
        Number.isInteger(r.turn) ? `${r.turn}t` : null,
      ].filter(Boolean).join('/');
      return `${r.id}(${r.address}, ${st}${ctxBits ? `, ${ctxBits}` : ''}${r.worktree ? ', wt' : ''}${r.contextHeavy ? ' heavy' : ''})`;
    }).join(', ');
    lines.push(`- Live roles: ${roleSummary || '(none)'}`);
    const openSlices = (run.slices ?? []).filter(s => s.phase !== 'done');
    if (openSlices.length) {
      lines.push(`- Open slices: ${openSlices.map(s => `${s.id} ${s.phase} (${s.owner})`).join(' · ')}`);
    }
    if (run.humanItems?.length) {
      lines.push(`- Open human items (dismiss obsolete via \`hc-team human resolve <H#> --dismiss --run ${run.runId}\`): ${run.humanItems.map(h => `${h.id} [${h.category}] ${oneLine(h.summary)}`).join(' · ')}`);
    }
    const heavyRoles = run.roles.filter(r => r.contextHeavy);
    if (heavyRoles.length) {
      const desc = heavyRoles.map(r => `${r.id}(${[r.contextPct != null ? `${r.contextPct}%` : null, Number.isInteger(r.turn) ? `${r.turn}t` : null].filter(Boolean).join('/')})`).join(', ');
      lines.push(`- Heavy context: ${desc} → \`hc-team refresh <role> --run ${run.runId} --context "<brief>" --json\``);
    }
    if (run.facts?.length) {
      lines.push(`- Verified facts: ${run.facts.map(f => `${f.id}${f.key ? `[${f.key}]` : ''}: ${oneLine(f.summary)}`).join(' · ')}`);
    }
    if (run.waivers?.length) {
      lines.push(`- Active gate waivers: ${run.waivers.map(w => `${w.id}(${w.ownerSlice ?? 'run'}): ${w.pattern}`).join(' · ')}`);
    }
    if (run.poInboxCount > 0) {
      lines.push(`- Coalesced PO inbox: ${run.poInboxCount} item(s) → \`hc-team inbox --pop --run ${run.runId}\``);
    }
    if (run.metaAlert) {
      lines.push(run.metaAlert);
    }
    if (run.decisionCount > 0 && run.decisionsLog) {
      lines.push(`- Decisions logged: ${run.decisionCount} (${run.decisionsLog})`);
    }
    const quotaRoles = [...run.roles.filter(r => r.quotaExhausted), ...(run.exitedQuotaRoles ?? [])];
    if (quotaRoles.length) {
      lines.push(`- Quota hit: ${quotaRoles.map(r => `${r.id} → ${r.fallbackCommand}`).join(' | ')}`);
    }
  }
  const tierHint = liveRuns.length === 1
    ? formatDecisionTierSummary(liveRuns[0].roles)
    : 'with `advisor`: 0–3 PO / 4–8 advisor / 9–10 user; without: 0–7 PO / 8–10 user';
  const maxLogImp = liveRuns.length === 1 ? decisionRoutingFor(liveRuns[0].roles).userMin - 1 : 8;
  const hasWritableRoles = liveRuns.some(r => (r.roles ?? []).some(role => !role.readOnly && !role.verify));
  const hasSharedWriters = liveRuns.some(r => (r.roles ?? []).some(role => !role.readOnly && !role.verify && !role.worktree));
  const briefParallel = hasSharedWriters
    ? 'parallel; concurrent shared: `--owns <globs> --strict-owns`, `ready --run <id> -- <paths>`, split wiring, isolated build dirs'
    : hasWritableRoles
      ? 'parallel fan-out'
      : 'parallel questions';
  lines.push(
    '',
    '### PO Mechanics',
    `- Dispatch: \`hc-team send <role> "<goal>" --accept "<check>" --run ${runFlag}\` (${briefParallel}; auto-routes on \`ready\`).`,
    `- Close/refresh: \`hc-team close <S#> "<reason>" --run ${runFlag}\` · \`hc-team refresh <role> --run ${runFlag} --context "<brief>" --json\` between waves.`,
    `- ${HUMAN_POLICY} Decisions (${tierHint}): \`hc-team decision log "<topic>" --importance <3-${maxLogImp}> --decision "<chosen>" --why "<reason>" --run ${runFlag}\`.`,
    `- Docs: \`hc-team status\` · \`PO.md\` · \`po-brief\` after compaction.`,
  );
  return lines.join('\n');
}
