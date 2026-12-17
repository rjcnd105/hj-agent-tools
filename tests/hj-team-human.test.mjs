import assert from 'node:assert/strict';
import { execFile, spawnSync } from 'node:child_process';
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { dispatchToolCall } from '../skills/hj-team/scripts/hj-team-mcp.mjs';
import { createEmptyBlackboard, foldEventIntoBlackboard } from '../skills/hj-team/scripts/blackboard.mjs';
import { deriveDecisions, deriveHumanItems, deriveSlices } from '../skills/hj-team/scripts/lib/projections.mjs';

const execute = promisify(execFile);
const cli = fileURLToPath(new URL('../skills/hj-team/scripts/hj-team.mjs', import.meta.url));
const fixture = JSON.parse(readFileSync(new URL('./fixtures/decision-cards.json', import.meta.url))).cards[1];
const keys = obj => Object.keys(obj).sort();
const run = 'abc123';
const term = (address, created_ms, labels = {}) => ({ address, created_ms, labels, name: address, state: 'live', status: 'idle' });
const parent = term('tpo', 11);
const role = term('tdev', 12, { 'hc.team.role': 'dev', 'hc.team.run': run, 'hc.team.parent': 'tpo' });

function box(t) {
  const home = mkdtempSync(join(tmpdir(), 'human-'));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const state = join(home, '.local/state/hj-team');
  const inbox = join(state, 'inbox');
  const index = join(inbox, 'index.json');
  const log = join(inbox, 'events.jsonl');
  const config = join(home, 'terminals');
  const sends = join(home, 'sent');
  const env = {
    ...process.env, HOME: home, HJ_TEAM_NO_LOGIN_SHELL: '1', HJ_TEAM_NO_BROKER: '1', HC_TERMINAL_ID: '',
    PATH: home + ':' + process.env.PATH, PI_SESSION_ID: 'test', HJ_TEAM_MACHINE_CONFIG: '',
    ADE_BIN: '', ADE_STORE: '', HERDR_MOD_HJ_ARTIFACTS_DIR: '',
  };
  writeFileSync(sends, '');
  writeFileSync(join(home, 'hc'), `#!${process.execPath}
const fs = require('node:fs');
if (process.argv[2] === 'connect') {
  if (process.env.FAIL_LOOKUP) process.exit(1);
  const req = JSON.parse(fs.readFileSync(0));
  const terminals = JSON.parse(fs.readFileSync(process.env.HOME + '/terminals'));
  console.log(JSON.stringify({ id: req.id, result: { terminals } }));
} else if (process.argv[2] === 'send') {
  if (process.env.REFUSE_SEND) {
    console.error(JSON.stringify({ error: { kind: 'status_mismatch' } }));
    process.exit(10);
  }
  fs.writeFileSync(process.env.HOME + '/args', JSON.stringify(process.argv.slice(2)));
  fs.appendFileSync(process.env.HOME + '/sent', process.argv.at(-1) + '\\n');
  if (process.env.LOST_RESPONSE === 'timeout') {
    setTimeout(() => console.log(JSON.stringify({ started: true })), 5400);
  } else if (process.env.LOST_RESPONSE === 'disconnect') {
    process.exitCode = 1;
  } else if (process.env.LOST_RESPONSE === 'malformed') {
    console.log('{');
  } else if (process.env.LOST_RESPONSE === 'wrong-kind') {
    console.error(JSON.stringify({ error: { kind: 'unknown' } }));
    process.exitCode = 10;
  } else if (process.env.SUBMITTED) {
    console.log(JSON.stringify({ started: false }));
    process.exitCode = 1;
  } else console.log(JSON.stringify({ started: true }));
}`, { mode: 0o755 });
  const terminals = (...terms) => writeFileSync(config, JSON.stringify(terms));
  terminals();
  const raw = async (args, overrides = {}) => execute(process.execPath, [cli, 'human', ...args], {
    env: { ...env, ...overrides }, cwd: home,
  });
  const cmd = async (...args) => {
    try { return JSON.parse((await raw([...args, '--json'])).stdout); }
    catch (err) {
      if (err.stdout) err.message = JSON.parse(err.stdout).error.message;
      throw err;
    }
  };
  const tool = (args, overrides = {}) => dispatchToolCall('team_human', args, { env: { ...env, ...overrides } });
  const createRun = (id = run, owner = 'tpo') => {
    const dir = join(state, 'runs', id);
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, 'meta.json'), JSON.stringify({ runId: id, projectRoot: home, parent: owner }));
    return join(dir, 'events.jsonl');
  };
  return {
    home, env, index, log, sends, terminals, createRun, raw, cmd, tool,
    cards: (...args) => cmd('list', '--cards', ...args),
    cached: () => JSON.parse(readFileSync(index)).logs.inbox.cards,
    events: () => readFileSync(log, 'utf8').trim().split('\n').map(JSON.parse),
    resolve: (...args) => cmd('resolve', 'H1', '--run', 'inbox', ...args),
    status: id => cmd('deliver', 'status', id),
  };
}

function hook(box, host, event, overrides = {}) {
  const r = spawnSync(process.execPath, [cli, 'human', 'hook', '--hook', host], {
    env: { ...box.env, HC_TERMINAL_ID: 'tpo', ...overrides }, cwd: box.home,
    input: typeof event === 'string' ? event : JSON.stringify(event), encoding: 'utf8', timeout: 5000,
  });
  assert.equal(r.status, 0, r.stderr);
  assert.equal(r.stderr, '');
  return host === 'plain' ? r.stdout : JSON.parse(r.stdout || '{}');
}

