import { appendFile, mkdir, readFile, readdir } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import {
  blackboardViews,
  formatPoDigestBatch,
  poInboxNeedsWakeup,
  renderDecisionExportMarkdown,
} from '../blackboard.mjs';
import { auditRunMeta, renderMetaRetroMarkdown } from '../meta-audit.mjs';
import {
  CliError,
  DECISION_LOG_MIN_IMPORTANCE,
  QUOTA_LIMIT_RE,
  assertRunId,
  atomicWrite,
  cwdLabel,
  effectivePoNotify,
  exec,
  getPresetsDir,
  getRoot,
  humanIdPattern,
  isQaRole,
  isReportRole,
  lastLabel,
  messageOf,
  oneLine,
  parentLabel,
  presetLabel,
  readJson,
  readOptionalStdinText,
  resolveTextInput,
  roleLabel,
  runIdPattern,
  runLabel,
  runPath,
  runsDir,
  serverLabel,
  sliceIdPattern,
  statFile,
} from './core.mjs';
import { readSnapshot } from './presets.mjs';
import {
  buildHumanNeedRecord,
  decisionRoutingFor,
  deriveDecisions,
  deriveHumanItems,
  formatPoBrief,
  nextDecisionId,
  parseImportance,
  syncDecisionsMarkdown,
} from './projections.mjs';
import {
  appendRunEvents,
  brokerRpcFast,
  brokerRpcOrThrow,
  deliver,
  hc,
  isAgent,
  listTerminals,
  parentLiveRuns,
  parseContextUsage,
  readAllEvents,
  readRunBlackboard,
  readTerminalScreen,
  readTerminalTail,
  resolveBoardRunId,
  resolveRunContextForEvent,
  summarizeScreenTail,
  withFileLock,
} from './runtime.mjs';
import {
  computeAvailableRoles,
  computeScalableRoles,
  findRoleSpec,
  isRoleLiveIn,
  isRuntimeWorktree,
  listAllPresetRoles,
  runWorkflow,
  sliceExampleRole,
  workflowLines,
} from './workflow.mjs';

export async function humanAdd(summaryText, options) {
  const { runId, runDir, meta, terminals, runParent, from } = await resolveRunContextForEvent(options);
  let resumeFile = null;
  if (typeof options['resume-file'] === 'string' && options['resume-file'].trim()) {
    resumeFile = resolve(options['resume-file'].trim());
    if (!await statFile(resumeFile)) throw new CliError(`Resume file not found: ${resumeFile}`);
  }
  const imp = parseImportance(options.importance);
  const preset = await readSnapshot(join(runDir, 'preset.json')).catch(() => null);
  const liveRunRoles = terminals
    .filter(t => t.state === 'live' && t.labels?.[runLabel] === runId && t.labels?.[roleLabel])
    .map(t => {
      const rid = t.labels[roleLabel];
      const spec = preset ? findRoleSpec(preset, rid) : null;
      return { id: rid, templateId: spec?.id ?? rid, state: t.state };
    });
  const routing = decisionRoutingFor(liveRunRoles);
  const effectiveCat = typeof options.category === 'string' && options.category.trim()
    ? options.category.trim().toLowerCase()
    : (imp !== null ? 'decision' : 'other');
  if (effectiveCat === 'decision' && imp !== null && imp < routing.userMin) {
    const ownerHint = routing.hasAdvisor && imp >= routing.advisorMin
      ? 'routing to `advisor`'
      : (from === 'parent' ? 'handling directly as PO' : 'escalating to PO via `hc-team send parent --kind ask`');
    process.stderr.write(`Warning: importance ${imp} is below the user threshold (${routing.userMin}–10 ${routing.hasAdvisor ? 'with advisor' : 'without advisor'}); consider ${ownerHint} and logging via \`hc-team decision log\`.\n`);
  }
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  let created, merged = false, logPath = null;
  await withFileLock(join(locksDir, 'events.lock'), async () => {
    const allEvents = await readAllEvents(runId);
    const existingItems = deriveHumanItems(allEvents);
    const built = buildHumanNeedRecord(existingItems, {
      summary: summaryText,
      category: effectiveCat,
      importance: imp,
      context: options.context,
      options: options.options,
      recommend: options.recommend,
      resume: options.resume,
      resumeFile,
      action: options.action,
      impact: options.impact,
      slice: options.slice,
      url: options.url,
      artifact: options.artifact,
      key: options.key,
      from,
    });
    merged = built.merged;
    await appendFile(join(runDir, 'events.jsonl'), `${JSON.stringify(built.event)}\n`, { mode: 0o600 });
    const nextEvents = [...allEvents, built.event];
    const updated = deriveHumanItems(nextEvents).find(i => i.id === built.humanId) ?? deriveHumanItems([built.event])[0];
    if (updated?.category === 'decision') {
      logPath = await syncDecisionsMarkdown(runDir, nextEvents, { runId, presetId: meta?.presetId ?? null })
        .catch(err => { process.stderr.write(`Warning: failed to update decisions.md: ${oneLine(messageOf(err))}\n`); return null; });
    }
    created = { runId, ...updated };
  }, 'Run event log is busy', { waitMs: 5000 });
  let parentNotified = false;
  const parentTerm = runParent ? terminals.find(t => t.address === runParent) : null;
  if (from !== 'parent' && isAgent(parentTerm)) {
    const tierTail = created.category === 'decision'
      ? ` (vet against decision tiers — if PO/advisor owns it, dismiss via \`hc-team human resolve ${created.id} "<reason>" --dismiss --run ${runId}\`)`
      : '';
    const note = `[human ${created.id} · ${created.category}${created.importance != null ? ` · imp ${created.importance}/10` : ''} ← ${from}${created.slice ? ` · ${created.slice}` : ''}] ${oneLine(created.summary)}${created.impact ? ` | skipped/impact: ${oneLine(created.impact)}` : ''}${tierTail}`;
    await deliver(runParent, note).then(() => { parentNotified = true; }).catch(() => {});
  }
  return { ...created, merged, parentNotified, ...(logPath ? { logPath } : {}) };
}

