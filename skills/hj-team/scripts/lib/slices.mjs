import { randomBytes } from 'node:crypto';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import {
  blackboardViews,
  findOutOfScopeFiles,
  findUnblockedDepSlices,
  findWriteSetConflicts,
  formatFailNotice,
  formatVerdictHighlights,
  matchVerifyWhen,
  matchWaivers,
  verdictFromEvent,
} from '../blackboard.mjs';
import {
  CliError,
  ROUND_CAP,
  assertRunId,
  cwdLabel,
  effectivePeerDelivery,
  effectivePoNotify,
  exec,
  isLooperRole,
  isReportRole,
  kinds,
  lastLabel,
  messageOf,
  oneLine,
  parentLabel,
  readJson,
  resolveTextInput,
  roleLabel,
  runLabel,
  runPath,
  sliceIdPattern,
  taskLabel,
  verdictValues,
} from './core.mjs';
import { readSnapshot } from './presets.mjs';
import { humanSession } from './human.mjs';
import { recipientOf } from './human-cards.mjs';
import { buildHumanNeedRecord, nextSliceId } from './projections.mjs';
import {
  appendRunEvents,
  captureBaseTreeOrWarn,
  captureTreeSnapshot,
  computeTreeDiff,
  deliver,
  hc,
  isAgent,
  isGitCheckout,
  checkEventAuthor,
  eventTerminals,
  parentLiveRuns,
  readRunBlackboard,
  resolvePreviewUrl,
  resolveRunContextForEvent,
  withFileLock,
} from './runtime.mjs';
import {
  buildSliceHandoffText,
  computeAvailableRoles,
  findRoleSpec,
  isAfterConnected,
  isRuntimeWorktree,
  listAllPresetRoles,
  pairRelation,
  pickTakerInstance,
  routeTargets,
  runWorkflow,
  snapshotArtifact,
} from './workflow.mjs';

// The report slice a finished slice hands to the run's report role(s).
function parseOwnsOption(raw) {
  const owns = raw
    ? [...new Set(String(raw).split(',').map(s => s.trim()).filter(Boolean))]
    : [];
  for (const glob of owns) {
    if (glob.startsWith('-')) {
      throw new CliError(`Invalid --owns glob ${JSON.stringify(glob)}; pass --owns <globs> before other flags`);
    }
  }
  return owns;
}

async function queueSliceHuman(items, records, options, { slice, from, terminals, runParent }) {
  const { event, humanId, merged } = buildHumanNeedRecord(items, {
    summary: options.human,
    category: options['human-category'] ?? 'other',
    action: options['human-action'],
    impact: options['human-impact'],
    url: options['human-url'],
    key: options['human-key'],
    slice, from,
  });
  // Several slices can share one gate. Only the first author owns get/withdraw.
  if (!merged) {
    event.session = await humanSession(terminals.find(t => t.address === process.env.HC_TERMINAL_ID));
    event.recipient = recipientOf(terminals.find(t => t.address === runParent));
  }
  records.push(event);
  return { id: humanId, merged, summary: event.summary, category: event.category };
}

function reportSliceText(slice, round, verdicts) {
  const checked = verdicts ? `verified r${round}: ${verdicts}` : `r${round}, no reviewer`;
  const preview = slice.url ? ` | preview: ${slice.url}` : '';
  return {
    summary: `Report finished ${slice.id} from ${slice.owner} (${checked}): ${slice.summary}${preview} | Update this run's single report artifact (create it on the first report) and put its link in your ready summary.`,
    accept: `The report says in plain words what ${slice.id} changed and its current state, shows on-screen evidence for UI changes, and lists unverified items with their source`,
  };
}

async function planDownstreamSlices({ preset, upstreamSlice, liveTakers, slices, inRun, runId, runDir, projectRoot, text = null }) {
  const created = [];
  const eventsToAppend = [];
  const liveMap = new Map(inRun.filter(t => t.labels?.[roleLabel]).map(t => [t.labels[roleLabel], t]));
  const liveIds = new Set(liveMap.keys());
  const inputRef = upstreamSlice.artifact ?? upstreamSlice.diff ?? null;
  const childAccept = text?.accept || upstreamSlice.nextAccept || upstreamSlice.accept || 'Complete downstream verification';
  const childSummary = text?.summary || `Take over approved ${upstreamSlice.id} from ${upstreamSlice.owner} (execute per input below): ${upstreamSlice.summary}`;
  for (const { spec, liveInstances } of liveTakers) {
    // Idempotency: at most one auto child per (upstream, taker template).
    const alreadyExists = slices.some(s => s.upstream === upstreamSlice.id
      && (s.owner === spec.id || findRoleSpec(preset, s.owner)?.id === spec.id));
    if (alreadyExists) continue;
    const takerId = pickTakerInstance(liveInstances, slices);
    const takerTerm = liveMap.get(takerId);
    const childId = nextSliceId(slices);
    const activeForTaker = slices.find(s => s.owner === takerId && s.state === 'active');
    const takerCwd = takerTerm?.cwd || projectRoot;
    const baseTree = activeForTaker || spec.readOnly ? null : await captureBaseTreeOrWarn(takerCwd);
    const event = {
      ts: new Date().toISOString(),
      from: 'parent',
      to: takerId,
      kind: 'handoff',
      slice: childId,
      upstream: upstreamSlice.id,
      summary: childSummary,
      accept: childAccept,
      ...(inputRef ? { input: inputRef } : {}),
      ...(baseTree ? { tree: baseTree } : {}),
      ...(activeForTaker ? { queued: true } : {}),
      auto: true,
    };
    eventsToAppend.push(event);
    slices.push({
      id: childId,
      owner: takerId,
      summary: childSummary,
      accept: childAccept,
      upstream: upstreamSlice.id,
      input: inputRef,
      auto: true,
      state: activeForTaker ? 'queued' : 'active',
      round: 0,
    });
    const downstreamOfTaker = routeTargets(preset, takerId, liveIds);
    created.push({
      slice: childId,
      owner: takerId,
      address: takerTerm?.address ?? null,
      queued: Boolean(activeForTaker),
      queuedBehind: activeForTaker?.id ?? null,
      event,
      roleSpec: spec,
      hasTakers: downstreamOfTaker.liveTakers.length + downstreamOfTaker.missingTakers.length > 0,
    });
  }
  return { created, eventsToAppend };
}

async function deliverCreatedChildren(created, { runId, runDir }) {
  await Promise.all(created.map(async child => {
    if (child.queued || !child.address) return;
    const text = buildSliceHandoffText({
      sliceId: child.slice,
      summary: child.event.summary,
      accept: child.event.accept,
      runId, runDir,
      roleSpec: child.roleSpec,
      input: child.event.input ?? null,
      hasTakers: child.hasTakers,
    });
    await deliver(child.address, text).catch(() => {});
    const labelSummary = [...oneLine(`${child.slice}: ${child.event.summary}`).replaceAll('|', '/')].slice(0, 120).join('');
    await hc(['label', child.address, `${taskLabel}=parent|handoff|${labelSummary}`]).catch(() => {});
  }));
}

async function planUnblockedDepSlices({ slices, preset, inRun, runId, runDir, projectRoot }) {
  const unblocked = findUnblockedDepSlices(slices);
  if (!unblocked.length) return { promoted: [], eventsToAppend: [] };
  const liveMap = new Map(inRun.filter(t => t.labels?.[roleLabel]).map(t => [t.labels[roleLabel], t]));
  const liveIds = new Set(liveMap.keys());
  const promoted = [];
  const eventsToAppend = [];
  for (const s of unblocked) {
    const ownerTerm = liveMap.get(s.owner);
    const ownerRole = preset ? findRoleSpec(preset, s.owner) : null;
    const ownerActive = slices.find(x => x.owner === s.owner && x.state === 'active' && x.id !== s.id);
    const queued = Boolean(ownerActive);
    const ownerCwd = ownerTerm?.cwd || projectRoot;
    const tree = !queued && ownerRole && !ownerRole.readOnly ? await captureBaseTreeOrWarn(ownerCwd) : null;
    const ev = {
      ts: new Date().toISOString(),
      from: 'parent',
      to: s.owner,
      kind: 'handoff',
      slice: s.id,
      summary: s.summary,
      accept: s.accept,
      ...(s.upstream ? { upstream: s.upstream } : {}),
      ...(s.input ? { input: s.input } : {}),
      ...(s.owns?.length ? { owns: s.owns } : {}),
      ...(s.tags?.length ? { tags: s.tags } : {}),
      ...(tree ? { tree } : {}),
      ...(queued ? { queued: true } : {}),
      dequeued: true,
      auto: true,
    };
    eventsToAppend.push(ev);
    s.state = queued ? 'queued' : 'active';
    s.phase = s.state;
    if (tree) s.baseTree = tree;
    const routes = preset && ownerRole ? routeTargets(preset, s.owner, liveIds) : { liveTakers: [], missingTakers: [] };
    promoted.push({
      slice: s.id,
      owner: s.owner,
      address: ownerTerm?.address ?? null,
      queued,
      queuedBehind: ownerActive?.id ?? null,
      event: ev,
      roleSpec: ownerRole,
      hasTakers: routes.liveTakers.length + routes.missingTakers.length > 0,
    });
  }
  return { promoted, eventsToAppend };
}