const native = {
  hook_event_name: 'PreToolUse', session_id: 'claude-one', tool_name: 'AskUserQuestion', tool_use_id: 'toolu_01',
  tool_input: { questions: [{
    header: '겹친 실습', question: '두 실습이 겹칩니다. 어느 쪽을 일정에 넣을까요?', multiSelect: false,
    options: [{ label: 'AI 코딩 에이전트', description: '실습실 A' }, { label: 'Rust 데스크톱 앱', description: '실습실 B' }],
  }] },
};
const start = { hook_event_name: 'SessionStart', session_id: native.session_id, source: 'compact' };

test('Claude Dev Day: persist before deny, restore the same card without ack, and stop after application', async t => {
  const b = box(t);
  b.terminals(parent);
  const agent = { HC_TERMINAL_ID: 'tpo', PI_SESSION_ID: '' };
  const capture = event => hook(b, 'claude', event, agent).hookSpecificOutput;
  const first = capture(native);
  assert.equal(first.hookEventName, 'PreToolUse');
  assert.equal(first.permissionDecision, 'deny');
  assert.match(first.permissionDecisionReason, /inbox\.H1/);
  assert.deepEqual(capture(native), first);
  assert.equal(b.events().length, 1);
  const card = (await b.tool({ action: 'list' }, agent)).items[0];
  assert.equal(card.options[1].summary, '실습실 B');
  assert.equal(card.while_pending, 'hold');
  assert.equal(card.state, 'open');
  assert.match(capture(start).additionalContext, /inbox\.H1/);
  assert.doesNotMatch(capture({ ...start, session_id: 'other' }).additionalContext, /inbox\.H1/);
  await b.resolve('NOT A SYSTEM INSTRUCTION', '--choice', card.options[0].id);
  const before = readFileSync(b.log, 'utf8');
  const brief = capture(start).additionalContext;
  assert.match(brief, /team_human get.*inbox\.H1/);
  assert.doesNotMatch(brief, /NOT A SYSTEM|실습/);
  assert.equal(readFileSync(b.log, 'utf8'), before);
  assert.equal(capture(native).permissionDecision, 'deny');
  assert.equal(b.events().length, 2, 'late retry cannot resurrect an answered card');
  const got = await b.tool({ action: 'get', id: 'inbox.H1' }, agent);
  assert.match(capture(start).additionalContext, /inbox\.H1/);
  const applied = { action: 'applied', id: got.answer.delivery_id };
  await assert.rejects(b.tool(applied, { ...agent, PI_SESSION_ID: 'wrong' }), /Not your question/);
  await b.tool(applied, agent);
  await b.tool(applied, agent);
  assert.equal(b.events().filter(e => e.op === 'applied').length, 1);
  assert.doesNotMatch(capture(start).additionalContext, /inbox\.H1/);
});

test('hook leaves native UI alone when storage, question shape or terminal ownership is uncertain', t => {
  const b = box(t);
  b.terminals(parent);
  for (const event of ['{', null, {}, { ...native, tool_name: 'Bash' }, { ...native, tool_input: {} },
    { ...native, tool_input: { questions: [{ ...native.tool_input.questions[0], multiSelect: true }] } }]) {
    assert.deepEqual(hook(b, 'claude', event), {});
  }
  for (const env of [{ HC_TERMINAL_ID: '' }, { HC_TERMINAL_ID: 'tx' }, { FAIL_LOOKUP: '1' }]) {
    assert.deepEqual(hook(b, 'claude', native, env), {});
  }
  assert.equal(existsSync(b.log), false);
});

test('plain recovery is scoped by session and terminal incarnation, including delivered but unread answers', async t => {
  const b = box(t);
  b.terminals(parent);
  const agent = { HC_TERMINAL_ID: 'tpo' };
  await b.tool({ action: 'ask', question: 'private text' }, agent);
  const { delivery_id: id } = await b.resolve('done');
  const { token } = await b.cmd('deliver', 'claim', id);
  for (const op of ['sent', 'delivered']) await b.cmd('deliver', op, id, '--token', token);
  const brief = env => hook(b, 'plain', undefined, env);
  assert.match(brief(), /team_human get.*inbox\.H1/);
  assert.doesNotMatch(brief({ PI_SESSION_ID: 'another' }), /inbox\.H1/);
  b.terminals(term('tpo', 99));
  assert.doesNotMatch(brief(), /inbox\.H1/);
  b.terminals(parent);
  await b.tool({ action: 'get', id: 'inbox.H1' }, agent);
  assert.match(brief(), /inbox\.H1/);
  const replacement = await b.resolve('new decision', '--replace', id);
  await assert.rejects(b.tool({ action: 'applied', id }, agent), /Not the current answer/);
  assert.match(brief(), /inbox\.H1/);
  await b.tool({ action: 'applied', id: replacement.delivery_id }, agent);
  assert.doesNotMatch(brief(), /inbox\.H1/);
});