export async function humanResolve(humanId, noteText, options) {
  if (!humanIdPattern.test(humanId)) throw new CliError(`Invalid human item ID: ${humanId}; expected H1, H2, ...`);
  const dismissed = Boolean(options.dismiss);
  const choice = typeof options.choice === 'string' && options.choice.trim() ? options.choice.trim() : null;
  const { runId, runDir, meta, terminals, runParent, self, selfIsRole, selfIsParent } = await resolveRunContextForEvent(options, { allowHumanFrom: true });
  if (selfIsRole) {
    throw new CliError('Only the human operator or parent (PO) can resolve or dismiss human action items');
  }
  const from = options.from ?? (selfIsParent ? 'parent' : 'human');
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  let resolvedItem, alreadyResolved = false, effectiveSummary = '';
  await withFileLock(join(locksDir, 'events.lock'), async () => {
    const allEvents = await readAllEvents(runId);
    const items = deriveHumanItems(allEvents);
    const target = items.find(i => i.id === humanId);
    if (!target) throw new CliError(`Unknown human item ${humanId} in run ${runId}`);
    if (target.resolved) {
      resolvedItem = target;
      alreadyResolved = true;
      return;
    }
    const matchedOpt = choice && Array.isArray(target.options)
      ? target.options.find(o => o.id.toLowerCase() === choice.toLowerCase())
      : null;
    if (choice && Array.isArray(target.options) && target.options.length > 0 && !matchedOpt) {
      throw new CliError(`Invalid --choice ${choice} for ${humanId}; expected one of ${target.options.map(o => o.id).join(', ')}`);
    }
    effectiveSummary = String(noteText ?? '').trim()
      || (matchedOpt ? `${matchedOpt.id}: ${matchedOpt.label}` : null)
      || (choice ? `Selected ${choice}` : null)
      || (dismissed ? 'dismissed' : 'resolved by user');
    const event = {
      ts: new Date().toISOString(),
      from,
      to: 'parent',
      kind: 'human-resolve',
      humanId,
      ...(dismissed ? { dismissed: true } : {}),
      ...(choice ? { choice: matchedOpt?.id ?? choice } : {}),
      summary: effectiveSummary,
    };
    await appendFile(join(runDir, 'events.jsonl'), `${JSON.stringify(event)}\n`, { mode: 0o600 });
    if (target.category === 'decision') {
      await syncDecisionsMarkdown(runDir, [...allEvents, event], { runId, presetId: meta?.presetId ?? null })
        .catch(err => { process.stderr.write(`Warning: failed to update decisions.md: ${oneLine(messageOf(err))}\n`); });
    }
    resolvedItem = {
      ...target,
      resolved: true,
      dismissed,
      resolvedAt: event.ts,
      resolvedBy: from,
      choice: event.choice ?? null,
      resolution: effectiveSummary,
    };
  }, 'Run event log is busy', { waitMs: 5000 });
  let parentNotified = false;
  const parentTerm = runParent ? terminals.find(t => t.address === runParent) : null;
  if (!alreadyResolved && options['notify-parent'] && !dismissed && isAgent(parentTerm) && self?.address !== runParent) {
    const chosenOpt = resolvedItem.choice && Array.isArray(resolvedItem.options)
      ? resolvedItem.options.find(o => o.id.toLowerCase() === String(resolvedItem.choice).toLowerCase())
      : null;
    const decisionText = chosenOpt
      ? `[${chosenOpt.id}] ${chosenOpt.label}${effectiveSummary && effectiveSummary !== `${chosenOpt.id}: ${chosenOpt.label}` && effectiveSummary !== chosenOpt.label ? ` — ${oneLine(effectiveSummary)}` : ''}`
      : resolvedItem.choice
        ? `[${resolvedItem.choice}] ${oneLine(effectiveSummary)}`
        : oneLine(effectiveSummary);
    const noteLines = [
      `[human ${humanId} decided · ${resolvedItem.category}${resolvedItem.slice ? ` · ${resolvedItem.slice}` : ''}] ${oneLine(resolvedItem.summary)}`,
      `- User decision: ${decisionText}`,
      ...(resolvedItem.context ? [`- Original context: ${oneLine(resolvedItem.context)}`] : []),
      ...(resolvedItem.impact ? [`- Deferred scope/impact: ${oneLine(resolvedItem.impact)}`] : []),
      ...(resolvedItem.resume ? [`- Resume packet: ${oneLine(resolvedItem.resume)}`] : []),
      ...(resolvedItem.resumeFile ? [`- Resume file: ${resolvedItem.resumeFile}`] : []),
      ...(resolvedItem.artifact ? [`- Artifact: ${resolvedItem.artifact}`] : []),
      ...(resolvedItem.url ? [`- URL: ${resolvedItem.url}`] : []),
      `→ Act immediately on the user's decision using the saved context and resume packet (dispatch/update the unlocked work without re-asking settled questions).`,
    ];
    await deliver(runParent, noteLines.join('\n')).then(() => { parentNotified = true; }).catch(() => {});
  }
  return { runId, item: resolvedItem, ...(alreadyResolved ? { alreadyResolved: true } : {}), parentNotified };
}

export async function humanList(options) {
  const scanAcrossRuns = Boolean(options['all-runs'] || options.cwd) && !options.run;
  if (!scanAcrossRuns) {
    try {
      const { runId, meta } = await resolveRunContextForEvent(options, { allowHumanFrom: true });
      const allEvents = await readAllEvents(runId);
      const all = deriveHumanItems(allEvents).map(i => ({ ...i, runId, presetId: meta?.presetId ?? null }));
      const items = options.all ? all : all.filter(i => !i.resolved);
      return { runId, openCount: all.filter(i => !i.resolved).length, resolvedCount: all.filter(i => i.resolved).length, items };
    } catch (err) {
      if (options.run) throw err;
    }
  }
  // Cross-run scan (includes ended runs with unresolved human action items).
  const filterRoot = options.cwd ? await getRoot(options.cwd).catch(() => resolve(options.cwd)) : null;
  const liveTerms = await listTerminals().catch(() => []);
  const liveRunIds = new Set(liveTerms.map(t => t.labels?.[runLabel]).filter(Boolean));
  const dirs = (await readdir(runsDir).catch(() => [])).filter(name => runIdPattern.test(name)).sort();
  const items = [];
  let openCount = 0, resolvedCount = 0;
  for (const rid of dirs) {
    const meta = await readJson(join(runPath(rid), 'meta.json'), true).catch(() => null);
    if (!meta) continue;
    if (filterRoot && meta.projectRoot !== filterRoot) continue;
    const allEvents = await readAllEvents(rid);
    const derived = deriveHumanItems(allEvents);
    for (const item of derived) {
      if (item.resolved) resolvedCount++;
      else openCount++;
      if (options.all || !item.resolved) {
        items.push({
          ...item,
          runId: rid,
          presetId: meta.presetId ?? null,
          projectRoot: meta.projectRoot ?? null,
          parent: meta.parent ?? null,
          live: liveRunIds.has(rid),
        });
      }
    }
  }
  return { ...(filterRoot ? { projectRoot: filterRoot } : {}), openCount, resolvedCount, items };
}

