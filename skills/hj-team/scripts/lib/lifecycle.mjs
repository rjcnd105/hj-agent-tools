import { randomBytes } from 'node:crypto';
import { prepareLaunchTelemetry } from './telemetry.mjs';
import { appendFile, mkdir, open, readdir, rm, unlink, writeFile } from 'node:fs/promises';
import { isAbsolute, join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import {
  HINDSIGHT_MODES,
  blackboardViews,
  hindsightEnvForMode,
  resolveRoleHindsightMode,
} from '../blackboard.mjs';
import {
  EFFORT_ORDER,
  buildCommandFromModel,
  buildModelCatalog,
  extractCommandIdentity,
  findCatalogEntries,
  isCandidateAllowed,
  modelKeyOf,
  normalizeHarness,
  resolveRoleModel,
} from '../model-pool.mjs';
import {
  CliError,
  MAX_ROLE_INSTANCES,
  NEW_RUN_DEFAULTS,
  QUOTA_LIMIT_RE,
  assertPresetId,
  assertRunId,
  atomicWrite,
  cwdLabel,
  effAfter,
  exec,
  getRoot,
  isId,
  isLooperRole,
  isReportRole,
  messageOf,
  oneLine,
  overlayPath,
  pointer,
  pretty,
  readBytes,
  readJson,
  roleId,
  roleLabel,
  runLabel,
  runPath,
  runsDir,
  serverLabel,
  statFile,
  taskLabel,
} from './core.mjs';
import {
  applyModelPoolToPreset,
  getPreset,
  loadRouteCatalog,
  loadRoutes,
  parseCsvSet,
  parseLaunchModelOptions,
  readSnapshot,
  resolveExecutable,
  resolveRoutes,
} from './presets.mjs';
import { deriveSlices, formatDecisionPolicyLine } from './projections.mjs';
import {
  allocateFreePorts,
  appendRunEvents,
  assertWorktreeCargoDiskSpace,
  cleanupRunWorktrees,
  deliver,
  ensureWorktree,
  formatIdentityLabel,
  gcFinishedCargoTargets,
  hasQueueFlusher,
  hc,
  isAgent,
  isLocal,
  listTerminals,
  mergeExhaustedPool,
  parentLiveRuns,
  projectHasCargo,
  quotaDetail,
  readAllEvents,
  readRunBlackboard,
  resolveBoardRunId,
  spawnTerminal,
  updateRunStateUnderLock,
  updateSnapshotRoleCommand,
  waitForRole,
  withFileLock,
  worktreeCargoEnv,
} from './runtime.mjs';
import {
  buildPoNextHint,
  computeAvailableRoles,
  computeScalableRoles,
  findRoleSpec,
  formatRoleHint,
  intakeRule,
  isRuntimeWorktree,
  listAllPresetRoles,
  parseRoleSelection,
  planTerminal,
  reportRule,
  runPoProtocol,
  runWorkflow,
  sliceExampleRole,
  waitForServers,
  workflowLines,
  writeBrief,
  writePoGuide,
} from './workflow.mjs';

async function launchRolePlan(roleSpec, plan, {
  runId, presetId: id, preset = null, snapshot, meta = null, metaPath = null, routes = {}, models = null,
  projectRoot, parent, task, locksDir, roleServers = [], heldLock = null, usedNames = new Set(),
}) {
  if (plan.reason) {
    if (heldLock) {
      try { await heldLock.lock.close(); } finally {
        await unlink(heldLock.path).catch(error => { if (error.code !== 'ENOENT') throw error; });
      }
    }
    return;
  }
  const lockPath = heldLock?.path ?? join(locksDir, `${plan.id}.lock`);
  const runDir = runPath(runId);
  const runBody = async () => {
    const active = (await listTerminals(runId)).find(t => t.labels?.[roleLabel] === plan.id);
    if (active) {
      plan.address = active.address;
      throw new CliError('Role is already live; stop that terminal before replacing it');
    }
    const maxAttempts = meta?.dynamicModels === false ? 1 : 4;
    let activeRoleSpec = roleSpec;
    const localExclH = new Set((meta?.modelPool?.exhaustedHarnesses ?? []).map(normalizeHarness).filter(Boolean));
    const localExclM = new Set((meta?.modelPool?.exhaustedModels ?? []).filter(Boolean));
    for (let attempt = 0; attempt < maxAttempts; attempt++) {
      try {
        const bbLaunch = await readRunBlackboard(runId, { hasParent: parent !== null, persist: false }).catch(() => null);
        const bbViewsLaunch = bbLaunch ? blackboardViews(bbLaunch.state) : { facts: [], waivers: [] };
        await writeBrief(activeRoleSpec, plan, snapshot, overlayPath(projectRoot, id), task, parent, {
          projectRoot, roleServers, preset,
          facts: bbViewsLaunch.facts, waivers: bbViewsLaunch.waivers,
        });
        // Centrally apply per-role / run Hindsight policy for ALL launch paths (launch, ad-hoc spawn, refresh, fallback).
        const hsMode = resolveRoleHindsightMode(activeRoleSpec, meta);
        const hsEnv = hindsightEnvForMode(hsMode);
        if (Object.keys(hsEnv).length) {
          plan.extraEnv = { ...hsEnv, ...(plan.extraEnv ?? {}) };
        }
        // Isolate Cargo build directory for worktree-isolated roles so parallel Rust builds never contend on target/ lock.
        if (plan.worktree && !plan.extraEnv?.CARGO_TARGET_DIR && await projectHasCargo(projectRoot)) {
          plan.extraEnv = { ...worktreeCargoEnv(runDir, plan.id, true, plan.extraEnv), ...(plan.extraEnv ?? {}) };
        }
        await prepareLaunchTelemetry(runDir, runId, plan);
        await spawnTerminal(plan, parent);
        await waitForRole(plan.address, plan.rawExe);
        await delay(800);
        const trimmedTask = oneLine(task);
        const kickoff = trimmedTask
          ? ((hsMode === 'read' || hsMode === 'full')
            ? `Task: ${trimmedTask} — Read ${plan.briefPath}.`
            : `Read ${plan.briefPath}. Task: ${trimmedTask}`)
          : isLooperRole(activeRoleSpec)
            ? `Read ${plan.briefPath}. Run 1 baseline scan cycle (meta-audit + meta-sweep) and stand by unless a measurable bottleneck needs action.`
            : `Read ${plan.briefPath}. Stand by for instructions from ${parent ? `parent (${parent})` : 'the operator'}.`;
        Object.assign(plan, await deliver(plan.address, kickoff));
        if (plan.sent && trimmedTask) {
          const labelSummary = [...trimmedTask.replaceAll('|', '/')].slice(0, 120).join('');
          await hc(['label', plan.address, `${taskLabel}=${parent ? 'parent' : 'operator'}|task|${labelSummary}`]).catch(() => {});
        }
        if (snapshot && metaPath && plan.fallback) {
          await updateRunStateUnderLock(runDir, locksDir, (latestPreset, latestMeta) => {
            if (!latestMeta) return null;
            const nextMeta = {
              ...latestMeta,
              instanceCommands: { ...(latestMeta.instanceCommands ?? {}), [plan.id]: [...activeRoleSpec.command] },
            };
            const updatedSnap = latestPreset
              ? updateSnapshotRoleCommand(latestPreset, plan.id, activeRoleSpec.command)
              : latestPreset;
            return { preset: updatedSnap, meta: nextMeta, writePreset: Boolean(latestPreset), writeMeta: true };
          });
        }
        return;
      } catch (error) {
        const errMsg = messageOf(error);
        if (attempt + 1 >= maxAttempts || !QUOTA_LIMIT_RE.test(errMsg)) throw error;
        if (plan.address) {
          await hc(['kill', plan.address]).catch(() => {});
          await hc(['rm', plan.address]).catch(() => {});
          plan.address = null;
        }
        const curIdn = extractCommandIdentity(activeRoleSpec.command);
        const exhaustedKey = curIdn.model ? modelKeyOf(curIdn.harness, curIdn.model) : null;
        if (exhaustedKey) localExclM.add(exhaustedKey);
        else if (curIdn.harness) localExclH.add(curIdn.harness);
        const freshMeta = metaPath ? await readJson(metaPath, true).catch(() => meta) : meta;
        const freshPool = mergeExhaustedPool(freshMeta?.modelPool ?? meta?.modelPool, {
          exhaustedHarnesses: [...localExclH],
          exhaustedModels: [...localExclM],
        });
        const extraCommands = (preset?.roles ?? []).map(r => r?.command).filter(c => Array.isArray(c) && c.length);
        const nextRes = resolveRoleModel(activeRoleSpec, {
          routes, models, extraCommands,
          allowHarnesses: freshPool.allowHarnesses,
          allowModels: freshPool.allowModels,
          excludeHarnesses: freshPool.exhaustedHarnesses,
          excludeModels: freshPool.exhaustedModels,
        });
        if (nextRes.error || !nextRes.replaced) throw error;
        activeRoleSpec = { ...activeRoleSpec, command: nextRes.command };
        const replan = planTerminal(activeRoleSpec, roleLabel, { runId, id, projectRoot, parent, usedNames }, {
          cwd: plan.cwd, worktree: plan.worktree, resolveCwd: projectRoot,
        });
        if (replan.reason) throw new CliError(replan.reason);
        Object.assign(plan, {
          name: replan.name, command: replan.command, rawExe: replan.rawExe, reason: null,
          briefPath: join(runDir, 'briefs', `${plan.id}-${randomBytes(3).toString('hex')}.md`),
          fallback: { from: curIdn, to: nextRes.to, reason: 'launch-quota' },
        });
        if (snapshot && metaPath) {
          await updateRunStateUnderLock(runDir, locksDir, (latestPreset, latestMeta) => {
            if (!latestMeta) return null;
            const nextPool = mergeExhaustedPool(latestMeta.modelPool, {
              exhaustedHarnesses: [...localExclH],
              exhaustedModels: [...localExclM],
            });
            const nextMeta = { ...latestMeta, modelPool: nextPool };
            return { preset: latestPreset, meta: nextMeta, writePreset: false, writeMeta: true };
          });
        }
        await appendFile(join(runDir, 'events.jsonl'), `${JSON.stringify({
          ts: new Date().toISOString(), from: 'parent', to: plan.id, kind: 'fallback',
          summary: `${formatIdentityLabel(curIdn)} -> ${formatIdentityLabel(nextRes.to)} (launch quota)`,
          fromModel: formatIdentityLabel(curIdn), toModel: formatIdentityLabel(nextRes.to), reason: 'launch-quota',
        })}\n`, { mode: 0o600 }).catch(() => {});
      }
    }
  };
  try {
    if (heldLock) {
      try { await runBody(); } finally {
        try { await heldLock.lock.close(); } finally {
          await unlink(heldLock.path).catch(error => { if (error.code !== 'ENOENT') throw error; });
        }
      }
    } else {
      await withFileLock(lockPath, runBody, 'Role launch is already in progress');
    }
  } catch (error) {
    plan.reason = messageOf(error);
  }
}

export async function launch(id, options) {
  assertPresetId(id);
  const existing = options.run;
  let runId = existing;
  if (existing !== undefined) assertRunId(existing);
  else do { runId = randomBytes(3).toString('hex'); } while (await statFile(runPath(runId)));
  const runDir = runPath(runId);
  const snapshot = join(runDir, 'preset.json');
  const metaPath = join(runDir, 'meta.json');
  const { allowHarnessesOpt, allowModelsOpt, initialModel, roleModelsOpt } = parseLaunchModelOptions(options, { existing: Boolean(existing) });
  if (options['dynamic-models'] && options['no-dynamic-models']) throw new CliError('Conflicting dynamic model options');
  const dynamicModelsOpt = options['no-dynamic-models'] ? false : options['dynamic-models'] || !existing ? true : undefined;
  const poNotifyOpt = options['po-notify'] !== undefined ? String(options['po-notify']).trim() : undefined;
  if (poNotifyOpt !== undefined && !['all', 'digest', 'exceptions'].includes(poNotifyOpt)) {
    throw new CliError(`Invalid --po-notify value: ${poNotifyOpt}; expected all, digest, or exceptions`);
  }
  const peerDeliveryOpt = options['peer-delivery'] !== undefined ? String(options['peer-delivery']).trim() : undefined;
  if (peerDeliveryOpt !== undefined && !['direct', 'mailbox'].includes(peerDeliveryOpt)) {
    throw new CliError(`Invalid --peer-delivery value: ${peerDeliveryOpt}; expected direct or mailbox`);
  }
  const hindsightWorkersOpt = options['hindsight-workers'] !== undefined ? String(options['hindsight-workers']).trim() : undefined;
  if (hindsightWorkersOpt !== undefined && !HINDSIGHT_MODES.has(hindsightWorkersOpt)) {
    throw new CliError(`Invalid --hindsight-workers value: ${hindsightWorkersOpt}; expected off, read, or full`);
  }
  const { routes, models } = await loadRouteCatalog();
  let meta, preset, modelSubstitutions = [], modelPoolErrors = new Map();
  if (existing) {
    meta = await readJson(metaPath);
    if (meta?.runId !== runId || typeof meta.presetId !== 'string' || typeof meta.projectRoot !== 'string'
      || !isAbsolute(meta.projectRoot) || !(meta.parent === null || (typeof meta.parent === 'string' && meta.parent))) {
      throw new CliError(`Invalid metadata for run ${runId}`);
    }
    if (meta.selectedRolesOnly && (!options.roles || (meta.parent && process.env.HC_TERMINAL_ID === meta.parent))) {
      throw new CliError('Selected roles only; add roles explicitly from the Runs panel');
    }
    if (meta.presetId !== id) throw new CliError(`Run ${runId} belongs to preset ${meta.presetId}, not ${id}`);
    preset = await readSnapshot(snapshot);
    const pool = meta.modelPool;
    const effAllowH = allowHarnessesOpt ?? pool?.allowHarnesses ?? null;
    const effAllowM = allowModelsOpt ?? pool?.allowModels ?? null;
    const effExclH = pool?.exhaustedHarnesses?.length ? pool.exhaustedHarnesses : null;
    const effExclM = pool?.exhaustedModels?.length ? pool.exhaustedModels : null;
    if (effAllowH || effAllowM || effExclH || effExclM || roleModelsOpt) {
      const applied = applyModelPoolToPreset(preset, {
        routes, models, allowHarnesses: effAllowH, allowModels: effAllowM, excludeHarnesses: effExclH, excludeModels: effExclM, roleOverrides: roleModelsOpt,
      });
      preset = applied.preset;
      modelSubstitutions = applied.substitutions;
      modelPoolErrors = applied.errors;
    }
    if (!options['dry-run'] && (allowHarnessesOpt !== null || allowModelsOpt !== null || (dynamicModelsOpt !== undefined && dynamicModelsOpt !== meta.dynamicModels))) {
      await mkdir(join(runDir, 'locks'), { recursive: true });
      const synced = await updateRunStateUnderLock(runDir, join(runDir, 'locks'), (latestPreset, latestMeta) => {
        if (!latestMeta) return null;
        const nextMeta = {
          ...latestMeta,
          ...(dynamicModelsOpt !== undefined ? { dynamicModels: dynamicModelsOpt } : {}),
          modelPool: mergeExhaustedPool(latestMeta.modelPool, {
            ...(allowHarnessesOpt !== null ? { allowHarnesses: allowHarnessesOpt } : {}),
            ...(allowModelsOpt !== null ? { allowModels: allowModelsOpt } : {}),
          }),
        };
        return { preset: latestPreset, meta: nextMeta, writePreset: false, writeMeta: true };
      });
      if (synced.meta) meta = synced.meta;
    }
  } else {
    const projectRoot = await getRoot(options.cwd);
    let parent = options['no-parent'] ? null : options.parent ?? null;
    const caller = process.env.HC_TERMINAL_ID;
    if (!options['no-parent'] && options.parent === undefined && isLocal(caller)) {
      if (isAgent((await listTerminals()).find(t => t.address === caller))) parent = caller;
    }
    const { preset: authored } = await getPreset(id, projectRoot);
    preset = resolveRoutes(authored, routes);
    // Deferred queues (PO digest, peer mailbox) are drained only by hj-teamd's idle-boundary flush,
    // so default to them only when that flusher answers; an explicit option or preset value always wins.
    const queueFlusher = await hasQueueFlusher();
    const effPoNotify = poNotifyOpt ?? preset.poNotify ?? (queueFlusher && parent ? NEW_RUN_DEFAULTS.poNotify : 'all');
    const effPeerDelivery = peerDeliveryOpt ?? preset.peerDelivery ?? (queueFlusher ? NEW_RUN_DEFAULTS.peerDelivery : 'direct');
    const effHindsightWorkers = hindsightWorkersOpt ?? preset.hindsightWorkers ?? NEW_RUN_DEFAULTS.hindsightWorkers;
    if (!queueFlusher && (effPoNotify !== 'all' || effPeerDelivery === 'mailbox')) {
      process.stderr.write('Warning: no hj-teamd queue flusher is reachable; digest/mailbox queues drain only on `hj-team flush-po`, `flush-inbox` or `inbox --pop`\n');
    }
    meta = {
      runId, presetId: id, projectRoot, parent,
      createdAt: new Date().toISOString(),
      dynamicModels: dynamicModelsOpt,
      ...(effPoNotify ? { poNotify: effPoNotify } : {}),
      ...(effPeerDelivery ? { peerDelivery: effPeerDelivery } : {}),
      ...(effHindsightWorkers ? { hindsightWorkers: effHindsightWorkers } : {}),
      ...(allowHarnessesOpt !== null || allowModelsOpt !== null || dynamicModelsOpt ? {
        modelPool: {
          allowHarnesses: allowHarnessesOpt,
          allowModels: allowModelsOpt,
          exhaustedHarnesses: [],
          exhaustedModels: [],
        },
      } : {}),
    };
    if (initialModel || allowHarnessesOpt !== null || allowModelsOpt !== null || roleModelsOpt) {
      const initialRoles = initialModel && parseRoleSelection(options.roles, preset, id, { noPair: Boolean(options['no-pair']) });
      const applied = applyModelPoolToPreset(preset, {
        routes, models, allowHarnesses: allowHarnessesOpt, allowModels: allowModelsOpt, initialModel, initialRoles, roleOverrides: roleModelsOpt,
      });
      preset = applied.preset;
      modelSubstitutions = applied.substitutions;
      modelPoolErrors = applied.errors;
    }
  }
  const { projectRoot, parent } = meta;
  if (preset.id !== id) throw new CliError(`Run ${runId} belongs to preset ${preset.id}, not ${id}`);
  const locksDir = join(runDir, 'locks');
  let prior = [];
  let selected;
  const preLocked = new Map();
  if (existing && !options['dry-run']) {
    await mkdir(locksDir, { recursive: true });
    await withFileLock(join(locksDir, 'scale.lock'), async () => {
      const allPrior = await listTerminals(runId, { includeFinished: true });
      prior = allPrior.filter(t => t.state === 'live');
      if (prior.some(t => t.labels?.[cwdLabel] !== projectRoot)) throw new CliError(`Run ${runId} is already in a different project`);
      const lockFiles = (await readdir(locksDir).catch(() => []))
        .filter(name => name.endsWith('.lock') && name !== 'scale.lock' && name !== 'snapshot.lock')
        .map(name => name.slice(0, -5));
      const liveRoleIds = new Set([...prior.map(t => t.labels?.[roleLabel]).filter(Boolean), ...lockFiles]);
      const seenRoleIds = new Set([...allPrior.map(t => t.labels?.[roleLabel]).filter(Boolean), ...lockFiles]);
      selected = parseRoleSelection(options.roles, preset, id, { allowScaledInstance: true, liveRoleIds, seenRoleIds, noPair: Boolean(options['no-pair']) });
      // Reserve per-role locks before releasing scale.lock so concurrent scale-outs never pick the same ordinal.
      for (const role of selected) {
        const lp = join(locksDir, `${role.id}.lock`);
        const handle = await open(lp, 'wx', 0o600).catch(() => null);
        if (handle) preLocked.set(role.id, { path: lp, lock: handle });
      }
    }, 'Role scaling is already in progress', { waitMs: 5000 });
  } else {
    selected = parseRoleSelection(options.roles, preset, id, { allowScaledInstance: Boolean(existing), noPair: Boolean(options['no-pair']) });
  }
  const releasePreLocks = async () => {
    for (const [key, held] of [...preLocked.entries()]) {
      preLocked.delete(key);
      try { await held.lock.close(); } catch {}
      await unlink(held.path).catch(() => {});
    }
  };
  try {
    const selectedErrors = selected
      .map(role => {
        const err = modelPoolErrors.get(role.templateId ?? role.id) ?? modelPoolErrors.get(role.id);
        return err ? `${role.id}: ${err}` : null;
      })
      .filter(Boolean);
    if (selectedErrors.length) throw new CliError(`No allowed fallback model for selected role(s): ${selectedErrors.join('; ')}`);
    const usedNames = new Set(prior.map(t => t.name).filter(Boolean));
    const context = { runId, id, projectRoot, parent, usedNames };
    const hasCargo = await projectHasCargo(projectRoot);
    if (!options['dry-run']) {
      await gcFinishedCargoTargets(prior, runId).catch(() => {});
      const cargoWorktreeCount = hasCargo ? selected.filter(r => r.worktree).length : 0;
      if (cargoWorktreeCount > 0) {
        await mkdir(runsDir, { recursive: true }).catch(() => {});
        await assertWorktreeCargoDiskSpace(runsDir, cargoWorktreeCount);
      }
    }
    const roles = selected.map(role => {
      const worktree = role.worktree ? join(runDir, 'worktrees', role.id) : null;
      const hsEnv = hindsightEnvForMode(resolveRoleHindsightMode(role, meta));
      const cargoEnv = worktree ? worktreeCargoEnv(runDir, role.id, hasCargo, hsEnv) : {};
      const extraEnv = {
        ...hsEnv,
        ...cargoEnv,
      };
      return {
        ...planTerminal(role, roleLabel, context, {
          cwd: worktree ?? projectRoot, worktree, resolveCwd: projectRoot,
          ...(Object.keys(extraEnv).length ? { extraEnv } : {}),
        }),
        sent: false,
        briefPath: join(runDir, 'briefs', `${role.id}-${randomBytes(3).toString('hex')}.md`),
      };
    });
    const ownServerPairs = options['with-servers']
      ? selected.flatMap((role, idx) => role.ownServer ? preset.servers.map(srv => ({ role, plan: roles[idx], srv })) : [])
      : [];
    const needSharedServers = Boolean(options['with-servers']) && (!ownServerPairs.length || selected.some(role => !role.ownServer));
    const freshOwnCount = ownServerPairs.filter(({ plan: rolePlan, srv }) => !prior.some(t => t.labels?.[serverLabel] === `${srv.id}-${rolePlan.id}`)).length;
    const allocatedPorts = await allocateFreePorts(freshOwnCount);
    let portIdx = 0;
    const servers = [
      ...(needSharedServers ? preset.servers.map(row => ({
        ...planTerminal(row, serverLabel, context), ready: false, urls: [],
      })) : []),
      ...ownServerPairs.map(({ plan: rolePlan, srv }) => {
        const serverIdName = `${srv.id}-${rolePlan.id}`;
        const reused = prior.some(t => t.labels?.[serverLabel] === serverIdName);
        const port = reused ? undefined : allocatedPorts[portIdx++];
        const serverRow = { ...srv, id: serverIdName };
        return {
          ...planTerminal(serverRow, serverLabel, context, {
            cwd: resolve(rolePlan.cwd, srv.cwd ?? '.'),
            resolveCwd: resolve(projectRoot, srv.cwd ?? '.'),
            port,
            forRole: rolePlan.id,
            ...(port ? { extraEnv: { PORT: String(port), HJ_TEAM_PORT: String(port) } } : {}),
          }),
          ready: false,
          urls: [],
        };
      }),
    ];
    const selectedTplIds = new Set(selected.flatMap(r => [r.id, r.templateId].filter(Boolean)));
    if (!existing && options.roles && preset.roles.some(r => r.default && !selectedTplIds.has(r.id))) {
      meta.selectedRolesOnly = true;
    }
    const activeSubstitutions = modelSubstitutions.filter(s => selectedTplIds.has(s.roleId));
    const result = {
      runId, presetId: id, projectRoot, parent, runDir, servers, roles,
      dynamicModels: dynamicModelsOpt ?? (meta.dynamicModels !== false),
      ...(activeSubstitutions.length ? { modelSubstitutions: activeSubstitutions } : {}),
    };
    if (options['dry-run']) return result;
    if (!existing) {
      await mkdir(runsDir, { recursive: true });
      await mkdir(runDir, { mode: 0o700 });
      await writeFile(snapshot, pretty(preset), { flag: 'wx', mode: 0o600 });
      await atomicWrite(metaPath, pretty(meta));
    }
    await Promise.all([mkdir(join(runDir, 'briefs'), { recursive: true }), mkdir(locksDir, { recursive: true })]);
    await Promise.all(roles.map(async plan => {
      if (!plan.worktree || plan.reason) return;
      try {
        await ensureWorktree(projectRoot, runId, plan.id);
      } catch (error) {
        plan.reason = messageOf(error);
        for (const srv of servers) {
          if (srv.forRole === plan.id && !srv.reason) srv.reason = `worktree failed: ${plan.reason}`;
        }
      }
    }));
    // Re-resolve per-role server executables against their actual worktree cwd now that worktrees exist.
    for (const srv of servers) {
      if (!srv.forRole || !srv.rawExe) continue;
      const rolePlan = roles.find(r => r.id === srv.forRole);
      if (rolePlan?.worktree && !rolePlan.reason) {
        try {
          srv.command[0] = resolveExecutable(srv.rawExe, srv.cwd);
          srv.reason = null;
        } catch (error) {
          srv.reason = messageOf(error);
        }
      }
    }
    await Promise.all(servers.map(async plan => {
      const server = prior.find(t => t.labels?.[serverLabel] === plan.id);
      if (server) {
        plan.address = server.address;
        plan.reason = null;
      } else {
        try { await spawnTerminal(plan, parent); } catch (error) { plan.reason = messageOf(error); }
      }
      if (plan.reason) process.stderr.write(`Warning: ${plan.name}: ${oneLine(plan.reason)}\n`);
    }));
    await waitForServers(servers, projectRoot);
    const task = options.task ?? '';
    await Promise.all(roles.map((plan, index) => {
      const heldLock = preLocked.get(plan.id) ?? null;
      preLocked.delete(plan.id);
      return launchRolePlan(selected[index], plan, {
        runId, presetId: id, preset, snapshot, meta, metaPath, routes, models, projectRoot, parent, task, locksDir,
        roleServers: servers.filter(srv => srv.forRole === plan.id),
        heldLock, usedNames,
      });
    }));
    const caller = process.env.HC_TERMINAL_ID;
    const allLiveForGuide = await listTerminals().catch(() => []);
    const liveInRunForGuide = allLiveForGuide.filter(t => t.labels?.[runLabel] === runId && t.labels?.[roleLabel]);
    const failedRoleIds = new Set(roles.filter(r => !r.sent).map(r => r.id));
    const activeRoleEntries = new Map();
    for (const t of liveInRunForGuide) {
      const roleIdVal = t.labels[roleLabel];
      if (failedRoleIds.has(roleIdVal)) continue;
      const spec = findRoleSpec(preset, roleIdVal);
      activeRoleEntries.set(roleIdVal, { ...(spec ?? { id: roleIdVal, title: roleIdVal }), id: roleIdVal, address: t.address, worktree: isRuntimeWorktree(spec, t.cwd, projectRoot, { runId, instanceId: roleIdVal }) });
    }
    for (const role of roles.filter(r => r.sent)) {
      const spec = selected.find(r => r.id === role.id) ?? findRoleSpec(preset, role.id);
      activeRoleEntries.set(role.id, { ...(spec ?? { id: role.id, title: role.id }), id: role.id, address: role.address, worktree: Boolean(role.worktree) });
    }
    const activeRoleList = [...activeRoleEntries.values()];
    const activeIdsForGuide = new Set(activeRoleEntries.keys());
    const activeWorkflow = runWorkflow(preset, activeIdsForGuide);
    const sliceRole = sliceExampleRole(activeWorkflow, activeRoleList);
    const activeWriters = sliceRole ? [sliceRole] : [];
    const activeVerifiers = activeRoleList.filter(r => r.verify).map(r => r.id);
    const activeReporters = activeRoleList.filter(isReportRole).map(r => r.id);
    const readyServersList = servers.filter(srv => srv.urls?.length);
    const protocol = runPoProtocol(preset, meta);
    const otherPresetRoles = meta.selectedRolesOnly ? [] : await listAllPresetRoles({
      excludePresetId: id, currentPreset: preset, liveRoleIds: activeIdsForGuide,
      allTerminals: allLiveForGuide, projectRoot, runId,
    });
    const poGuide = await writePoGuide(runDir, {
      runId, preset, activeRoles: activeRoleList,
      verifyRoles: activeRoleList.filter(r => r.verify),
      servers: readyServersList,
      otherPresetRoles,
      meta,
    });
    const nextHint = buildPoNextHint({ runId, presetId: id, writers: activeWriters, verifiers: activeVerifiers, head: activeWorkflow.head });
    result.poGuide = poGuide;
    result.next = nextHint;
    if (options['notify-parent'] && parent !== null && caller !== parent) {
      const readyRoles = activeRoleList.map(r => `- ${r.id} (${r.address}): ${formatRoleHint(r) || r.id}`);
      const available = meta.selectedRolesOnly ? [] : computeAvailableRoles(preset, activeIdsForGuide, allLiveForGuide, runId);
      const scalable = meta.selectedRolesOnly ? [] : computeScalableRoles(preset, activeIdsForGuide, activeIdsForGuide, runId);
      const failedRoles = roles.filter(role => !role.sent).map(role => `- ${role.id}: failed (${role.reason ?? 'unknown'})`);
      const readyServers = readyServersList.map(srv => `- ${srv.id}: ${srv.urls.join(', ')}`);
      const writerExample = activeWriters[0] ?? '<role>';
      const otherByPreset = new Map();
      for (const r of otherPresetRoles) {
        if (r.idConflict) continue;
        if (!otherByPreset.has(r.presetId)) otherByPreset.set(r.presetId, []);
        otherByPreset.get(r.presetId).push(r.verify ? `${r.id}*` : r.id);
      }
      const otherPresetCompact = [...otherByPreset.entries()]
        .map(([pid, rids]) => rids.length === 1 ? `${pid}.${rids[0]}` : `${pid}.{${rids.join(',')}}`);
      const flowLines = workflowLines(activeWorkflow).map(line => line.slice(2));
      const startRule = intakeRule(activeWorkflow, runId, writerExample);
      const otherNonConflictCount = otherPresetRoles.filter(r => !r.idConflict).length;
      const otherPresetLine = !otherPresetCompact.length
        ? []
        : otherNonConflictCount <= 6
          ? [`Roles in other presets (*=verify; \`hj-team spawn --run ${runId} --from <preset>.<role> --json\`): ${otherPresetCompact.join(', ')}`]
          : [`Roles in other presets: ${otherNonConflictCount} across ${otherByPreset.size} presets (\`hj-team roles\` | \`spawn --from <preset>.<role>\`)`];
      const parentMessage = [
        `[hj-team] ${existing ? 'Added roles to' : 'Launched'} ${preset.name} (${id}) · run #${runId}`,
        ...(flowLines.length ? [`Default workflow (every active role has a stage; use each without being asked): ${flowLines.join(' | ')}`] : []),
        ...(readyRoles.length ? ['Active resident roles:', ...readyRoles] : ['Active resident roles: (none)']),
        ...(activeSubstitutions.length ? [
          `Temporary model overrides: ${activeSubstitutions.map(s => `${s.roleId}: ${formatIdentityLabel(s.from)} -> ${formatIdentityLabel(s.to)}${s.note ? ` (${s.note})` : ''}`).join('; ')}`,
        ] : []),
        ...(scalable.length ? [
          `Scale-out: ${scalable.map(s => `${s.role}${s.pairedRoles?.length ? ` (+${s.pairedRoles.join('+')} 1:1)` : ''} (${s.live.length}/${MAX_ROLE_INSTANCES} -> ${s.nextPair ? s.nextPair.join(' + ') : s.next}) · \`${s.command}\``).join('; ')}`,
        ] : []),
        ...(available.length ? [
          'Available preset roles to add:',
          ...available.map(r => `- ${r.id}: ${formatRoleHint(r)}${r.busyElsewhere ? ' [QA busy in another run]' : ''}`),
        ] : []),
        ...otherPresetLine,
        ...(readyServers.length ? ['Servers:', ...readyServers] : []),
        ...(failedRoles.length ? ['Unavailable:', ...failedRoles] : []),
        `PO guide: ${poGuide}`,
        ...(protocol ? [`Preset PO protocol: ${protocol}`] : []),
        `PO dispatch protocol (#${runId}):`,
        (() => {
          const hasWritable = activeRoleList.some(r => !r.readOnly && !r.verify);
          const hasShared = activeRoleList.some(r => !r.readOnly && !r.verify && !r.worktree);
          const parallelHint = hasShared
            ? 'fan out independent work concurrently (on concurrent shared-checkout sends pass `--owns <globs> --strict-owns` and isolate per-worker build dirs)'
            : hasWritable
              ? 'fan out independent work concurrently'
              : 'fan out independent questions concurrently';
          return startRule
            ? `1. ${startRule} Queue back-to-back as needed; ${parallelHint}.`
            : `1. Dispatch via \`hj-team send ${writerExample} "<goal>" --accept "<check>" --run ${runId}\` — ${parallelHint}.`;
        })(),
        `2. \`hj-team ready\` auto-routes to verifiers (${activeVerifiers.join(', ') || 'none'}) and notifies you on ready/settled (no relay). Keep roles resident until \`hj-team stop ${runId}\`; close withdrawn slices via \`hj-team close <S#> "<reason>" --run ${runId}\`.`,
        `3. Context & decisions: \`hj-team refresh <role> --run ${runId} --context "<brief>" --json\` for heavy/polluted roles. ${formatDecisionPolicyLine(activeRoleList, runId)} Attach \`--context\`, \`--options\`, \`--recommend\`, \`--resume\` on user choices; dismiss unneeded items via \`--dismiss\`.`,
        ...(activeReporters.length ? [`4. ${reportRule(activeReporters, runId)}`] : []),
        ...(result.dynamicModels ? [`Auto-fallback: hj-teamd handles quota errors. Check status before manual fallback.`] : []),
        `Live meter & compaction recovery: \`hj-team status ${runId}\` · \`hj-team po-brief --run ${runId}\` (full commands in \`PO.md\`).`,
      ].join('\n');
      try {
        await deliver(parent, parentMessage);
        result.parentNotified = true;
      } catch (error) {
        result.parentNotified = false;
        result.parentNoticeError = messageOf(error);
      }
    }
    return {
      ...result,
      servers: servers.map(({ id, address, name, ready, urls, reason, port, forRole }) => ({
        id, address, name, ready, urls, reason,
        ...(port ? { port } : {}),
        ...(forRole ? { forRole } : {}),
      })),
      roles: roles.map(({ id, address, name, sent, started, reason, briefPath, worktree, fallback }) => ({
        id, address, name, sent, started, reason, briefPath,
        ...(worktree ? { worktree } : {}),
        ...(fallback ? { fallback } : {}),
      })),
    };
  } finally {
    await releasePreLocks();
  }
}

async function replaceRoleSession(targetRoleId, options, { mode = 'fallback' } = {}) {
  const isRefresh = mode === 'refresh';
  if (!isId(targetRoleId, roleId)) throw new CliError(`Invalid role ID: ${targetRoleId}`);
  const allTerms = await listTerminals(undefined, { includeFinished: true });
  const liveTerms = allTerms.filter(t => t.state === 'live');
  const self = liveTerms.find(t => t.address === process.env.HC_TERMINAL_ID);
  let runId = options.run;
  if (runId !== undefined) {
    assertRunId(runId);
  } else {
    const runs = parentLiveRuns(liveTerms, self?.address);
    if (runs.length === 1) runId = runs[0];
    else if (runs.length > 1) throw new CliError(`Multiple live runs for parent (${runs.join(', ')}); pass --run <runId>`);
    else throw new CliError('Cannot infer run; pass --run <runId>');
  }
  const runDir = runPath(runId);
  const metaPath = join(runDir, 'meta.json');
  const snapshot = join(runDir, 'preset.json');
  const meta = await readJson(metaPath);
  if (meta?.runId !== runId || typeof meta.presetId !== 'string' || typeof meta.projectRoot !== 'string'
    || !isAbsolute(meta.projectRoot) || !(meta.parent === null || (typeof meta.parent === 'string' && meta.parent))) {
    throw new CliError(`Invalid metadata for run ${runId}`);
  }
  const { presetId: presetIdValue, projectRoot, parent } = meta;
  if (self && self.labels?.[runLabel] === runId && self.labels?.[roleLabel]) {
    throw new CliError(`Only the parent (PO) or operator can ${isRefresh ? 'refresh' : 'fallback'} a role`);
  }
  if (self && parent && self.address !== parent) {
    throw new CliError(`Terminal ${self.address} is not the parent of run ${runId}`);
  }
  const preset = await readSnapshot(snapshot);
  const baseSpec = findRoleSpec(preset, targetRoleId);
  if (!baseSpec) throw new CliError(`Unknown role ${targetRoleId} in run ${runId}`);
  const inRunAll = allTerms.filter(t => t.labels?.[runLabel] === runId);
  const inRunLive = inRunAll.filter(t => t.state === 'live');
  const oldTerm = inRunLive.find(t => t.labels?.[roleLabel] === targetRoleId)
    ?? inRunAll.findLast(t => t.labels?.[roleLabel] === targetRoleId)
    ?? null;
  const expected = options['if-quota-at'];
  const stillExhausted = term => term?.address === expected && term.state === 'live'
    && ['blocked', 'error'].includes(term.status?.state) && quotaDetail(term.status);
  if (expected !== undefined && (!isLocal(expected) || meta.dynamicModels === false || !stillExhausted(oldTerm))) {
    return { skipped: 'No current quota failure at that address' };
  }
  const hasRecordedInstance = Boolean(oldTerm || meta.instanceCommands?.[targetRoleId] || (!meta.selectedRolesOnly && preset.roles.some(r => r.id === targetRoleId)));
  if (!hasRecordedInstance) {
    throw new CliError(`Role instance ${targetRoleId} has never been launched in run ${runId}`);
  }
  const currentCommand = meta.instanceCommands?.[targetRoleId] ?? baseSpec.command;
  const roleSpec = { ...baseSpec, id: targetRoleId, templateId: baseSpec.id, command: [...currentCommand] };
  const { routes, models } = await loadRouteCatalog();
  const extraCommands = [
    ...preset.roles.map(r => r.command),
    ...Object.values(meta.instanceCommands ?? {}),
  ].filter(c => Array.isArray(c) && c.length);
  const catalog = buildModelCatalog(routes, models, extraCommands);
  const currentIdn = extractCommandIdentity(roleSpec.command);
  const pool = meta.modelPool ?? { allowHarnesses: null, allowModels: null, exhaustedHarnesses: [], exhaustedModels: [] };
  const exhaustedHarnesses = new Set((pool.exhaustedHarnesses ?? []).map(normalizeHarness).filter(Boolean));
  const exhaustedModels = new Set((pool.exhaustedModels ?? []).filter(Boolean));
  if (!isRefresh) {
    const knownHarnesses = new Set(['claude', 'pi', 'agy', 'codex', ...Object.values(catalog).map(m => m.harness)]);
    if (options['exhausted-harness']) {
      for (const h of parseCsvSet(options['exhausted-harness'], normalizeHarness)) exhaustedHarnesses.add(h);
    }
    if (options.exhausted) {
      for (const item of parseCsvSet(options.exhausted)) {
        const nh = normalizeHarness(item);
        if (knownHarnesses.has(nh) && !findCatalogEntries(catalog, item).length) exhaustedHarnesses.add(nh);
        else exhaustedModels.add(item);
      }
    } else if (!options['exhausted-harness'] && !options.to) {
      if (currentIdn.model) exhaustedModels.add(modelKeyOf(currentIdn.harness, currentIdn.model));
      else if (currentIdn.harness) exhaustedHarnesses.add(currentIdn.harness);
    }
  }
  const routeSpec = roleSpec.route && Object.hasOwn(routes ?? {}, roleSpec.route) ? routes[roleSpec.route] : null;
  const enforceReadOnly = Boolean(currentIdn.hasReadOnlyFlag || routeSpec?.readOnly);
  const preferReadOnly = Boolean(enforceReadOnly || roleSpec.verify);
  let resolved;
  if (options.to) {
    const rawTo = String(options.to).trim();
    const colon = rawTo.lastIndexOf(':');
    const hasEffort = colon > 0 && EFFORT_ORDER.includes(rawTo.slice(colon + 1).toLowerCase());
    const modelRef = hasEffort ? rawTo.slice(0, colon) : rawTo;
    const reqEffort = hasEffort ? rawTo.slice(colon + 1).toLowerCase() : (currentIdn.effort ?? 'high');
    const matches = findCatalogEntries(catalog, modelRef);
    if (!matches.length) {
      throw new CliError(`Unknown target model ${modelRef}; available: ${Object.keys(catalog).sort().join(', ') || '(none)'}`);
    }
    const allowHSet = pool.allowHarnesses ? new Set(pool.allowHarnesses.map(normalizeHarness).filter(Boolean)) : null;
    const allowMSet = pool.allowModels ? new Set(pool.allowModels.filter(Boolean)) : null;
    const allowedMatches = options.force
      ? matches
      : matches.filter(def => isCandidateAllowed(def.harness, def.id, { allowHarnesses: allowHSet, allowModels: allowMSet }));
    if (!allowedMatches.length) {
      throw new CliError(`Target model ${modelRef} is outside run ${runId}'s allowed model pool; pass --force to override`);
    }
    const def = allowedMatches[0];
    const built = buildCommandFromModel(def, { effort: reqEffort, enforceReadOnly, preferReadOnly });
    if (!built) {
      throw new CliError(`Target model ${def.key} cannot preserve enforced read-only tool restrictions for ${targetRoleId}`);
    }
    resolved = {
      command: built.command,
      replaced: true,
      from: currentIdn,
      to: extractCommandIdentity(built.command),
      reason: isRefresh ? 'context-refresh-switch' : 'manual-fallback',
      note: isReportRole(roleSpec) && def.harness !== 'claude' ? 'Claude Artifact 미지원 · 마크다운 보고' : null,
    };
  } else if (isRefresh) {
    resolved = {
      command: [...roleSpec.command],
      replaced: false,
      from: currentIdn,
      to: currentIdn,
      reason: 'context-refresh',
      note: null,
    };
  } else {
    resolved = resolveRoleModel(roleSpec, {
      routes, models, extraCommands,
      allowHarnesses: pool.allowHarnesses ?? null,
      allowModels: pool.allowModels ?? null,
      excludeHarnesses: [...exhaustedHarnesses],
      excludeModels: [...exhaustedModels],
    });
    if (resolved.error || !resolved.replaced) {
      throw new CliError(`${resolved.error || `No fallback model available for ${targetRoleId}`} (exhausted harnesses: ${[...exhaustedHarnesses].join(', ') || 'none'}; exhausted models: ${[...exhaustedModels].join(', ') || 'none'})`);
    }
  }
  const inlineContext = typeof options.context === 'string' ? options.context.trim() : '';
  let contextFile = null;
  let fileContextText = '';
  if (isRefresh && options['context-file']) {
    contextFile = resolve(options['context-file']);
    const rawFile = await readBytes(contextFile, false);
    fileContextText = rawFile.toString('utf8').trim();
  }
  const curatedContext = [inlineContext, fileContextText].filter(Boolean).join('\n\n') || null;
  const skipResume = Boolean(isRefresh && options['no-resume']);
  const keepTail = isRefresh ? Boolean(options['keep-tail']) : true;
  const allEvents = await readAllEvents(runId);
  const slices = deriveSlices(allEvents, { hasParent: parent !== null });
  const activeSlices = skipResume
    ? []
    : slices.filter(s => s.owner === targetRoleId && !s.closed && ['active', 'fixing', 'needs-human', 'awaiting-po'].includes(s.phase));
  const queuedSlices = skipResume
    ? []
    : slices.filter(s => s.owner === targetRoleId && !s.closed && s.phase === 'queued');
  // Restore ALL unsubmitted reviews for this verifier regardless of whether another verifier already failed.
  const pendingReviews = !skipResume && roleSpec.verify
    ? slices.filter(s => !s.closed && s.round > 0 && s.verifiers.includes(targetRoleId) && !Object.hasOwn(s.verdicts ?? {}, targetRoleId))
    : [];
  const lastDirective = null;
  if (options['dry-run']) {
    return {
      runId, roleId: targetRoleId, mode, dryRun: true,
      oldAddress: oldTerm?.address ?? null,
      ...(Number.isInteger(oldTerm?.turn) ? { oldTurn: oldTerm.turn } : {}),
      from: currentIdn, to: resolved.to, command: resolved.command,
      reason: resolved.reason, ...(resolved.note ? { note: resolved.note } : {}),
      ...(isRefresh ? {
        curatedContext: Boolean(curatedContext),
        ...(contextFile ? { contextFile } : {}),
        keepTail,
      } : {
        exhaustedHarnesses: [...exhaustedHarnesses], exhaustedModels: [...exhaustedModels],
      }),
      resumedSlices: activeSlices.map(s => s.id),
      pendingReviews: pendingReviews.map(s => s.id),
    };
  }
  const locksDir = join(runDir, 'locks');
  const handoffsDir = join(runDir, 'handoffs');
  await Promise.all([mkdir(join(runDir, 'briefs'), { recursive: true }), mkdir(locksDir, { recursive: true }), mkdir(handoffsDir, { recursive: true })]);
  let result;
  await withFileLock(join(locksDir, `${targetRoleId}.lock`), async () => {
    const worktreePath = roleSpec.worktree ? join(runDir, 'worktrees', targetRoleId) : null;
    const roleCwd = oldTerm?.cwd || (worktreePath && await statFile(worktreePath) ? worktreePath : projectRoot);
    if (!await statFile(roleCwd)) throw new CliError(`Role working directory not found: ${roleCwd}`);
    const updatedRoleSpec = { ...roleSpec, command: resolved.command };
    const usedNames = new Set(inRunAll.map(t => t.name).filter(Boolean));
    const plan = {
      ...planTerminal(updatedRoleSpec, roleLabel, { runId, id: presetIdValue, projectRoot, parent, usedNames }, {
        cwd: roleCwd, worktree: worktreePath && roleCwd === worktreePath ? worktreePath : null, resolveCwd: projectRoot,
      }),
      sent: false,
      briefPath: join(runDir, 'briefs', `${targetRoleId}-${randomBytes(3).toString('hex')}.md`),
    };
    // Validate executable/plan BEFORE touching the running terminal so failures preserve the old session.
    if (plan.reason) throw new CliError(plan.reason);

    let handoffPath = null;
    if (keepTail && oldTerm?.address) {
      const screen = await hc(['read', oldTerm.address], { timeout: 3000 }).catch(() => '');
      if (screen && screen.trim()) {
        const tailLines = screen.split(/\r?\n/).filter(l => l.trim()).slice(-120).join('\n');
        if (tailLines) {
          handoffPath = join(handoffsDir, `${isRefresh ? 'refresh' : 'fallback'}-${targetRoleId}-${Date.now()}.txt`);
          await writeFile(handoffPath, `${tailLines}\n`, { mode: 0o600 });
        }
      }
    }
    const dirtyFiles = await exec('git', ['status', '--short'], { cwd: roleCwd })
      .then(r => r.stdout.split(/\r?\n/).map(l => l.trimEnd()).filter(Boolean))
      .then(all => all.length > 30 ? [...all.slice(0, 30), `… +${all.length - 30} more (git status --short)`] : all)
      .catch(() => []);
    const roleServers = inRunLive
      .filter(t => typeof t.labels?.[serverLabel] === 'string' && t.labels[serverLabel].endsWith(`-${targetRoleId}`))
      .map(t => ({
        id: t.labels[serverLabel],
        urls: [t.labels?.['hj.url']].filter(Boolean),
        cwd: t.cwd ?? roleCwd,
      }));
    const fromLabel = formatIdentityLabel(currentIdn);
    const toLabel = formatIdentityLabel(resolved.to);
    const reasonText = options.reason?.trim() || (isRefresh ? 'context refresh' : 'quota/limit fallback');
    const continuation = {
      mode, fromLabel, toLabel, reason: reasonText, note: resolved.note,
      curatedContext, contextFile,
      handoffPath, dirtyFiles, activeSlices, queuedSlices, pendingReviews, lastDirective,
    };
    const resumeSummary = activeSlices.length
      ? `Continue ${activeSlices.map(s => `${s.id} (${s.summary})`).join('; ')}`
      : pendingReviews.length
        ? `Complete pending review for ${pendingReviews.map(s => `${s.id} r${s.round} from ${s.owner}`).join('; ')}`
        : '';
    const bbRefresh = await readRunBlackboard(runId, { hasParent: parent !== null, persist: false }).catch(() => null);
    const bbRefreshViews = bbRefresh ? blackboardViews(bbRefresh.state) : { facts: [], waivers: [] };
    await writeBrief(updatedRoleSpec, plan, snapshot, overlayPath(projectRoot, presetIdValue), resumeSummary, parent, {
      projectRoot, roleServers, preset, continuation,
      facts: bbRefreshViews.facts, waivers: bbRefreshViews.waivers,
    });
    const refreshHsEnv = hindsightEnvForMode(resolveRoleHindsightMode(updatedRoleSpec, meta));
    if (Object.keys(refreshHsEnv).length) {
      plan.extraEnv = { ...(plan.extraEnv ?? {}), ...refreshHsEnv };
    }
    if (plan.worktree && !plan.extraEnv?.CARGO_TARGET_DIR && await projectHasCargo(projectRoot)) {
      plan.extraEnv = { ...worktreeCargoEnv(runDir, targetRoleId, true, plan.extraEnv), ...(plan.extraEnv ?? {}) };
    }

    // Stage the replacement terminal and verify readiness BEFORE terminating the old terminal.
    const stagingPlan = {
      ...plan,
      labels: { ...plan.labels, 'hc.team.fallback': `staging:${targetRoleId}` },
    };
    delete stagingPlan.labels[roleLabel];
    try {
      await prepareLaunchTelemetry(runDir, runId, stagingPlan);
      await spawnTerminal(stagingPlan, parent);
      plan.address = stagingPlan.address;
      await waitForRole(plan.address, plan.rawExe);
      if (expected) {
        const current = (await listTerminals(runId, { preferBroker: false })).find(t => t.labels?.[roleLabel] === targetRoleId);
        if (!stillExhausted(current) || current.turn !== oldTerm.turn) throw new CliError('Quota failure changed while staging replacement');
      }
    } catch (spawnErr) {
      if (stagingPlan.address) {
        await hc(['kill', stagingPlan.address]).catch(() => {});
        await hc(['rm', stagingPlan.address]).catch(() => {});
      }
      throw spawnErr;
    }

    // Replacement is live and ready — now terminate the old session cleanly (abort if live kill fails).
    if (oldTerm?.address) {
      if (oldTerm.state === 'live') {
        try {
          await hc(['kill', oldTerm.address]);
        } catch (killErr) {
          await hc(['kill', plan.address]).catch(() => {});
          await hc(['rm', plan.address]).catch(() => {});
          throw new CliError(`Could not terminate previous ${targetRoleId} (${oldTerm.address}); kept previous session and aborted ${mode}: ${messageOf(killErr)}`);
        }
      }
      await hc(['rm', oldTerm.address]).catch(() => {});
    }

    // Promote staging terminal to own hc.team.role=<targetRoleId>.
    await hc(['label', plan.address, `${roleLabel}=${targetRoleId}`, `hc.team.${isRefresh ? 'refresh' : 'fallback'}=active`]).catch(() => {});
    await delay(800);
    let kickoff;
    if (isRefresh) {
      const ctxPart = contextFile ? ` (and PO context ${contextFile})` : '';
      kickoff = resumeSummary
        ? `Read ${plan.briefPath}${ctxPart}${handoffPath ? ` (tail ${handoffPath})` : ''}. Clean context refresh (${reasonText}): ${oneLine(resumeSummary)} — follow the PO-curated context in your brief and inspect current workspace files before continuing.`
        : curatedContext
          ? `Read ${plan.briefPath}${ctxPart}. Clean context refresh (${reasonText}) with curated context from ${parent ? `parent (${parent})` : 'the operator'} — follow the brief and stand by for your next slice.`
          : `Read ${plan.briefPath}. Clean context refresh (${reasonText}). Stand by for fresh instructions from ${parent ? `parent (${parent})` : 'the operator'}.`;
    } else {
      kickoff = resumeSummary
        ? `Read ${plan.briefPath}${handoffPath ? ` (and previous session tail ${handoffPath})` : ''}. Model fallback from ${fromLabel} to ${toLabel}: ${oneLine(resumeSummary)} — inspect existing workspace changes and continue from where the previous session stopped.`
        : `Read ${plan.briefPath}. Model fallback from ${fromLabel} to ${toLabel}. Stand by for instructions from ${parent ? `parent (${parent})` : 'the operator'}.`;
    }
    Object.assign(plan, await deliver(plan.address, kickoff));
    if (plan.sent && (resumeSummary || (isRefresh && curatedContext))) {
      const rawLabel = resumeSummary || `context refresh: ${reasonText}`;
      const labelSummary = [...oneLine(rawLabel).replaceAll('|', '/')].slice(0, 120).join('');
      await hc(['label', plan.address, `${taskLabel}=parent|${mode}|${labelSummary}`]).catch(() => {});
    }

    // Commit per-instance command (and exhausted pool for fallback only) inside snapshot.lock.
    let updatedPreset = preset;
    let updatedMeta = meta;
    if (!isRefresh || resolved.replaced) {
      const updated = await updateRunStateUnderLock(runDir, locksDir, (latestPreset, latestMeta) => {
        const basePreset = latestPreset ?? preset;
        const baseMeta = latestMeta ?? meta;
        const nextPreset = updateSnapshotRoleCommand(basePreset, targetRoleId, resolved.command);
        const nextMeta = {
          ...baseMeta,
          instanceCommands: { ...(baseMeta.instanceCommands ?? {}), [targetRoleId]: [...resolved.command] },
          ...(!isRefresh ? {
            modelPool: mergeExhaustedPool(baseMeta.modelPool, {
              exhaustedHarnesses: [...exhaustedHarnesses],
              exhaustedModels: [...exhaustedModels],
            }),
          } : {}),
        };
        return { preset: nextPreset, meta: nextMeta, writePreset: nextPreset !== basePreset, writeMeta: true };
      });
      updatedPreset = updated.preset;
      updatedMeta = updated.meta;
    }

    await appendFile(join(runDir, 'events.jsonl'), `${JSON.stringify({
      ts: new Date().toISOString(), from: 'parent', to: targetRoleId, kind: mode,
      summary: isRefresh
        ? `${fromLabel === toLabel ? toLabel : `${fromLabel} -> ${toLabel}`} (${reasonText})`
        : `${fromLabel} -> ${toLabel} (${reasonText})`,
      fromModel: fromLabel, toModel: toLabel, reason: reasonText,
      ...(isRefresh ? { curatedContext: Boolean(curatedContext), ...(contextFile ? { contextFile } : {}) } : {}),
      ...(activeSlices.length ? { slices: activeSlices.map(s => s.id) } : {}),
      ...(pendingReviews.length ? { pendingReviews: pendingReviews.map(s => s.id) } : {}),
    })}\n`, { mode: 0o600 });
    const refreshedLive = await listTerminals().catch(() => []);
    const liveRolesMap = new Map();
    for (const t of refreshedLive.filter(t => t.labels?.[runLabel] === runId && t.labels?.[roleLabel])) {
      const rid = t.labels[roleLabel];
      const spec = findRoleSpec(updatedPreset, rid);
      const instCmd = updatedMeta?.instanceCommands?.[rid] ?? spec?.command;
      liveRolesMap.set(rid, { ...(spec ?? { id: rid, title: rid }), ...(instCmd ? { command: instCmd } : {}), id: rid, address: t.address, worktree: isRuntimeWorktree(spec, t.cwd, projectRoot, { runId, instanceId: rid }) });
    }
    liveRolesMap.set(targetRoleId, { ...updatedRoleSpec, address: plan.address, worktree: Boolean(plan.worktree) });
    const activeRoleList = [...liveRolesMap.values()];
    const otherPresetRoles = await listAllPresetRoles({
      excludePresetId: presetIdValue, currentPreset: updatedPreset, liveRoleIds: new Set(liveRolesMap.keys()),
      allTerminals: refreshedLive, projectRoot, runId,
    }).catch(() => []);
    const poGuide = await writePoGuide(runDir, {
      runId, preset: updatedPreset, activeRoles: activeRoleList,
      verifyRoles: activeRoleList.filter(r => r.verify),
      servers: [], otherPresetRoles,
      meta: updatedMeta,
    });
    result = {
      runId, roleId: targetRoleId, mode, oldAddress: oldTerm?.address ?? null,
      address: plan.address, name: plan.name, from: currentIdn, to: resolved.to, command: resolved.command,
      sent: plan.sent, started: plan.started, reason: plan.reason,
      ...(resolved.note ? { note: resolved.note } : {}),
      briefPath: plan.briefPath, handoffPath, poGuide,
      ...(isRefresh ? { curatedContext: Boolean(curatedContext), ...(contextFile ? { contextFile } : {}) } : {}),
      resumedSlices: activeSlices.map(s => s.id),
      pendingReviews: pendingReviews.map(s => s.id),
      ...(!isRefresh ? {
        exhaustedHarnesses: updatedMeta?.modelPool?.exhaustedHarnesses ?? [...exhaustedHarnesses],
        exhaustedModels: updatedMeta?.modelPool?.exhaustedModels ?? [...exhaustedModels],
      } : {}),
    };
  }, `${isRefresh ? 'Refresh' : 'Fallback'} for ${targetRoleId} is already in progress`);
  return result;
}

export async function fallbackRole(targetRoleId, options) {
  return replaceRoleSession(targetRoleId, options, { mode: 'fallback' });
}

export async function refreshRole(targetRoleId, options) {
  return replaceRoleSession(targetRoleId, options, { mode: 'refresh' });
}

export async function spawnRole(options) {
  const fromRef = options.from?.trim();
  const terminals = await listTerminals();
  const self = terminals.find(t => t.address === process.env.HC_TERMINAL_ID);
  let runId = options.run;
  if (runId !== undefined) {
    assertRunId(runId);
  } else {
    const runs = parentLiveRuns(terminals, self?.address);
    if (runs.length === 1) runId = runs[0];
    else if (runs.length > 1) throw new CliError(`Multiple live runs for parent (${runs.join(', ')}); pass --run <runId>`);
    else throw new CliError('Cannot infer run; pass --run <runId>');
  }
  const runDir = runPath(runId);
  const metaPath = join(runDir, 'meta.json');
  const snapshot = join(runDir, 'preset.json');
  const meta = await readJson(metaPath);
  if (meta?.runId !== runId || typeof meta.presetId !== 'string' || typeof meta.projectRoot !== 'string'
    || !isAbsolute(meta.projectRoot) || !(meta.parent === null || (typeof meta.parent === 'string' && meta.parent))) {
    throw new CliError(`Invalid metadata for run ${runId}`);
  }
  const { presetId: presetIdValue, projectRoot, parent } = meta;
  if (self && parent && self.address !== parent) {
    throw new CliError(`Terminal ${self.address} is not the parent of run ${runId}`);
  }
  if (meta.selectedRolesOnly && parent && process.env.HC_TERMINAL_ID === parent) {
    throw new CliError('Selected roles only; add roles explicitly from the Runs panel');
  }
  const preset = await readSnapshot(snapshot);
  const prior = terminals.filter(t => t.labels?.[runLabel] === runId);
  if (prior.some(t => t.labels?.[cwdLabel] !== projectRoot)) throw new CliError(`Run ${runId} is already in a different project`);

  const { routes } = await loadRoutes();
  let id, roleSpec, task;
  if (fromRef) {
    const dot = fromRef.indexOf('.');
    if (dot <= 0 || dot === fromRef.length - 1 || fromRef.indexOf('.', dot + 1) !== -1) {
      throw new CliError(`Invalid --from value: ${fromRef}; expected <presetId>.<roleId>`);
    }
    const sourcePresetId = fromRef.slice(0, dot);
    const sourceRoleId = fromRef.slice(dot + 1);
    assertPresetId(sourcePresetId);
    if (!isId(sourceRoleId, roleId)) throw new CliError(`Invalid source role ID: ${sourceRoleId}`);
    if (sourcePresetId === presetIdValue) {
      const taskFlag = options.task?.trim() ? ` --task "${oneLine(options.task.trim())}"` : '';
      throw new CliError(`Role ${sourceRoleId} belongs to current preset ${presetIdValue}; add it instead with: hj-team launch ${presetIdValue} --run ${runId} --roles ${sourceRoleId}${taskFlag} --json`);
    }
    const { preset: sourceAuthored } = await getPreset(sourcePresetId, projectRoot);
    const sourcePreset = resolveRoutes(sourceAuthored, routes);
    const sourceRole = sourcePreset.roles.find(r => r.id === sourceRoleId);
    if (!sourceRole) {
      const avail = sourcePreset.roles.map(r => r.id).join(', ') || '(none)';
      throw new CliError(`Unknown role ${sourceRoleId} in preset ${sourcePresetId}; available roles: ${avail}`);
    }
    if (sourceRole.routeError || !Array.isArray(sourceRole.command) || !sourceRole.command.length) {
      throw new CliError(sourceRole.routeError ?? `Role ${fromRef} has no resolvable command`);
    }
    id = options.id ?? sourceRole.id;
    if (!isId(id, roleId)) throw new CliError(`Invalid role ID: ${id}; must match ${roleId}`);
    const existingSpec = findRoleSpec(preset, id);
    if ((existingSpec && !existingSpec.adhoc) || prior.some(t => t.labels?.[roleLabel] === id)) {
      throw new CliError(`Role ID ${id} already exists in run ${runId}; pass --id <uniqueId> to import ${fromRef} alongside it`);
    }
    task = options.task?.trim() ?? '';
    const title = (options.title?.trim() || sourceRole.title);
    if (title.length > 60) throw new CliError('Role --title must be at most 60 characters');
    const owns = options.owns ? options.owns.split(',').map(s => s.trim()).filter(Boolean) : [...(sourceRole.owns ?? [])];
    const afterOpt = options.after !== undefined
      ? options.after.split(',').map(s => s.trim()).filter(Boolean)
      : [...(sourceRole.after ?? [])];
    const verify = Boolean(options.verify || sourceRole.verify);
    const readOnly = Boolean(options['read-only'] || verify || sourceRole.readOnly);
    roleSpec = {
      id,
      title,
      ...(sourceRole.route ? { route: sourceRole.route } : {}),
      command: [...sourceRole.command],
      default: false,
      readOnly,
      verify,
      scalable: false,
      worktree: Boolean(sourceRole.worktree),
      ownServer: false,
      adhoc: true,
      sourcePreset: sourcePresetId,
      sourceRole: sourceRole.id,
      skills: [...(sourceRole.skills ?? [])],
      tools: [...(sourceRole.tools ?? [])],
      owns,
      after: afterOpt,
      talksTo: [],
      checkpoints: [...(sourceRole.checkpoints ?? [])],
      instructions: sourceRole.instructions,
    };
  } else {
    id = options.id;
    if (!isId(id, roleId)) throw new CliError(`Invalid role ID: ${id ?? '(missing)'}; must match ${roleId}`);
    task = options.task?.trim();
    if (!task) throw new CliError('spawn requires a non-empty --task (or use --from <preset>.<role>)');
    const agent = options.agent?.trim();
    if (!agent) throw new CliError('spawn requires --agent <route> (or --from <preset>.<role>)');
    const title = (options.title?.trim() || id);
    if (title.length > 60) throw new CliError('Role --title must be at most 60 characters');
    if (!Object.hasOwn(routes, agent)) {
      const available = Object.keys(routes).sort().join(', ') || '(none)';
      throw new CliError(`Unknown route ${agent}; available routes: ${available}`);
    }
    const existingSpec = findRoleSpec(preset, id);
    if (existingSpec && !existingSpec.adhoc) {
      throw new CliError(`Role ${id} is defined in preset ${presetIdValue}; add it instead with: hj-team launch ${presetIdValue} --run ${runId} --roles ${id} --task "${oneLine(task)}" --json`);
    }
    if (prior.some(t => t.labels?.[roleLabel] === id)) {
      throw new CliError(`Role ${id} is already live in run ${runId}; send to it with: hj-team send ${id} "<summary>" --run ${runId} --kind handoff`);
    }
    const owns = options.owns ? options.owns.split(',').map(s => s.trim()).filter(Boolean) : [];
    const afterOpt = options.after !== undefined
      ? options.after.split(',').map(s => s.trim()).filter(Boolean)
      : [];
    const readOnly = Boolean(options['read-only'] || options.verify);
    const verify = Boolean(options.verify);
    roleSpec = {
      id,
      title,
      route: agent,
      command: [...routes[agent].command],
      default: false,
      readOnly,
      verify,
      scalable: false,
      worktree: false,
      ownServer: false,
      adhoc: true,
      skills: [],
      tools: [],
      owns,
      after: afterOpt,
      talksTo: [],
      checkpoints: [],
      instructions: verify
        ? `Ad-hoc verifier spawned by PO for run ${runId}. Verify each ready slice independently and reply via \`hj-team send <author> "<verdict>" --run ${runId} --slice <S#> --verdict pass|fail\`.`
        : `Ad-hoc specialist spawned by PO for run ${runId}. Complete the assigned task within your scope and report concise evidence via \`hj-team send parent "<summary>" --run ${runId} --kind result\`.`,
    };
  }

  // Inherit the run's active modelPool so spawned roles obey the same harness/model restrictions and exhausted set.
  const spawnPool = meta.modelPool ?? null;
  if (spawnPool && (spawnPool.allowHarnesses || spawnPool.allowModels || spawnPool.exhaustedHarnesses?.length || spawnPool.exhaustedModels?.length)) {
    const { routes: spawnRoutes, models: spawnModels } = await loadRouteCatalog();
    const poolRes = resolveRoleModel(roleSpec, {
      routes: spawnRoutes,
      models: spawnModels,
      extraCommands: [...preset.roles.map(r => r.command), roleSpec.command].filter(c => Array.isArray(c) && c.length),
      allowHarnesses: spawnPool.allowHarnesses ?? null,
      allowModels: spawnPool.allowModels ?? null,
      excludeHarnesses: spawnPool.exhaustedHarnesses?.length ? spawnPool.exhaustedHarnesses : null,
      excludeModels: spawnPool.exhaustedModels?.length ? spawnPool.exhaustedModels : null,
    });
    if (poolRes.error) throw new CliError(`No allowed fallback model for spawned role ${id}: ${poolRes.error}`);
    if (poolRes.replaced) roleSpec = { ...roleSpec, command: poolRes.command };
  }

  const usedNames = new Set(prior.map(t => t.name).filter(Boolean));
  const context = { runId, id: presetIdValue, projectRoot, parent, usedNames };
  const worktree = roleSpec.worktree ? join(runDir, 'worktrees', id) : null;
  const plan = {
    ...planTerminal(roleSpec, roleLabel, context, { cwd: worktree ?? projectRoot, worktree, resolveCwd: projectRoot }),
    sent: false,
    briefPath: join(runDir, 'briefs', `${id}-${randomBytes(3).toString('hex')}.md`),
  };
  if (options['dry-run']) {
    return {
      runId, presetId: presetIdValue, projectRoot, parent, runDir,
      role: {
        ...plan,
        ...(roleSpec.route ? { route: roleSpec.route } : {}),
        ...(roleSpec.sourcePreset ? { sourcePreset: roleSpec.sourcePreset, sourceRole: roleSpec.sourceRole } : {}),
        verify: roleSpec.verify,
        readOnly: roleSpec.readOnly,
        adhoc: true,
      },
    };
  }
  const locksDir = join(runDir, 'locks');
  await Promise.all([mkdir(join(runDir, 'briefs'), { recursive: true }), mkdir(locksDir, { recursive: true })]);
  if (plan.worktree && !plan.reason) {
    try { await ensureWorktree(projectRoot, runId, plan.id); } catch (error) { plan.reason = messageOf(error); }
  }
  const { preset: updatedPreset } = await updateRunStateUnderLock(runDir, locksDir, (latestPreset, latestMeta) => {
    const latest = latestPreset ?? preset;
    const conflict = findRoleSpec(latest, id);
    if (conflict && !conflict.adhoc) {
      throw new CliError(`Role ${id} is defined in preset ${presetIdValue}; add it instead with: hj-team launch ${presetIdValue} --run ${runId} --roles ${id} --task "${oneLine(task)}" --json`);
    }
    const nextRoles = [...latest.roles.filter(r => r.id !== id), roleSpec];
    const nextMeta = latestMeta
      ? { ...latestMeta, instanceCommands: { ...(latestMeta.instanceCommands ?? {}), [id]: [...roleSpec.command] } }
      : latestMeta;
    return { preset: { ...latest, roles: nextRoles }, meta: nextMeta, writePreset: true, writeMeta: Boolean(nextMeta) };
  });
  const { routes: launchRoutes, models: launchModels } = await loadRouteCatalog();
  await launchRolePlan(roleSpec, plan, { runId, presetId: presetIdValue, preset: updatedPreset, snapshot, meta, metaPath: join(runDir, 'meta.json'), routes: launchRoutes, models: launchModels, projectRoot, parent, task, locksDir });
  const snapIds = new Set(updatedPreset.roles.map(r => r.id));
  const effectiveAfter = effAfter(roleSpec, snapIds);
  const droppedAfter = (roleSpec.after ?? []).filter(x => !snapIds.has(x));
  // The new role joins the run's default workflow: rewrite PO.md and name its stage.
  const allLive = await listTerminals().catch(() => []);
  const activeRoles = new Map(allLive.filter(t => t.labels?.[runLabel] === runId && t.labels?.[roleLabel]).map(t => {
    const liveId = t.labels[roleLabel];
    const spec = findRoleSpec(updatedPreset, liveId);
    return [liveId, { ...(spec ?? { title: liveId }), id: liveId, address: t.address, worktree: isRuntimeWorktree(spec, t.cwd, projectRoot, { runId, instanceId: liveId }) }];
  }));
  if (plan.sent) activeRoles.set(id, { ...roleSpec, address: plan.address, worktree: Boolean(plan.worktree) });
  const activeList = [...activeRoles.values()];
  const poGuide = await writePoGuide(runDir, {
    runId, meta, preset: updatedPreset, activeRoles: activeList, verifyRoles: activeList.filter(r => r.verify), servers: [],
    otherPresetRoles: await listAllPresetRoles({
      excludePresetId: presetIdValue, currentPreset: updatedPreset, liveRoleIds: new Set(activeRoles.keys()),
      allTerminals: allLive, projectRoot, runId,
    }),
  });
  const workflow = runWorkflow(updatedPreset, new Set(activeRoles.keys()));
  const flowNote = workflowLines(workflow).map(line => line.slice(2)).join(' | ');
  const routeNote = roleSpec.verify
    ? (effectiveAfter.length
      ? `reviews ${effectiveAfter.join(', ')}`
      : `${droppedAfter.length ? `after [${droppedAfter.join(', ')}] not in run → ` : ''}reviews all writable roles`)
    : isReportRole(roleSpec)
      ? 'auto report: every finished slice now reaches it as a report slice'
      : effectiveAfter.length
        ? `auto-takes over after ${effectiveAfter.join(', ')}`
        : workflow.head ? `takes slices you split from the ${workflow.intake.join(' → ')} analysis` : 'takes PO slices';
  const from = fromRef ? ` from ${fromRef}` : '';
  const next = [
    roleSpec.verify
      ? `Imported/spawned ${id} (verify · ${routeNote})${from}. Next \`hj-team ready\` will fan out automatically.`
      : isReportRole(roleSpec)
        ? `Imported/spawned ${id} (${routeNote})${from}. Relay its report link; do not send it slices.`
        : `Imported/spawned ${id} (${routeNote})${from}. Send slices via \`hj-team send ${id} "<goal>" --accept "<observable check>"${workflow.head && !effectiveAfter.length ? ' --upstream S<n>' : ''} --run ${runId}\`.`,
    ...(flowNote ? [`Default workflow: ${flowNote}`] : []),
  ].join(' ');
  return {
    runId, presetId: presetIdValue, projectRoot, parent, runDir, poGuide,
    role: {
      id: plan.id, address: plan.address, name: plan.name, sent: plan.sent,
      started: plan.started, reason: plan.reason, briefPath: plan.briefPath,
      ...(roleSpec.route ? { route: roleSpec.route } : {}),
      ...(roleSpec.sourcePreset ? { sourcePreset: roleSpec.sourcePreset, sourceRole: roleSpec.sourceRole } : {}),
      ...(plan.worktree ? { worktree: plan.worktree } : {}),
      after: effectiveAfter,
      verify: roleSpec.verify,
      readOnly: roleSpec.readOnly,
      adhoc: true,
    },
    next,
  };
}

export async function tuneRun(runIdArg, options) {
  const runId = await resolveBoardRunId(runIdArg, options);
  const runDir = runPath(runId);
  const locksDir = join(runDir, 'locks');
  await mkdir(locksDir, { recursive: true });
  const changes = {};
  let presetUpdated = false;

  // Validate option values BEFORE acquiring snapshot.lock
  let poNotifyVal, peerDeliveryVal, hindsightVal, verifyWhenParsed, verifyStageParsed, worktreeParsed;
  if (options['po-notify'] !== undefined) {
    poNotifyVal = String(options['po-notify']).trim();
    if (!['all', 'digest', 'exceptions'].includes(poNotifyVal)) {
      throw new CliError(`Invalid --po-notify value: ${poNotifyVal}; expected all, digest, or exceptions`);
    }
  }
  if (options['peer-delivery'] !== undefined) {
    peerDeliveryVal = String(options['peer-delivery']).trim();
    if (!['direct', 'mailbox'].includes(peerDeliveryVal)) {
      throw new CliError(`Invalid --peer-delivery value: ${peerDeliveryVal}; expected direct or mailbox`);
    }
  }
  if (options['hindsight-workers'] !== undefined) {
    hindsightVal = String(options['hindsight-workers']).trim();
    if (!HINDSIGHT_MODES.has(hindsightVal)) {
      throw new CliError(`Invalid --hindsight-workers value: ${hindsightVal}; expected ${[...HINDSIGHT_MODES].join(', ')}`);
    }
  }
  if (options['verify-when'] !== undefined) {
    const raw = String(options['verify-when']);
    const colon = raw.indexOf(':');
    if (colon <= 0) throw new CliError('Invalid --verify-when format; expected <roleId>:<json>');
    const roleId = raw.slice(0, colon).trim();
    const specRaw = raw.slice(colon + 1).trim();
    let spec;
    try { spec = specRaw === 'null' ? null : JSON.parse(specRaw); } catch (e) {
      throw new CliError(`Invalid JSON in --verify-when: ${messageOf(e)}`);
    }
    verifyWhenParsed = { roleId, spec };
  }
  if (options['verify-stage'] !== undefined) {
    const raw = String(options['verify-stage']);
    const colon = raw.indexOf(':');
    if (colon <= 0) throw new CliError('Invalid --verify-stage format; expected <roleId>:<1|2>');
    const roleId = raw.slice(0, colon).trim();
    const stage = Number(raw.slice(colon + 1).trim());
    if (!Number.isInteger(stage) || stage < 1 || stage > 2) {
      throw new CliError(`Invalid --verify-stage level: ${raw}; expected 1 or 2`);
    }
    verifyStageParsed = { roleId, stage };
  }
  if (options.worktree !== undefined) {
    const raw = String(options.worktree);
    const colon = raw.indexOf(':');
    if (colon <= 0) throw new CliError('Invalid --worktree format; expected <roleId>:<true|false>');
    const roleId = raw.slice(0, colon).trim();
    const valStr = raw.slice(colon + 1).trim().toLowerCase();
    if (valStr !== 'true' && valStr !== 'false') {
      throw new CliError(`Invalid --worktree value: ${raw}; expected true or false`);
    }
    worktreeParsed = { roleId, enabled: valStr === 'true' };
  }

  // Serialize meta.json & preset.json updates under snapshot.lock so concurrent spawn/tune never lost-update!
  const { preset, meta: latestMeta } = await updateRunStateUnderLock(runDir, locksDir, (curPreset, curMeta) => {
    const nextMeta = { ...(curMeta ?? { runId }) };
    let nextPreset = curPreset ? { ...curPreset, roles: (curPreset.roles ?? []).map(r => ({ ...r })) } : null;
    let writeMeta = false;
    let writePreset = false;

    if (poNotifyVal !== undefined) { nextMeta.poNotify = poNotifyVal; changes.poNotify = poNotifyVal; writeMeta = true; }
    if (peerDeliveryVal !== undefined) { nextMeta.peerDelivery = peerDeliveryVal; changes.peerDelivery = peerDeliveryVal; writeMeta = true; }
    if (hindsightVal !== undefined) { nextMeta.hindsightWorkers = hindsightVal; changes.hindsightWorkers = hindsightVal; writeMeta = true; }
    if (verifyWhenParsed) {
      if (!nextPreset || !Array.isArray(nextPreset.roles)) throw new CliError(`Run #${runId} has no preset.json snapshot`);
      const role = nextPreset.roles.find(r => r.id === verifyWhenParsed.roleId);
      if (!role) throw new CliError(`Unknown role ${verifyWhenParsed.roleId} in run #${runId} preset.json`);
      if (verifyWhenParsed.spec === null) delete role.verifyWhen;
      else role.verifyWhen = verifyWhenParsed.spec;
      presetUpdated = true;
      writePreset = true;
      writeMeta = true;
      changes.verifyWhen = verifyWhenParsed;
    }
    if (verifyStageParsed) {
      if (!nextPreset || !Array.isArray(nextPreset.roles)) throw new CliError(`Run #${runId} has no preset.json snapshot`);
      const role = nextPreset.roles.find(r => r.id === verifyStageParsed.roleId);
      if (!role) throw new CliError(`Unknown role ${verifyStageParsed.roleId} in run #${runId} preset.json`);
      role.verifyStage = verifyStageParsed.stage;
      presetUpdated = true;
      writePreset = true;
      writeMeta = true;
      changes.verifyStage = verifyStageParsed;
    }
    if (worktreeParsed) {
      if (!nextPreset || !Array.isArray(nextPreset.roles)) throw new CliError(`Run #${runId} has no preset.json snapshot`);
      const role = nextPreset.roles.find(r => r.id === worktreeParsed.roleId);
      if (!role) throw new CliError(`Unknown role ${worktreeParsed.roleId} in run #${runId} preset.json`);
      role.worktree = worktreeParsed.enabled;
      presetUpdated = true;
      writePreset = true;
      writeMeta = true;
      changes.worktree = worktreeParsed;
    }
    return { preset: nextPreset, meta: nextMeta, writePreset, writeMeta };
  });
  const meta = latestMeta ?? { runId };

  if (Object.keys(changes).length) {
    await appendRunEvents(runId, [{
      ts: new Date().toISOString(),
      from: options.from ?? 'operator',
      to: 'board',
      kind: 'tune',
      summary: `Live tuned: ${Object.entries(changes).map(([k, v]) => `${k}=${typeof v === 'object' ? JSON.stringify(v) : v}`).join(', ')}`,
      changes,
    }], { hasParent: meta?.parent !== null });
  }

  let poGuideRefreshed = false;
  if (options['refresh-po-guide'] && preset) {
    const terminals = await listTerminals(runId).catch(() => []);
    const activeRoles = terminals
      .filter(t => t.labels?.[roleLabel] && !t.labels?.[serverLabel])
      .map(t => {
        const id = t.labels[roleLabel];
        const base = preset.roles.find(r => r.id === id) ?? preset.roles.find(r => id.startsWith(`${r.id}-`)) ?? { id, title: id };
        return { ...base, id, address: t.address, worktree: isRuntimeWorktree(base, t.cwd, meta?.projectRoot ?? t.labels?.[cwdLabel], { runId, instanceId: id }) };
      });
    if (activeRoles.length) {
      const verifyRoles = activeRoles.filter(r => r.verify);
      await writePoGuide(runDir, {
        runId,
        preset,
        activeRoles,
        verifyRoles,
        servers: [],
        meta,
      });
      poGuideRefreshed = true;
    }
  }

  return { runId, changes, presetUpdated, poGuideRefreshed, meta: { poNotify: meta.poNotify ?? 'all', peerDelivery: meta.peerDelivery ?? 'direct', hindsightWorkers: meta.hindsightWorkers ?? 'inherit' } };
}

export async function stop(runId, { force = false } = {}) {
  assertRunId(runId);
  const journal = join(runPath(runId), 'stopping.json');
  const recorded = await readJson(journal, true);
  if (recorded !== undefined && (!Array.isArray(recorded) || !recorded.every(isLocal))) {
    throw new CliError(`Invalid stop journal for run ${runId}`);
  }
  const terminals = await listTerminals(undefined, { includeFinished: true });
  const live = new Map(terminals.filter(t => t.state === 'live').map(t => [t.address, t]));
  const targets = terminals.filter(t => t.labels?.[runLabel] === runId
    || (t.state === 'finished' && recorded?.includes(t.address)));
  if (!force) {
    const killing = new Set(targets.filter(t => t.state === 'live').map(t => t.address));
    const descendants = [...live.values()].filter(t => {
      if (killing.has(t.address)) return false;
      const seen = new Set([t.address]);
      for (let parent = t.parent; parent && !seen.has(parent); parent = live.get(parent)?.parent) {
        if (killing.has(parent)) return true;
        seen.add(parent);
      }
      return false;
    });
    if (descendants.length) {
      const impacted = descendants.map(t => t.labels?.[runLabel] ? `${t.labels[runLabel]}/${t.address}` : t.address);
      throw new CliError(`Stopping run ${runId} would also end descendants: ${impacted.join(', ')}; pass --force to proceed`);
    }
  }
  if (targets.length) await atomicWrite(journal, pretty(targets.map(t => t.address)), { replace: true });
  const rows = await Promise.all(targets.map(async ({ address, state }) => {
    const killError = state === 'live' ? await hc(['kill', address]).then(() => null, error => messageOf(error)) : null;
    try {
      await hc(['rm', address]);
      return { address, stillLive: false };
    } catch (error) {
      return { address, stillLive: state === 'live' && killError !== null, reason: killError ?? messageOf(error) };
    }
  }));
  const stopped = rows.filter(row => !row.reason).map(row => row.address);
  const failed = rows.filter(row => row.reason);
  const anyStillLive = rows.some(row => row.stillLive);
  // P1-8: reclaim multi-GB Cargo target cache whenever no live terminals remain, even if `hc rm` failed on a finished terminal.
  if (!anyStillLive) {
    await rm(join(runPath(runId), 'cargo-target'), { recursive: true, force: true }).catch(() => {});
  }
  if (failed.length) throw new CliError(`Could not stop ${failed.map(row => row.address).join(', ')}; stopped ${stopped.join(', ') || 'none'}`,
    failed.map(row => ({ path: pointer('/terminals', row.address), message: row.reason })));
  await unlink(journal).catch(error => { if (error.code !== 'ENOENT') throw error; });
  const meta = await readJson(join(runPath(runId), 'meta.json'), true).catch(() => null);
  const wtCleanup = await cleanupRunWorktrees(runId, meta?.projectRoot ?? null).catch(() => ({ cleaned: [], leftover: [] }));
  return {
    runId,
    stopped,
    ...(wtCleanup.cleaned.length ? { cleanedWorktrees: wtCleanup.cleaned } : {}),
    ...(wtCleanup.leftover.length ? { leftoverWorktrees: wtCleanup.leftover } : {}),
  };
}