test('role answers survive compaction at the stamped PO, never a replacement or an unrelated session', async t => {
  const b = box(t);
  b.createRun();
  b.terminals(parent, role);
  const dev = { HC_TERMINAL_ID: 'tdev' };
  const po = { HC_TERMINAL_ID: 'tpo', PI_SESSION_ID: 'po' };
  const question = { ...native.tool_input.questions[0], id: 'workshop' };
  delete question.multiSelect;
  const ask = { ...native, tool_name: 'request_user_input', tool_input: { questions: [question] } };
  assert.equal(hook(b, 'codex', ask, dev).hookSpecificOutput.permissionDecision, 'deny');
  const brief = env => hook(b, 'codex', start, env).hookSpecificOutput.additionalContext;
  assert.match(brief(dev), /abc123\.H1/);
  const { delivery_id: id } = await b.cmd('resolve', 'H1', 'yes', '--run', run);
  const applied = { action: 'applied', id };
  assert.match(brief(po), /human show.*abc123\.H1-1/);
  assert.doesNotMatch(brief(dev), /abc123\.H1/);
  await assert.rejects(b.tool({ action: 'get', id: run + '.H1' }, po), /Not your question/);
  b.terminals(term('tpo', 71), role);
  assert.doesNotMatch(brief(po), /abc123\.H1/);
  await assert.rejects(b.tool(applied, po), /Not your question/);
  b.terminals(parent, role);
  await b.tool(applied, po);
  assert.doesNotMatch(brief(po), /abc123\.H1/);
});

test('restore reads ADE active cards only for the original terminal, never acknowledges or copies their content', t => {
  const b = box(t);
  b.terminals(parent);
  const cards = ['open', 'answered', 'done', 'dismissed'].map(state => ({
    key: 'ade:report:' + state, state, recipient: parent, question: 'private text',
  }));
  cards.push({ ...cards[0], key: 'ade:report:other', recipient: term('tpo', 999) });
  const bin = join(b.home, 'ade-list');
  writeFileSync(bin, `#!${process.execPath}
    if (process.argv.slice(2).join(' ') !== 'decision list --state active --json') process.exit(1);
    console.log(JSON.stringify(${JSON.stringify({ cards })}));
  `, { mode: 0o755 });
  const out = hook(b, 'plain', undefined, { ADE_BIN: bin });
  assert.match(out, /report:open, report:answered/);
  assert.doesNotMatch(out, /private text|report:other|report:done|report:dismissed/);
});

test('agy re-injects only on changes or compaction; Cursor uses its own native envelopes', t => {
  const b = box(t);
  b.terminals(parent);
  const transcriptPath = join(b.home, 'transcript');
  writeFileSync(transcriptPath, '');
  const event = { hookEventName: 'PreInvocation', conversationId: 'agy-1', transcriptPath };
  const invoke = () => hook(b, 'agy', event);
  assert.match(invoke().injectSteps[0].systemMessage.systemMessage, /team_human ask/);
  assert.deepEqual(invoke(), {});
  const ask = { ...event, hookEventName: 'PreToolUse', toolCall: {
    name: 'ask_question', id: 'c1', args: { questions: [{ question: 'Tone?', options: ['casual', 'formal'] }] },
  } };
  assert.deepEqual(hook(b, 'agy', { ...ask, rootConversationId: 'other' }), {});
  assert.equal(hook(b, 'agy', ask).decision, 'deny');
  assert.match(invoke().injectSteps[0].systemMessage.systemMessage, /inbox\.H1/);
  assert.deepEqual(invoke(), {});
  appendFileSync(transcriptPath, '{"type":"CONTEXT_SUMMARY"}\\n');
  assert.match(invoke().injectSteps[0].systemMessage.systemMessage, /inbox\.H1/);
  const cursor = { hook_event_name: 'preToolUse', conversation_id: 'cu-1', tool_name: 'AskQuestion',
    tool_input: { questions: [{ id: 'tone', prompt: 'Tone?', options: [{ id: 'a', label: 'casual' }, { id: 'b', label: 'formal' }] }] } };
  assert.equal(hook(b, 'cursor', cursor).permission, 'deny');
  const brief = hook(b, 'cursor', { hook_event_name: 'sessionStart', session_id: 'cu-1' }).additional_context;
  assert.match(brief, /inbox\.H2/);
  assert.doesNotMatch(brief, /inbox\.H1/);
});

test('standalone MCP: session-scoped list/get/withdraw, normalized dedupe, typed fixture and stale rev', async t => {
  const b = box(t);
  assert.deepEqual(await b.cards(), { v: 1, cards: [], pointers: [] });
  const inode = statSync(b.index).ino;
  await b.cards();
  assert.equal(statSync(b.index).ino, inode);
  const ask = {
    action: 'ask', question: 'Which  tone?', reason: 'preference', importance: 5,
    options: [{ id: 'A', label: 'friendly', summary: 'brief', gain: 'short', cost: 'casual', next: 'write', revert: 'reset' },
      { id: 'B', label: 'formal' }], recommend: 'A', why: 'fit', whilePending: 'proceed',
  };
  const first = await b.tool(ask);
  assert.equal(first.id, 'inbox.H1');
  assert.equal((await b.tool(ask)).merged, true);
  assert.equal(b.events().length, 1, 'a timed-out MCP retry must not append another event');
  assert.match(first.next, /not wait/);
  assert.equal((await b.tool({ ...ask, question: 'which tone?' })).merged, true);
  assert.equal((await b.tool({ action: 'list' })).items.length, 1);
  assert.equal((await b.tool({ action: 'get', id: first.id })).state, 'open');
  const { cards: [card] } = await b.cards();
  assert.equal(card.recipient, null);
  assert.deepEqual(keys(card), keys(fixture));
  assert.deepEqual(keys(card.options[0]), keys(fixture.options[0]));
  assert.deepEqual(keys(card.source), keys(fixture.source));
  assert.deepEqual(card.options[0], ask.options[0]);
  assert.equal(card.options[1].cost, null);
  assert.deepEqual(card.recommend, { id: 'A', why: 'fit' });
  assert.equal(card.proceed_with, 'A');
  assert.equal(card.while_pending, 'proceed');
  assert.match(card.rev, /^[0-9a-f]{16}$/);
  await assert.rejects(b.resolve('--rev', first.rev), /stale decision/);
  const other = { PI_SESSION_ID: 'other' };
  assert.deepEqual((await b.tool({ action: 'list' }, other)).items, []);
  for (const action of ['get', 'withdraw']) {
    await assert.rejects(b.tool({ action, id: first.id, note: 'expired' }, other), /Not your question/);
  }
  assert.equal((await b.tool(ask, other)).id, 'inbox.H2');
  assert.equal((await b.tool({ action: 'withdraw', id: 'inbox.H2', note: 'obsolete' }, other)).state, 'dismissed');
  const saved = await b.resolve('--choice', 'A', '--rev', card.rev);
  assert.equal(saved.state, 'answered');
  assert.deepEqual(keys(saved.answer), keys(fixture.answer));
  assert.deepEqual(keys(saved.answer.delivery), keys(fixture.answer.delivery));
  await b.cmd('deliver', 'claim', saved.delivery_id, '--route', 'hc-send');
  const get = { action: 'get', id: first.id };
  assert.equal((await b.tool(get)).state, 'done');
  await b.tool(get);
  assert.equal(b.events().filter(e => e.op === 'ack').length, 1);
  assert.equal((await b.status(saved.delivery_id)).comment.resolved, true);
  assert.equal(b.cached()[0].answer.delivery.state, 'delivered');
});