export async function decisionLog(topicText, options) {
  const cleanTopic = String(topicText ?? '').trim();
  if (!cleanTopic) throw new CliError('Decision topic must not be empty');
  const importance = parseImportance(options.importance, { required: true });
  const cleanDecision = String(options.decision ?? '').trim();
  if (!cleanDecision) throw new CliError('Decision requires --decision "<chosen outcome>"');
  const { runId, runDir, meta, terminals, from } = await resolveRunContextForEvent(options, { allowHumanFrom: true });
  if (importance < DECISION_LOG_MIN_IMPORTANCE) {
    return {
      runId,
      logged: false,
      skipped: true,
      importance,
      minLogged: DECISION_LOG_MIN_IMPORTANCE,
      reason: `Importance ${importance} < ${DECISION_LOG_MIN_IMPORTANCE}; only importance >= ${DECISION_LOG_MIN_IMPORTANCE} decisions are logged`,
    };
  }
  const sliceOpt = typeof options.slice === 'string' && options.slice.trim() ? options.slice.trim() : null;
  if (sliceOpt && !sliceIdPattern.test(sliceOpt)) {
    throw new CliError(`Invalid slice ID: ${sliceOpt}; expected S1, S2, ...`);
  }
  const humanOpt = typeof options.human === 'string' && options.human.trim() ? options.human.trim() : null;
  if (humanOpt && !humanIdPattern.test(humanOpt)) {
    throw new CliError(`Invalid human item ID: ${humanOpt}; expected H1, H2, ...`);
  }
  const fromNorm = from === 'parent' ? 'po' : from;
  const decidedBy = typeof options.by === 'string' && options.by.trim() ? options.by.trim() : fromNorm;
  const preset = await readSnapshot(join(runDir, 'preset.json')).catch(() => null);
  const liveRunRoles = terminals
    .filter(t => t.state === 'live' && t.labels?.[runLabel] === runId && t.labels?.[roleLabel])
    .map(t => {
      const rid = t.labels[roleLabel];
      const spec = preset ? findRoleSpec(preset, rid) : null;
      return { id: rid, templateId: spec?.id ?? rid, state: t.state };
    });
  const routing = decisionRoutingFor(liveRunRoles);
  const actorLower = decidedBy.toLowerCase();
  if (['po', 'parent', 'advisor'].includes(actorLower) && importance >= routing.userMin && !options.force) {
    throw new CliError(`Importance ${importance}/10 requires user decision (${routing.userMin}–10 ${routing.hasAdvisor ? 'with advisor' : 'without advisor'}); use \`hc-team human add "<topic>" --category decision --importance ${importance} --run ${runId}\` (or pass --force to override)`);
  }
  if (routing.hasAdvisor && actorLower === 'po' && importance >= routing.advisorMin && importance <= routing.advisorMax && !options.force) {
    process.stderr.write(`Warning: importance ${importance}/10 is in advisor's tier (${routing.advisorMin}–${routing.advisorMax}) while advisor is live; consider consulting advisor.\n`);
  }
  const rationale = typeof options.why === 'string' && options.why.trim() ? options.why.trim() : null;
  const alternatives = typeof options.options === 'string' && options.options.trim() ? options.options.trim() : null;
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  let record, logPath = null;
  await withFileLock(join(locksDir, 'events.lock'), async () => {
    const allEvents = await readAllEvents(runId);
    if (humanOpt && !deriveHumanItems(allEvents).some(i => i.id === humanOpt)) {
      throw new CliError(`Unknown human item ${humanOpt} in run ${runId}`);
    }
    const decisionId = nextDecisionId(allEvents);
    const event = {
      ts: new Date().toISOString(),
      from,
      to: 'log',
      kind: 'decision',
      decisionId,
      importance,
      decidedBy,
      summary: cleanTopic,
      decision: cleanDecision,
      ...(rationale ? { rationale } : {}),
      ...(alternatives ? { options: alternatives } : {}),
      ...(sliceOpt ? { slice: sliceOpt } : {}),
      ...(humanOpt ? { humanId: humanOpt } : {}),
    };
    await appendFile(join(runDir, 'events.jsonl'), `${JSON.stringify(event)}\n`, { mode: 0o600 });
    logPath = await syncDecisionsMarkdown(runDir, [...allEvents, event], { runId, presetId: meta?.presetId ?? null })
      .catch(err => { process.stderr.write(`Warning: failed to update decisions.md: ${oneLine(messageOf(err))}\n`); return null; });
    record = {
      runId,
      logged: true,
      id: decisionId,
      importance,
      decidedBy,
      loggedBy: fromNorm,
      status: 'decided',
      summary: cleanTopic,
      decision: cleanDecision,
      rationale,
      options: alternatives,
      slice: sliceOpt,
      humanId: humanOpt,
      ts: event.ts,
      logPath,
    };
  }, 'Run event log is busy', { waitMs: 5000 });
  return record;
}

export async function decisionList(options) {
  const minImp = options['min-importance'] !== undefined ? parseImportance(options['min-importance']) : DECISION_LOG_MIN_IMPORTANCE;
  const byFilter = typeof options.by === 'string' && options.by.trim() ? options.by.trim().toLowerCase() : null;
  const match = d => (d.importance == null ? minImp <= DECISION_LOG_MIN_IMPORTANCE : d.importance >= minImp)
    && (!byFilter || String(d.decidedBy ?? '').toLowerCase() === byFilter);
  const scanAcrossRuns = Boolean(options['all-runs'] || options.cwd) && !options.run;
  if (!scanAcrossRuns) {
    try {
      const { runId, runDir, meta } = await resolveRunContextForEvent(options, { allowHumanFrom: true });
      const allEvents = await readAllEvents(runId);
      const allDerived = deriveDecisions(allEvents);
      const logPath = allDerived.length
        ? await syncDecisionsMarkdown(runDir, allEvents, { runId, presetId: meta?.presetId ?? null, onlyIfMissing: true }).catch(() => null)
        : null;
      const items = allDerived.filter(match).map(d => ({ ...d, runId, presetId: meta?.presetId ?? null }));
      return { runId, count: items.length, ...(logPath ? { logPath } : {}), items };
    } catch (err) {
      if (options.run) throw err;
    }
  }
  const filterRoot = options.cwd ? await getRoot(options.cwd).catch(() => resolve(options.cwd)) : null;
  const dirs = (await readdir(runsDir).catch(() => [])).filter(name => runIdPattern.test(name)).sort();
  const items = [];
  for (const rid of dirs) {
    const meta = await readJson(join(runPath(rid), 'meta.json'), true).catch(() => null);
    if (!meta) continue;
    if (filterRoot && meta.projectRoot !== filterRoot) continue;
    const allEvents = await readAllEvents(rid);
    const derived = deriveDecisions(allEvents);
    const logPath = derived.length
      ? await syncDecisionsMarkdown(runPath(rid), allEvents, { runId: rid, presetId: meta?.presetId ?? null, onlyIfMissing: true }).catch(() => null)
      : null;
    for (const d of derived.filter(match)) {
      items.push({
        ...d,
        runId: rid,
        presetId: meta.presetId ?? null,
        projectRoot: meta.projectRoot ?? null,
        ...(logPath ? { logPath } : {}),
      });
    }
  }
  return { ...(filterRoot ? { projectRoot: filterRoot } : {}), multiRun: true, count: items.length, items };
}

