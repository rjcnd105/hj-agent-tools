import { randomBytes } from 'node:crypto';
import { mkdir, readdir } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import {
  CliError, assertRunId, exec, expandHome, getRoot, humanIdPattern, messageOf, oneLine,
  readJson, roleLabel, runIdPattern, runLabel, runPath, runsDir, sha256, statFile,
} from './core.mjs';
import { readSnapshot } from './presets.mjs';
import {
  buildHumanNeedRecord, decisionRoutingFor, deriveHumanItems, humanHold, parseImportance, syncDecisionsMarkdown,
} from './projections.mjs';
import {
  appendRunEvents, deliver, isAgent, listTerminals, readAllEvents, resolveRunContextForEvent, withFileLock,
} from './runtime.mjs';
import { findRoleSpec } from './workflow.mjs';
import {
  CLAIM_MS, deliveryRecords, deliveryStatus, humanCard, recipientOf, recommendation, revision, sameRecipient,
} from './human-cards.mjs';
import { listCards } from './human-index.mjs';

const reasons = ['preference', 'scope', 'authority', 'irreversible', 'access'];

async function context(options) {
  if (options.standalone && options.run && options.run !== 'inbox') throw new CliError('Use --standalone or --run, not both');
  const ctx = await resolveRunContextForEvent(options.standalone ? { run: 'inbox' } : options, { allowInbox: true });
  const { self, runId, runParent, terminals } = ctx;
  if (self?.labels?.[roleLabel] && !ctx.selfIsRole) {
    throw new CliError('Role belongs to a different run. Only the human operator or parent can manage its questions');
  }
  if (runId !== 'inbox' && isAgent(self) && !ctx.selfIsRole && !ctx.selfIsParent) {
    throw new CliError('Agent is not the parent or a role of this run');
  }
  if (ctx.selfIsRole) ctx.from = self.labels[roleLabel];
  else if (ctx.selfIsParent) ctx.from = 'parent';
  const terminal = runId === 'inbox' ? self : terminals.find(t => t.address === runParent);
  ctx.recipient = recipientOf(terminal);
  ctx.session = await humanSession(self);
  return ctx;
}

export async function humanSession(self) {
  // The Rust MCP invokes a fresh Node child per call. Without a Herdr
  // terminal use the persistent server's identity, never a shared "agent".
  const stamp = recipientOf(self);
  const sessionId = process.env.PI_SESSION_ID || process.env.CLAUDE_SESSION_ID || process.env.CODEX_THREAD_ID;
  const pid = Number(process.env.HC_TEAM_MCP_PID || process.ppid);
  const start = !stamp && !sessionId
    ? await exec('ps', ['-p', String(pid), '-o', 'lstart=']).then(r => r.stdout.trim()).catch(() => null)
    : null;
  return sha256(JSON.stringify([process.env.HC_TERMINAL_ID || null, stamp?.created_ms,
    sessionId || (stamp ? null : [pid, start])]));
}

function requireOperator(ctx) {
  if (ctx.selfIsRole || (isAgent(ctx.self) && !ctx.selfIsParent)) {
    throw new CliError('Only the human operator or parent (PO) can resolve or dismiss human action items');
  }
}

async function locked({ runDir, runId }, fn) {
  const locks = join(runDir, 'locks');
  await mkdir(locks, { recursive: true });
  return withFileLock(join(locks, 'events.lock'), async () => {
    const events = await readAllEvents(runId);
    return fn(events, deriveHumanItems(events));
  }, 'Run event log is busy', { waitMs: 5000 });
}

async function append(ctx, events, event) {
  await appendRunEvents(ctx.runId, event, { hasParent: ctx.runParent != null });
  events.push(event);
  const item = deriveHumanItems(events).find(i => i.id === event.humanId);
  let logPath;
  if (!item.link && item.category === 'decision' && ctx.runId !== 'inbox' && event.kind !== 'human-delivery') {
    logPath = await syncDecisionsMarkdown(ctx.runDir, events, { runId: ctx.runId, presetId: ctx.meta?.presetId })
      .catch(err => process.stderr.write(`Warning: failed to update decisions.md: ${oneLine(messageOf(err))}\n`));
  }
  return { item, logPath };
}