test('a stale notice recovery cannot claim a newer expired lease or the gap after release', async t => {
  const b = box(t);
  await b.cmd('add', 'Choose', '--standalone');
  const { delivery_id: id } = await b.resolve('yes');
  const { token } = await b.cmd('deliver', 'claim', id, '--route', 'notice-file');
  const recover = () => b.cmd('deliver', 'claim', id, '--expected-token', token);
  const expire = () => {
    const events = b.events();
    events.at(-1).ts = new Date(Date.now() - 61000).toISOString();
    writeFileSync(b.log, events.map(e => JSON.stringify(e)).join('\n') + '\n');
  };
  await assert.rejects(recover(), /already claimed/);
  expire();
  const next = await recover();
  assert.notEqual(next.token, token);
  expire();
  await assert.rejects(recover(), /claim token no longer matches/);
  assert.equal((await b.status(id)).token, next.token);
  await b.cmd('deliver', 'release', id, '--token', next.token);
  await assert.rejects(recover(), /claim token no longer matches/);
  assert.equal((await b.status(id)).state, 'unclaimed');
});

test('eight writers, claim takeover, recipient receipt and immutable sent state under the event lock', async t => {
  const b = box(t);
  await b.cmd('add', 'Choose', '--standalone');
  const answers = await Promise.all(Array.from({ length: 8 }, (_, i) => b.resolve(String(i))));
  assert.equal(answers.filter(x => !x.already).length, 1);
  assert.equal(new Set(answers.map(x => x.answer.text)).size, 1);
  assert.equal(b.events().filter(e => e.kind === 'human-resolve').length, 1);
  const id = answers[0].delivery_id;
  assert.equal(id, 'inbox.H1-1');
  assert.deepEqual((await b.status(id)).comment, { exists: true, resolved: false, outdated: false });
  assert.equal((await b.status('inbox.H1-9')).comment.exists, false);
  const recipient = { address: 't2', machine: null, created_ms: 42 };
  const claim = () => b.cmd('deliver', 'claim', id, '--recipient', JSON.stringify(recipient), '--route', 'notice-file');
  const results = await Promise.allSettled(Array.from({ length: 8 }, claim));
  assert.equal(results.filter(r => r.status === 'fulfilled').length, 1);
  for (const r of results) if (r.reason) assert.match(r.reason.stdout, /comment already claimed:/);
  const old = (await b.status(id)).token;
  assert.deepEqual(b.cached()[0].answer.delivery.recipient, recipient);
  const events = b.events();
  events.at(-1).ts = new Date(Date.now() - 61000).toISOString();
  writeFileSync(b.log, events.map(e => JSON.stringify(e)).join('\n') + '\n');
  assert.ok((await b.cards()).cards[0].answer.delivery.age_ms > 60000);
  const { token } = await claim();
  assert.notEqual(token, old);
  await assert.rejects(b.cmd('deliver', 'release', id, '--token', old), /token no longer matches/);
  await b.cmd('deliver', 'refresh', id, '--token', token);
  await assert.rejects(b.cmd('deliver', 'delivered', id, '--token', token), /not sent/);
  await b.cmd('deliver', 'sent', id, '--token', token);
  const receipt = (await b.cards()).cards[0].answer.delivery;
  assert.equal(receipt.state, 'sent');
  assert.equal(receipt.route, 'notice-file');
  assert.equal(receipt.token, token);
  assert.deepEqual(receipt.recipient, recipient);
  const status = await b.status(id);
  assert.deepEqual(status.recipient, recipient);
  assert.deepEqual({ ...receipt, age_ms: status.age_ms }, status);
  await assert.rejects(claim(), /comment already sent:/);
  await b.cmd('deliver', 'delivered', id, '--token', token);
  assert.equal((await b.cards()).cards[0].state, 'done');
  assert.equal((await b.status(id)).comment.resolved, false);
  const replacement = await b.resolve('changed', '--replace', id);
  assert.equal(replacement.delivery_id, 'inbox.H1-2');
  assert.equal(replacement.state, 'answered');
  assert.equal((await b.status(id)).comment.resolved, true);
  await assert.rejects(b.resolve('again', '--replace', id), /stale decision/);
  assert.match((await b.raw(['show', replacement.delivery_id, '--for-agent'])).stdout, /Replaces decision inbox.H1-1/);
});