export async function status(runId, { light = false, openOnly = false } = {}) {
  if (runId !== undefined) assertRunId(runId);
  // Use ultra-fast broker RAM mirror for live terminals; only query finished terminals lazily if dynamicModels needs them!
  const queried = await listTerminals(runId);
  let queriedAll = null;
  const caller = process.env.HC_TERMINAL_ID;
  const callerRuns = runId === undefined && caller ? parentLiveRuns(queried, caller) : [];
  const filterRunIds = runId !== undefined ? new Set([runId]) : callerRuns.length ? new Set(callerRuns) : null;
  const runs = new Map();
  const roleCwds = new Map();
  for (const t of queried) {
    const labels = t.labels ?? {};
    const id = labels[runLabel];
    if (!runIdPattern.test(id)) continue;
    if (filterRunIds && !filterRunIds.has(id)) continue;
    if (!runs.has(id)) runs.set(id, {
      runId: id, presetId: labels[presetLabel] ?? null, projectRoot: labels[cwdLabel] ?? null,
      parent: labels[parentLabel] ?? null, live: true, roles: [], availableRoles: [], otherPresetRoles: [], scalableRoles: [], servers: [], slices: [], humanItems: [], events: [],
    });
    const info = {
      address: t.address, name: t.name, state: t.state, status: t.status ?? null,
      ...(Number.isInteger(t.turn) ? { turn: t.turn } : {}),
    };
    if (labels[roleLabel]) {
      runs.get(id).roles.push({ id: labels[roleLabel], ...info, last: labels[lastLabel] ?? null });
      if (t.cwd) roleCwds.set(`${id}:${labels[roleLabel]}`, t.cwd);
    } else if (labels[serverLabel]) runs.get(id).servers.push({ id: labels[serverLabel], ...info });
  }
  // Explicit `hc-team status <runId>` still surfaces ended runs (meta + slices + unresolved humanItems).
  if (runId !== undefined && !runs.has(runId)) {
    const meta = await readJson(join(runPath(runId), 'meta.json'), true).catch(() => null);
    if (meta) {
      runs.set(runId, {
        runId, presetId: meta.presetId ?? null, projectRoot: meta.projectRoot ?? null,
        parent: meta.parent ?? null, live: false, roles: [], availableRoles: [], otherPresetRoles: [], scalableRoles: [], servers: [], slices: [], humanItems: [], events: [],
      });
    }
  }
  const snapshots = new Map();
  const metas = new Map();
  await Promise.all([...runs.values()].map(async run => {
    const [preset, meta] = await Promise.all([
      readSnapshot(join(runPath(run.runId), 'preset.json')).catch(() => null),
      readJson(join(runPath(run.runId), 'meta.json'), true).catch(() => null),
    ]);
    if (!run.projectRoot && meta?.projectRoot) run.projectRoot = meta.projectRoot;
    const { state: bb } = await readRunBlackboard(run.runId, { hasParent: (meta?.parent ?? run.parent) !== null });
    const views = blackboardViews(bb);
    run.events = (bb.lastEvents ?? []).slice(-20);
    run.slices = openOnly ? views.slices.filter(s => s.phase !== 'done') : views.slices;
    if (openOnly) {
      run.openSliceCount = run.slices.length;
      run.doneSliceCount = views.slices.filter(s => s.phase === 'done' && s.outcome !== 'closed').length;
      run.closedSliceCount = views.slices.filter(s => s.outcome === 'closed').length;
    }
    run.humanItems = views.humanItems.filter(item => !item.resolved);
    run.decisionCount = views.decisions.length;
    if (views.facts.length) run.facts = views.facts;
    if (views.waivers.length) run.waivers = views.waivers;
    if (views.poInbox.items.length) run.poInboxCount = views.poInbox.items.length;
    if (views.decisions.length) {
      const decPath = join(runPath(run.runId), 'decisions.md');
      run.decisionsLog = (await statFile(decPath).catch(() => null))
        ? decPath
        : await syncDecisionsMarkdown(runPath(run.runId), await readAllEvents(run.runId), {
          runId: run.runId, presetId: meta?.presetId ?? null, onlyIfMissing: true,
        }).catch(() => decPath);
    }
    snapshots.set(run.runId, preset);
    metas.set(run.runId, meta);
  }));
  const needsGlobalQaScan = !light && runId !== undefined && [...runs.values()].some(run => {
    const preset = snapshots.get(run.runId);
    const liveIds = new Set(run.roles.map(r => r.id));
    return preset?.roles?.some(r => !r.adhoc && !isRoleLiveIn(r, liveIds) && isQaRole(r));
  });
  const allLive = needsGlobalQaScan ? await listTerminals() : queried;
  for (const run of runs.values()) {
    const preset = snapshots.get(run.runId);
    const meta = metas.get(run.runId);
    if (meta?.dynamicModels) run.dynamicModels = true;
    const liveIds = new Set(run.roles.map(r => r.id));
    await Promise.all(run.roles.map(async role => {
      const spec = preset ? findRoleSpec(preset, role.id) : null;
      if (spec) {
        role.templateId = spec.id;
        role.title = spec.title;
        role.readOnly = Boolean(spec.readOnly);
        role.verify = Boolean(spec.verify);
        const termCwd = roleCwds.get(`${run.runId}:${role.id}`);
        if (isRuntimeWorktree(spec, termCwd, run.projectRoot, { runId: run.runId, instanceId: role.id })) role.worktree = true;
        role.owns = spec.owns ?? [];
        if (isReportRole(spec)) role.report = true;
        if (spec.adhoc) role.adhoc = true;
        if (spec.sourcePreset) {
          role.sourcePreset = spec.sourcePreset;
          role.sourceRole = spec.sourceRole ?? role.id;
        }
      }
      role.latestEvent = run.events.findLast(event => event?.from === role.id) ?? null;
      role.latestIncoming = run.events.findLast(event => event?.to === role.id) ?? null;
      const statusState = typeof role.status === 'string' ? role.status : role.status?.state;
      const needQuotaCheck = Boolean(meta?.dynamicModels && (statusState === 'blocked' || statusState === 'error'));
      // Check context usage for ALL live roles (not just turn >= 5) so low-turn multi-tool harnesses like pi-bolt (0..4t at 70-85% ctx) are never missed.
      const needContextCheck = role.state === 'live';
      if (needQuotaCheck || needContextCheck) {
        const screen = await readTerminalScreen(role.address);
        if (screen) {
          const pct = parseContextUsage(screen);
          if (pct !== null) role.contextPct = pct;
          if (needQuotaCheck) {
            const tail = summarizeScreenTail(screen);
            if (tail && QUOTA_LIMIT_RE.test(tail)) {
              role.quotaExhausted = true;
              role.quotaDetail = tail;
              role.fallbackCommand = `hc-team fallback ${role.id} --run ${run.runId} --json`;
            }
          }
        }
      }
      if ((role.contextPct != null && role.contextPct >= 65) || (Number.isInteger(role.turn) && role.turn >= 25)) {
        role.contextHeavy = true;
        role.refreshCommand = `hc-team refresh ${role.id} --run ${run.runId} --context "<curated brief>" --json`;
      }
    }));
    // Also detect finished/exited roles in dynamicModels runs that exited due to quota exhaustion.
    if (meta?.dynamicModels) {
      queriedAll ??= await listTerminals(runId, { includeFinished: true });
      const finishedRoles = queriedAll.filter(t => t.state !== 'live' && t.labels?.[runLabel] === run.runId && t.labels?.[roleLabel] && !liveIds.has(t.labels[roleLabel]));
      const exitedQuota = [];
      await Promise.all(finishedRoles.map(async term => {
        const rid = term.labels[roleLabel];
        const tail = await readTerminalTail(term.address);
        if (tail && QUOTA_LIMIT_RE.test(tail)) {
          exitedQuota.push({
            id: rid, address: term.address, state: term.state,
            quotaExhausted: true, quotaDetail: tail,
            fallbackCommand: `hc-team fallback ${rid} --run ${run.runId} --json`,
          });
        }
      }));
      if (exitedQuota.length) run.exitedQuotaRoles = exitedQuota;
    }
    if (!light) {
      run.availableRoles = computeAvailableRoles(preset, liveIds, allLive, run.runId);
      run.otherPresetRoles = await listAllPresetRoles({
        excludePresetId: run.presetId, currentPreset: preset, liveRoleIds: liveIds,
        allTerminals: allLive, projectRoot: run.projectRoot ?? '', runId: run.runId,
      });
      run.scalableRoles = computeScalableRoles(preset, liveIds, liveIds, run.runId);
    }
    if (preset) {
      const wf = runWorkflow(preset, liveIds);
      run.workflow = { lines: workflowLines(wf).map(line => line.slice(2)), head: wf.head, intake: wf.intake, sliceRole: sliceExampleRole(wf, run.roles.map(r => ({ ...(findRoleSpec(preset, r.id) ?? {}), id: r.id }))) };
      if (preset.po) run.poProtocol = preset.po;
    }
  }
  return [...runs.values()];
}

async function findOwnedRunIdsFast(parentAddr) {
  if (!parentAddr) return [];
  const entries = await readdir(runsDir, { withFileTypes: true }).catch(() => []);
  const owned = [];
  await Promise.all(entries.map(async entry => {
    if (!entry.isDirectory() || !runIdPattern.test(entry.name)) return;
    const meta = await readJson(join(runsDir, entry.name, 'meta.json'), true).catch(() => null);
    if (meta?.parent === parentAddr) owned.push(entry.name);
  }));
  return owned.sort();
}