export async function send(to, summaryArg, options) {
  const summary = await resolveTextInput(summaryArg, options, 'Summary');
  const verdict = options.verdict;
  if (verdict !== undefined && !verdictValues.has(verdict)) {
    throw new CliError(`Invalid verdict: ${verdict}; expected pass or fail`);
  }
  const sliceOpt = options.slice;
  if (sliceOpt !== undefined && !sliceIdPattern.test(sliceOpt)) {
    throw new CliError(`Invalid slice ID: ${sliceOpt}; expected S1, S2, ...`);
  }
  if (options.owns !== undefined) parseOwnsOption(options.owns);
  const upstreamOpt = options.upstream;
  if (upstreamOpt !== undefined && !sliceIdPattern.test(upstreamOpt)) {
    throw new CliError(`Invalid upstream slice ID: ${upstreamOpt}; expected S1, S2, ...`);
  }
  if (verdict !== undefined && !sliceOpt) {
    throw new CliError('--verdict requires --slice <S#>');
  }
  const kind = options.kind ?? (verdict !== undefined ? 'review' : 'handoff');
  if (!kinds.has(kind)) throw new CliError(`Invalid message kind: ${kind}`);
  if (options.run !== undefined) assertRunId(options.run);
  const { terminals, self } = await eventTerminals();
  let runId = options.run ?? self?.labels?.[runLabel];
  if (!runId && self) {
    const ownedRuns = parentLiveRuns(terminals, self.address);
    if (ownedRuns.length === 1) {
      runId = ownedRuns[0];
    } else if (ownedRuns.length > 1) {
      const matching = ownedRuns.filter(rid => terminals.some(t => t.labels?.[runLabel] === rid && t.labels?.[roleLabel] === to));
      if (matching.length === 1) runId = matching[0];
      else throw new CliError(`Multiple live runs for parent (${ownedRuns.join(', ')}); pass --run <runId>`);
    }
  }
  if (!runId) throw new CliError('Cannot infer run and sender; pass --run <runId> (and --from <role|parent>)');
  assertRunId(runId);
  const runDir = runPath(runId);
  const inRun = terminals.filter(t => t.labels?.[runLabel] === runId);
  const meta = await readJson(join(runDir, 'meta.json'), true);
  const runParent = meta?.parent ?? inRun[0]?.labels?.[parentLabel] ?? null;
  const projectRoot = meta?.projectRoot ?? inRun[0]?.labels?.[cwdLabel] ?? process.cwd();
  checkEventAuthor(self, runId, runParent, options.from);
  const selfIsRoleInRun = Boolean(self && self.labels?.[runLabel] === runId && self.labels?.[roleLabel]);
  const selfIsParentOfRun = Boolean(self && runParent && self.address === runParent);
  const from = options.from ?? (selfIsRoleInRun ? self.labels[roleLabel] : selfIsParentOfRun ? 'parent' : null);
  if (!from) throw new CliError(`Cannot infer sender for run ${runId}; pass --from <role|parent>`);
  const preset = await readSnapshot(join(runDir, 'preset.json'));
  const isParentSender = from === 'parent';
  let sender = null;
  let role = null;
  if (isParentSender) {
    if (self && !selfIsParentOfRun) throw new CliError(`Terminal ${self.address} is not the parent of run ${runId}`);
    if (to === 'parent') throw new CliError('Parent cannot send a message to parent');
  } else {
    if (selfIsParentOfRun && !selfIsRoleInRun) {
      throw new CliError(`Parent terminal ${self.address} must send as --from parent (or omit --from), not ${from}`);
    }
    sender = inRun.find(t => t.labels[roleLabel] === from);
    if (!sender) throw new CliError(`No live sender role ${from} in run ${runId}`);
    role = findRoleSpec(preset, from);
    if (!role) throw new CliError(`Unknown sender role ${from} in run ${runId}`);
  }
  const targetRole = to === 'parent' ? null : findRoleSpec(preset, to);
  let targetTerminal = null;
  let target = null;
  if (to === 'parent') {
    const parentAddr = sender.labels[parentLabel] ?? runParent;
    targetTerminal = terminals.find(t => t.address === parentAddr) ?? null;
    target = isAgent(targetTerminal) ? parentAddr : null;
  } else {
    targetTerminal = inRun.find(t => t.labels[roleLabel] === to) ?? null;
    target = targetTerminal?.address ?? null;
    if (!target) {
      const scaledLive = inRun
        .map(t => t.labels[roleLabel])
        .filter(rid => rid && rid.startsWith(`${to}-`) && /^\d+$/.test(rid.slice(to.length + 1)));
      if (scaledLive.length) {
        throw new CliError(`Role ${to} is running as scaled instances (${scaledLive.join(', ')}); send to a specific instance ID`);
      }
      if (targetRole && !targetRole.adhoc) {
        throw new CliError(`Role ${to} is not live in run ${runId}; add it with: hj-team launch ${preset.id} --run ${runId} --roles ${to} --task "${oneLine(summary)}" --json`);
      }
      const activeIds = inRun.map(t => t.labels[roleLabel]).filter(Boolean);
      const availIds = computeAvailableRoles(preset, new Set(activeIds), terminals, runId).map(r => r.id);
      const otherRoles = await listAllPresetRoles({
        excludePresetId: preset.id, currentPreset: preset, liveRoleIds: new Set(activeIds),
        allTerminals: terminals, projectRoot, runId,
      });
      const crossMatches = otherRoles.filter(r => r.id === to);
      if (crossMatches.length) {
        throw new CliError(`Role ${to} is not in preset ${preset.id}, but exists in other preset(s) (${crossMatches.map(m => m.ref).join(', ')}); import it into this run with: hj-team spawn --run ${runId} --from ${crossMatches[0].ref} --task "${oneLine(summary)}" --json`);
      }
      throw new CliError(`Unknown target role ${to} in run ${runId}. Active: ${activeIds.join(', ') || '(none)'}; Available in preset: ${availIds.join(', ') || '(none)'}; Or import from another preset (\`hj-team roles\`) or spawn an ad-hoc specialist: hj-team spawn --run ${runId} --id ${to} --title "${to}" --agent <route> --task "${oneLine(summary)}" --json`);
    }
    if (!isParentSender && verdict === undefined && !role.adhoc && !targetRole?.adhoc && !isAfterConnected(preset, from, to)) {
      const pair = pairRelation(preset, from, to);
      const siblingScalable = targetRole && role.scalable && role.id === targetRole.id && from !== to;
      if (pair && !pair.matched) {
        process.stderr.write(`Warning: ${from} is paired 1:1 with ${pair.expectedForA}, not ${to}\n`);
      } else if (!siblingScalable && !role.talksTo.includes(to) && !role.talksTo.includes(targetRole?.id)) {
        process.stderr.write(`Warning: ${from}.talksTo does not include ${to}\n`);
      }
    }
  }
  const locksDir = join(runDir, 'locks');
  const eventsLock = join(locksDir, 'events.lock');
  const liveIds = new Set(inRun.map(t => t.labels?.[roleLabel]).filter(Boolean));
  const targetRoutes = targetRole ? routeTargets(preset, to, liveIds) : { reviewers: [], liveTakers: [], missingTakers: [] };
  const targetHasDownstream = targetRoutes.liveTakers.length + targetRoutes.missingTakers.length > 0;
  const isWritableSlice = isParentSender && kind === 'handoff' && targetRole && !targetRole.readOnly && sliceOpt === undefined;
  const isReadOnlyArtifactSlice = isParentSender && kind === 'handoff' && targetRole && targetRole.readOnly && !targetRole.verify && sliceOpt === undefined && Boolean(options.accept?.trim());
  if (isParentSender && kind === 'handoff' && targetRole && targetRole.readOnly && !targetRole.verify && sliceOpt === undefined && !options.accept?.trim() && targetHasDownstream) {
    const downstreamNames = [...targetRoutes.liveTakers.map(t => t.spec.id), ...targetRoutes.missingTakers].join(', ');
    throw new CliError(`Role ${to} feeds downstream stage(s) (${downstreamNames}); pass --accept "<observable check>" to open a tracked slice (or use --kind ask for a plain question)`);
  }
  const isNewSlice = isWritableSlice || isReadOnlyArtifactSlice;
  // A new slice with no upstream that skips the run's analysis head is new work entering mid-flow.
  const workflow = runWorkflow(preset, liveIds);
  const workflowHint = isNewSlice && workflow.head && !upstreamOpt && !workflow.intake.includes(targetRole.id) && !isReportRole(targetRole) && !isLooperRole(targetRole)
    ? `this run's default workflow starts new work at ${workflow.head}: send the request there first with \`hj-team send ${workflow.head} "<request>" --accept "<what the analysis must settle>" --run ${runId}\` and split its result with \`--upstream S<n>\`; skip it only for follow-up work that analysis already covers.`
    : null;
  if (workflowHint) process.stderr.write(`Warning: ${workflowHint}\n`);
  if (isNewSlice) {
    const accept = options.accept?.trim();
    if (!accept) {
      throw new CliError('Slice needs --accept "<observable check>" (or pass --slice <S#> to update an existing slice)');
    }
    const dependsOn = options['depends-on']
      ? [...new Set(String(options['depends-on']).split(',').map(s => s.trim()).filter(Boolean))]
      : [];
    for (const depId of dependsOn) {
      if (!sliceIdPattern.test(depId)) throw new CliError(`Invalid --depends-on slice ID: ${depId}; expected S1, S2, ...`);
    }
    const owns = parseOwnsOption(options.owns);
    const tags = options.tags
      ? [...new Set(String(options.tags).split(',').map(s => s.trim().toLowerCase()).filter(Boolean))]
      : [];
    await mkdir(locksDir, { recursive: true });
    let event, queuedBehind = null, upstreamInput = null, openUnclosed = [], unmetDeps = [], writeSetConflicts = [];
    await withFileLock(eventsLock, async () => {
      const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
      const { slices } = blackboardViews(bb);
      const sliceId = nextSliceId(slices);
      if (upstreamOpt) {
        const up = slices.find(s => s.id === upstreamOpt);
        upstreamInput = up?.artifact ?? up?.diff ?? null;
      }
      if (dependsOn.length) {
        unmetDeps = dependsOn.filter(depId => {
          const dep = slices.find(s => s.id === depId);
          return !(dep && (dep.closed || dep.phase === 'done'));
        });
      }
      if (owns.length && !isRuntimeWorktree(targetRole, targetTerminal?.cwd, projectRoot, { runId, instanceId: to })) {
        writeSetConflicts = findWriteSetConflicts(slices, owns, { excludeOwner: to });
        if (writeSetConflicts.length && options['strict-owns']) {
          const desc = writeSetConflicts.map(c => `${c.slice}(${c.owner}): ${c.overlaps.map(o => `${o.requested}↔${o.existing}`).join(', ')}`).join('; ');
          throw new CliError(`Write-Set conflict on non-worktree role ${to}: ${desc}`);
        }
      }
      openUnclosed = slices
        .filter(s => s.owner === to && !s.closed && ['fixing', 'needs-human', 'awaiting-po'].includes(s.phase))
        .map(s => ({ slice: s.id, phase: s.phase }));
      const activeForTarget = slices.find(s => s.owner === to && s.state === 'active');
      const targetCwd = targetTerminal?.cwd || projectRoot;
      const deferLaunch = unmetDeps.length > 0 || Boolean(activeForTarget);
      const baseTree = deferLaunch || targetRole.readOnly ? null : await captureBaseTreeOrWarn(targetCwd);
      event = {
        ts: new Date().toISOString(), from, to, kind, summary,
        slice: sliceId, accept,
        ...(upstreamOpt ? { upstream: upstreamOpt } : {}),
        ...(upstreamInput ? { input: upstreamInput } : {}),
        ...(dependsOn.length ? { dependsOn } : {}),
        ...(unmetDeps.length ? { waitingDeps: true } : {}),
        ...(owns.length ? { owns } : {}),
        ...(tags.length ? { tags } : {}),
        ...(baseTree ? { tree: baseTree } : {}),
        ...(!unmetDeps.length && activeForTarget ? { queued: true } : {}),
        ...(options.artifact !== undefined ? { artifact: options.artifact } : {}),
      };
      queuedBehind = !unmetDeps.length ? (activeForTarget?.id ?? null) : null;
      await appendRunEvents(runId, [event], { hasParent: runParent !== null });
    }, 'Run event log is busy', { waitMs: 5000 });
    const autoTargets = [...targetRoutes.reviewers, ...targetRoutes.liveTakers.map(t => t.spec.id)];
    const unclosedHint = openUnclosed.length
      ? `Open unclosed slice(s) on ${to}: ${openUnclosed.map(s => `${s.slice} (${s.phase})`).join(', ')}. If withdrawn/superseded, run: hj-team close ${openUnclosed[0].slice} "<reason>" --run ${runId}`
      : null;
    if (unclosedHint) process.stderr.write(`Warning: ${unclosedHint}\n`);
    if (writeSetConflicts.length) {
      const conflictDesc = writeSetConflicts.map(c => `${c.slice}(${c.owner})`).join(', ');
      process.stderr.write(`Warning: Write-Set overlap with active slice(s): ${conflictDesc} — consider --depends-on ${writeSetConflicts.map(c => c.slice).join(',')} or worktree isolation\n`);
    }
    const dispatchState = unmetDeps.length
      ? `Waiting ${event.slice} → ${to} (depends on ${unmetDeps.join(', ')}).`
      : queuedBehind
        ? `Queued ${event.slice} → ${to} (after ${queuedBehind}).`
        : `Sent ${event.slice} → ${to}.`;
    const nextBase = autoTargets.length
      ? `${dispatchState} Auto-routes on ready: ${autoTargets.join(', ')}.`
      : dispatchState;
    const next = unclosedHint ? `${nextBase} ${unclosedHint}` : nextBase;
    const hint = {
      ...(workflowHint ? { workflowHint } : {}),
      ...(openUnclosed.length ? { openUnclosedSlices: openUnclosed } : {}),
      ...(writeSetConflicts.length ? { writeSetConflicts } : {}),
    };
    if (unmetDeps.length) {
      return { runId, ...event, address: target, sent: false, waitingDeps: true, unmetDeps, next, ...hint };
    }
    if (queuedBehind) {
      return { runId, ...event, address: target, sent: false, queued: true, queuedBehind, next, ...hint };
    }
    const text = buildSliceHandoffText({
      sliceId: event.slice,
      summary: owns.length ? `${summary} [owns: ${owns.join(', ')}]` : summary,
      accept: event.accept, runId, runDir,
      roleSpec: targetRole,
      artifact: event.artifact,
      input: event.input,
      hasTakers: targetHasDownstream,
    });
    const delivery = await deliver(target, text);
    const labelSummary = [...oneLine(`${event.slice}: ${summary}`).replaceAll('|', '/')].slice(0, 120).join('');
    await hc(['label', target, `${taskLabel}=${from}|${kind}|${labelSummary}`]);
    return { runId, ...event, address: target, ...delivery, next, ...hint };
  }

  if (verdict !== undefined) {
    await mkdir(locksDir, { recursive: true });
    let event, settledLine = null, settledSummary = null;
    let notice = summary;
    let round = 1;
    let createdChildren = [];
    let unblockedSlices = [];
    let missingTakersNotice = null;
    let queuedHuman = null;
    let suppressParentWake = false;
    let promotedStage2 = [];
    let waveTickTargets = [];
    const poNotify = effectivePoNotify(meta, preset);
    await withFileLock(eventsLock, async () => {
      const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
      const { slices, humanItems } = blackboardViews(bb);
      const sliceObj = slices.find(s => s.id === sliceOpt);
      if (sliceObj?.closed) {
        throw new CliError(`Slice ${sliceOpt} is already closed; ignoring late verdict`);
      }
      round = sliceObj?.round || 1;
      if (options.round !== undefined) {
        const reqRound = Number.parseInt(String(options.round), 10);
        if (!Number.isInteger(reqRound) || reqRound < 1) {
          throw new CliError(`Invalid --round value: ${options.round}; expected positive integer`);
        }
        if (reqRound !== round) {
          throw new CliError(`Stale verdict for ${sliceOpt} r${reqRound}; current round is r${round}`);
        }
      }
      event = {
        ts: new Date().toISOString(), from, to, kind, summary,
        slice: sliceOpt, round, verdict,
        ...(options.artifact !== undefined ? { artifact: options.artifact } : {}),
      };
      const toWrite = [event];
      if (options.human?.trim()) {
        queuedHuman = await queueSliceHuman(humanItems, toWrite, options, {
          slice: sliceOpt, from, terminals, runParent,
        });
      }
      const fanned = sliceObj?.verifiers ?? [];
      const lookup = `hj-team board ${runId} --slice ${sliceOpt} --round ${round}`;
      // Keep the full verdict on the board. Only shorten routine PASS notifications, never fixes or escalations.
      if (verdict === 'pass' && kind === 'review' && fanned.includes(from) && !queuedHuman && !options.urgent && summary.length > 500) {
        const chars = [...summary];
        if (chars.length > 500) notice = `${chars.slice(0, 240).join('')}… (r${round} full: ${lookup})`;
      }
      const liveFanned = fanned.filter(id => inRun.some(t => t.labels?.[roleLabel] === id));
      const verdicts = { ...(sliceObj?.verdicts ?? {}), [from]: verdictFromEvent(event, round) };
      // P1-4 safety invariant: NEVER drop recorded verdicts (especially FAIL!) when a verifier exits before settle.
      const recordedFanned = fanned.filter(id => Object.hasOwn(verdicts, id));
      const countedFanned = [...new Set([...liveFanned, ...recordedFanned])];
      if (liveFanned.length > 0 && liveFanned.every(id => Object.hasOwn(verdicts, id)) && (sliceObj?.settledRound ?? 0) < round) {
        const anyFail = countedFanned.some(id => verdicts[id].verdict === 'fail');
        // Early-Fail 2-Stage Verification: promote pending Stage-2 verifiers ONLY when Stage-1 passes!
        const pendingS2 = (!anyFail && Array.isArray(sliceObj?.pendingStage2Verifiers))
          ? sliceObj.pendingStage2Verifiers
            .map(id => ({ id, address: inRun.find(t => t.labels?.[roleLabel] === id)?.address }))
            .filter(v => v.address && !fanned.includes(v.id))
          : [];
        const deadS2 = (!anyFail && Array.isArray(sliceObj?.pendingStage2Verifiers))
          ? sliceObj.pendingStage2Verifiers.filter(id => !fanned.includes(id) && !inRun.some(t => t.labels?.[roleLabel] === id))
          : [];
        if (pendingS2.length > 0) {
          promotedStage2 = pendingS2.map(v => ({
            ...v,
            owner: sliceObj.owner,
            round,
            meta: sliceObj.stage2Meta ?? {
              summary: sliceObj.summary ?? '',
              accept: sliceObj.accept ?? '',
              url: sliceObj.url ?? null,
              diff: sliceObj.diff ?? null,
              artifact: sliceObj.artifact ?? null,
              stat: sliceObj.stat ?? null,
            },
          }));
          const s2Ts = new Date().toISOString();
          for (const v of promotedStage2) {
            toWrite.push({
              ts: s2Ts,
              from: sliceObj.owner,
              to: v.id,
              kind: 'ready',
              stage2Promoted: true,
              slice: sliceOpt,
              round,
              summary: v.meta.summary,
              ...(v.meta.accept ? { accept: v.meta.accept } : {}),
              url: v.meta.url,
              ...(v.meta.diff ? { diff: v.meta.diff } : {}),
              ...(v.meta.artifact ? { artifact: v.meta.artifact } : {}),
              ...(v.meta.stat ? { stat: v.meta.stat } : {}),
            });
          }
        } else {
        settledSummary = countedFanned.map(id => `${id} ${verdicts[id].verdict === 'pass' ? '✓' : '✗'}`).join(' · ');
        const failHighlights = anyFail ? formatVerdictHighlights(verdicts, countedFanned) : '';
        const passOutcome = deadS2.length > 0 ? 'passed-s2-skipped' : 'passed';
        const settledEvent = {
          ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'result',
          slice: sliceOpt, round, settled: true, summary: settledSummary,
          ...(failHighlights ? { failHighlights } : {}),
          ...(deadS2.length ? { skippedStage2Verifiers: deadS2, outcome: passOutcome } : {}),
          verdicts: Object.fromEntries(countedFanned.map(id => [id, verdicts[id].verdict])),
        };
        toWrite.push(settledEvent);
        let handoffPart = '';
        if (!anyFail && sliceObj) {
          sliceObj.closed = true;
          sliceObj.outcome = passOutcome;
          sliceObj.phase = 'done';
          const routes = routeTargets(preset, sliceObj.owner, liveIds);
          if (routes.liveTakers.length) {
            const planned = await planDownstreamSlices({
              preset, upstreamSlice: sliceObj, liveTakers: routes.liveTakers,
              slices, inRun, runId, runDir, projectRoot,
            });
            createdChildren = planned.created;
            toWrite.push(...planned.eventsToAppend);
            if (createdChildren.length) {
              handoffPart = ` → handed off: ${createdChildren.map(c => `${c.slice}→${c.owner}${c.queued ? ' (queued)' : ''}`).join(', ')}.`;
            }
          }
          if (routes.missingTakers.length) {
            missingTakersNotice = routes.missingTakers
              .map(tid => `hj-team launch ${preset.id} --run ${runId} --roles ${tid} --json && hj-team send ${tid} "Continue from ${sliceOpt}" --accept "${oneLine(sliceObj.nextAccept || sliceObj.accept || 'Verify output')}" --upstream ${sliceOpt} --run ${runId}`)
              .join(' ; ');
            handoffPart += ` → Downstream not live (${routes.missingTakers.join(', ')}): ${missingTakersNotice}`;
          } else if (!routes.liveTakers.length && routes.reporters.length) {
            const report = await planDownstreamSlices({
              preset, upstreamSlice: sliceObj, liveTakers: routes.reporters,
              slices, inRun, runId, runDir, projectRoot,
              text: reportSliceText(sliceObj, round, settledSummary),
            });
            createdChildren.push(...report.created);
            toWrite.push(...report.eventsToAppend);
            if (report.created.length) {
              handoffPart += ` → report: ${report.created.map(c => `${c.slice}→${c.owner}${c.queued ? ' (queued)' : ''}`).join(', ')}; relay its link to the user when it readies.`;
            }
          }
          // Wave DAG: auto-promote any blocked-dep slices whose dependencies are now satisfied.
          const depPlan = await planUnblockedDepSlices({ slices, preset, inRun, runId, runDir, projectRoot });
          unblockedSlices = depPlan.promoted;
          toWrite.push(...depPlan.eventsToAppend);
          if (unblockedSlices.length) {
            handoffPart += ` → unblocked: ${unblockedSlices.map(u => `${u.slice}→${u.owner}${u.queued ? ' (queued)' : ''}`).join(', ')}.`;
          }
          // Zero-LLM wave-boundary wake: every 3rd passed slice, wake any idle live looper for 1 scan cycle.
          const passedCount = slices.filter(s => s.closed && s.outcome === 'passed').length;
          if (passedCount > 0 && passedCount % 3 === 0) {
            waveTickTargets = inRun
              .filter(t => {
                const rid = t.labels?.[roleLabel];
                if (!rid || rid === sliceObj.owner) return false;
                const spec = findRoleSpec(preset, rid);
                if (!isLooperRole(spec)) return false;
                const st = typeof t.status === 'string' ? t.status : t.status?.state;
                return st !== 'working';
              })
              .map(t => ({ id: t.labels[roleLabel], address: t.address, passedCount }));
          }
        }
        if (deadS2.length) {
          handoffPart += ` ⚠️ Stage-2 verifier(s) not live (${deadS2.join(', ')}) — Stage-2 verification skipped.`;
        }
        const lineagePrefix = sliceObj?.upstream ? `${sliceObj.upstream}→${sliceOpt}` : sliceOpt;
        const routineFirstRoundFail = anyFail && round === 1 && poNotify === 'exceptions';
        const noticeSummary = anyFail
          ? formatFailNotice(verdicts, countedFanned, settledSummary, lookup, routineFirstRoundFail)
          : settledSummary;
        settledLine = `[${lineagePrefix} r${round} settled] ${noticeSummary}${anyFail ? ` → author fixing; wait for next round (or \`hj-team close ${sliceOpt} "<reason>" --run ${runId}\` if withdrawing/superseding).` : (handoffPart || ' → All checks passed.')}`;

        // Interrupt budget: suppress routine PTY wakeups into PO coalesced inbox when poNotify !== 'all'.
        const routinePass = !anyFail && !missingTakersNotice && deadS2.length === 0;
        if (poNotify !== 'all' && (routinePass || routineFirstRoundFail)) {
          suppressParentWake = true;
          toWrite.push({
            ts: new Date().toISOString(),
            from: 'system',
            to: 'parent',
            kind: 'po-inbox',
            item: {
              id: `po-${Date.now()}-${randomBytes(4).toString('hex')}`,
              ts: new Date().toISOString(),
              kind: anyFail ? 'settled-fail' : 'settled-pass',
              slice: sliceOpt,
              round,
              from: 'system',
              summary: anyFail ? noticeSummary : `${settledSummary}${handoffPart || ' — All checks passed.'}`,
            },
          });
        }
        }
      }
      await appendRunEvents(runId, toWrite, { hasParent: runParent !== null });
    }, 'Run event log is busy', { waitMs: 5000 });
    const artifactPart = event.artifact === undefined ? '' : ` (artifact: ${event.artifact})`;
    const retryPart = verdict === 'fail' ? ` | Fix & re-ready: hj-team ready ${sliceOpt} "<what changed>" --run ${runId}` : '';
    const delivery = target
      ? await deliver(target, `[${kind} ${sliceOpt} ${verdict} ← ${from}] ${notice}${artifactPart}${retryPart}`)
      : { sent: false };
    if (promotedStage2.length) {
      await Promise.all(promotedStage2.map(async v => {
        const acceptPart = v.meta.accept ? ` | accept: ${v.meta.accept}` : '';
        const previewPart = v.meta.url ? v.meta.url : 'none';
        const diffPart = v.meta.diff ? ` | diff: ${v.meta.diff}${v.meta.stat ? ` (${v.meta.stat})` : ''}` : '';
        const artPart = v.meta.artifact ? ` | artifact: ${v.meta.artifact}` : '';
        const text = `[${sliceOpt} r${round} Stage-2 ← ${v.owner}] (Stage-1 PASS) ${v.meta.summary}${acceptPart} | preview: ${previewPart}${diffPart}${artPart} | Reply: hj-team send ${v.owner} "<verdict + evidence>" --run ${runId} --slice ${sliceOpt} --round ${round} --verdict pass|fail`;
        await deliver(v.address, text).catch(() => {});
      }));
    }
    const toDeliver = [...createdChildren, ...unblockedSlices];
    if (toDeliver.length) {
      await deliverCreatedChildren(toDeliver, { runId, runDir });
    }
    let parentSettled = false;
    if (settledLine && !suppressParentWake && runParent && isAgent(terminals.find(t => t.address === runParent))) {
      await deliver(runParent, settledLine).then(() => { parentSettled = true; }).catch(() => {});
    }
    if (waveTickTargets.length) {
      await Promise.all(waveTickTargets.map(w => deliver(
        w.address,
        `[wave-tick] ${w.passedCount} slices passed in #${runId} — run 1 looper scan cycle (hj-team meta-audit ${runId} && hj-team meta-sweep --cwd ${projectRoot}) and report #1 bottleneck or meta findings; stand by if healthy.`,
      ).catch(() => {})));
    }
    const labelSummary = [...oneLine(`${sliceOpt} ${verdict}: ${summary}`).replaceAll('|', '/')].slice(0, 120).join('');
    if (!isParentSender && sender) {
      await hc(['label', sender.address, `${lastLabel}=${kind}|${to}|${labelSummary}`]);
    }
    if (target && to !== 'parent') {
      await hc(['label', target, `${taskLabel}=${from}|${kind}|${labelSummary}`]);
    }
    return {
      runId, ...event, address: target ?? null, ...delivery,
      ...(settledSummary ? { settled: settledSummary, parentSettled, ...(suppressParentWake ? { queuedInPoInbox: true } : {}) } : {}),
      ...(promotedStage2.length ? { promotedStage2: promotedStage2.map(v => v.id) } : {}),
      ...(createdChildren.length ? { spawnedSlices: createdChildren.map(c => ({ slice: c.slice, owner: c.owner, upstream: sliceOpt, queued: c.queued })) } : {}),
      ...(unblockedSlices.length ? { unblockedSlices: unblockedSlices.map(u => ({ slice: u.slice, owner: u.owner, queued: u.queued })) } : {}),
      ...(queuedHuman ? { humanItem: queuedHuman } : {}),
    };
  }

  const poNotify = effectivePoNotify(meta, preset);
  const peerDelivery = effectivePeerDelivery(meta, preset);
  const targetState = typeof targetTerminal?.status === 'string' ? targetTerminal.status : targetTerminal?.status?.state;
  // Never defer urgent `ask` or `blocked` peer alerts into mailbox (mirrors PO interrupt policy).
  const deferToPeerMailbox = !isParentSender && to !== 'parent' && !options.urgent
    && !['blocked', 'ask'].includes(kind)
    && (Boolean(options.defer) || peerDelivery === 'mailbox')
    && targetState === 'working';
  const deferToPoInbox = !isParentSender && to === 'parent' && !options.urgent
    && poNotify !== 'all'
    && !['blocked', 'ask'].includes(kind);

  // `--owns` on a PO follow-up (`--slice S#`) replaces that open slice's declared write-set, so the ready gate sees PO-approved scope changes.
  const followUpOwns = isParentSender && sliceOpt && kind === 'handoff' && options.owns !== undefined
    ? parseOwnsOption(options.owns)
    : [];
  if (followUpOwns.length) {
    const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
    const { slices } = blackboardViews(bb);
    const targetSlice = slices.find(s => s.id === sliceOpt);
    if (!targetSlice) throw new CliError(`Unknown slice ${sliceOpt} in run ${runId}; --owns with --slice updates an existing slice`);
    if (targetSlice.closed) throw new CliError(`${sliceOpt} is closed; open a new slice instead of changing its --owns`);
    if (targetSlice.owner !== to) throw new CliError(`${sliceOpt} is owned by ${targetSlice.owner}, not ${to}; send its --owns change to ${targetSlice.owner}`);
    if (!isRuntimeWorktree(targetRole, targetTerminal?.cwd, projectRoot, { runId, instanceId: to })) {
      const conflicts = findWriteSetConflicts(slices, followUpOwns, { excludeSliceId: sliceOpt, excludeOwner: to });
      if (conflicts.length && options['strict-owns']) {
        const desc = conflicts.map(c => `${c.slice}(${c.owner}): ${c.overlaps.map(o => `${o.requested}↔${o.existing}`).join(', ')}`).join('; ');
        throw new CliError(`Write-Set conflict on non-worktree role ${to}: ${desc}`);
      }
    }
  }

  const event = {
    ts: new Date().toISOString(), from, to, kind, summary,
    ...(sliceOpt ? { slice: sliceOpt } : {}),
    ...(options.accept?.trim() ? { accept: options.accept.trim() } : {}),
    ...(followUpOwns.length ? { owns: followUpOwns } : {}),
    ...(options.artifact !== undefined ? { artifact: options.artifact } : {}),
    ...(deferToPeerMailbox ? { deferredMailbox: true } : {}),
    ...(deferToPoInbox ? { queuedPoInbox: true } : {}),
  };
  let delivery = { sent: false };
  const extraEvents = [];
  if (deferToPeerMailbox) {
    extraEvents.push({
      ts: event.ts, from, to, kind: 'mailbox-put',
      item: {
        id: `mb-${Date.now()}-${randomBytes(4).toString('hex')}`,
        ts: event.ts, from, kind,
        ...(sliceOpt ? { slice: sliceOpt } : {}),
        summary,
        ...(event.artifact !== undefined ? { artifact: event.artifact } : {}),
      },
    });
  } else if (deferToPoInbox) {
    extraEvents.push({
      ts: event.ts, from, to: 'parent', kind: 'po-inbox',
      item: {
        id: `po-${Date.now()}-${randomBytes(4).toString('hex')}`,
        ts: event.ts, from, kind,
        ...(sliceOpt ? { slice: sliceOpt } : {}),
        summary,
        ...(event.artifact !== undefined ? { artifact: event.artifact } : {}),
      },
    });
  } else if (target) {
    const tag = isParentSender
      ? (sliceOpt ? `[parent/${kind} ${sliceOpt}]` : `[parent/${kind}]`)
      : (sliceOpt ? `[${kind} ${sliceOpt}]` : `[${kind}]`);
    delivery = await deliver(target, `${tag} ${summary}${event.artifact === undefined ? '' : ` (artifact: ${event.artifact})`}`);
  }
  await mkdir(locksDir, { recursive: true });
  await withFileLock(
    eventsLock,
    () => appendRunEvents(runId, [event, ...extraEvents], { hasParent: runParent !== null }),
    'Run event log is busy',
    { waitMs: 5000 },
  ).catch(error => {
    // Authoritative event append MUST succeed for deferred queues (no PTY delivery occurred)!
    if (!target || deferToPeerMailbox || deferToPoInbox) throw error;
    process.stderr.write(`Warning: could not append event: ${oneLine(messageOf(error))}\n`);
  });
  const labelSummary = [...oneLine(summary).replaceAll('|', '/')].slice(0, 120).join('');
  if (!isParentSender && sender) {
    await hc(['label', sender.address, `${lastLabel}=${kind}|${to}|${labelSummary}`]);
  }
  if (target && to !== 'parent' && !deferToPeerMailbox) {
    await hc(['label', target, `${taskLabel}=${from}|${kind}|${labelSummary}`]);
  }
  let next;
  if (isParentSender && sliceOpt) {
    const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null }).catch(() => ({ state: null }));
    const targetSlice = bb ? blackboardViews(bb).slices.find(s => s.id === sliceOpt) : null;
    if (targetSlice && !targetSlice.closed && targetSlice.phase !== 'done') {
      next = `Note: ${sliceOpt} stays open (${targetSlice.phase}); plain messages do not close a slice — run \`hj-team close ${sliceOpt} "<reason>" --run ${runId}\` if closing it.`;
    }
  }
  return {
    runId, ...event, address: target ?? null, ...delivery,
    ...(deferToPeerMailbox ? { queuedInMailbox: true } : {}),
    ...(deferToPoInbox ? { queuedInPoInbox: true } : {}),
    ...(next ? { next } : {}),
  };
}

