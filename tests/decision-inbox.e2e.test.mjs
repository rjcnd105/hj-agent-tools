// Build with cargo build --locked --manifest-path crates/ade/Cargo.toml before running.
// No live terminals, host preferences, agent credentials or reports are used.
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, utimesSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import { dispatchToolCall } from '../skills/hc-team/scripts/hc-team-mcp.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const ade = resolve(process.env.ADE_INBOX_TEST_BIN || join(root, 'crates/ade/target/debug/ade'));
const skip = !existsSync(ade) && !process.env.ADE_INBOX_TEST_BIN && 'Build the ADE debug binary or set ADE_INBOX_TEST_BIN';
const invoke = promisify(execFile);
const run = 'abc123';
const report = `# 검색 화면에 표시할 항목 수를 정해야 합니다
goal: 검색 화면의 기본 행 수를 정한다.
> 행 수가 적으면 한눈에 보이고, 많으면 페이지를 덜 넘깁니다.
status: needs-decision
ask: 기본 행 수 선택
risk: none
gaps: none

## 페이지 크기를 고릅니다
::decision pick="10개"
한 페이지에 몇 개를 표시할까요?
- 10개 | 한눈에 보입니다
- 30개 | 페이지를 덜 넘깁니다
::
`;

function sandbox(t) {
  const dir = mkdtempSync(join(tmpdir(), 'decision-inbox-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const store = join(dir, 'reports');
  symlinkSync(ade, join(dir, 'ade'));
  const team = join(dir, 'hc-team');
  // An installed front door may point at a mise shim; the isolated HOME deliberately has no mise config.
  const env = { HOME: dir, PATH: `${dir}:/usr/bin:/bin`, HC_TEAM_NODE_BIN: process.execPath,
    HC_TEAM_NO_BROKER: '1', HC_TEAM_NO_LOGIN_SHELL: '1', ADE_STORE: store };
  const author = { address: 't101', created_ms: 123456, name: 'planner', state: 'live', cwd: dir, labels: {}, status: { app: 'pi', state: 'idle' } };
  const log = join(dir, 'sent.jsonl');
  writeFileSync(log, '');
  writeFileSync(join(dir, 'hc'), `#!${process.execPath}
const fs = require('node:fs');
const term = ${JSON.stringify(author)};
const [cmd, ...args] = process.argv.slice(2);
if (cmd === 'get') console.log(JSON.stringify(term));
else if (cmd === 'connect') {
  const { id } = JSON.parse(fs.readFileSync(0, 'utf8'));
  console.log(JSON.stringify({ jsonrpc: '2.0', id, result: { terminals: [term] } }));
} else if (cmd === 'send') {
  fs.appendFileSync(${JSON.stringify(log)}, JSON.stringify(args) + '\\n');
  console.log('{}');
} else process.exit(1);
`, { mode: 0o755 });
  if (process.env.HC_TEAM_INBOX_TEST_BIN) symlinkSync(resolve(process.env.HC_TEAM_INBOX_TEST_BIN), team);
  else writeFileSync(team, `#!/bin/sh\nexec "${process.execPath}" "${join(root, 'skills/hc-team/scripts/hc-team.mjs')}" "$@"\n`, { mode: 0o755 });
  const runDir = join(dir, '.local/state/hc-team/runs', run);
  mkdirSync(runDir, { recursive: true });
  writeFileSync(join(runDir, 'meta.json'), JSON.stringify({ runId: run, parent: author.address, projectRoot: dir, presetId: 'example' }));
  const call = async (bin, args, asAuthor = false) => (await invoke(bin, args, {
    cwd: dir, env: asAuthor ? { ...env, HC_TERMINAL_ID: author.address } : env, timeout: 15000,
  })).stdout.trim();
  const json = async (bin, ...args) => JSON.parse(await call(bin, [...args, '--json']));
  const publish = async () => {
    const file = join(dir, 'test.ade.md');
    writeFileSync(file, report);
    return call(ade, ['publish', file, '--model', 'fixture'], true);
  };
  const sent = () => readFileSync(log, 'utf8').trim().split('\n').filter(Boolean).map(JSON.parse);
  const human = (args, overrides) => dispatchToolCall('team_human', args, {
    env: { ...env, HC_TERMINAL_ID: author.address, ...overrides },
  });
  const ask = args => human({ action: 'ask', ...args });
  const get = (id, overrides) => human({ action: 'get', id }, overrides);
  return { dir, team, store, call, json, publish, author, sent, ask, get };
}

// Each window has its own JS module graph, including its own in-flight sets.
// Only Herdr's shared KV and the CLI stores are common to all copies.
async function windowClient(box, name, kv, live = box.author) {
  const path = join(box.dir, name);
  const host = join(path, 'node_modules/herdr');
  mkdirSync(host, { recursive: true });
  writeFileSync(join(path, 'package.json'), '{"type":"module"}');
  writeFileSync(join(host, 'package.json'), '{"type":"module","main":"index.js"}');
  writeFileSync(join(host, 'index.js'), `export let exec, home, shared, setShared, terminals, readTextFile;
export function setup(api) { ({ exec, home, shared, setShared, terminals, readTextFile } = api); }`);
  const lib = join(root, 'herdr/lib');
  for (const file of readdirSync(lib).filter(f => f.endsWith('.js'))) copyFileSync(join(lib, file), join(path, file));
  const api = {
    home: () => box.dir, shared: k => kv.get(k), setShared: (k, v) => kv.set(k, v), checking: () => false,
    readTextFile: path => existsSync(path) ? readFileSync(path, 'utf8') : null,
    terminals: () => [{ ...live, status: live.status.state }],
    async exec(bin, args) {
      try { return { code: 0, stdout: await box.call(bin, args), stderr: '' }; }
      catch (e) { return { code: e.code || 1, stderr: e.stderr || e.message, stdout: e.stdout || '' }; }
    },
  };
  const module = file => import(pathToFileURL(join(path, file)).href);
  (await module('node_modules/herdr/index.js')).setup(api);
  const { createDecisionDeliveries } = await module('comment-delivery.js');
  const { createDecisionInbox } = await module('decision-inbox.js');
  const client = createDecisionInbox({ ...api,
    locations: { ade: { cli: ade, store: box.store }, 'hc-team': { cli: box.team, store: 'hc-team', protocol: 'hc-team' } },
    delivery: createDecisionDeliveries(),
  });
  const tasks = [];
  const cx = { notify() {}, spawn(fn) { tasks.push(Promise.resolve(fn(cx))); }, timer: { after() { return { cancel() {} }; } } };
  const drain = async () => { while (tasks.length) await Promise.all(tasks.splice(0)); };
  async function load() {
    await client.load(cx);
    await drain();
    const state = client.snapshot();
    assert.deepEqual(state.errors, []);
    return state.cards;
  }
  return { load, drain, answer: (card, input) => client.answer(card, input, cx), stop: () => client.stop() };
}

test('one linked report, three windows, one durable answer and one notification', { skip }, async t => {
  const box = sandbox(t);
  const id = await box.publish();
  const [card] = (await box.json(ade, 'decision', 'list')).cards;
  assert.equal(card.report.id, id);
  const pointer = await box.ask({ question: card.question, report: `${id}#${card.report.block}`, runId: run });
  assert.equal((await box.get(pointer.id)).state, 'open');
  const kv = new Map();
  const windows = await Promise.all(['flow', 'inbox', 'report'].map(name => windowClient(box, name, kv)));
  const lists = await Promise.all(windows.map(w => w.load()));
  for (const cards of lists) {
    assert.equal(cards.length, 1);
    assert.equal(cards[0].key, card.key);
    assert.deepEqual(cards[0].linked, [`${run}.H1`]);
  }
  const results = await Promise.all(windows.map((w, i) => w.answer(lists[i][0], { choice: String(i % 2) })));
  await Promise.all(windows.map(w => w.drain()));
  assert.equal(results.filter(r => !r.already).length, 1);
  const view = await box.json(ade, 'view', id);
  assert.equal(view.pins.length, 1);
  const answer = view.decisions[0].answer;
  assert.equal(answer.delivery_id, view.pins[0].id);
  const readBack = await box.get(pointer.id);
  assert.equal(readBack.answer.choice, answer.choice);
  assert.equal(readBack.answer.delivery_id, answer.delivery_id);
  const mirrored = await box.json(box.team, 'human', 'list', '--cards');
  assert.equal(mirrored.pointers[0].state, 'done');
  assert.deepEqual(mirrored.cards, []);
  for (const w of windows) {
    const cards = await w.load();
    assert.equal(cards.length, 1);
    assert.equal(cards[0].answer.choice, answer.choice);
    assert.equal(cards[0].answer.delivery_id, answer.delivery_id);
    w.stop();
  }
  const restarted = await windowClient(box, 'fresh', new Map());
  await restarted.load();
  restarted.stop();
  assert.equal(box.sent().length, 1);
  assert.equal(box.sent()[0].at(-2), box.author.address);
  assert.match(box.sent()[0].at(-1), new RegExp(card.options[Number(answer.choice)].label));
  if (process.env.ADE_INBOX_LEGACY_BIN) {
    const legacy = await box.json(resolve(process.env.ADE_INBOX_LEGACY_BIN), 'view', id);
    assert.equal(legacy.pins[0].id, answer.delivery_id);
  }
});

test('MCP reads the report at the configured location, suppresses a later push, but does not finish the work', { skip }, async t => {
  const box = sandbox(t);
  const id = await box.publish();
  const [card] = (await box.json(ade, 'decision', 'list')).cards;
  const pointer = await box.ask({ question: card.question, report: `${id}#${card.report.block}`, runId: run });
  const config = join(box.dir, '.herdr/hj-artifacts');
  mkdirSync(config, { recursive: true });
  writeFileSync(join(config, 'config.json'), JSON.stringify({ store: '~/reports', cli: '~/ade' }));
  const answer = await box.json(ade, 'decision', 'answer', `${id}:${card.report.block}`, '--rev', card.rev, '--choice', '0');
  assert.equal(answer.answer.delivery.state, 'unclaimed');
  const read = await box.get(pointer.id, { ADE_STORE: undefined });
  assert.equal(read.answer.delivery_id, answer.delivery_id);
  assert.equal(read.answer.delivery.state, 'delivered');
  assert.equal(read.state, 'answered');
  const win = await windowClient(box, 'restarted', new Map());
  const [saved] = await win.load();
  win.stop();
  // The transport is closed to further pushes. The report pin still needs work.
  assert.equal(saved.answer.delivery.state, 'delivered');
  assert.equal(saved.state, 'answered');
  const view = await box.json(ade, 'view', id);
  assert.equal(view.pins.find(pin => pin.id === answer.delivery_id).resolved, false);
  assert.equal(box.sent().length, 0);
});

test('two independent windows pick up a pending notice when the author becomes idle', { skip }, async t => {
  const box = sandbox(t);
  const markers = join(box.dir, '.local/state/herdr/agent-notices/.hooked');
  mkdirSync(markers, { recursive: true });
  writeFileSync(join(markers, box.author.address), JSON.stringify({ at: Date.now() }));
  await box.publish();
  const original = await windowClient(box, 'original', new Map(), { ...box.author, status: { state: 'working' } });
  const [card] = await original.load();
  await original.answer(card, { choice: '0' });
  await original.drain();
  original.stop();
  assert.equal(box.sent().length, 0);
  const list = async () => (await box.json(ade, 'decision', 'list', '--state', 'all')).cards[0];
  const record = (await list()).answer.delivery;
  assert.equal(record.state, 'sent');
  assert.equal(record.route, 'notice-file');
  const windows = await Promise.all(['flow', 'button'].map(name => windowClient(box, name, new Map())));
  await Promise.all(windows.map(w => w.load()));
  windows.forEach(w => w.stop());
  assert.equal(box.sent().length, 1);
  assert.equal((await list()).answer.delivery.state, 'delivered');
});

// Recreate durable crash boundaries without restarting the user's app or daemon.
test('ADE and hc-team fence superseded answers and expired claims across two windows', { skip }, async t => {
  const box = sandbox(t);
  const report = await box.publish();
  const [card] = (await box.json(ade, 'decision', 'list')).cards;
  const key = `${report}:${card.report.block}`;
  await box.json(box.team, 'human', 'add', 'Choose', '--standalone');
  const log = join(box.dir, '.local/state/hc-team/inbox/events.jsonl');
  const ledgers = [
    {
      answer: (choice, ...flags) => box.json(ade, 'decision', 'answer', key, '--rev', card.rev, '--choice', choice, ...flags),
      deliver: (op, id, ...flags) => box.call(ade, ['deliver', op, id, ...flags]),
      age(id, at) { utimesSync(join(box.store, '.local/claims', id), at, at); },
    },
    {
      answer: (choice, ...flags) => box.json(box.team, 'human', 'resolve', 'H1', '--run', 'inbox', choice, ...flags),
      deliver: (op, id, ...flags) => box.call(box.team, ['human', 'deliver', op, id, ...flags]),
      age(id, at) {
        const events = readFileSync(log, 'utf8').trimEnd().split('\n').map(JSON.parse);
        const grant = events.findLast(e => e.deliveryId === id && e.op === 'claim');
        grant.ts = at.toISOString();
        writeFileSync(log, events.map(e => JSON.stringify(e)).join('\n') + '\n');
      },
    },
  ];
  await Promise.all(ledgers.map(async ({ answer, deliver, age }) => {
    const prior = (await answer('0')).delivery_id;
    await deliver('claim', prior, '--route', 'hc-send');
    const oldAnswer = JSON.parse(await deliver('status', prior, '--json'));
    const { delivery_id: id } = await answer('1', '--replace', prior);
    assert.notEqual(id, prior);
    await assert.rejects(answer('0', '--replace', prior), error => /stale decision/.test(error.stderr || error.stdout));
    const status = async () => JSON.parse(await deliver('status', id, '--json'));
    const claim = (...flags) => deliver('claim', id, '--route', 'hc-send', ...flags);
    const race = await Promise.allSettled([claim(), claim()]);
    assert.equal(race.filter(r => r.status === 'fulfilled').length, 1, JSON.stringify(race));
    assert.match(race.find(r => r.status === 'rejected').reason.message, /already claimed/);
    const first = (await status()).token;
    await assert.rejects(deliver('sent', id, '--token', oldAnswer.token), /token no longer matches/);
    const recover = token => claim('--expected-token', token);
    age(id, new Date(Date.now() - 55_000));
    await assert.rejects(recover(first), /already claimed/);
    age(id, new Date(Date.now() - 61_000));
    await recover(first);
    const next = (await status()).token;
    assert.ok(next && next !== first);
    await assert.rejects(recover(first), /token no longer matches/);

    const update = op => deliver(op, id, '--token', next);
    let seed = 424242;
    const stale = ['refresh', 'release', 'sent', 'delivered'];
    while (stale.length) {
      seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
      const [op] = stale.splice(seed % stale.length, 1);
      const rejected = assert.rejects(deliver(op, id, '--token', first), /token no longer matches/);
      if (seed & 0x80000000) await Promise.all([rejected, update('refresh')]);
      else await rejected;
      const receipt = await status();
      assert.equal(receipt.token, next, op);
      assert.equal(receipt.state, 'claimed', op);
    }
    await assert.rejects(update('delivered'), /not sent/);
    await update('sent');
    await assert.rejects(claim(), /already sent/);
    await update('delivered');
    await update('sent');
    await update('delivered');
    assert.equal((await status()).state, 'delivered');
  }));
});

for (const phase of ['saved', 'claimed', 'expired', 'sent', 'reused address']) {
  test(`report recovery with no journal after ${phase}`, { skip }, async t => {
    const box = sandbox(t);
    const id = await box.publish();
    const [card] = (await box.json(ade, 'decision', 'list')).cards;
    const result = await box.json(ade, 'decision', 'answer', `${id}:${card.report.block}`, '--rev', card.rev, '--choice', '0');
    if (['claimed', 'expired', 'sent'].includes(phase)) {
      const token = await box.call(ade, ['deliver', 'claim', result.delivery_id, '--route', 'hc-send']);
      if (phase === 'expired') {
        const past = new Date(Date.now() - 90_000);
        utimesSync(join(box.store, '.local/claims', result.delivery_id), past, past);
      }
      if (phase === 'sent') await box.call(ade, ['deliver', 'sent', result.delivery_id, '--token', token]);
    }
    const live = phase === 'reused address' ? { ...box.author, created_ms: box.author.created_ms + 1 } : box.author;
    const win = await windowClient(box, 'fresh', new Map(), live);
    await win.load();
    win.stop();
    const expected = ['saved', 'expired'].includes(phase) ? 1 : 0;
    assert.equal(box.sent().length, expected);
    const [saved] = (await box.json(ade, 'decision', 'list', '--state', 'all')).cards;
    assert.equal(saved.answer.delivery_id, result.delivery_id);
    if (expected) assert.equal(saved.answer.delivery.state, 'delivered');
  });
}

for (const scope of ['run', 'standalone']) {
  test(`hc-team ${scope}: two windows race a choice, blank journal does not replay it`, { skip }, async t => {
    const box = sandbox(t);
    const question = { question: '첫 화면을 고르세요', reason: 'preference',
      options: [{ id: 'A', label: '목록' }, { id: 'B', label: '달력' }] };
    if (scope === 'run') question.runId = run;
    const asked = await box.ask(question);
    assert.equal(asked.id, scope === 'run' ? run + '.H1' : 'inbox.H1');
    assert.equal((await box.ask(question)).id, asked.id);
    const kv = new Map();
    const a = await windowClient(box, 'a', kv), b = await windowClient(box, 'b', kv);
    const [card] = await a.load();
    assert.equal(card.source.run, scope === 'run' ? run : null);
    const [other] = await b.load();
    await Promise.all([a.answer(card, { choice: 'A' }), b.answer(other, { choice: 'B' })]);
    await Promise.all([a.drain(), b.drain()]);
    a.stop(); b.stop();
    const fresh = await windowClient(box, 'fresh', new Map());
    const [saved] = await fresh.load();
    fresh.stop();
    assert.equal(saved.state, 'done');
    assert.equal(saved.answer.delivery.state, 'delivered');
    const fetched = await box.get(asked.id);
    assert.equal(fetched.answer.choice, saved.answer.choice);
    assert.equal(fetched.answer.delivery_id, saved.answer.delivery_id);
    assert.equal(box.sent().length, 1);
    assert.equal(box.sent()[0].at(-2), box.author.address);
  });
}