async function countTranscriptCompactions(transcriptPath) {
  if (typeof transcriptPath !== 'string' || !transcriptPath) return 0;
  try {
    const text = await readFile(transcriptPath, 'utf8');
    let count = 0;
    for (const line of text.split('\n')) {
      if (!line) continue;
      if (line.includes('CONTEXT_SUMMARY') || line.includes('"compaction"') || line.includes('CORTEX_STEP_TYPE_CHECKPOINT')) {
        count++;
      }
    }
    return count;
  } catch { return 0; }
}

export async function poBrief(options) {
  const hook = options.hook ? String(options.hook).trim().toLowerCase() : 'plain';
  if (!['plain', 'claude', 'codex', 'agy'].includes(hook)) {
    throw new CliError(`Invalid --hook value: ${hook}; expected plain, claude, codex, or agy`);
  }
  const agyPayload = hook === 'agy' ? await readOptionalStdinText().then(t => {
    if (!t.trim()) return {};
    try { return JSON.parse(t); } catch { return {}; }
  }) : null;
  if (options.run !== undefined) assertRunId(options.run);
  const parentAddr = options.parent?.trim() || process.env.HC_TERMINAL_ID || null;
  if (!options.run) {
    if (!parentAddr) return { active: false, parent: null, runs: [], brief: '', hook };
    const owned = await findOwnedRunIdsFast(parentAddr);
    if (!owned.length) return { active: false, parent: parentAddr, runs: [], brief: '', hook };
  }
  const all = await status(options.run, { light: true, openOnly: true }).catch(() => []);
  const liveRuns = all.filter(r => r.live && (options.run ? r.runId === options.run : r.parent === parentAddr));
  if (!liveRuns.length) {
    return { active: false, parent: parentAddr, runs: [], brief: '', hook };
  }
  for (const run of liveRuns) {
    const runDir = runPath(run.runId);
    const [runMeta, runPreset] = await Promise.all([
      run.projectRoot ? Promise.resolve(null) : readJson(join(runDir, 'meta.json'), true).catch(() => null),
      readSnapshot(join(runDir, 'preset.json')).catch(() => null),
    ]);
    const projectRoot = run.projectRoot ?? runMeta?.projectRoot ?? null;
    const audit = await auditRunMeta(runDir, {
      runId: run.runId,
      meta: { runId: run.runId, presetId: run.presetId, parent: run.parent, ...(projectRoot ? { projectRoot } : {}) },
      preset: runPreset,
      includeHindsight: true,
      maxStaleMs: 30_000,
    }).catch(() => null);
    if (audit && audit.score < 75) {
      const topIds = [...(audit.findings ?? []), ...(audit.hindsight?.findings ?? [])]
        .filter(f => f.severity === 'critical' || f.severity === 'high')
        .map(f => f.id)
        .slice(0, 3);
      if (topIds.length) {
        run.metaAlert = `- Meta: ${audit.score}/100 (${audit.grade}; ${topIds.join(',')}) → \`hc-team meta-audit ${run.runId}\``;
      }
    }
  }
  const brief = formatPoBrief(liveRuns, parentAddr ?? liveRuns[0].parent ?? null);
  let skipped = false;
  if (hook === 'agy' && agyPayload?.hookEventName === 'PreInvocation' && agyPayload?.conversationId) {
    const safeId = String(agyPayload.conversationId).replace(/[^a-zA-Z0-9._-]/g, '_').slice(0, 96);
    const markerPath = join(tmpdir(), `hc-team-po-agy-${safeId}.json`);
    const runKey = liveRuns.map(r => r.runId).sort().join(',');
    const compactCount = await countTranscriptCompactions(agyPayload.transcriptPath);
    const prev = await readJson(markerPath, true).catch(() => null);
    if (prev && prev.runKey === runKey && prev.compactCount === compactCount) {
      skipped = true;
    } else {
      await atomicWrite(markerPath, JSON.stringify({ runKey, compactCount, updatedAt: Date.now() }), { replace: true }).catch(() => {});
    }
  }
  return {
    active: true,
    parent: parentAddr ?? liveRuns[0].parent ?? null,
    runs: liveRuns.map(r => ({
      runId: r.runId,
      presetId: r.presetId,
      poGuide: join(runPath(r.runId), 'PO.md'),
      roles: r.roles.map(x => ({ id: x.id, address: x.address, turn: x.turn ?? null, contextPct: x.contextPct ?? null, contextHeavy: Boolean(x.contextHeavy) })),
      openSlices: (r.slices ?? []).filter(s => s.phase !== 'done').map(s => ({ id: s.id, phase: s.phase, owner: s.owner })),
      humanItems: (r.humanItems ?? []).map(h => ({ id: h.id, category: h.category, summary: h.summary })),
    })),
    brief,
    hook,
    ...(skipped ? { skipped: true } : {}),
  };
}

// ---------- Blackboard & Interrupt-Budget Commands ----------

export async function boardCommand(runIdArg, options) {
  const runId = await resolveBoardRunId(runIdArg, options);
  const runDir = runPath(runId);
  const meta = await readJson(join(runDir, 'meta.json'), true).catch(() => null);
  if (!meta && !await statFile(join(runDir, 'events.jsonl')).catch(() => null)) {
    throw new CliError(`Unknown run ${runId}`);
  }
  const loaded = await readRunBlackboard(runId, { hasParent: meta?.parent !== null });
  const views = blackboardViews(loaded.state);
  if (options.slice) {
    if (!sliceIdPattern.test(options.slice)) throw new CliError(`Invalid --slice: ${options.slice}`);
    const slice = views.slices.find(s => s.id === options.slice);
    if (!slice) throw new CliError(`Unknown slice ${options.slice} in run ${runId}`);
    return {
      runId,
      mode: loaded.mode,
      slice,
      activeWaivers: views.waivers,
      activeFacts: views.facts,
    };
  }
  const slices = options.all ? views.slices : views.slices.filter(s => s.phase !== 'done');
  return {
    runId,
    presetId: meta?.presetId ?? null,
    parent: meta?.parent ?? null,
    poNotify: meta?.poNotify ?? 'all',
    peerDelivery: meta?.peerDelivery ?? 'direct',
    hindsightWorkers: meta?.hindsightWorkers ?? 'inherit',
    mode: loaded.mode,
    eventCount: loaded.state.eventCount,
    openSliceCount: views.slices.filter(s => s.phase !== 'done').length,
    doneSliceCount: views.slices.filter(s => s.phase === 'done' && s.outcome !== 'closed').length,
    closedSliceCount: views.slices.filter(s => s.outcome === 'closed').length,
    slices,
    facts: views.facts,
    waivers: views.waivers,
    poInbox: views.poInbox,
    peerInboxes: Object.fromEntries(
      Object.entries(loaded.state.inboxes ?? {}).filter(([, arr]) => Array.isArray(arr) && arr.length > 0),
    ),
    openHumanItems: views.humanItems.filter(h => !h.resolved),
    decisionCount: views.decisions.length,
  };
}