const READY_GATE_TIMEOUT_MS = 60000;

// The submitting role sees only this line: name the outcome, mark a cut, and say how to see the rest.
export function readyGateError(sliceId, gate, error) {
  const output = oneLine(`${error.stdout ?? ''}\n${error.stderr ?? ''}`).trim();
  const chars = [...output];
  const tail = chars.length > 280 ? `…${chars.slice(-280).join('')}` : output || 'no output';
  const full = `Full output: run \`${oneLine(gate)}\` in your checkout.`;
  if (error.killed) {
    return `Stage-0 readyGate timed out after ${READY_GATE_TIMEOUT_MS / 1000}s for ${sliceId}: ${tail} | It neither passed nor failed, and nothing was recorded. ${full} Submit again once it finishes in time; if it always needs longer, tell the PO (only the PO can pass --no-gate).`;
  }
  const how = error.signal ? `stopped by ${error.signal}` : typeof error.code === 'number' ? `exit ${error.code}` : oneLine(messageOf(error));
  return `Stage-0 readyGate failed for ${sliceId} (${how}, 0 verifier tokens spent): ${tail} | ${full}`;
}

export async function ready(sliceId, summaryArg, pathspecs, options) {
  if (!sliceIdPattern.test(sliceId)) throw new CliError(`Invalid slice ID: ${sliceId}; expected S1, S2, ...`);
  const summary = await resolveTextInput(summaryArg, options, 'Ready summary');
  if (options.run !== undefined) assertRunId(options.run);
  const { terminals, self } = await eventTerminals();
  const runId = options.run ?? self?.labels?.[runLabel];
  if (!runId) throw new CliError('Cannot infer run; pass --run <runId>');
  assertRunId(runId);
  const runDir = runPath(runId);
  const inRun = terminals.filter(t => t.labels?.[runLabel] === runId);
  const meta = await readJson(join(runDir, 'meta.json'), true);
  const runParent = meta?.parent ?? inRun[0]?.labels?.[parentLabel] ?? null;
  const projectRoot = meta?.projectRoot ?? inRun[0]?.labels?.[cwdLabel] ?? process.cwd();
  checkEventAuthor(self, runId, runParent, options.from);
  const selfRole = self && self.labels?.[runLabel] === runId ? self.labels?.[roleLabel] : null;
  const from = options.from ?? selfRole;
  if (!from || from === 'parent') throw new CliError(`Cannot infer author role for ready in run ${runId}; pass --from <role>`);
  const sender = inRun.find(t => t.labels?.[roleLabel] === from);
  if (!sender) throw new CliError(`No live role ${from} in run ${runId}`);
  const preset = await readSnapshot(join(runDir, 'preset.json'));
  const roleSpec = findRoleSpec(preset, from);
  if (!roleSpec) throw new CliError(`Unknown role ${from} in run ${runId}`);
  if (roleSpec.verify) throw new CliError(`Verify role ${from} does not call ready; reply via hj-team send <author> "<note>" --slice ${sliceId} --verdict pass|fail`);
  const ownerCwd = sender.cwd || projectRoot;

  const liveIds = new Set(inRun.map(t => t.labels?.[roleLabel]).filter(Boolean));
  const routes = routeTargets(preset, from, liveIds);
  const hasTakers = routes.liveTakers.length + routes.missingTakers.length > 0;
  // The analysis stage's last result is where the PO splits work for the writers.
  const workflow = runWorkflow(preset, liveIds);
  const writer = workflow.entryInstances.find(id => !findRoleSpec(preset, id)?.readOnly) ?? workflow.entryInstances[0];
  const nextStage = workflow.head && workflow.intake.at(-1) === roleSpec.id && writer
    ? `Next stage: split it into slices for ${workflow.entryInstances.join(', ')} with \`hj-team send ${writer} "<slice goal>" --accept "<observable check>" --upstream ${sliceId} --run ${runId}\`.`
    : null;
  const nextAccept = options['next-accept']?.trim() || null;
  if (hasTakers && !nextAccept) {
    const takerNames = [...routes.liveTakers.map(t => t.spec.id), ...routes.missingTakers].join(', ');
    throw new CliError(`Downstream role(s) (${takerNames}) take over after ${from}; pass --next-accept "<downstream observable check>"`);
  }
  if (roleSpec.readOnly && !options.artifact?.trim()) {
    throw new CliError(`Read-only role ${from} requires --artifact <file|dir> when calling ready`);
  }

  // Read-only artifact roles and continuous looper roles skip preview URL lookup unless --url is passed.
  const previewUrl = (roleSpec.readOnly || (isLooperRole(roleSpec) && !options.url))
    ? null
    : await resolvePreviewUrl({
      urlOption: options.url,
      noPreview: Boolean(options['no-preview']),
      preset, runId, from, ownerCwd, projectRoot, terminals,
    });

  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  const eventsLock = join(locksDir, 'events.lock');

  const liveByRole = new Map(inRun.filter(t => t.labels?.[roleLabel]).map(t => [t.labels[roleLabel], t]));
  const allLiveReviewers = routes.reviewers
    .map(id => ({ id, address: liveByRole.get(id)?.address, spec: findRoleSpec(preset, id) }))
    .filter(v => v.address);
  const explicitVerifiers = options.verifiers !== undefined
    ? [...new Set(String(options.verifiers).split(',').map(s => s.trim()).filter(Boolean))]
    : null;
  const skipAllVerify = Boolean(options['skip-verify']);
  const poNotify = effectivePoNotify(meta, preset);

  let verifierEntries = allLiveReviewers;
  let pendingStage2Verifiers = [];
  let skippedVerifiers = [];
  let changedFiles = [];
  let gateFailure;
  const gateEvidence = {};
  let inboxMessages = [];
  let unblockedSlices = [];
  let round, accept, diffPath = null, artifactSnapshot = null, stat = null, headTree = null, nextSlice = null;
  let createdChildren = [];
  let reportChildren = [];
  let capBlockedLine = null;
  let deliveredToParent = false;
  if (!roleSpec.readOnly && preset.readyGate) {
    if (options['no-gate']) {
      if (selfRole) throw new CliError('Only parent (PO) or operator can skip readyGate');
      gateEvidence.gateSkipped = { by: self?.address ?? 'operator', reason: summary };
    } else {
      try {
        await exec('/bin/sh', ['-lc', preset.readyGate], { cwd: ownerCwd, timeout: READY_GATE_TIMEOUT_MS, maxBuffer: 4 * 1024 * 1024 });
      } catch (error) {
        if (error.killed || error.signal || ![1, 101].includes(error.code)) {
          throw new CliError(readyGateError(sliceId, preset.readyGate, error));
        }
        gateFailure = error;
      }
    }
  }

  let queuedHuman = null;
  let suppressParentReadyWake = false;
  const parentIsAgent = Boolean(runParent && isAgent(terminals.find(t => t.address === runParent)));
  const safeFromLock = from.replace(/[^a-zA-Z0-9._-]/g, '_');
  // Snapshot before taking the run locks: it can take seconds on a large checkout, and every other
  // send/ready waits at most 5s for events.lock.
  if (!roleSpec.readOnly) {
    headTree = await captureTreeSnapshot(ownerCwd).catch(error => {
      throw new CliError(`Tree snapshot failed in ${ownerCwd}: ${oneLine(messageOf(error)).slice(0, 200)}. Nothing was recorded; retry \`hj-team ready ${sliceId}\`.`);
    });
  }
  await withFileLock(join(locksDir, `flush-inbox-${safeFromLock}.lock`), async () => {
  await withFileLock(eventsLock, async () => {
    const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
    const { slices, humanItems, waivers: activeWaivers } = blackboardViews(bb);
    const sliceObj = slices.find(s => s.id === sliceId);
    // Ownership guard: prevent a non-owner role from advancing someone else's slice!
    if (sliceObj?.owner && sliceObj.owner !== from) {
      throw new CliError(`Slice ${sliceId} is owned by ${sliceObj.owner}, not ${from}`);
    }
    // R1: Closed slices cannot be re-readied.
    if (sliceObj?.closed) {
      throw new CliError(`${sliceId} is closed (${sliceObj.outcome === 'closed' ? 'withdrawn/closed' : 'already passed'}) — open a new slice instead`);
    }
    // R2: Round cap (3 rounds since last PO guidance).
    if ((sliceObj?.roundsSincePo ?? 0) >= ROUND_CAP) {
      const blockedEvent = {
        ts: new Date().toISOString(), from: 'system', to: 'parent', kind: 'blocked',
        slice: sliceId, reason: 'round-cap',
        summary: `${sliceId} reached ${ROUND_CAP}-round cap without passing; send guidance via hj-team send ${from} "<guidance>" --slice ${sliceId} --run ${runId}`,
      };
      await appendRunEvents(runId, [blockedEvent], { hasParent: runParent !== null });
      capBlockedLine = `[${sliceId} blocked: round-cap] ${blockedEvent.summary}`;
      return;
    }
    if (gateFailure !== undefined) {
      const { allKnown, matched } = matchWaivers(`${gateFailure.stdout ?? ''}\n${gateFailure.stderr ?? ''}`, activeWaivers);
      if (!allKnown) throw new CliError(readyGateError(sliceId, preset.readyGate, gateFailure));
      gateEvidence.waivedBy = matched.map(w => `${w.id}${w.ownerSlice ? ` (${w.ownerSlice})` : ''}: ${w.pattern} — ${w.reason}`);
    }
    round = (sliceObj?.round ?? 0) + 1;
    accept = sliceObj?.accept ?? '';
    const sliceDir = join(runDir, 'slices', sliceId);
    await mkdir(sliceDir, { recursive: true });

    if (options.artifact?.trim()) {
      artifactSnapshot = await snapshotArtifact(options.artifact.trim(), join(sliceDir, `r${round}`), ownerCwd);
    }

    if (!roleSpec.readOnly) {
      const baseTree = round === 1 ? (sliceObj?.baseTree ?? null) : (sliceObj?.headTree ?? sliceObj?.baseTree ?? null);
      const computed = await computeTreeDiff(ownerCwd, baseTree, headTree, pathspecs, {
        includeVendor: Boolean(options['include-vendor']),
        extraExcludes: preset.diffExcludes ?? [],
      });
      stat = computed.stat;
      changedFiles = computed.changedFiles ?? [];

      // Stage-0 Deterministic Pre-Gate (0 LLM tokens): Write-Set boundary enforcement
      if (sliceObj?.owns?.length && changedFiles.length) {
        const outOfScope = findOutOfScopeFiles(changedFiles, sliceObj.owns);
        if (outOfScope.length) {
          throw new CliError(`Stage-0 Write-Set gate rejected ${sliceId}: edited file(s) outside declared --owns (${sliceObj.owns.join(', ')}): ${outOfScope.slice(0, 8).join(', ')}${outOfScope.length > 8 ? ` (+${outOfScope.length - 8} more)` : ''}. Pass -- <pathspec>... to scope diff or ask the PO to update --owns.`);
        }
      }

      diffPath = join(sliceDir, `r${round}.diff`);
      await writeFile(diffPath, computed.diffText, { mode: 0o600 });

      // Mode B: isolated worktree without dedicated server applies slice diff to main checkout cleanly.
      if (roleSpec.worktree && !roleSpec.ownServer && ownerCwd !== projectRoot && computed.diffText.trim() && await isGitCheckout(projectRoot)) {
        await withFileLock(join(locksDir, 'apply.lock'), async () => {
          try {
            await exec('git', ['-C', projectRoot, 'apply', '--3way', diffPath], { timeout: 15000 });
          } catch (error) {
            throw new CliError(`Could not apply ${sliceId} diff to main checkout (${projectRoot}): ${oneLine(error.stderr || messageOf(error))}`);
          }
        }, 'Main checkout slice apply is already in progress', { waitMs: 5000 });
      }
    }

    // Sparse Verifier Routing (SMoA / AgentPrune): filter verifiers by --skip-verify, --verifiers, or role.verifyWhen.
    if (skipAllVerify) {
      skippedVerifiers = allLiveReviewers.map(v => ({ id: v.id, reason: '--skip-verify' }));
      verifierEntries = [];
      pendingStage2Verifiers = [];
    } else if (explicitVerifiers) {
      // Allow explicit --verifiers to target any live verify:true role (including for looper roles whose
      // default auto-review list excludes implicit after:[] QA roles).
      const liveVerifyPool = new Map(allLiveReviewers.map(v => [v.id, v]));
      for (const t of inRun) {
        const rid = t.labels?.[roleLabel];
        if (!rid || rid === from || liveVerifyPool.has(rid)) continue;
        const spec = findRoleSpec(preset, rid);
        if (spec?.verify) liveVerifyPool.set(rid, { id: rid, address: t.address, spec });
      }
      const unknown = explicitVerifiers.filter(id => !liveVerifyPool.has(id));
      if (unknown.length) {
        throw new CliError(`Unknown or non-live verifier(s) in --verifiers: ${unknown.join(', ')} (live verifiers: ${[...liveVerifyPool.keys()].join(', ') || 'none'}; pass --skip-verify to bypass verification intentionally)`);
      }
      const want = new Set(explicitVerifiers);
      verifierEntries = explicitVerifiers.map(id => liveVerifyPool.get(id));
      skippedVerifiers = allLiveReviewers.filter(v => !want.has(v.id)).map(v => ({ id: v.id, reason: 'excluded by --verifiers' }));
      pendingStage2Verifiers = [];
    } else {
      const selected = [];
      const skipped = [];
      const priorFails = new Set([
        ...(sliceObj?.priorFailedVerifiers ?? []),
        ...Object.entries(sliceObj?.verdicts ?? {}).filter(([, ver]) => ver?.verdict === 'fail').map(([k]) => k),
      ]);
      const cumulativeFiles = [...new Set([...(sliceObj?.cumulativeChangedFiles ?? []), ...(sliceObj?.changedFiles ?? []), ...changedFiles])];
      for (const v of allLiveReviewers) {
        if (priorFails.has(v.id)) {
          selected.push(v);
          continue;
        }
        const check = matchVerifyWhen(v.spec, {
          changedFiles: cumulativeFiles,
          tags: sliceObj?.tags ?? [],
          diffStat: stat,
          hasArtifact: Boolean(artifactSnapshot),
        });
        if (check.matched) selected.push(v);
        else skipped.push({ id: v.id, reason: check.reason });
      }
      // Early-Fail 2-Stage Verifier: when both Stage-1 and Stage-2 verifiers match,
      // launch fast Stage-1 first and defer heavy Stage-2 until Stage-1 passes!
      const s1 = selected.filter(v => (v.spec?.verifyStage ?? 1) <= 1);
      const s2 = selected.filter(v => (v.spec?.verifyStage ?? 1) >= 2);
      if (s1.length > 0 && s2.length > 0) {
        verifierEntries = s1;
        pendingStage2Verifiers = s2.map(v => v.id);
      } else {
        verifierEntries = selected;
        pendingStage2Verifiers = [];
      }
      skippedVerifiers = skipped;
    }
    const explicitlySkippedAll = skipAllVerify && allLiveReviewers.length > 0;

    // Immediate downstream handoff only when there are NO live OR missing paired reviewers for this author.
    const immediateHandoff = verifierEntries.length === 0 && (routes.missingReviewers?.length ?? 0) === 0 && routes.liveTakers.length > 0;
    const missingReviewersList = verifierEntries.length === 0 && !explicitlySkippedAll
      ? [...new Set([...(routes.missingReviewers ?? []), ...(routes.absentReviewers ?? [])])]
      : [];
    // No role in the preset reviews or continues this author (an advisor, a reporter, or sparse-skipped verifiers),
    // so the parent agent that receives the result is its last stop.
    deliveredToParent = parentIsAgent && !hasTakers && verifierEntries.length === 0 && missingReviewersList.length === 0;
    const effectiveSliceObj = {
      ...(sliceObj ?? { id: sliceId, owner: from, summary, accept }),
      id: sliceId,
      owner: from,
      summary: sliceObj?.summary || summary,
      accept,
      nextAccept: nextAccept ?? sliceObj?.nextAccept ?? null,
      artifact: artifactSnapshot ?? sliceObj?.artifact ?? null,
      diff: diffPath ?? sliceObj?.diff ?? null,
    };

    const ts = new Date().toISOString();
    const sharedFields = {
      ts, from, kind: 'ready', slice: sliceId, round, summary,
      ...(accept ? { accept } : {}),
      ...(nextAccept ? { nextAccept } : {}),
      url: previewUrl,
      ...(diffPath ? { diff: diffPath } : {}),
      ...(artifactSnapshot ? { artifact: artifactSnapshot } : {}),
      ...(stat ? { stat: stat.summary } : {}),
      ...(stat?.large ? { large: true } : {}),
      ...(changedFiles.length ? { changedFiles } : {}),
      ...(skippedVerifiers.length ? { skippedVerifiers: skippedVerifiers.map(s => s.id) } : {}),
      ...(pendingStage2Verifiers.length ? { pendingStage2Verifiers } : {}),
      ...gateEvidence,
      ...(headTree ? { tree: headTree } : {}),
      ...(immediateHandoff ? { handedOff: true } : {}),
      ...(parentIsAgent && missingReviewersList.length > 0 ? { missingReviewers: missingReviewersList } : {}),
      ...(!parentIsAgent && !immediateHandoff && verifierEntries.length === 0 ? { needsOperator: true } : {}),
    };
    const records = verifierEntries.length
      ? [
        ...verifierEntries.map(v => ({ ...sharedFields, to: v.id })),
        {
          ts, from, to: 'parent', kind: 'result', slice: sliceId, round, summary,
          url: previewUrl,
          ...(diffPath ? { diff: diffPath } : {}),
          ...(artifactSnapshot ? { artifact: artifactSnapshot } : {}),
          ...(stat ? { stat: stat.summary } : {}),
          ...(stat?.large ? { large: true } : {}),
          ...(changedFiles.length ? { changedFiles } : {}),
          ...(skippedVerifiers.length ? { skippedVerifiers: skippedVerifiers.map(s => s.id) } : {}),
          ...gateEvidence,
          ...(headTree ? { tree: headTree } : {}),
          verifiers: verifierEntries.map(v => v.id),
        },
      ]
      : [{ ...sharedFields, to: 'parent' }];

    // Interrupt budget: suppress routine PO ready notification into coalesced PO inbox when verifiers are handling it.
    if (parentIsAgent && verifierEntries.length > 0 && poNotify !== 'all') {
      suppressParentReadyWake = true;
      records.push({
        ts, from, to: 'parent', kind: 'po-inbox',
        item: {
          id: `po-${Date.now()}-${randomBytes(4).toString('hex')}`,
          ts, kind: 'ready-fyi', slice: sliceId, round, from,
          summary: `${stat?.summary ?? 'ready'} · verifying: ${verifierEntries.map(v => v.id).join(', ')}${pendingStage2Verifiers.length ? ` (stage-2 after pass: ${pendingStage2Verifiers.join(', ')})` : ''}${skippedVerifiers.length ? ` (skipped: ${skippedVerifiers.map(s => s.id).join(', ')})` : ''}`,
        },
      });
    }

    if (options.human?.trim()) {
      queuedHuman = await queueSliceHuman(humanItems, records, options, {
        slice: sliceId, from, terminals, runParent,
      });
    }

    // Children are numbered after the slices on the board, so a slice readied without a handoff counts too.
    if (!sliceObj) slices.push(effectiveSliceObj);
    if (immediateHandoff) {
      const planned = await planDownstreamSlices({
        preset, upstreamSlice: effectiveSliceObj, liveTakers: routes.liveTakers,
        slices, inRun, runId, runDir, projectRoot,
      });
      createdChildren = planned.created;
      records.push(...planned.eventsToAppend);
    }
    // Writer output nobody reviews or continues is finished work; read-only notes and looper fixes are skipped via routeTargets.
    if (deliveredToParent && !roleSpec.readOnly && routes.reporters.length) {
      const report = await planDownstreamSlices({
        preset, upstreamSlice: { ...effectiveSliceObj, url: previewUrl }, liveTakers: routes.reporters,
        slices, inRun, runId, runDir, projectRoot,
        text: reportSliceText({ ...effectiveSliceObj, url: previewUrl }, round, null),
      });
      reportChildren = report.created;
      records.push(...report.eventsToAppend);
    }

    // Drain any deferred peer mailbox messages for this worker cleanly using immutable item IDs!
    const pendingMail = bb.inboxes?.[from] ?? [];
    if (pendingMail.length) {
      inboxMessages = [...pendingMail];
      const mailIds = pendingMail.map(m => m?.id).filter(Boolean);
      records.push({
        ts, from: 'system', to: from, kind: 'mailbox-clear', role: from,
        ...(mailIds.length === pendingMail.length ? { ids: mailIds } : { count: pendingMail.length }),
      });
    }

    const queuedNext = slices.find(s => s.owner === from && s.state === 'queued' && s.id !== sliceId);
    if (queuedNext) {
      nextSlice = { slice: queuedNext.id, summary: queuedNext.summary, accept: queuedNext.accept };
      records.push({
        ts: new Date().toISOString(), from: 'parent', to: from, kind: 'handoff',
        slice: queuedNext.id, summary: queuedNext.summary, accept: queuedNext.accept,
        ...(queuedNext.upstream ? { upstream: queuedNext.upstream } : {}),
        ...(queuedNext.input ? { input: queuedNext.input } : {}),
        ...(queuedNext.owns?.length ? { owns: queuedNext.owns } : {}),
        ...(queuedNext.tags?.length ? { tags: queuedNext.tags } : {}),
        ...(headTree ? { tree: headTree } : {}),
        dequeued: true,
      });
    }
    await appendRunEvents(runId, records, { hasParent: runParent !== null });
  }, 'Run event log is busy', { waitMs: 5000 });
  }, `${from} mailbox is busy`, { waitMs: 8000 });

  if (capBlockedLine) {
    if (parentIsAgent) {
      await deliver(runParent, capBlockedLine).catch(() => {});
    }
    throw new CliError(`${sliceId} reached the ${ROUND_CAP}-round cap without passing and is now blocked for the PO. This submit was not recorded. Stop resubmitting; the PO's next message for ${sliceId} resets the count.`);
  }

  const acceptPart = accept ? ` | accept: ${accept}` : '';
  const previewPart = previewUrl ? previewUrl : 'none';
  const diffPart = diffPath ? ` | diff: ${diffPath} (${stat.summary})` : '';
  const artifactPart = artifactSnapshot ? ` | artifact: ${artifactSnapshot}` : '';
  const fanoutText = `[${sliceId} r${round} ← ${from}] ${summary}${acceptPart} | preview: ${previewPart}${diffPart}${artifactPart} | Reply: hj-team send ${from} "<verdict + evidence>" --run ${runId} --slice ${sliceId} --round ${round} --verdict pass|fail`;
  const fanoutLabel = [...oneLine(`${sliceId} r${round}: ${summary}`).replaceAll('|', '/')].slice(0, 120).join('');

  const verifierResults = await Promise.all(verifierEntries.map(async v => {
    try {
      const delivery = await deliver(v.address, fanoutText);
      await hc(['label', v.address, `${taskLabel}=${from}|ready|${fanoutLabel}`]).catch(() => {});
      return { id: v.id, address: v.address, ...delivery };
    } catch (error) {
      return { id: v.id, address: v.address, sent: false, reason: messageOf(error) };
    }
  }));

  if (createdChildren.length || reportChildren.length) {
    await deliverCreatedChildren([...createdChildren, ...reportChildren], { runId, runDir });
  }

  let parentNotified = false;
  if (parentIsAgent && !suppressParentReadyWake) {
    const outputDesc = [
      previewUrl ? `preview: ${previewUrl}` : null,
      diffPath ? `diff: ${stat.summary} (${diffPath})` : null,
      artifactSnapshot ? `artifact: ${artifactSnapshot}` : null,
    ].filter(Boolean).join(' · ') || 'preview: none';
    const largeNote = stat?.large ? ' [large diff — split smaller]' : '';
    let actionNote;
    if (verifierEntries.length) {
      actionNote = `verifying: ${verifierEntries.map(v => v.id).join(', ')} → Share URL/artifact with operator; do not relay to verifiers. Next slice: hj-team send ${from} "<goal>" --accept "<check>" --run ${runId}`;
    } else if (routes.missingReviewers?.length) {
      actionNote = `paired reviewer not live (${routes.missingReviewers.join(', ')}) → hj-team launch ${preset.id} --run ${runId} --roles ${routes.missingReviewers[0]} --json`;
    } else if (createdChildren.length) {
      actionNote = `handed off: ${createdChildren.map(c => `${c.slice}→${c.owner}${c.queued ? ' (queued)' : ''}`).join(', ')}`;
    } else if (routes.missingTakers.length) {
      actionNote = `downstream not live (${routes.missingTakers.join(', ')}) → hj-team launch ${preset.id} --run ${runId} --roles ${routes.missingTakers[0]} --json`;
    } else if (deliveredToParent) {
      const reportPart = reportChildren.length
        ? ` Report: ${reportChildren.map(c => `${c.slice}→${c.owner}${c.queued ? ' (queued)' : ''}`).join(', ')}; relay its link to the user when it readies.`
        : '';
      // A delivered slice ends with you, so its summary (a report's link, a triage verdict) is the payload.
      actionNote = `no role reviews or continues ${from} → delivered to you: ${oneLine(summary)}; ${sliceId} closed.${reportPart}${nextStage ? ` ${nextStage}` : ''}`;
    } else if (routes.absentReviewers.length) {
      actionNote = `reviewer not live (${routes.absentReviewers.join(', ')}) → review it yourself or hj-team launch ${preset.id} --run ${runId} --roles ${routes.absentReviewers[0]} --json`;
    } else {
      actionNote = 'no live verify/downstream roles.';
    }
    const parentLine = `[${sliceId} r${round} ready] ${outputDesc}${largeNote} · ${actionNote}`;
    await deliver(runParent, parentLine).then(() => { parentNotified = true; }).catch(() => {});
    // Confirm handedOff ONLY after parent delivery actually succeeded so undelivered slices do not close silently.
    if (deliveredToParent && parentNotified) {
      await withFileLock(eventsLock, async () => {
        const handedOffEv = {
          ts: new Date().toISOString(), from, to: 'parent', kind: 'ready', slice: sliceId, round,
          summary, handedOff: true,
        };
        const { state: bbNow } = await readRunBlackboard(runId, { hasParent: runParent !== null });
        const { slices: curSlices } = blackboardViews(bbNow);
        const curSlice = curSlices.find(s => s.id === sliceId);
        if (curSlice) { curSlice.closed = true; curSlice.outcome = 'delivered'; curSlice.phase = 'done'; }
        const depPlan = await planUnblockedDepSlices({ slices: curSlices, preset, inRun, runId, runDir, projectRoot });
        unblockedSlices = depPlan.promoted;
        await appendRunEvents(runId, [handedOffEv, ...depPlan.eventsToAppend], { hasParent: runParent !== null });
      }, 'Run event log is busy', { waitMs: 5000 }).catch(() => {});
      if (unblockedSlices.length) {
        await deliverCreatedChildren(unblockedSlices, { runId, runDir });
      }
    }
  }

  const lastTargets = verifierEntries.length
    ? verifierEntries.map(v => v.id).join(',')
    : createdChildren.length
      ? createdChildren.map(c => c.owner).join(',')
      : 'parent';
  await hc(['label', sender.address, `${lastLabel}=ready|${lastTargets}|${fanoutLabel}`]).catch(() => {});
  if (nextSlice) {
    const nextLabel = [...oneLine(`${nextSlice.slice}: ${nextSlice.summary}`).replaceAll('|', '/')].slice(0, 120).join('');
    await hc(['label', sender.address, `${taskLabel}=parent|handoff|${nextLabel}`]).catch(() => {});
  }

  return {
    runId, slice: sliceId, round, from, url: previewUrl,
    ...(diffPath ? { diff: diffPath } : {}),
    ...(artifactSnapshot ? { artifact: artifactSnapshot } : {}),
    ...(nextAccept ? { nextAccept } : {}),
    stat: stat?.summary ?? null,
    files: stat?.files ?? 0,
    insertions: stat?.insertions ?? 0,
    deletions: stat?.deletions ?? 0,
    large: Boolean(stat?.large),
    ...(changedFiles.length ? { changedFiles } : {}),
    verifiers: verifierResults,
    ...(pendingStage2Verifiers.length ? { pendingStage2Verifiers } : {}),
    ...(skippedVerifiers.length ? { skippedVerifiers } : {}),
    ...gateEvidence,
    ...(createdChildren.length ? { spawnedSlices: createdChildren.map(c => ({ slice: c.slice, owner: c.owner, upstream: sliceId, queued: c.queued })) } : {}),
    ...(reportChildren.length ? { reportSlices: reportChildren.map(c => ({ slice: c.slice, owner: c.owner, upstream: sliceId, queued: c.queued })) } : {}),
    ...(unblockedSlices.length ? { unblockedSlices: unblockedSlices.map(u => ({ slice: u.slice, owner: u.owner, queued: u.queued })) } : {}),
    ...(deliveredToParent && nextStage ? { nextStage } : {}),
    ...(queuedHuman ? { humanItem: queuedHuman } : {}),
    ...(inboxMessages.length ? { inboxMessages } : {}),
    ...(suppressParentReadyWake ? { queuedInPoInbox: true } : {}),
    parentNotified,
    nextSlice,
  };
}