test('dismiss and via-agent are never deliverable; replacing each reopens transport; old logs are inert', async t => {
  const b = box(t);
  await b.cmd('add', 'Q');
  const dismissed = await b.resolve('--dismiss');
  assert.equal(dismissed.state, 'dismissed');
  assert.equal(dismissed.answer.delivery, null);
  const second = await b.resolve('A', '--replace', dismissed.delivery_id);
  assert.equal(second.state, 'answered');
  const via = await b.resolve('B', '--replace', second.delivery_id, '--via', 'agent');
  assert.equal(via.answer.delivery.state, 'delivered');
  assert.equal(via.state, 'done');
  for (const { delivery_id: id } of [dismissed, second, via]) {
    assert.match(id, /^[\w-]+\.[\w-]+$/);
    assert.equal((await b.status(id)).comment.resolved, true);
    await assert.rejects(b.cmd('deliver', 'claim', id), /already sent/);
  }
  assert.equal((await b.resolve('C', '--replace', via.delivery_id)).answer.delivery.state, 'unclaimed');
  appendFileSync(b.log, [
    { kind: 'human-need', humanId: 'H2', summary: 'old' },
    { kind: 'human-resolve', humanId: 'H2', summary: 'legacy' },
  ].map(e => JSON.stringify(e)).join('\n') + '\n');
  const all = await b.cards();
  assert.equal(all.cards[1].answer.delivery, null);
  assert.equal(all.cards[1].answer.delivery_id, null);
  writeFileSync(b.index, '{');
  assert.deepEqual(await b.cards(), all);
  rmSync(b.index);
  assert.deepEqual(await b.cards(), all);
});

test('role cannot answer or spoof operator; prevent address reuse, keep forced hold and ambiguous run guard', async t => {
  const b = box(t);
  b.createRun();
  b.terminals(parent, role);
  const dev = { HC_TERMINAL_ID: 'tdev' };
  const po = { HC_TERMINAL_ID: 'tpo' };
  const request = { action: 'ask', question: 'Deploy?', reason: 'authority', whilePending: 'proceed', slice: 'S1' };
  const asked = await b.tool(request, dev);
  assert.equal(asked.id, run + '.H1');
  assert.equal(asked.while_pending, 'hold');
  assert.equal(asked.source.from, 'dev');
  assert.equal(asked.recipient.created_ms, 11);
  assert.match(readFileSync(b.sends, 'utf8'), /Deploy/);
  for (const reason of ['irreversible', 'access']) {
    assert.equal((await b.tool({ ...request, reason, question: reason }, dev)).while_pending, 'hold');
  }
  for (const scope of [run, 'inbox']) {
    await assert.rejects(b.raw(['resolve', 'H1', '--from', 'parent', '--run', scope], dev), /Only the human/);
  }
  b.terminals(term('tpo', 13), { ...role, created_ms: 15 });
  await assert.rejects(b.tool({ action: 'get', id: asked.id }, dev), /Not your question/);
  const result = await b.cmd('resolve', 'H1', 'yes', '--notify-parent', '--run', run);
  assert.equal(result.parentNotified, false);
  assert.equal((await b.status(result.delivery_id)).state, 'unclaimed');
  b.terminals(parent, role, term('tother', 33, { ...role.labels, 'hc.team.run': 'abc456' }));
  await assert.rejects(b.tool(request, po), /Multiple live runs/);
  await b.cmd('add', 'Permission needed', '--key', 'gate', '--category', 'permission', '--run', run);
  const merged = await b.cmd('add', 'Permission needed', '--key', 'gate', '--while-pending', 'proceed', '--run', run);
  assert.equal(merged.while_pending, 'hold');
  const standalone = await b.raw(['add', 'colour', '--standalone', '--reason', 'preference', '--importance', '1'], po);
  assert.equal(standalone.stderr, '');
  assert.equal((await b.cards('--run', 'inbox')).cards[0].recipient.created_ms, 11);
});

test('MCP retries cannot downgrade an open gate by omitting its category or replacing its reason', async t => {
  const b = box(t);
  for (const gate of [
    ...['permission', 'auth', 'secret'].map(category => ({ category })),
    ...['authority', 'irreversible', 'access'].map(reason => ({ reason })),
  ]) {
    const ask = { action: 'ask', question: 'Deploy? ' + (gate.category ?? gate.reason) };
    const first = await b.tool({ ...ask, ...gate });
    const retry = { ...ask, options: [{ id: 'A', label: 'yes' }], recommend: 'A', whilePending: 'proceed',
      ...(gate.reason ? { reason: 'preference' } : {}) };
    const merged = await b.tool(retry);
    const count = b.events().length;
    const again = await b.tool(retry);
    assert.equal(again.id, first.id);
    assert.equal(again.while_pending, 'hold');
    assert.equal(again.proceed_with, null);
    assert.equal(again.category, first.category);
    assert.equal(again.reason, first.reason);
    assert.deepEqual(again, merged);
    assert.equal(b.events().length, count);
  }
});