export async function inboxCommand(options) {
  const { runId, runDir, runParent, selfIsRole, selfIsParent, self } = await resolveRunContextForEvent(options);
  const targetRole = options.role?.trim() || (selfIsRole ? self?.labels?.[roleLabel] : selfIsParent ? 'parent' : 'parent');
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  const consumerLock = targetRole === 'parent'
    ? join(locksDir, 'flush-po.lock')
    : join(locksDir, `flush-inbox-${targetRole.replace(/[^a-zA-Z0-9._-]/g, '_')}.lock`);
  const runRead = async () => {
    let result;
    await withFileLock(join(locksDir, 'events.lock'), async () => {
      const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
      const views = blackboardViews(bb);
      if (targetRole === 'parent') {
        const coalesced = views.poInbox;
        const batch = formatPoDigestBatch(coalesced, { runId });
        if (options.pop && (bb.poInbox?.length ?? 0) > 0) {
          const allIds = (bb.poInbox ?? []).map(i => i?.id).filter(Boolean);
          const ackIds = batch.deliveredIds.length ? batch.deliveredIds : allIds;
          const ev = ackIds.length
            ? { ts: new Date().toISOString(), from: 'parent', to: 'parent', kind: 'po-inbox-clear', ids: ackIds }
            : { ts: new Date().toISOString(), from: 'parent', to: 'parent', kind: 'po-inbox-clear', count: bb.poInbox.length };
          await appendRunEvents(runId, [ev], { hasParent: runParent !== null });
        }
        result = { runId, role: 'parent', popped: Boolean(options.pop), ...coalesced, digest: batch.digest, remainingCount: batch.remainingCount };
      } else {
        const items = [...(bb.inboxes?.[targetRole] ?? [])];
        if (options.pop && items.length > 0) {
          const itemIds = items.map(m => m?.id).filter(Boolean);
          const ev = itemIds.length === items.length
            ? { ts: new Date().toISOString(), from: targetRole, to: targetRole, kind: 'mailbox-clear', role: targetRole, ids: itemIds }
            : { ts: new Date().toISOString(), from: targetRole, to: targetRole, kind: 'mailbox-clear', role: targetRole, count: items.length };
          await appendRunEvents(runId, [ev], { hasParent: runParent !== null });
        }
        result = { runId, role: targetRole, popped: Boolean(options.pop), items, count: items.length };
      }
    }, 'Run event log is busy', { waitMs: 5000 });
    return result;
  };
  return options.pop
    ? withFileLock(consumerLock, runRead, `${targetRole} inbox consumer is busy`, { waitMs: 8000 })
    : runRead();
}

export async function flushPoCommand(options) {
  const { runId, runDir, meta, terminals, runParent } = await resolveRunContextForEvent(options);
  if (!runParent) throw new CliError(`Run ${runId} has no live parent terminal`);
  const parentTerm = terminals.find(t => t.address === runParent);
  if (!parentTerm || !isAgent(parentTerm)) throw new CliError(`Parent terminal ${runParent} is not a live agent`);
  const preset = meta?.poNotify == null ? await readSnapshot(join(runDir, 'preset.json')).catch(() => null) : null;
  const poNotify = effectivePoNotify(meta, preset);
  const parentState = typeof parentTerm.status === 'string' ? parentTerm.status : parentTerm.status?.state;
  if (!options.force && parentState === 'working') {
    const { state: bb } = await readRunBlackboard(runId, { hasParent: true });
    const coalesced = blackboardViews(bb).poInbox;
    return { runId, flushed: false, skippedReason: 'parent is working (pass --force to deliver now)', pending: coalesced.items.length, rawCount: coalesced.rawCount };
  }
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  // Dedicated flush-po.lock serializes read -> deliver -> ID-scoped ACK across ALL consumers!
  return withFileLock(join(locksDir, 'flush-po.lock'), async () => {
    let coalesced = null, batch = { digest: '', deliveredIds: [], remainingCount: 0, deliveredItems: [], actionableCount: 0, updateCount: 0, fyiCount: 0, hasWakeupWork: false }, rawCount = 0, legacyRawIds = [], deferredFyiOnly = false;
    await withFileLock(join(locksDir, 'events.lock'), async () => {
      const { state: bb } = await readRunBlackboard(runId, { hasParent: true });
      rawCount = bb.poInbox?.length ?? 0;
      legacyRawIds = (bb.poInbox ?? []).map(i => i?.id).filter(Boolean);
      const views = blackboardViews(bb);
      coalesced = views.poInbox;
      batch = formatPoDigestBatch(coalesced, { runId });
      // Clear superseded-only stale items even when digest is empty to prevent infinite idle flush loops.
      if (!batch.digest && rawCount > 0) {
        const ackEv = batch.deliveredIds.length
          ? { ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'po-inbox-clear', ids: batch.deliveredIds }
          : { ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'po-inbox-clear', count: rawCount };
        await appendRunEvents(runId, [ackEv], { hasParent: true });
      } else if (!options.force && batch.digest && !poInboxNeedsWakeup(coalesced, views.slices, { poNotify })) {
        deferredFyiOnly = true;
        // Drop any stale/superseded IDs already folded out while retaining active FYIs to piggyback on the next real wakeup.
        if (coalesced.droppedIds?.length) {
          await appendRunEvents(runId, [{ ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'po-inbox-clear', ids: coalesced.droppedIds }], { hasParent: true });
        }
      }
    }, 'Run event log is busy', { waitMs: 5000 });
    if (!batch.digest) return { runId, flushed: false, pending: 0, rawCount, clearedStale: rawCount > 0, digest: '' };
    if (deferredFyiOnly) {
      return {
        runId, flushed: false, skippedReason: 'fyi-only deferred until actionable/update or idle writer (pass --force to deliver now)',
        pending: coalesced.items.length, fyiCount: batch.fyiCount, rawCount, clearedStale: (coalesced.droppedIds?.length ?? 0) > 0, digest: '',
      };
    }
    const delivery = await deliver(runParent, batch.digest);
    // P1-5: ACK only when delivery both sent AND entered working state (never drop inbox items into a stuck modal!).
    const acked = Boolean(delivery.sent && delivery.started !== false);
    if (acked) {
      await withFileLock(join(locksDir, 'events.lock'), async () => {
        // ACK ONLY the exact item IDs delivered in this batch (never delete undelivered overflow or concurrent arrivals!).
        const ackEv = batch.deliveredIds.length
          ? { ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'po-inbox-clear', ids: batch.deliveredIds }
          : legacyRawIds.length
            ? { ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'po-inbox-clear', ids: legacyRawIds }
            : { ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'po-inbox-clear', count: rawCount };
        await appendRunEvents(runId, [ackEv], { hasParent: true });
      }, 'Run event log is busy', { waitMs: 5000 });
      if (batch.remainingCount > 0) {
        brokerRpcFast('po.schedule_flush', { runId }, 250).catch(() => {});
      }
    }
    return { runId, flushed: acked, address: runParent, ...coalesced, digest: batch.digest, remainingCount: batch.remainingCount, ...delivery };
  }, 'PO flush is already in progress', { waitMs: 8000 });
}