function pending(event, options, existing) {
  const reason = options.reason ?? existing?.reason;
  if (reason != null && !reasons.includes(reason)) throw new CliError('Invalid --reason');
  const mode = options['while-pending'] ?? 'hold';
  if (!['hold', 'proceed'].includes(mode)) throw new CliError('Invalid --while-pending');
  event.reason = reason ?? null;
  event.whilePending = mode;
  event.proceedWith = null;
  Object.assign(event, humanHold(existing, event));
  if (event.whilePending === 'proceed') {
    const effective = { ...existing, ...event };
    const id = options['proceed-with'] ?? recommendation(effective)?.id;
    if (event.category === 'decision' || existing?.category === 'decision' || id) {
      const option = effective.options?.find(o => o.id === id);
      if (!option) throw new CliError('proceed requires a valid --proceed-with or --recommend option ID');
      event.proceedWith = option.id;
    }
  }
}

export async function humanAdd(summaryText, options) {
  const ctx = await context(options);
  const { runId, runDir, terminals, runParent, from } = ctx;
  const report = options.report;
  if (report != null && !/^[\w-]+(?:#[\w-]+)?$/.test(report)) throw new CliError('Invalid --report');
  const link = report?.includes('#') ? 'ade:' + report.replace('#', ':') : null;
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
    : (imp !== null || options.reason || link ? 'decision' : 'other');
  if (!options.reason && effectiveCat === 'decision' && imp !== null && imp < routing.userMin) {
    const ownerHint = routing.hasAdvisor && imp >= routing.advisorMin
      ? 'routing to `advisor`'
      : (from === 'parent' ? 'handling directly as PO' : 'escalating to PO via `hc-team send parent --kind ask`');
    process.stderr.write(`Warning: importance ${imp} is below the user threshold (${routing.userMin}–10 ${routing.hasAdvisor ? 'with advisor' : 'without advisor'}); consider ${ownerHint} and logging via \`hc-team decision log\`.\n`);
  }
  if (options.nativeScope && (!recipientOf(ctx.self) || ctx.self.state !== 'live' || !ctx.recipient)) {
    throw new CliError('No live sender or reply address for this question');
  }
  const { item, merged, logPath } = await locked(ctx, async (events, items) => {
    const question = summaryText.trim().normalize('NFC').replace(/\s+/g, ' ').toLowerCase();
    if (!question) throw new CliError('Human action summary must not be empty');
    const key = options.nativeScope
      ? 'native:' + sha256(JSON.stringify([ctx.session, options.nativeScope, question, options.options]))
      : options.key?.trim() || 'question:' + sha256(JSON.stringify([ctx.session, link || question]));
    if (options.nativeScope) {
      // Retrying after an answer (including a lost hook response) must not reopen the gate.
      const prior = items.findLast(i => i.session === ctx.session && i.dedupeKey === key);
      if (prior && !prior.dismissed && (!prior.resolved || !deliveryStatus(events, prior.deliveryId).applied)) {
        return { item: prior, merged: true };
      }
    }
    const built = buildHumanNeedRecord(items, {
      summary: link ?? summaryText, category: effectiveCat, importance: imp, slice: options.slice, key, from,
      ...(!link ? {
        context: options.context, options: options.options, recommend: options.recommend, resume: options.resume,
        resumeFile, action: options.action, impact: options.impact, url: options.url, artifact: options.artifact,
      } : {}),
    });
    const { event, merged } = built;
    if (options.nativeScope) event.nativeScope = options.nativeScope;
    const existing = merged && items.find(i => i.id === event.humanId);
    if (existing && (existing.session ? existing.session !== ctx.session : existing.from !== from)) {
      throw new CliError('Question already belongs to a different session');
    }
    if (existing && (existing.link ?? null) !== link) throw new CliError('Cannot change a decision pointer');
    if (link) {
      event.link = link;
      delete event.summary;
    } else {
      if (report) event.report = report;
      if (options.why) event.why = options.why;
      pending(event, options, existing);
      if (new Set(event.options?.map(o => o.id.toLowerCase())).size !== (event.options?.length ?? 0)) {
        throw new CliError('Duplicate option ID');
      }
    }
    // Legacy --human events had no session. Bind only on a same-role merge,
    // without retargeting an answer when the parent address has been reused.
    if (!existing?.session) Object.assign(event, {
      session: ctx.session, recipient: existing?.recipient ?? ctx.recipient, parent: runParent,
      projectRoot: ctx.meta?.projectRoot ?? process.cwd(),
    });
    // Retrying the same request after a timeout must not add a second event.
    if (existing) {
      const previous = events.findLast(e => e.kind === 'human-need' && e.humanId === event.humanId);
      if (previous && Object.entries(event).every(([key, value]) =>
        key === 'ts' || JSON.stringify(previous[key]) === JSON.stringify(value))) return { item: existing, merged };
    }
    return { ...await append(ctx, events, event), merged };
  });
  const created = { runId, ...item, while_pending: item.whilePending ?? 'hold', proceed_with: item.proceedWith ?? null };
  let parentNotified = false;
  if (!merged && from !== 'parent' && runParent && isAgent(terminals.find(t => t.address === runParent))) {
    const note = `[human ${item.id} · ${item.category} ← ${from}] ${oneLine(item.summary || item.link)}`
      + (item.link ? ' (answer only in the linked ADE report)'
        : ` (dismiss if obsolete: hc-team human resolve ${item.id} --dismiss --run ${runId})`);
    await deliver(runParent, note).then(() => { parentNotified = true; }).catch(() => {});
  }
  return { ...created, merged, parentNotified, ...(logPath ? { logPath } : {}) };
}

function requireItem(items, id) {
  const item = items.find(i => i.id === id);
  if (!item) throw new CliError(`Unknown human item ${id}`);
  return item;
}

async function resolveLocked(ctx, events, target, noteText, options) {
  const { runId } = ctx;
  const humanId = target.id;
  if (options.rev != null && options.rev !== revision(target)) throw new CliError('stale decision');
  if (target.link && !options.withdraw) throw new CliError('Answer this pointer with ade decision answer ' + target.link.slice(4));
  if (options.replace != null && (!target.deliveryId || target.deliveryId !== options.replace)) {
    throw new CliError('stale decision: --replace must match current delivery_id');
  }
  if (options.via != null && options.via !== 'agent') throw new CliError('Invalid --via');
  if (target.resolved && !options.replace) return { item: target, already: true, alreadyResolved: true };
  const dismissed = Boolean(options.dismiss);
  const choice = options.choice?.trim();
  const matched = choice && target.options.find(o => o.id.toLowerCase() === choice.toLowerCase());
  if (choice && target.options.length && !matched) throw new CliError(`Invalid --choice ${choice} for ${humanId}`);
  const summary = noteText?.trim() || (matched ? `${matched.id}: ${matched.label}` : choice ? 'Selected ' + choice : dismissed ? 'dismissed' : 'resolved by user');
  const n = events.filter(e => e.kind === 'human-resolve' && e.humanId === humanId).length + 1;
  const event = {
    ts: new Date().toISOString(), kind: 'human-resolve', humanId, to: 'parent',
    from: options.withdraw ? ctx.from : options.from ?? (ctx.selfIsParent ? 'parent' : 'human'),
    ...(dismissed ? { dismissed: true } : {}),
    ...(choice ? { choice: matched?.id ?? choice } : {}),
    ...(options.replace ? { replaces: options.replace } : {}),
    ...(options.via ? { viaAgent: true } : {}),
    ...(!target.link ? { deliveryId: `${runId}.${humanId}-${n}`, trackApplication: true } : {}),
    summary,
  };
  const { item } = await append(ctx, events, event);
  return { item, already: false };
}

export async function humanResolve(id, noteText, options) {
  if (!humanIdPattern.test(id)) throw new CliError('Invalid human item ID: ' + id);
  const ctx = await context(options);
  const ownChatAnswer = ctx.runId === 'inbox' && options.via === 'agent';
  if (!ownChatAnswer || options.dismiss || options.from) requireOperator(ctx);
  if (options.from && !['human', 'parent'].includes(options.from)) throw new CliError('Expected --from human|parent');
  const result = await locked(ctx, async (events, items) => {
    const item = requireItem(items, id);
    if (ownChatAnswer && item.session !== ctx.session) throw new CliError('Not your question');
    const resolved = await resolveLocked(ctx, events, item, noteText, options);
    const { answer, state } = humanCard(ctx.runId, ctx.meta, resolved.item, deliveryRecords(events));
    return { ...resolved, runId: ctx.runId, answer, state, delivery_id: answer.delivery_id };
  });
  const receipt = (options['notify-parent'] && !result.already &&
    result.answer.delivery?.state === 'unclaimed' && await notify(ctx, result.item));
  const parentNotified = receipt?.state === 'delivered';
  if (receipt) result.answer.delivery = receipt;
  if (parentNotified) result.state = 'done';
  return { ...result, parentNotified };
}

export async function humanList(options) {
  if (options.cards) return listCards(options);
  const scanAcrossRuns = Boolean(options['all-runs'] || options.cwd) && !options.run;
  if (!scanAcrossRuns) {
    try {
      const { runId, meta } = options.run === 'inbox' ? { runId: 'inbox' } : await resolveRunContextForEvent(options, { allowHumanFrom: true });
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
  for (const rid of [...dirs, 'inbox']) {
    const meta = rid === 'inbox' ? {} : await readJson(join(runPath(rid), 'meta.json'), true).catch(() => null);
    if (!meta) continue;
    if (rid !== 'inbox' && filterRoot && meta.projectRoot !== filterRoot) continue;
    const allEvents = await readAllEvents(rid);
    const derived = deriveHumanItems(allEvents);
    for (const item of derived) {
      if (filterRoot && rid === 'inbox' && item.projectRoot !== filterRoot) continue;
      if (item.resolved) resolvedCount++;
      else openCount++;
      if (options.all || !item.resolved) {
        items.push({
          ...item,
          runId: rid,
          presetId: meta.presetId ?? null,
          projectRoot: item.projectRoot ?? meta.projectRoot ?? null,
          parent: meta.parent ?? null,
          live: liveRunIds.has(rid),
        });
      }
    }
  }
  return { ...(filterRoot ? { projectRoot: filterRoot } : {}), openCount, resolvedCount, items };
}

function agentMessage(resolvedItem, alternate = false) {
  const { id: humanId, deliveryId, resolution: effectiveSummary } = resolvedItem;
  const chosenOpt = resolvedItem.choice && Array.isArray(resolvedItem.options)
    ? resolvedItem.options.find(o => o.id.toLowerCase() === String(resolvedItem.choice).toLowerCase())
    : null;
  const decisionText = chosenOpt
    ? `[${chosenOpt.id}] ${chosenOpt.label}${effectiveSummary && effectiveSummary !== `${chosenOpt.id}: ${chosenOpt.label}` && effectiveSummary !== chosenOpt.label ? ` — ${oneLine(effectiveSummary)}` : ''}`
    : resolvedItem.choice
      ? `[${resolvedItem.choice}] ${oneLine(effectiveSummary)}`
      : oneLine(effectiveSummary);
  const noteLines = [
    `Decision: ${deliveryId} (ignore if already handled)`,
    ...(resolvedItem.replaces ? ['Replaces decision ' + resolvedItem.replaces] : []),
    ...(alternate ? ['Original requester: ' + resolvedItem.from] : []),
    `[human ${humanId} decided · ${resolvedItem.category}${resolvedItem.slice ? ` · ${resolvedItem.slice}` : ''}] ${oneLine(resolvedItem.summary)}`,
    `- User decision: ${decisionText}`,
    ...(chosenOpt?.next ? ['- Next: ' + oneLine(chosenOpt.next)] : []),
    ...(chosenOpt?.cost ? ['- Cost: ' + oneLine(chosenOpt.cost)] : []),
    ...(resolvedItem.context ? [`- Original context: ${oneLine(resolvedItem.context)}`] : []),
    ...(resolvedItem.impact ? [`- Deferred scope/impact: ${oneLine(resolvedItem.impact)}`] : []),
    ...(resolvedItem.resume ? [`- Resume packet: ${oneLine(resolvedItem.resume)}`] : []),
    ...(resolvedItem.resumeFile ? [`- Resume file: ${resolvedItem.resumeFile}`] : []),
    ...(resolvedItem.artifact ? [`- Artifact: ${resolvedItem.artifact}`] : []),
    ...(resolvedItem.url ? [`- URL: ${resolvedItem.url}`] : []),
    `→ Check current work before acting; never repeat an action already performed.`,
    ...(!alternate ? [`After implementing the decision, call team_human action=applied id=${deliveryId}.`] : []),
  ];
  return noteLines.join('\n');
}

function parseId(id, delivery = false) {
  const match = (delivery ? /^([a-z0-9]{6}|inbox)\.(H[1-9]\d*)-[1-9]\d*$/ : /^([a-z0-9]{6}|inbox)\.(H[1-9]\d*)$/).exec(id);
  if (!match) throw new CliError('Invalid human ID: ' + id);
  return { run: match[1], humanId: match[2] };
}

function parseRecipient(raw) {
  if (raw == null) return null;
  const { address, created_ms, machine = null } = JSON.parse(raw);
  if (typeof address !== 'string' || !address.trim() || !Number.isSafeInteger(created_ms) || created_ms < 0 ||
      (machine != null && typeof machine !== 'string')) throw new CliError('Invalid --recipient');
  return { address, machine, created_ms };
}

function deliveryEvent(humanId, deliveryId, op) {
  return { ts: new Date().toISOString(), kind: 'human-delivery', humanId, deliveryId, op };
}

async function updateDelivery(ctx, op, id, humanId, options) {
  return locked(ctx, async events => {
    const r = deliveryStatus(events, id);
    if (!r.comment.exists) throw new CliError('Unknown delivery: ' + id);
    const e = deliveryEvent(humanId, id, op);
    if (options['expected-token'] != null) {
      if (op !== 'claim') throw new CliError('--expected-token is only valid for claim');
      if (!r.token || r.token !== options['expected-token']) throw new CliError('comment claim token no longer matches: ' + id);
    }
    if (op === 'claim') {
      if (r.comment.resolved || ['sent', 'delivered'].includes(r.state)) throw new CliError('comment already sent: ' + id);
      if (r.state === 'claimed' && r.age_ms <= CLAIM_MS) throw new CliError('comment already claimed: ' + id);
      if (options.route && !['hc-send', 'notice-file'].includes(options.route)) throw new CliError('Invalid --route');
      e.token = randomBytes(16).toString('hex');
      e.route = options.route ?? null;
      e.recipient = parseRecipient(options.recipient);
    } else {
      if (!['refresh', 'release', 'sent', 'delivered'].includes(op)) throw new CliError('Invalid delivery operation');
      if (!r.token) throw new CliError('comment has no claim: ' + id);
      if (!options.token) throw new CliError('--token is required');
      if (r.token !== options.token) throw new CliError('comment claim token no longer matches: ' + id);
      if (['sent', 'delivered'].includes(op) && (r.state === op || r.state === 'delivered')) return r;
      if (op === 'delivered' && r.state !== 'sent') throw new CliError('comment not sent: ' + id);
      if (op !== 'delivered' && r.state !== 'claimed') throw new CliError('comment already sent: ' + id);
      if (op !== 'release' && r.comment.resolved) throw new CliError('comment already sent: ' + id);
    }
    await appendRunEvents(ctx.runId, e, { hasParent: ctx.runParent != null });
    return deliveryStatus([...events, e], id);
  });
}

export async function humanDeliver(op, id, options) {
  const { run, humanId } = parseId(id, true);
  if (op === 'status') return deliveryStatus(await readAllEvents(run), id);
  const ctx = await context({ run });
  requireOperator(ctx);
  return updateDelivery(ctx, op, id, humanId, options);
}

export async function humanShow(id, options) {
  const { run, humanId } = parseId(id, true);
  const item = requireItem(deriveHumanItems(await readAllEvents(run)), humanId);
  if (item.deliveryId !== id || item.dismissed) throw new CliError('No active answer: ' + id);
  return agentMessage(item, options['alternate-recipient']);
}

async function notify(ctx, item) {
  const recipient = item.recipient;
  if (!recipient || ctx.self?.address === recipient.address) return false;
  const update = (op, options) => updateDelivery(ctx, op, item.deliveryId, item.id, options);
  let receipt;
  let release = true;
  try {
    receipt = await update('claim', { route: 'hc-send', recipient: JSON.stringify(recipient) });
    const { token } = receipt;
    const terms = await listTerminals(undefined, { preferBroker: false });
    const target = terms.find(t => t.address === recipient.address && t.created_ms === recipient.created_ms &&
      (t.machine ?? null) === recipient.machine);
    if (target?.state !== 'live' || (target.status?.state ?? target.status) !== 'idle') return false;
    const current = deliveryStatus(await readAllEvents(ctx.runId), item.deliveryId);
    if (current.comment.resolved || current.token !== token) return false;
    const message = agentMessage(item);
    // A timeout, disconnect or malformed reply can follow a successful paste.
    // Keep the lease unless hc explicitly refused before submission.
    release = false;
    await deliver(target.address, message, { idleOnly: true });
    receipt = await update('sent', { token });
    return await update('delivered', { token });
  } catch (error) {
    if (error.refusedBeforeSend) release = true;
    process.stderr.write('Warning: parent delivery: ' + oneLine(messageOf(error)) + '\n');
    return release ? false : receipt;
  } finally {
    if (receipt && release) await update('release', { token: receipt.token }).catch(error =>
      process.stderr.write('Warning: claim release: ' + oneLine(messageOf(error)) + '\n'));
  }
}

export async function humanMirror(pairs) {
  const mirrored = [];
  for (const pair of pairs) {
    const [id, receipt, extra] = pair.split('=');
    const { run, humanId } = parseId(id);
    const ctx = await context({ run });
    requireOperator(ctx);
    await locked(ctx, async (events, items) => {
      const item = requireItem(items, humanId);
      if (!item.link || extra != null || !/^[\w-]+\.[\w-]+$/.test(receipt) ||
          receipt.split('.')[0] !== item.link.split(':')[1]) throw new CliError('Invalid decision pointer: ' + pair);
      if (!item.resolved) await append(ctx, events, {
        kind: 'human-resolve', humanId, ts: new Date().toISOString(), from: 'ade', mirror: receipt,
      });
      mirrored.push(id);
    });
  }
  return { mirrored };
}

export async function adeDecision(...command) {
  const homePath = path => resolve(homedir(), expandHome(path.trim()));
  const dir = homePath(process.env.HERDR_MOD_HJ_ARTIFACTS_DIR?.trim() || '~/.herdr/hj-artifacts');
  const config = await readJson(join(dir, 'config.json'), true);
  const local = homePath('~/.local/bin/ade');
  const bin = process.env.ADE_BIN?.trim();
  const cli = bin ? expandHome(bin) : config?.cli?.trim() ? homePath(config.cli)
    : await statFile(local) ? local : 'ade';
  const envStore = process.env.ADE_STORE?.trim();
  const store = envStore ? expandHome(envStore) : config?.store?.trim() ? homePath(config.store) : null;
  // ADE verifies the caller against the delivery recipient. Reading someone
  // else's answer must neither suppress their notification nor resolve a pin.
  const args = store ? ['--store', store] : [];
  const { stdout } = await exec(cli, [...args, 'decision', ...command, '--json'], { timeout: 5000 });
  return JSON.parse(stdout);
}

function toolItem(ctx, item, records) {
  return { id: ctx.runId + '.' + item.id, ...humanCard(ctx.runId, ctx.meta, item, records) };
}

export async function teamHuman(args) {
  const { action, runId: run, id, note } = args;
  if (run != null && run !== 'inbox') assertRunId(run);
  if (action === 'ask') {
    if (!args.question?.trim()) throw new CliError('question is required');
    const item = await humanAdd(args.question, {
      run, category: args.category ?? 'decision', context: args.context, options: args.options,
      recommend: args.recommend, why: args.why, reason: args.reason, 'while-pending': args.whilePending,
      'proceed-with': args.proceedWith, slice: args.slice, report: args.report, url: args.url,
      resume: args.resume, key: args.key, importance: args.importance,
    });
    return {
      ...toolItem({ runId: item.runId }, item, new Map()), merged: item.merged,
      next: 'Do not wait in chat. Continue independent work; respect while_pending for this choice.',
    };
  }
  if (action === 'list') {
    const ctx = await context({ run });
    const events = await readAllEvents(ctx.runId);
    const records = deliveryRecords(events);
    return { items: deriveHumanItems(events).filter(i => i.session === ctx.session).map(i => toolItem(ctx, i, records)) };
  }
  if (!['get', 'withdraw', 'applied'].includes(action)) throw new CliError('Invalid team_human action');
  const parsed = parseId(id, action === 'applied');
  if (run != null && run !== parsed.run) throw new CliError('Mismatched runId');
  const ctx = await context(parsed);
  const response = await locked(ctx, async (events, items) => {
    let item = requireItem(items, parsed.humanId);
    // A role asks, but delivery is routed to the PO. Only the original PO
    // terminal may record application on its behalf, never get or withdraw.
    const po = action === 'applied' && ctx.selfIsParent && item.from !== 'parent' &&
      sameRecipient(item.recipient, recipientOf(ctx.self));
    if (item.session !== ctx.session && !po) throw new CliError('Not your question');
    if (action === 'applied') {
      if (item.dismissed || item.deliveryId !== id) throw new CliError('Not the current answer');
      const receipt = deliveryStatus(events, id);
      if (receipt.recipient && !sameRecipient(receipt.recipient, recipientOf(ctx.self))) {
        throw new CliError('Answer routed to another terminal');
      }
      if (!receipt.applied) await append(ctx, events, deliveryEvent(item.id, id, 'applied'));
    } else if (action === 'withdraw') {
      if (!note?.trim()) throw new CliError('note is required');
      item = (await resolveLocked(ctx, events, item, note, { dismiss: true, withdraw: true })).item;
    } else if (item.deliveryId && !item.dismissed && !deliveryStatus(events, item.deliveryId).comment.resolved) {
      await append(ctx, events, deliveryEvent(item.id, item.deliveryId, 'ack'));
    }
    return toolItem(ctx, item, deliveryRecords(events));
  });
  if (action === 'get' && response.link && response.state !== 'dismissed') {
    const card = await adeDecision('get', response.link.slice(4), '--ack');
    return { ...response, state: card.state, answer: card.answer };
  }
  return response;
}