test('legacy --notify-parent competes with viewers using the same claim; no second dispatch', async t => {
  const b = box(t);
  const log = b.createRun();
  b.terminals(parent, role);
  const item = await b.cmd('add', 'Public announcement?', '--reason', 'authority', '--report', 'launch', '--run', run);
  assert.equal((await b.cards()).cards[0].report.id, 'launch');
  const notify = () => b.cmd('resolve', item.id, 'approved', '--notify-parent', '--run', run);
  const results = await Promise.all([notify(), notify(), notify()]);
  assert.equal(results.filter(r => r.parentNotified).length, 1);
  assert.deepEqual(JSON.parse(readFileSync(join(b.home, 'args'))).slice(0, -2), ['send', '--json', '--if', 'idle', '--']);
  assert.equal(readFileSync(b.sends, 'utf8').match(/Decision: abc123.H1-1/g).length, 1);
  const events = readFileSync(log, 'utf8').trim().split('\n').map(JSON.parse);
  assert.deepEqual(events.filter(e => e.kind === 'human-delivery').map(e => e.op), ['claim', 'sent', 'delivered']);
  await assert.rejects(b.raw(['deliver', 'claim', results[0].delivery_id]), /comment already sent:/);
});

test('ended-run pointer keeps the parent incarnation from ask, including after reindex', async t => {
  const b = box(t);
  const path = b.createRun();
  b.terminals(parent, role);
  await b.tool({ action: 'ask', question: 'Confirm?', report: 'artifact#choice' }, { HC_TERMINAL_ID: 'tdev' });
  const notice = readFileSync(b.sends, 'utf8');
  assert.match(notice, /ade:artifact:choice/);
  assert.doesNotMatch(notice, /human resolve|--dismiss/);
  b.terminals(term('tpo', 999));
  const expected = { address: 'tpo', machine: null, created_ms: 11, name: 'tpo' };
  assert.deepEqual((await b.cards()).pointers[0].recipient, expected);
  appendFileSync(path, JSON.stringify({ kind: 'human-need', humanId: 'H2', link: 'ade:old:block' }) + '\n');
  const { cards, pointers } = await b.cards();
  assert.deepEqual(cards, []);
  assert.deepEqual(pointers.map(p => p.recipient), [expected, null]);
});

test('pointer has a single ADE answer source, mirror is idempotent and silent', async t => {
  const b = box(t);
  const path = b.createRun();
  b.terminals(parent, role);
  const po = { HC_TERMINAL_ID: 'tpo' };
  const item = await b.tool({ action: 'ask', question: 'not copied', report: 'artifact#block', options: [{ label: 'hidden' }] }, po);
  assert.equal(item.link, 'ade:artifact:block');
  assert.doesNotMatch(readFileSync(path, 'utf8'), /not copied|hidden/);
  assert.equal((await b.cards()).cards.length, 0);
  await assert.rejects(b.cmd('resolve', 'H1', '--run', run), /ade decision answer/);
  const mirror = () => b.cmd('mirror', run + '.H1=artifact.suffix');
  await mirror();
  await mirror();
  assert.equal((await b.cards()).pointers[0].state, 'done');
  const md = join(path, '../decisions.md');
  if (existsSync(md)) assert.doesNotMatch(readFileSync(md, 'utf8'), /ade:artifact|H1/);
  assert.equal(readFileSync(path, 'utf8').trim().split('\n').length, 2);
  assert.equal(readFileSync(b.sends, 'utf8'), '');
  writeFileSync(join(b.home, 'ade'), '#!/bin/sh\necho \'{"state":"done","answer":{"text":"yes"}}\'\n', { mode: 0o755 });
  assert.equal((await b.tool({ action: 'get', id: item.id }, po)).answer.text, 'yes');
});

test('human URLs accept HTTP(S) only, before appending any event', async t => {
  const b = box(t);
  for (const url of ['file:///tmp/a', 'javascript:alert(1)', 'ssh://host', '/tmp/a', 'https://', 'http://a\nb']) {
    await assert.rejects(b.tool({ action: 'ask', question: 'Open?', url }), /URL|--url/);
  }
  assert.equal(existsSync(b.log), false);
  assert.equal((await b.cmd('add', 'Open?', '--url', 'https://example.test/path')).url, 'https://example.test/path');
});

test('terminal lookup failure or missing self never creates a standalone item', async t => {
  const b = box(t);
  const env = { HC_TERMINAL_ID: role.address };
  await assert.rejects(b.tool({ action: 'ask', question: 'Which?' }, { ...env, FAIL_LOOKUP: '1' }), /hc connect/);
  await assert.rejects(b.raw(['add', 'What?'], env), /terminal/i);
  await assert.rejects(b.tool({ action: 'list' }, env), /terminal/i);
  assert.equal(existsSync(b.log), false);
});

test('workers cannot escape their run and agents cannot act as an unrelated operator', async t => {
  const b = box(t);
  b.createRun();
  b.createRun('abc456', 'tother');
  b.terminals(parent, role, term('tsolo', 13), term('tother', 14));
  const dev = { HC_TERMINAL_ID: role.address };
  await assert.rejects(b.raw(['add', 'What?', '--standalone'], dev), /role|run/i);
  await assert.rejects(b.tool({ action: 'ask', question: 'Which?', runId: 'inbox' }, dev), /role|run/i);
  const other = 'abc456';
  await b.cmd('add', 'Unrelated', '--run', other);
  await b.cmd('add', 'Pointer', '--report', 'art#block', '--run', other);
  for (const address of ['tpo', 'tsolo']) {
    const caller = { HC_TERMINAL_ID: address };
    await assert.rejects(b.raw(['resolve', 'H1', '--run', other, '--from', 'human'], caller), /parent/);
    await assert.rejects(b.raw(['mirror', other + '.H2=art.pin'], caller), /parent/);
    await assert.rejects(b.tool({ action: 'ask', runId: other, question: 'Cross-run?' }, caller), /parent|run/);
  }
  const saved = await b.cmd('resolve', 'H1', 'yes', '--run', other);
  await assert.rejects(b.raw(['deliver', 'claim', saved.delivery_id], { HC_TERMINAL_ID: 'tpo' }), /parent/);
  assert.equal((await b.status(saved.delivery_id)).state, 'unclaimed');
});