export async function closeSlice(sliceId, reason, options) {
  if (!sliceIdPattern.test(sliceId)) throw new CliError(`Invalid slice ID: ${sliceId}; expected S1, S2, ...`);
  const summary = String(reason ?? '').trim() || 'closed by parent';
  const { runId, runDir, meta, terminals, inRun, runParent, selfIsRole, selfIsParent } = await resolveRunContextForEvent(options);
  if (selfIsRole) {
    throw new CliError('Only the parent (PO) or operator can close a slice');
  }
  const from = options.from ?? (selfIsParent ? 'parent' : 'operator');
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  let closedOwner = null;
  let alreadyClosed = false;
  let closedOutcome = 'closed';
  let dequeuedSlice = null;
  let unblockedSlices = [];
  let queuedHuman = null;
  const preset = await readSnapshot(join(runDir, 'preset.json')).catch(() => null);
  await withFileLock(join(locksDir, 'events.lock'), async () => {
    const { state: bb } = await readRunBlackboard(runId, { hasParent: runParent !== null });
    const { slices, humanItems } = blackboardViews(bb);
    const slice = slices.find(s => s.id === sliceId);
    if (!slice) throw new CliError(`Unknown slice ${sliceId} in run ${runId}`);
    closedOwner = slice.owner;
    const records = [];
    if (slice.closed) {
      alreadyClosed = true;
      closedOutcome = slice.outcome ?? 'closed';
    } else {
      records.push({
        ts: new Date().toISOString(),
        from,
        to: slice.owner || 'parent',
        kind: 'close',
        slice: sliceId,
        summary,
      });
    }
    if (options.human?.trim()) {
      queuedHuman = await queueSliceHuman(humanItems, records, options, {
        slice: sliceId, from, terminals, runParent,
      });
    }
    // If we just closed an active slice, promote the next queued slice on the same owner so it isn't orphaned.
    if (!slice.closed && slice.state === 'active' && slice.owner) {
      const nextQueued = slices.find(s => s.owner === slice.owner && s.state === 'queued' && s.id !== sliceId);
      if (nextQueued) {
        const ownerTerm = inRun.find(t => t.labels?.[roleLabel] === slice.owner);
        const ownerCwd = ownerTerm?.cwd || meta?.projectRoot || process.cwd();
        const ownerRole = preset ? findRoleSpec(preset, slice.owner) : null;
        const tree = ownerRole && !ownerRole.readOnly ? await captureBaseTreeOrWarn(ownerCwd) : null;
        dequeuedSlice = {
          slice: nextQueued.id,
          owner: slice.owner,
          summary: nextQueued.summary,
          accept: nextQueued.accept,
          artifact: nextQueued.artifact,
          input: nextQueued.input,
          address: ownerTerm?.address ?? null,
        };
        nextQueued.state = 'active';
        nextQueued.phase = 'active';
        records.push({
          ts: new Date().toISOString(),
          from: 'parent',
          to: slice.owner,
          kind: 'handoff',
          slice: nextQueued.id,
          summary: nextQueued.summary,
          accept: nextQueued.accept,
          ...(nextQueued.upstream ? { upstream: nextQueued.upstream } : {}),
          ...(nextQueued.input ? { input: nextQueued.input } : {}),
          ...(tree ? { tree } : {}),
          dequeued: true,
        });
      }
    }
    if (!slice.closed) {
      slice.closed = true;
      slice.outcome = 'closed';
      slice.phase = 'done';
      const depPlan = await planUnblockedDepSlices({ slices, preset, inRun, runId, runDir, projectRoot: meta?.projectRoot || process.cwd() });
      unblockedSlices = depPlan.promoted;
      records.push(...depPlan.eventsToAppend);
    }
    if (records.length) {
      await appendRunEvents(runId, records, { hasParent: runParent !== null });
    }
  }, 'Run event log is busy', { waitMs: 5000 });
  if (unblockedSlices.length) {
    await deliverCreatedChildren(unblockedSlices, { runId, runDir });
  }
  let nextSlice = null;
  if (dequeuedSlice) {
    let sent = false;
    if (dequeuedSlice.address) {
      const targetRole = preset ? findRoleSpec(preset, dequeuedSlice.owner) : null;
      const liveIds = new Set(inRun.map(t => t.labels?.[roleLabel]).filter(Boolean));
      const targetHasDownstream = Boolean(preset && targetRole && (routeTargets(preset, dequeuedSlice.owner, liveIds).liveTakers.length + routeTargets(preset, dequeuedSlice.owner, liveIds).missingTakers.length > 0));
      const text = buildSliceHandoffText({
        sliceId: dequeuedSlice.slice,
        summary: dequeuedSlice.summary,
        accept: dequeuedSlice.accept,
        runId, runDir,
        roleSpec: targetRole,
        artifact: dequeuedSlice.artifact,
        input: dequeuedSlice.input,
        hasTakers: targetHasDownstream,
      });
      await deliver(dequeuedSlice.address, text).then(d => { sent = Boolean(d?.sent); }).catch(() => {});
      const labelSummary = [...oneLine(`${dequeuedSlice.slice}: ${dequeuedSlice.summary}`).replaceAll('|', '/')].slice(0, 120).join('');
      await hc(['label', dequeuedSlice.address, `${taskLabel}=parent|handoff|${labelSummary}`]).catch(() => {});
    }
    nextSlice = { slice: dequeuedSlice.slice, owner: dequeuedSlice.owner, summary: dequeuedSlice.summary, accept: dequeuedSlice.accept, sent };
  }
  return {
    runId, slice: sliceId, owner: closedOwner, closed: true, outcome: closedOutcome, summary,
    ...(alreadyClosed ? { alreadyClosed: true } : {}),
    ...(nextSlice ? { nextSlice } : {}),
    ...(unblockedSlices.length ? { unblockedSlices: unblockedSlices.map(u => ({ slice: u.slice, owner: u.owner, queued: u.queued })) } : {}),
    ...(queuedHuman ? { humanItem: queuedHuman } : {}),
  };
}