// Worker idle-boundary peer mailbox auto-flush (prevents stranded messages on dev/designer/verifiers).
export async function flushInboxCommand(options) {
  const { runId, runDir, inRun, runParent } = await resolveRunContextForEvent(options);
  const role = options.role?.trim();
  if (!role) throw new CliError('Usage: hc-team flush-inbox --role <role> --run <runId>');
  const targetTerm = inRun.find(t => t.labels?.[roleLabel] === role);
  if (!targetTerm) throw new CliError(`No live role ${role} in run ${runId}`);
  const st = typeof targetTerm.status === 'string' ? targetTerm.status : targetTerm.status?.state;
  if (!options.force && st === 'working') {
    const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
    return { runId, role, flushed: false, skippedReason: `${role} is working (pass --force to deliver now)`, pending: bb.inboxes?.[role]?.length ?? 0 };
  }
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  const safeRole = role.replace(/[^a-zA-Z0-9._-]/g, '_');
  return withFileLock(join(locksDir, `flush-inbox-${safeRole}.lock`), async () => {
    let items = [];
    await withFileLock(join(locksDir, 'events.lock'), async () => {
      const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
      items = [...(bb.inboxes?.[role] ?? [])];
    }, 'Run event log is busy', { waitMs: 5000 });
    if (!items.length) return { runId, role, flushed: false, count: 0 };
    const text = [
      `[Peer Mailbox #${runId} · ${items.length} deferred message(s) for ${role}]`,
      ...items.map(m => `- [${m.from}${m.slice ? ` ${m.slice}` : ''} ${m.kind}] ${oneLine(m.summary).slice(0, 1200)}${m.artifact ? ` [artifact: ${m.artifact}]` : ''}`),
    ].join('\n');
    const delivery = await deliver(targetTerm.address, text);
    const acked = Boolean(delivery.sent && delivery.started !== false);
    if (acked) {
      const itemIds = items.map(m => m?.id).filter(Boolean);
      const ackEv = itemIds.length === items.length
        ? { ts: new Date().toISOString(), from: 'system', to: role, kind: 'mailbox-clear', role, ids: itemIds }
        : { ts: new Date().toISOString(), from: 'system', to: role, kind: 'mailbox-clear', role, count: items.length };
      await withFileLock(join(locksDir, 'events.lock'), async () => {
        await appendRunEvents(runId, [ackEv], { hasParent: runParent !== null });
      }, 'Run event log is busy', { waitMs: 5000 });
    }
    return { runId, role, flushed: acked, address: targetTerm.address, count: items.length, ...delivery };
  }, `${role} mailbox flush is already in progress`, { waitMs: 8000 });
}

// Tier-0 silent state update: writes to Blackboard + events.jsonl with ZERO PTY interrupts.
export async function reportProgress(summaryArg, options) {
  const summary = await resolveTextInput(summaryArg, options, 'Report summary');
  const { runId, runDir, runParent, from, self, inRun } = await resolveRunContextForEvent(options);
  const sliceOpt = options.slice;
  if (sliceOpt !== undefined && !sliceIdPattern.test(sliceOpt)) {
    throw new CliError(`Invalid slice ID: ${sliceOpt}; expected S1, S2, ...`);
  }
  const ts = new Date().toISOString();
  const event = {
    ts, from, to: 'board', kind: 'report', summary,
    ...(sliceOpt ? { slice: sliceOpt } : {}),
    ...(options.artifact !== undefined ? { artifact: options.artifact } : {}),
  };
  await appendRunEvents(runId, [event], { hasParent: runParent !== null });
  const senderTerm = self && self.labels?.[runLabel] === runId ? self : inRun.find(t => t.labels?.[roleLabel] === from);
  if (senderTerm) {
    const labelSummary = [...oneLine(`${sliceOpt ? `${sliceOpt}: ` : ''}${summary}`).replaceAll('|', '/')].slice(0, 120).join('');
    await hc(['label', senderTerm.address, `${lastLabel}=report|board|${labelSummary}`]).catch(() => {});
  }
  return { runId, ...event, interrupts: 0 };
}

export async function factAdd(summaryArg, options) {
  const summary = await resolveTextInput(summaryArg, options, 'Fact summary');
  const { runId, runDir, runParent, from } = await resolveRunContextForEvent(options);
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  let event;
  await withFileLock(join(locksDir, 'events.lock'), async () => {
    const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
    const existingIds = Object.keys(bb.facts ?? {});
    const maxNum = existingIds.reduce((m, id) => Math.max(m, Number(id.slice(1)) || 0), 0);
    const factId = `F${maxNum + 1}`;
    event = {
      ts: new Date().toISOString(),
      from,
      to: 'board',
      kind: 'fact-add',
      factId,
      summary,
      ...(options.key?.trim() ? { key: options.key.trim() } : {}),
      ...(options.scope?.trim() ? { scope: options.scope.trim() } : {}),
    };
    await appendRunEvents(runId, [event], { hasParent: runParent !== null });
  }, 'Run event log is busy', { waitMs: 5000 });
  return { runId, ...event };
}

export async function factList(options) {
  const runId = await resolveBoardRunId(undefined, options);
  const meta = await readJson(join(runPath(runId), 'meta.json'), true).catch(() => null);
  const { state: bb } = await readRunBlackboard(runId, { hasParent: meta?.parent !== null });
  const items = options.all ? Object.values(bb.facts ?? {}) : blackboardViews(bb).facts;
  return { runId, count: items.length, items };
}

export async function factClear(target, options) {
  const { runId, runDir, runParent, from } = await resolveRunContextForEvent(options);
  const isIdRef = /^F[1-9]\d*$/.test(target);
  const event = {
    ts: new Date().toISOString(),
    from,
    to: 'board',
    kind: 'fact-clear',
    ...(isIdRef ? { factId: target } : { key: target }),
  };
  await appendRunEvents(runId, [event], { hasParent: runParent !== null });
  return { runId, cleared: target };
}

export async function waiveAdd(pattern, options) {
  if (!String(pattern ?? '').trim()) throw new CliError('Waiver pattern must not be empty');
  const { runId, runDir, runParent, from, selfIsRole } = await resolveRunContextForEvent(options);
  if (selfIsRole) throw new CliError('Only parent (PO) or operator can add gate waivers');
  const ownerSlice = options.owner?.trim() || options.slice?.trim() || null;
  if (ownerSlice && !sliceIdPattern.test(ownerSlice)) throw new CliError(`Invalid --owner slice ID: ${ownerSlice}`);
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  let event;
  await withFileLock(join(locksDir, 'events.lock'), async () => {
    const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
    const existingIds = Object.keys(bb.waivers ?? {});
    const maxNum = existingIds.reduce((m, id) => Math.max(m, Number(id.slice(1)) || 0), 0);
    const waiverId = `W${maxNum + 1}`;
    event = {
      ts: new Date().toISOString(),
      from,
      to: 'board',
      kind: 'waive-add',
      waiverId,
      pattern: pattern.trim(),
      ...(ownerSlice ? { ownerSlice } : {}),
      reason: options.reason?.trim() || `External failure owned by ${ownerSlice ?? 'another slice'}`,
    };
    await appendRunEvents(runId, [event], { hasParent: runParent !== null });
  }, 'Run event log is busy', { waitMs: 5000 });
  return { runId, ...event };
}

export async function waiveList(options) {
  const runId = await resolveBoardRunId(undefined, options);
  const meta = await readJson(join(runPath(runId), 'meta.json'), true).catch(() => null);
  const { state: bb } = await readRunBlackboard(runId, { hasParent: meta?.parent !== null });
  const items = options.all ? Object.values(bb.waivers ?? {}) : blackboardViews(bb).waivers;
  return { runId, count: items.length, items };
}

export async function waiveClear(target, options) {
  const { runId, runDir, runParent, from, selfIsRole } = await resolveRunContextForEvent(options);
  if (selfIsRole) throw new CliError('Only parent (PO) or operator can clear gate waivers');
  const isW = /^W[1-9]\d*$/.test(target);
  const isS = sliceIdPattern.test(target);
  const event = {
    ts: new Date().toISOString(),
    from,
    to: 'board',
    kind: 'waive-clear',
    ...(isW ? { waiverId: target } : isS ? { ownerSlice: target } : { pattern: target }),
    summary: options.reason?.trim() || 'cleared by parent',
  };
  await appendRunEvents(runId, [event], { hasParent: runParent !== null });
  return { runId, cleared: target };
}