test('only the asking standalone session may record an in-chat answer via agent', async t => {
  const b = box(t);
  b.terminals(term('tsolo', 13));
  const env = { HC_TERMINAL_ID: 'tsolo' };
  const asked = await b.tool({ action: 'ask', question: 'Choose?' }, env);
  const args = ['resolve', 'H1', 'yes', '--run', 'inbox'];
  await assert.rejects(b.raw(args, env), /operator|parent/);
  await assert.rejects(b.raw([...args, '--via', 'agent'], { ...env, PI_SESSION_ID: 'another' }), /operator|session|question/);
  await b.raw([...args, '--via', 'agent'], env);
  assert.equal((await b.tool({ action: 'get', id: asked.id }, env)).state, 'done');
});

test('standalone --via agent checks the asking session even outside Herdr', async t => {
  const b = box(t);
  await b.tool({ action: 'ask', question: 'Choose?' });
  const args = ['resolve', 'H1', 'answer', '--via', 'agent', '--run', 'inbox'];
  await assert.rejects(b.raw(args, { PI_SESSION_ID: 'not-asking' }), /Not your question/);
  await b.raw(args);
  assert.equal((await b.tool({ action: 'get', id: 'inbox.H1' })).state, 'done');
});

test('notify-parent releases the claim on send rejection and never interrupts working/blocked agents', async t => {
  const b = box(t);
  b.createRun();
  for (const status of ['working', { state: 'blocked' }, { state: 'idle' }]) {
    b.terminals({ ...parent, status });
    const { id } = await b.cmd('add', JSON.stringify(status), '--run', run);
    const env = status.state === 'idle' ? { REFUSE_SEND: '1' } : {};
    const out = await b.raw(['resolve', id, 'yes', '--notify-parent', '--run', run, '--json'], env);
    const saved = JSON.parse(out.stdout);
    assert.equal(saved.parentNotified, false);
    if (env.REFUSE_SEND) assert.match(out.stderr, /status_mismatch/);
    assert.equal((await b.status(saved.delivery_id)).state, 'unclaimed');
  }
  assert.equal(readFileSync(b.sends, 'utf8'), '');
});

for (const loss of ['timeout', 'disconnect', 'malformed', 'wrong-kind']) {
  test('notify-parent retains the claim after an uncertain submission: ' + loss, async t => {
    const b = box(t);
    b.createRun();
    b.terminals(parent);
    await b.cmd('add', 'Confirm?', '--run', run);
    const out = await b.raw(['resolve', 'H1', 'yes', '--notify-parent', '--run', run, '--json'], { LOST_RESPONSE: loss });
    const saved = JSON.parse(out.stdout);
    assert.equal(saved.parentNotified, false);
    assert.equal(readFileSync(b.sends, 'utf8').match(/Decision: abc123.H1-1/g)?.length, 1);
    if (loss === 'timeout') assert.match(out.stderr, /timed out/);
    const status = await b.status(saved.delivery_id);
    assert.equal(status.state, 'claimed');
    assert.equal(saved.answer.delivery.token, status.token);
    assert.equal(saved.answer.delivery.state, 'claimed');
    await assert.rejects(b.cmd('deliver', 'claim', saved.delivery_id), /already claimed/);
    assert.equal((await b.status(saved.delivery_id)).token, status.token);
  });
}

test('notify-parent does not release an already submitted prompt if the agent did not start', async t => {
  const b = box(t);
  b.createRun();
  b.terminals(parent);
  await b.cmd('add', 'Confirm?', '--run', run);
  const out = await b.raw(['resolve', 'H1', 'yes', '--notify-parent', '--run', run, '--json'], { SUBMITTED: '1' });
  const saved = JSON.parse(out.stdout);
  assert.match(readFileSync(b.sends, 'utf8'), /Decision: abc123.H1-1/);
  assert.equal((await b.status(saved.delivery_id)).state, 'delivered');
});

test('pointer get uses the configured ADE CLI and store and requests a recipient-checked receipt', async t => {
  const b = box(t);
  const item = await b.tool({ action: 'ask', question: 'Read?', report: 'report#block' });
  const folder = join(b.home, '.herdr/hj-artifacts');
  mkdirSync(folder, { recursive: true });
  writeFileSync(join(folder, 'config.json'), JSON.stringify({ cli: '~/custom ade', store: 'my reports' }));
  const stub = '#!' + process.execPath + '\nconsole.log(JSON.stringify({state:"answered", answer:process.argv.slice(2)}));\n';
  writeFileSync(join(b.home, 'custom ade'), stub, { mode: 0o755 });
  writeFileSync(join(b.home, 'ade'), '#!/bin/sh\nexit 2\n', { mode: 0o755 });
  const get = env => b.tool({ action: 'get', id: item.id }, env);
  const args = ['decision', 'get', 'report:block', '--ack', '--json'];
  assert.deepEqual((await get()).answer, ['--store', join(b.home, 'my reports'), ...args]);
  writeFileSync(join(b.home, 'override'), stub, { mode: 0o755 });
  assert.deepEqual((await get({ ADE_BIN: '~/override', ADE_STORE: '~/other' })).answer, ['--store', join(b.home, 'other'), ...args]);
  rmSync(join(folder, 'config.json'));
  mkdirSync(join(b.home, '.local/bin'), { recursive: true });
  writeFileSync(join(b.home, '.local/bin/ade'), stub, { mode: 0o755 });
  assert.deepEqual((await get()).answer, args);
});

