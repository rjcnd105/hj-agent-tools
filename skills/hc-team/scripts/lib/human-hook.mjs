import { join } from 'node:path';
import {
  atomicWrite, humanIdPattern, humanPath, readJson, readOptionalStdinText, runIdPattern, runLabel, sha256,
} from './core.mjs';
import { deliveryRecords, recipientOf, sameRecipient } from './human-cards.mjs';
import { adeDecision, humanAdd, humanSession } from './human.mjs';
import { nativeQuestion } from './native-question.mjs';
import { countTranscriptCompactions } from './ops.mjs';
import { deriveHumanItems, HUMAN_POLICY } from './projections.mjs';
import { listTerminals, parentLiveRuns, readAllEvents } from './runtime.mjs';

// Never promote user-provided prose (including option labels) into a system
// message. Fetch the current answer explicitly; a reminder is not a receipt.
async function runReminders(run, session, scope, recipient) {
  const events = await readAllEvents(run);
  const deliveries = deliveryRecords(events);
  const out = [];
  for (const item of deriveHumanItems(events)) {
    if (item.dismissed || item.link || !humanIdPattern.test(item.id)) continue;
    const forPo = run !== 'inbox' && item.from !== 'parent' && item.resolved && item.recipient;
    if (forPo ? !sameRecipient(item.recipient, recipient)
      : item.session !== session || (item.nativeScope && item.nativeScope !== scope)) continue;
    const id = run + '.' + item.id;
    if (!item.resolved) {
      out.push({ id, status: 'open' });
      continue;
    }
    const record = deliveries.get(item.deliveryId);
    if (!record || record.applied || (!item.trackApplication && record.state === 'delivered')) continue;
    if (record.recipient && !sameRecipient(record.recipient, recipient)) continue;
    if (forPo) {
      if (/^[a-z0-9]{6}\.H[1-9]\d*-[1-9]\d*$/.test(item.deliveryId)) out.push({ id: item.deliveryId, status: 'po' });
    } else out.push({ id, status: 'pending' });
  }
  return out;
}

async function reportReminders(recipient) {
  const { cards } = await adeDecision('list', '--state', 'active');
  return cards.flatMap(card => {
    const target = card.answer?.delivery?.recipient ?? card.recipient;
    if (!sameRecipient(target, recipient) || !/^ade:[\w-]+:[\w-]+$/.test(card.key)) return [];
    if (!['open', 'answered'].includes(card.state)) return [];
    return [{ id: card.key.slice(4), status: 'ade' }];
  });
}

async function restore(scope) {
  const terminals = await listTerminals(undefined, { preferBroker: false });
  const self = terminals.find(t => t.address === process.env.HC_TERMINAL_ID && t.state === 'live');
  const recipient = recipientOf(self);
  if (!recipient) return '';
  const session = await humanSession(self);
  const roleRun = self.labels?.[runLabel];
  const runs = roleRun ? [roleRun].filter(r => runIdPattern.test(r))
    : ['inbox', ...parentLiveRuns(terminals, self.address)];
  const reminders = (await Promise.all([
    ...runs.map(run => runReminders(run, session, scope, recipient).catch(() => [])),
    reportReminders(recipient).catch(() => []),
  ])).flat();
  const lines = [HUMAN_POLICY];
  for (const [status, hint] of [
    ['pending', 'Check work first, do not repeat actions. team_human get; after applying use team_human applied with id=answer.delivery_id: '],
    ['po', 'Check role decisions via hc-team human show <id> --for-agent; after applying use team_human applied with id: '],
    ['open', 'Already queued; do not ask again. Check team_human list before proceeding: '],
    ['ade', 'ADE: inspect ade decision get; resolve the answer pin after applying: '],
  ]) {
    const ids = reminders.filter(r => r.status === status).map(r => r.id);
    if (ids.length) lines.push(hint + ids.slice(0, 12).join(', ') + (ids.length > 12 ? ' (+' + (ids.length - 12) + ')' : ''));
  }
  return lines.join('\n');
}

async function capture(harness, event, scope) {
  const ask = nativeQuestion(harness, event);
  if (!ask) return harness === 'agy' || harness === 'cursor' ? '{}' : '';
  const item = await humanAdd(ask.question, { ...ask, category: 'decision', nativeScope: scope, 'while-pending': 'hold' });
  const id = item.runId + '.' + item.id;
  const reason = 'Decision inbox: ' + id + (item.resolved
    ? ' already answered. Check team_human get before acting.'
    : ' queued, NOT approved. Hold this choice; continue independent work.')
    + ' Do not retry this tool or duplicate the question.';
  if (harness === 'agy') return JSON.stringify({ decision: 'deny', reason });
  if (harness === 'cursor') return JSON.stringify({ permission: 'deny', user_message: '요청함 · ' + id, agent_message: reason });
  return JSON.stringify({ hookSpecificOutput: {
    hookEventName: 'PreToolUse', permissionDecision: 'deny', permissionDecisionReason: reason,
  } });
}

async function agyBrief(event, scope, brief) {
  // PreInvocation repeats during a turn. Keep only a digest, never transcript
  // text, in the marker. Reinject on compaction or a change in outstanding IDs.
  const count = await countTranscriptCompactions(event.transcriptPath);
  const hash = sha256(JSON.stringify([brief, count]));
  const path = join(humanPath('inbox'), 'hooks', scope + '.json');
  if ((await readJson(path, true).catch(() => null))?.hash === hash) return '{}';
  await atomicWrite(path, JSON.stringify({ hash }), { replace: true }).catch(() => {});
  return JSON.stringify({ injectSteps: [{ systemMessage: { systemMessage: brief } }] });
}

export async function humanHook(harness) {
  const empty = harness === 'agy' || harness === 'cursor' ? '{}' : '';
  if (!process.env.HC_TERMINAL_ID) return empty;
  try {
    if (harness === 'plain') return await restore(null);
    const event = JSON.parse(await readOptionalStdinText());
    const session = harness === 'agy' ? event.conversationId
      : harness === 'cursor' ? event.conversation_id ?? event.session_id : event.session_id;
    if (typeof session !== 'string' || !session.trim() || event.agent_id || event.is_background_agent) return empty;
    if (event.rootConversationId && event.rootConversationId !== session) return empty;
    // Native conversation identity is an extra filter, never a replacement
    // for the terminal stamp and MCP session used for ownership.
    const scope = sha256(JSON.stringify([harness, process.env.HC_TERMINAL_ID, session]));
    if ((harness === 'agy' && event.hookEventName === 'PreToolUse') ||
        (harness === 'cursor' && event.hook_event_name === 'preToolUse')) return await capture(harness, event, scope);
    if (harness === 'agy' && event.hookEventName === 'PreInvocation') {
      const brief = await restore(scope);
      return brief ? await agyBrief(event, scope, brief) : empty;
    }
    if (harness === 'cursor' && event.hook_event_name === 'sessionStart') {
      const brief = await restore(scope);
      return brief ? JSON.stringify({ additional_context: brief }) : empty;
    }
    if (!['claude', 'codex'].includes(harness)) return empty;
    const hookEventName = event.hook_event_name;
    if (hookEventName === 'PreToolUse') return await capture(harness, event, scope);
    if (hookEventName !== 'SessionStart') return empty;
    const additionalContext = await restore(scope);
    return additionalContext ? JSON.stringify({ hookSpecificOutput: { hookEventName, additionalContext } }) : empty;
  } catch {
    // A hook error must not deny a tool or expose private input in diagnostics.
    return empty;
  }
}