export async function decisionExport(options) {
  const runId = await resolveBoardRunId(undefined, options);
  const runDir = runPath(runId);
  const meta = await readJson(join(runDir, 'meta.json'), true).catch(() => null);
  const { state: bb } = await readRunBlackboard(runId, { hasParent: meta?.parent !== null });
  const views = blackboardViews(bb);
  const markdown = renderDecisionExportMarkdown({
    runId,
    presetId: meta?.presetId ?? null,
    decisions: views.decisions,
    facts: views.facts,
  });
  const title = `hc-team durable memory: ${meta?.presetId ?? 'run'} #${runId}`;
  return { runId, title, decisionCount: views.decisions.length, factCount: views.facts.length, markdown };
}

export async function metaAuditCommand(runIdArg, options) {
  const runId = await resolveBoardRunId(runIdArg, options);
  const runDir = runPath(runId);
  const meta = await readJson(join(runDir, 'meta.json'), true).catch(() => null);
  const preset = await readSnapshot(join(runDir, 'preset.json')).catch(() => null);
  return auditRunMeta(runDir, {
    runId,
    meta,
    preset,
    includeHindsight: !options['no-hindsight'],
    presetsDir: getPresetsDir(),
  });
}

async function resolveBaseRevision(projectRoot) {
  if (!projectRoot) return 'unknown';
  const label = basename(projectRoot);
  if (await statFile(join(projectRoot, '.jj'))) {
    const jjRev = await exec('jj', ['--no-pager', 'log', '-r', '@', '--no-graph', '-T', 'change_id.short(8)'], { cwd: projectRoot, timeout: 4000 })
      .then(r => r.stdout.trim())
      .catch(() => '');
    if (jjRev) return `jj:${jjRev} @ ${label}`;
  }
  const gitRev = await exec('git', ['rev-parse', '--short', 'HEAD'], { cwd: projectRoot, timeout: 4000 })
    .then(r => r.stdout.trim())
    .catch(() => '');
  return gitRev ? `git:${gitRev} @ ${label}` : `unknown @ ${label}`;
}

export async function metaRetroCommand(runIdArg, options) {
  if (options.ingest) {
    throw new CliError('--ingest was removed: lessons reach Hindsight through the PO session retain; use --write for the local retro');
  }
  const audit = await metaAuditCommand(runIdArg, options);
  const runDir = runPath(audit.runId);
  const meta = await readJson(join(runDir, 'meta.json'), true).catch(() => null);
  const { state: bb } = await readRunBlackboard(audit.runId, { hasParent: meta?.parent !== null, persist: false });
  const views = blackboardViews(bb);
  const projectRoot = meta?.projectRoot ?? null;
  const baseRevision = await resolveBaseRevision(projectRoot);
  const markdown = renderMetaRetroMarkdown(audit, {
    decisions: views.decisions,
    facts: views.facts,
    slices: views.slices,
    baseRevision,
    projectRoot,
  });
  const title = `Meta-Retrospective: ${audit.presetId ?? 'run'} #${audit.runId} (Health ${audit.score}/100)`;
  let retroPath = null;
  if (options.write) {
    retroPath = join(runDir, 'retro.md');
    await atomicWrite(retroPath, `${markdown}\n`, { replace: true });
  }
  return {
    runId: audit.runId,
    score: audit.score,
    grade: audit.grade,
    baseRevision,
    title,
    markdown,
    ...(retroPath ? { retroPath } : {}),
    audit,
  };
}

// ---------- Self-Improvement Memory (SIM) Ledger (arXiv:2611.18856) ----------

async function inferSelfRole(runId, fallbackRole) {
  const termId = process.env.HC_TERMINAL_ID;
  if (!termId) return fallbackRole;
  const terms = await listTerminals(runId).catch(() => []);
  const self = terms.find(t => t.address === termId);
  return self?.labels?.[roleLabel] ?? fallbackRole;
}

export async function leaseCommand(sub, positional, options) {
  const runId = await resolveBoardRunId(options.run, options);
  const owner = options.owner ?? options.from ?? await inferSelfRole(runId, 'parent');
  const kind = options.kind ?? 'file';
  const opMap = { acquire: 'lease.acquire', renew: 'lease.renew', release: 'lease.release', list: 'lease.list', check: 'lease.check' };
  const op = opMap[sub];
  if (!op) throw new CliError(`Unknown lease action: ${sub}`);
  const params = { runId, owner, ...(options.kind ? { kind } : {}) };
  if (sub === 'acquire' || sub === 'renew') {
    if (!positional[0]) throw new CliError(`Usage: hc-team lease ${sub} <pattern> --run <runId>`);
    params.kind = kind;
    params.pattern = positional[0];
    params.exclusive = !options.shared;
    if (options.ttl) params.ttlMs = Number(options.ttl) * 1000;
    if (options.reason) params.reason = options.reason;
  } else if (sub === 'release') {
    if (positional[0]) params.pattern = positional[0];
  } else if (sub === 'check') {
    params.paths = positional;
  }
  const res = await brokerRpcOrThrow(op, params, 1500);
  if ((sub === 'acquire' && res.acquired === false) || (sub === 'renew' && res.renewed === false) || (sub === 'check' && res.ok === false)) {
    process.exitCode = 1;
  }
  return res;
}

export async function workCommand(sub, positional, options) {
  const runId = await resolveBoardRunId(options.run, options);
  const worker = options.worker ?? options.from ?? await inferSelfRole(runId, 'dev');
  const opMap = { enqueue: 'work.enqueue', claim: 'work.claim', renew: 'work.renew', complete: 'work.complete', list: 'work.list' };
  const op = opMap[sub];
  if (!op) throw new CliError(`Unknown work action: ${sub}`);
  const params = { runId };
  if (sub === 'enqueue') {
    if (!positional[0]) throw new CliError('Usage: hc-team work enqueue <sliceId> [goal] --run <runId>');
    params.sliceId = positional[0];
    params.priority = options.priority ? Number(options.priority) : 5;
    params.dependsOn = options['depends-on'] ? String(options['depends-on']).split(',').filter(Boolean) : [];
    params.owns = options.owns ? String(options.owns).split(',').filter(Boolean) : [];
    params.tags = options.tags ? String(options.tags).split(',').filter(Boolean) : [];
    params.payload = { goal: positional[1] ?? '' };
  } else if (sub === 'claim') {
    params.worker = worker;
    if (options.ttl) params.leaseMs = Number(options.ttl) * 1000;
  } else if (sub === 'renew') {
    if (!positional[0]) throw new CliError('Usage: hc-team work renew <sliceId> --run <runId>');
    params.sliceId = positional[0];
    params.worker = worker;
    if (options.gen !== undefined) params.gen = Number(options.gen);
    if (options.ttl) params.leaseMs = Number(options.ttl) * 1000;
  } else if (sub === 'complete') {
    if (!positional[0]) throw new CliError('Usage: hc-team work complete <sliceId> --run <runId>');
    params.sliceId = positional[0];
    params.worker = worker;
    if (options.gen !== undefined) params.gen = Number(options.gen);
    if (options.force) params.force = true;
  }
  return brokerRpcOrThrow(op, params, 1500);
}