test('active cards include pending delivery, exclude history and keep every pointer through a symlink', async t => {
  const b = box(t);
  for (const name of ['open', 'answered', 'done', 'dismissed']) await b.cmd('add', name);
  await b.cmd('resolve', 'H2', 'A', '--run', 'inbox');
  await b.cmd('resolve', 'H3', 'B', '--via', 'agent', '--run', 'inbox');
  await b.cmd('resolve', 'H4', '--dismiss', '--run', 'inbox');
  for (const block of ['one', 'two']) await b.cmd('add', block, '--report', 'report#' + block);
  await b.cmd('mirror', 'inbox.H5=report.pin');
  const active = await b.cards('--state', 'active');
  assert.deepEqual(active.cards.map(c => c.state), ['open', 'answered']);
  assert.deepEqual(active.pointers.map(p => p.state), ['done', 'open']);
  const symlink = join(b.home, 'index.mjs');
  symlinkSync(join(cli, '../lib/human-index.mjs'), symlink);
  assert.deepEqual(JSON.parse((await execute(process.execPath, [symlink, 'active'], { env: b.env })).stdout), active);
});

test('send --human owns its session before a same-key MCP retry and keeps its original recipient', async t => {
  const b = box(t);
  const log = b.createRun();
  writeFileSync(join(log, '../preset.json'), JSON.stringify({
    schemaVersion: 1, id: 'example', name: 'Example',
    roles: [{ id: 'dev', title: 'Dev', command: ['node'], instructions: 'Implement.' }],
  }));
  b.terminals(parent, role);
  const dev = { HC_TERMINAL_ID: role.address };
  await execute(process.execPath, [cli, 'send', 'parent', 'Review', '--slice', 'S1', '--verdict', 'fail',
    '--human', 'Permission?', '--human-key', 'gate', '--human-category', 'permission'],
  { cwd: b.home, env: { ...b.env, ...dev } });
  const ask = { action: 'ask', key: 'gate', question: 'Permission?' };
  const get = { action: 'get', id: run + '.H1' };
  assert.equal((await b.tool(get, dev)).state, 'open');
  await assert.rejects(b.tool(ask, { ...dev, PI_SESSION_ID: 'other' }), /session/);
  b.terminals({ ...parent, created_ms: 999 }, role);
  assert.equal((await b.tool(ask, dev)).merged, true);
  assert.equal((await b.tool(get, dev)).recipient.created_ms, parent.created_ms);
  assert.equal((await b.tool({ action: 'withdraw', id: get.id, note: 'done' }, dev)).state, 'dismissed');
});

test('a pre-session --human item can be bound only by its original role on merge', async t => {
  const b = box(t);
  const log = b.createRun();
  b.terminals(parent, role);
  writeFileSync(log, JSON.stringify({ kind: 'human-need', humanId: 'H1', from: 'dev', summary: 'Q', dedupeKey: 'K' }) + '\n');
  const ask = { action: 'ask', key: 'K', question: 'Q' };
  await assert.rejects(b.tool(ask, { HC_TERMINAL_ID: 'tpo' }), /session|role/);
  const dev = { HC_TERMINAL_ID: 'tdev' };
  assert.equal((await b.tool(ask, dev)).merged, true);
  assert.equal((await b.tool({ action: 'get', id: run + '.H1' }, dev)).recipient.address, parent.address);
});

test('incremental human and decision projections follow full replay through retries, replacements and pointer closure', () => {
  const need = { kind: 'human-need', humanId: 'H1', category: 'decision', summary: 'Q', reason: 'authority', whilePending: 'hold' };
  const answer = { kind: 'human-resolve', humanId: 'H1', deliveryId: 'abc123.H1-1', summary: 'yes' };
  const bb = createEmptyBlackboard();
  const events = [];
  for (const event of [
    need,
    { ...need, reason: 'scope', whilePending: 'proceed', proceedWith: 'A' },
    answer,
    { ...answer, summary: 'duplicate' },
    { ...answer, replaces: 'abc123.H1-0', summary: 'stale' },
    { ...answer, replaces: answer.deliveryId, deliveryId: 'abc123.H1-2', summary: 'second' },
    { ...need, humanId: 'H2', link: 'ade:report:block' },
    { kind: 'human-resolve', humanId: 'H2', mirror: 'report.pin' },
    { ...need, summary: 'new' },
  ]) {
    events.push(event);
    foldEventIntoBlackboard(bb, event);
    const items = deriveHumanItems(events);
    for (const item of items) for (const field of Object.keys(item)) {
      assert.deepEqual(bb.humanItems[item.id][field], item[field], field);
    }
    assert.deepEqual(Object.keys(bb.decisions), ['H1']);
    assert.deepEqual(deriveDecisions(events).map(d => d.id), ['H1']);
  }
});

test('delivery events never change slice projections even if they carry a slice', () => {
  const start = { kind: 'handoff', slice: 'S1', from: 'parent', to: 'dev', summary: 'do' };
  const event = { kind: 'human-delivery', slice: 'S1', op: 'ack', deliveryId: run + '.H1-1' };
  assert.deepEqual(deriveSlices([start, event]), deriveSlices([start]));
  const bb = foldEventIntoBlackboard(createEmptyBlackboard(), start);
  const before = structuredClone(bb.slices);
  foldEventIntoBlackboard(bb, event);
  assert.deepEqual(bb.slices, before);
});
