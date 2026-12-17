import assert from 'node:assert/strict';
import { execFile, execFileSync, spawn, spawnSync } from 'node:child_process';
import { promisify } from 'node:util';
const execFileAsync = promisify(execFile);
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync, symlinkSync, utimesSync, writeFileSync } from 'node:fs';
import { createConnection, createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import {
  FYI_ONLY_KINDS,
  blackboardViews,
  coalesceInboxItems,
  findOutOfScopeFiles,
  findWriteSetConflicts,
  formatFailNotice,
  formatPoDigest,
  formatPoDigestBatch,
  formatVerdictHighlights,
  globMatch,
  hindsightEnvForMode,
  loadBlackboard,
  matchVerifyWhen,
  matchWaivers,
  poInboxNeedsWakeup,
  resolveRoleHindsightMode,
  scopesOverlap,
} from '../skills/hj-team/scripts/blackboard.mjs';
import {
  appendSimLedgerEntry,
  assertWorktreeCargoDiskSpace,
  defaultWorkflow,
  getSimLedgerPath,
  isLooperRole,
  mergePresetOverlay,
  readSimLedger,
  resolveSimLedgerEntry,
  routeTargets,
  sweepMetaHistory,
  worktreeCargoEnv,
  projectHasCargo,
} from '../skills/hj-team/scripts/hj-team.mjs';
import { cliFailureMessage, handleJsonRpcMessage, statusView } from '../skills/hj-team/scripts/hj-team-mcp.mjs';
import { BrokerStore, TeamBrokerServer, TeamBrokerClient, createFrameDecoder } from '../skills/hj-team/scripts/broker.mjs';
import { auditRunMeta, formatMetaAlertBanner, formatMetaSweepText, renderMetaRetroMarkdown } from '../skills/hj-team/scripts/meta-audit.mjs';

const cli = fileURLToPath(new URL('../skills/hj-team/scripts/hj-team.mjs', import.meta.url));
const readLog = path => readFileSync(path, 'utf8').trim().split('\n').filter(Boolean).map(JSON.parse);
const role = (id, more = {}) => ({ id, title: id, command: ['node'], instructions: `Implement ${id}.`, ...more });
const preset = (more = {}) => ({ schemaVersion: 1, id: 'v2-squad', name: 'V2 Squad', roles: [role('dev')], ...more });
const launchLabels = (runId, id, cwd, parent) => ({
  'hc.team.run': runId, 'hc.team.preset': 'v2-squad', 'hc.team.role': id, 'hc.team.cwd': cwd,
  ...(parent ? { 'hc.team.parent': parent } : {}),
});

function sandbox(t) {
  const cwd = realpathSync(mkdtempSync(join(tmpdir(), 'hj-team-v2-test-')));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const home = join(cwd, 'home');
  const repo = join(cwd, 'repo');
  const config = join(cwd, 'fake.json');
  const log = join(cwd, 'fake.jsonl');
  const bin = join(cwd, 'bin');
  mkdirSync(home);
  mkdirSync(repo);
  mkdirSync(bin);
  writeFileSync(config, '{}');
  writeFileSync(log, '');
  execFileSync('git', ['init', '-q'], { cwd: repo });
  execFileSync('git', ['config', 'user.email', 'test@example.com'], { cwd: repo });
  execFileSync('git', ['config', 'user.name', 'Test'], { cwd: repo });
  writeFileSync(join(repo, 'README.md'), 'init\n');
  execFileSync('git', ['add', 'README.md'], { cwd: repo });
  execFileSync('git', ['commit', '-qm', 'init'], { cwd: repo });

  const env = {
    ...process.env,
    HOME: home,
    HERDR_MOD_HJ_TEAM_DIR: '',
    HJ_TEAM_PRESETS_DIR: '',
    HJ_TEAM_MACHINE_CONFIG: '',
    PI_CODING_AGENT_DIR: '',
    CLAUDE_CONFIG_DIR: '',
    HJ_TEAM_NO_LOGIN_SHELL: '1',
    HC_TERMINAL_ID: '',
    HC_FAKE_CONFIG: config,
    HC_FAKE_LOG: log,
    PATH: `${bin}:${process.env.PATH}`,
  };
  const command = (args, options = {}) => spawnSync(process.execPath, [cli, ...args], {
    encoding: 'utf8', cwd: repo, timeout: 25000, ...options, env: { ...env, ...options.env },
  });
  const run = (args, options) => {
    const res = command(args, options);
    assert.equal(res.status, 0, `${args.join(' ')}: ${res.stderr}\n${res.stdout}`);
    return res;
  };
  const json = (args, options) => JSON.parse(run([...args, '--json'], options).stdout);
  const save = obj => run(['preset', 'save', '--json', JSON.stringify(obj)]);
  const executable = (name, body) => writeFileSync(join(bin, name), `#!${process.execPath}\n${body}\n`, { mode: 0o755 });
  return { cwd, repo, home, env, command, run, json, save, executable, log, config };
}

function mockHc(box, config = {}) {
  writeFileSync(box.config, JSON.stringify(config));
  box.executable('hc', String.raw`
const { appendFileSync, readFileSync } = require('node:fs');
const args = process.argv.slice(2);
const [verb, ...rest] = args;
const cfg = JSON.parse(readFileSync(process.env.HC_FAKE_CONFIG, 'utf8'));
const log = process.env.HC_FAKE_LOG;
const before = readFileSync(log, 'utf8').trim().split('\n').filter(Boolean).map(JSON.parse);
const request = verb === 'connect' ? JSON.parse(readFileSync(0, 'utf8')) : undefined;
appendFileSync(log, JSON.stringify({ args, request }) + '\n');
const flag = key => args[args.indexOf(key) + 1];
const send = obj => console.log(JSON.stringify(obj));
if (verb === 'connect') {
  const filters = request.params.labels ?? {};
  const terminals = [...(cfg.terminals ?? [])];
  if (cfg.trackRuns) for (const launched of before.filter(x => x.args[0] === 'run')) {
    const labels = Object.fromEntries(launched.args.flatMap((a, i) => a === '--label' ? [launched.args[i + 1].split('=')] : []));
    const id = labels['hc.team.role'];
    if (id) terminals.push({ address: 't' + id, state: 'live', status: 'idle', turn: 0, cwd: flag('--cwd') || cfg.cwd, labels });
  }
  send({ jsonrpc: '2.0', id: request.id, result: { terminals: terminals.filter(t => (request.params.all || t.state === 'live') && Object.entries(filters).every(([k, v]) => t.labels?.[k] === v)) } });
} else if (verb === 'run') {
  const label = args.find(x => /^hc\.team\.(role|server)=/.test(x));
  const staging = args.find(x => /^hc\.team\.fallback=staging:/.test(x));
  const id = label ? label.split('=')[1] : staging ? staging.split(':')[1] : 'unknown';
  send({ address: staging ? 't' + id + '-fb' : 't' + id, name: flag('--name'), state: 'live' });
} else if (verb === 'wait') {
  send({ status: 'idle', reason: 'status', ended: true, turn: 0 });
} else if (verb === 'read') {
  const target = rest.at(-1);
  process.stdout.write((cfg.readText ?? {})[target] ?? '');
} else if (verb === 'send') {
  send({ started: true, turn: 1 });
} else if (verb === 'label' || verb === 'kill' || verb === 'rm') {
  send({ ok: true });
}
`);
}

test('a waiver covers an exact test, never a build error or incomplete failure report', () => {
  const active = [{ id: 'W1', pattern: 'known', active: true }, { id: 'W2', pattern: 'other', active: false }];
  const known = 'test known ... FAILED';
  for (const line of ['error[E0502]: cannot borrow', '\x1b[31merror: could not compile\x1b[0m',
    'SyntaxError: missing bracket', 'unclassified failure', 'test known_extended ... FAILED',
    'test other ... FAILED', 'test result: FAILED. 1 passed; 2 failed; 0 ignored']) {
    for (const text of [known + '\n' + line, line + '\n' + known]) {
      assert.equal(matchWaivers(text, active).allKnown, false, text);
    }
  }
  for (const text of [known, '✖ known (12.4ms)', 'FAIL: known', '\x1b[31m' + known + '\x1b[0m']) {
    assert.deepEqual(matchWaivers(text, active).matched.map(w => w.id), ['W1']);
    assert.equal(matchWaivers(text, active).allKnown, true);
  }
});

test('pure helpers: globMatch, verifyWhen, write-set conflicts, waiver matching, coalesced PO inbox', () => {
  assert.equal(globMatch('src/ui/**', 'src/ui/button.tsx'), true);
  assert.equal(globMatch('src/ui/**', 'crates/core/src/lib.rs'), false);
  assert.equal(globMatch('**/vendor/**', 'crates/hj-desk/vendor/gpui/src/a.rs'), true);

  const webQa = { verifyWhen: { paths: ['src/ui/**', '*.css'], tags: ['ui', 'visual'] } };
  assert.equal(matchVerifyWhen(webQa, { changedFiles: ['crates/core/src/watch.rs'] }).matched, false);
  assert.equal(matchVerifyWhen(webQa, { changedFiles: ['src/ui/table.tsx'] }).matched, true);
  assert.equal(matchVerifyWhen(webQa, { changedFiles: ['crates/core/src/watch.rs'], tags: ['visual'] }).matched, true);

  const slices = [{ id: 'S1', owner: 'dev', closed: false, phase: 'active', owns: ['crates/app/src/desk/tickets.rs'] }];
  assert.equal(findWriteSetConflicts(slices, ['crates/app/src/desk/tickets.rs'], { excludeOwner: 'dev-2' }).length, 1);
  assert.equal(findWriteSetConflicts(slices, ['crates/app/src/desk/graph.rs'], { excludeOwner: 'dev-2' }).length, 0);
  assert.deepEqual(findOutOfScopeFiles(['src/a.rs', 'src/b.rs'], ['src/a.rs']), ['src/b.rs']);

  const rustOut = 'test demo_snapshot_schema_is_versioned ... FAILED\ntest other_ok ... ok\n';
  const wRes = matchWaivers(rustOut, [{ id: 'W1', ownerSlice: 'S91', pattern: 'demo_snapshot_schema_is_versioned', active: true }]);
  assert.equal(wRes.allKnown, true);
  assert.equal(wRes.matched.length, 1);
  const wPartial = matchWaivers(`${rustOut}test real_regression ... FAILED\n`, [{ id: 'W1', ownerSlice: 'S91', pattern: 'demo_snapshot_schema_is_versioned', active: true }]);
  assert.equal(wPartial.allKnown, false);
  assert.deepEqual(wPartial.unwaived, ['real_regression']);

  // Coalesced inbox drops ONLY stale FYI (`ready-fyi`, `progress`) on closed slices/older rounds;
  // NEVER silently drops human-authored `ask`/`blocked` (P1-2).
  const coalesced = coalesceInboxItems([
    { id: 'ask-1', kind: 'ask', slice: 'S94', from: 'perf-bench', summary: 'may I ready S94?' },
    { id: 'fyi-1', kind: 'ready-fyi', slice: 'S94', round: 1, from: 'perf-bench', summary: 'verifying' },
    { id: 'pass-1', kind: 'settled-pass', slice: 'S94', round: 1, from: 'system', summary: 'all pass' },
    { id: 'prog-1', kind: 'progress', slice: 'S81', from: 'dev-3', summary: 'step 1' },
    { id: 'prog-2', kind: 'progress', slice: 'S81', from: 'dev-3', summary: 'step 2 latest' },
  ], [
    { id: 'S94', closed: true, phase: 'done', round: 1 },
    { id: 'S81', closed: false, phase: 'active', round: 1 },
  ]);
  assert.equal(coalesced.droppedSuperseded, 1);
  assert.deepEqual(coalesced.droppedIds, ['fyi-1']);
  assert.equal(coalesced.collapsedDuplicates, 1);
  assert.equal(coalesced.items.length, 3);
  const digest = formatPoDigest(coalesced, { runId: 'abc123' });
  assert.match(digest, /PO Digest #abc123/);
  assert.match(digest, /\[slice-closed\]/);
  assert.match(digest, /S94 ✓/);

  // Verdict highlights inline FAIL reasons.
  const hl = formatVerdictHighlights({ reviewer: { verdict: 'fail', summary: 'Nested worktree bug at action.rs:721' }, qa: { verdict: 'pass', summary: 'ok' } }, ['reviewer', 'qa']);
  assert.match(hl, /reviewer ✗: Nested worktree bug at action\.rs:721/);
});

function boardSandbox(t, events = []) {
  const box = sandbox(t);
  const runId = 'ab1234';
  const dir = join(box.home, '.local/state/hj-team/runs', runId);
  mkdirSync(dir, { recursive: true });
  mockHc(box, { terminals: [{ address: 'tdev', state: 'live', status: 'idle', turn: 1, labels: launchLabels(runId, 'dev', box.repo, 'tpo') }] });
  writeFileSync(join(dir, 'meta.json'), JSON.stringify({ runId, parent: 'tpo' }));
  const path = join(dir, 'events.jsonl');
  writeFileSync(path, events.map(e => JSON.stringify(e) + '\n').join(''));
  return { box, runId, dir, path };
}

test('worker event authorship follows live hc identity before any write', t => {
  const { box, runId, path } = boardSandbox(t);
  const env = { HC_TERMINAL_ID: 'tdev' };
  for (const args of [['report', 'x'], ['send', 'parent', 'x'], ['ready', 'S1', 'x'], ['close', 'S1', 'x']]) {
    for (const from of ['parent', 'reviewer']) {
      const res = box.command([...args, '--run', runId, '--from', from], { env });
      assert.notEqual(res.status, 0);
      assert.match(res.stderr, /cannot act as/i);
    }
  }
  const close = box.command(['close', 'S1', 'x', '--run', runId], { env });
  assert.match(close.stderr, /Only the parent/);
  assert.equal(readFileSync(path, 'utf8'), '');
  assert.equal(box.json(['report', 'ok', '--run', runId, '--from', 'dev'], { env }).from, 'dev');
  mockHc(box, { terminals: [] });
  assert.match(box.command(['report', 'x', '--run', runId], { env }).stderr, /Cannot identify/);
});

test('a staging terminal without a role cannot become parent or operator', t => {
  const { box, runId, path } = boardSandbox(t);
  const labels = { 'hc.team.run': runId };
  mockHc(box, { terminals: [
    { address: 'tstage', state: 'live', labels: { ...labels, 'hc.team.fallback': 'staging:dev' } },
    { address: 'tpo', state: 'live', labels },
    { address: 'tshell', state: 'live', labels: {} },
  ] });
  const env = { HC_TERMINAL_ID: 'tstage' };
  for (const args of [['report', 'x'], ['close', 'S1', 'x'], ['send', 'parent', 'x'], ['ready', 'S1', 'x']]) {
    for (const flags of [[], ['--from', 'parent'], ['--from', 'reviewer']]) {
      const res = box.command([...args, '--run', runId, ...flags], { env });
      assert.notEqual(res.status, 0);
      assert.match(res.stderr, /no active role/i);
    }
  }
  assert.equal(readFileSync(path, 'utf8'), '');
  for (const HC_TERMINAL_ID of ['tpo', 'tshell']) {
    assert.equal(box.json(['report', 'ok', '--run', runId], { env: { HC_TERMINAL_ID } }).from, 'parent');
  }
});

test('peer flush preserves 1200 characters and locates the full 1201-character message', t => {
  const full = 'x'.repeat(1200);
  const { box, runId, path } = boardSandbox(t, [full, full + 'Z'].map((summary, i) => ({
    kind: 'mailbox-put', to: 'dev', item: { id: 'msg-' + i, from: 'qa', kind: 'result', summary },
  })));
  box.json(['flush-inbox', '--role', 'dev', '--run', runId]);
  const [, exact, clipped] = readLog(box.log).find(e => e.args[0] === 'send').args.at(-1).split('\n');
  assert.equal(exact, '- [qa result] ' + full);
  const [, file, id] = clipped.match(/… \[full text in (.+events\.jsonl) id=([^\]]+)\]$/);
  assert.equal(file, path);
  assert.equal(readLog(file).find(e => e.item?.id === id).item.summary, full + 'Z');
});

test('fact identity: update returns active ID; clear retires it', t => {
  const { box, runId } = boardSandbox(t);
  const add = (key, text) => box.json(['fact', 'add', text, '--key', key, '--run', runId]).factId;
  assert.equal(add('build', 'old'), 'F1');
  assert.equal(add('build', 'new'), 'F1');
  assert.deepEqual(box.json(['board', runId]).facts.map(f => [f.id, f.summary]), [['F1', 'new']]);
  assert.equal(add('test', 'check'), 'F2');
  box.json(['fact', 'clear', 'build', '--run', runId]);
  assert.equal(add('build', 'again'), 'F3');
});

test('fact identity: legacy update IDs stay reserved even when absent from board', t => {
  const { box, runId } = boardSandbox(t, ['F1', 'F2'].map(factId => ({ kind: 'fact-add', factId, key: 'old' })));
  assert.equal(box.json(['fact', 'add', 'fresh', '--run', runId]).factId, 'F3');
});

test('fact identity: concurrent adds and clears agree with incremental and full replay', async t => {
  const { box, runId, path, dir } = boardSandbox(t, ['stable', 'a', 'b'].map((key, i) => ({
    kind: 'fact-add', factId: 'F' + (i + 1), key, summary: 'old',
  })));
  const replay = join(dir, 'replay');
  mkdirSync(replay);
  const copy = () => writeFileSync(join(replay, 'events.jsonl'), readFileSync(path));
  copy();
  await loadBlackboard(replay, { runId });
  const fact = async (...args) => JSON.parse((await execFileAsync(process.execPath,
    [cli, 'fact', ...args, '--run', runId, '--json'], { env: box.env, cwd: box.repo })).stdout);
  const results = await Promise.all([
    ...['stable', 'a', 'b', 'c', 'd'].map(key => fact('add', 'new-' + key, '--key', key)),
    fact('clear', 'a'), fact('clear', 'b'),
  ]);
  copy();
  const delta = await loadBlackboard(replay, { runId });
  const fresh = join(dir, 'fresh');
  mkdirSync(fresh);
  writeFileSync(join(fresh, 'events.jsonl'), readFileSync(path));
  const full = await loadBlackboard(fresh, { runId, persist: false });
  assert.equal(delta.mode, 'incremental');
  assert.deepEqual(delta.state, full.state);
  const added = results.filter(r => r.factId);
  assert.equal(new Set(added.map(r => r.factId)).size, 5);
  for (const r of added) assert.equal(full.state.facts[r.factId]?.summary, r.summary);
});

test('run telemetry: launch and refresh assign distinct generations and skip dry runs', t => {
  const box = sandbox(t);
  const env = { HC_TERMINAL_ID: 'tpo' };
  mockHc(box, { terminals: [{ address: 'tpo', state: 'live', status: 'idle', turn: 1 }], trackRuns: true, cwd: box.repo });
  box.save(preset());
  const { runId, runDir } = box.json(['launch', 'v2-squad', '--cwd', box.repo, '--parent', 'tpo'], { env });
  const file = join(runDir, 'telemetry.jsonl');
  mockHc(box, { terminals: [
    { address: 'tpo', state: 'live', status: 'idle', turn: 1 },
    { address: 'tdev', cwd: box.repo, state: 'live', status: 'idle', labels: launchLabels(runId, 'dev', box.repo, 'tpo') },
  ] });
  const refresh = ['refresh', 'dev', '--run', runId, '--context', 'continue'];
  box.json([...refresh, '--dry-run'], { env });
  assert.equal(readLog(file).length, 1);
  box.json(refresh, { env });
  const entries = readLog(file);
  assert.deepEqual(entries.map(e => [e.kind, e.role, e.generation]), [['launch', 'dev', 1], ['launch', 'dev', 2]]);
  assert.notEqual(entries[0].launchId, entries[1].launchId);
  const runs = readLog(box.log).filter(r => r.args[0] === 'run');
  for (const [i, e] of entries.entries()) assert.ok(runs[i].args.includes('HJ_TEAM_LAUNCH_ID=' + e.launchId));
});

test('run telemetry: board records valid round hits and misses only, write failure is nonfatal', t => {
  const { box, dir, runId, path } = boardSandbox(t, verifierRound('S1', { qa: 'pass' }));
  const before = readFileSync(path);
  const file = join(dir, 'telemetry.jsonl');
  const args = ['board', runId, '--slice', 'S1'];
  box.json(args);
  assert.equal(existsSync(file), false);
  assert.equal(box.json([...args, '--round', '1']).settled, true);
  assert.match(box.command([...args, '--round', '2']).stderr, /Unknown round/);
  assert.deepEqual(readLog(file).map(e => [e.kind, e.slice, e.round, e.found]),
    [['round-lookup', 'S1', 1, true], ['round-lookup', 'S1', 2, false]]);
  assert.equal(statSync(file).mode & 0o777, 0o600);
  rmSync(file);
  mkdirSync(file);
  assert.equal(box.json([...args, '--round', '1']).settled, true);
  assert.deepEqual(readFileSync(path), before);
});

test('run telemetry: legacy briefs require an exact, unique first input and do not imply zero lookups', async t => {
  const { collectRunTelemetry } = await import('../skills/hj-team/scripts/lib/telemetry.mjs');
  const { box, dir, runId } = boardSandbox(t);
  const home = box.home, base = join(home, '.pi/agent/sessions/project');
  mkdirSync(base, { recursive: true });
  mkdirSync(join(dir, 'briefs'));
  const brief = join(dir, 'briefs/dev-2-abcdef.md');
  writeFileSync(brief, '');
  const session = (id, text) => writeFileSync(join(base, id + '.jsonl'), [
    { type: 'message', message: { role: 'user', content: [{ type: 'text', text }] } },
    { type: 'message', message: { role: 'assistant', responseId: 'r', usage: { input: 7 } } },
  ].map(e => JSON.stringify(e)).join('\n'));
  session('wrong', 'Read ' + brief + '.backup');
  session('match', 'Read ' + brief + '.');
  const result = await collectRunTelemetry(dir, { home, runId });
  assert.equal(result.roles.length, 1);
  assert.equal(result.roles[0].role, 'dev-2');
  assert.equal(result.roles[0].input, 7);
  assert.equal(result.roles[0].thinking, null);
  assert.equal(result.roundLookups, null);
  session('fork', 'Read ' + brief + '.');
  assert.equal((await collectRunTelemetry(dir, { home, runId })).roles.length, 0);
  assert.equal(existsSync(join(dir, 'telemetry.jsonl')), false);
});

test('run telemetry: an isolated lookup cannot establish coverage for a legacy run', async t => {
  const { recordRoundLookupTelemetry, collectRunTelemetry } = await import('../skills/hj-team/scripts/lib/telemetry.mjs');
  const { box, dir, runId } = boardSandbox(t);
  await recordRoundLookupTelemetry(dir, { runId, slice: 'S1', round: 1, found: true });
  assert.equal((await collectRunTelemetry(dir, { home: box.home, runId })).roundLookups, null);
  const retro = box.json(['meta-retro', runId, '--no-hindsight']);
  assert.doesNotMatch(retro.markdown, /Round lookups:/);
});

test('run telemetry: Pi counts empty responseId by row ID and excludes zero-usage errors', async t => {
  const { recordLaunchTelemetry, collectRunTelemetry } = await import('../skills/hj-team/scripts/lib/telemetry.mjs');
  const { box, dir, runId } = boardSandbox(t);
  const home = box.home, base = join(home, '.pi/agent/sessions/repo');
  mkdirSync(base, { recursive: true });
  await recordLaunchTelemetry(dir, { runId, launchId: 'L-pi', harness: 'pi', role: 'dev' });
  const reply = { id: 'one', message: { role: 'assistant', provider: 'google-ai-ultra', responseId: '',
    usage: { input: 10, output: 7, cacheRead: 4, cacheWrite: 0, reasoning: 2 } } };
  const error = { id: 'err', message: { role: 'assistant', responseId: 'failed', stopReason: 'error',
    usage: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } } };
  writeFileSync(join(base, 'session.jsonl'), [{ type: 'session', launchId: 'L-pi' }, reply, reply, { ...reply, id: 'two' }, error]
    .map(e => JSON.stringify(e)).join('\n'));
  const { roles: [dev] } = await collectRunTelemetry(dir, { home, runId });
  assert.deepEqual([dev.responses, dev.input, dev.output, dev.cacheRead, dev.cacheWrite, dev.thinking], [2, 20, 14, 8, 0, 4]);
});

test('run telemetry: a preserved old mtime does not hide a recent copy, and the cutoff allows clock skew', async t => {
  const { collectRunTelemetry } = await import('../skills/hj-team/scripts/lib/telemetry.mjs');
  const { box, dir, runId } = boardSandbox(t);
  const home = box.home, base = join(home, '.pi/agent/sessions/repo');
  mkdirSync(base, { recursive: true });
  const file = join(base, 'copy.jsonl');
  writeFileSync(file, JSON.stringify({ type: 'session', launchId: 'L-copy' }) + '\n');
  utimesSync(file, new Date(0), new Date(0));
  const { ctimeMs } = statSync(file);
  const count = async ts => (await collectRunTelemetry(dir, { home, runId, now: ctimeMs + 172800000,
    events: [{ kind: 'launch', launchId: 'L-copy', role: 'qa', briefPath: join(dir, 'brief.md'), ts }] })).roles.length;
  assert.equal(await count(ctimeMs + 23 * 3600000), 1);
  assert.equal(await count(ctimeMs + 25 * 3600000), 0);
  assert.equal(await count(undefined), 1);
});

test('run telemetry: attribute first inputs only, dedupe per harness, preserve unknowns and redact reports', async t => {
  const { recordLaunchTelemetry, recordRoundLookupTelemetry, collectRunTelemetry } = await import('../skills/hj-team/scripts/lib/telemetry.mjs');
  const { box, dir, runId, path } = boardSandbox(t);
  const home = box.home;
  const ts = '2026-01-01T00:00:00Z';
  const brief = role => join(dir, 'briefs', role + '-abcdef.md');
  mkdirSync(join(dir, 'briefs'));
  for (const [role, harness] of [['dev', 'pi'], ['lead', 'claude'], ['qa', 'agy']]) {
    writeFileSync(brief(role), 'private');
    await recordLaunchTelemetry(dir, { runId, launchId: 'L-secret-' + role, role, generation: 1, harness, briefPath: brief(role), ts });
  }
  await recordRoundLookupTelemetry(dir, { runId, slice: 'S1', round: 1, from: 'dev', found: true, ts });
  assert.equal(statSync(join(dir, 'telemetry.jsonl')).mode & 0o777, 0o600);
  assert.equal(readFileSync(path, 'utf8'), '');
  const session = (folder, rows, name = 'secret.jsonl') => {
    const base = join(home, folder);
    mkdirSync(base, { recursive: true });
    writeFileSync(join(base, name), rows.map(e => JSON.stringify(e)).join('\n') + '\n');
  };
  const pi = { type: 'message', message: { role: 'assistant', responseId: 'secret-response', durationMs: 2500,
    usage: { input: 10, output: 4, cacheRead: 2, cacheWrite: 0, reasoning: 1, cost: { total: 0.2 } } } };
  session('.pi/agent/sessions/repo', [{ type: 'session', launchId: 'L-secret-dev' }, pi, pi]);
  const user = content => ({ type: 'message', message: { role: 'user', content } });
  session('.pi/agent/sessions/repo', [user('unrelated'), user(brief('dev')), pi], 'unrelated.jsonl');
  const block = { type: 'assistant', requestRef: 'req-private', message: { role: 'assistant',
    usage: { input_tokens: 3, output_tokens: 8, cache_read_input_tokens: 5, cache_creation_input_tokens: 2,
      output_tokens_details: { thinking_tokens: 6 } } } };
  session('.claude/projects/repo', [{ type: 'user', message: { role: 'user', content: 'Read ' + brief('lead') + '.' } },
    { type: 'api-request', id: 'req-private', timestamp: ts }, { ...block, timestamp: '2026-01-01T00:00:01Z' },
    { ...block, timestamp: '2026-01-01T00:00:04Z' }]);
  const step = { type: 'PLANNER_RESPONSE', status: 'DONE', step_index: 0, input_tokens: 11, output_tokens: 12, cache_read_tokens: 7 };
  session('.gemini/antigravity-cli/brain/secret/.system_generated/logs',
    [{ type: 'USER_INPUT', content: 'Read ' + brief('qa') }, step, step, { ...step, status: 'RUNNING', step_index: 1 }], 'transcript.jsonl');
  const telemetry = await collectRunTelemetry(dir, { home, runId });
  assert.deepEqual(telemetry.roundLookups, { total: 1, found: 1, missing: 0 });
  assert.equal(telemetry.roles.length, 3);
  for (const [role, expected] of [
    ['dev', [1, 10, 4, 2, 0, 1, 0.2, 'pi-estimate', 2.5, 2.5]],
    ['lead', [1, 3, 8, 5, 2, 6, null, null, 4, 4]],
    ['qa', [1, 11, 12, 7, null, null, null, null, null, null]],
  ]) {
    const v = telemetry.roles.find(v => v.role === role);
    assert.deepEqual([v.responses, v.input, v.output, v.cacheRead, v.cacheWrite, v.thinking, v.costUsd, v.costSource, v.latencyP50Sec, v.latencyP90Sec], expected);
    assert.equal(v.sessionHashes.length, 1);
    assert.match(v.sessionHashes[0], /^[a-f0-9]{8}$/);
  }
  const retro = box.json(['meta-retro', runId, '--no-hindsight']);
  assert.deepEqual(retro.telemetry, telemetry);
  assert.match(retro.markdown, /## Run Telemetry \(Harness Usage & Lookups\)/);
  assert.match(retro.markdown, /Round lookups: 1/);
  assert.doesNotMatch(JSON.stringify(telemetry) + retro.markdown, /secret|private|abcdef\.md|\.jsonl|\/sessions\//);
  assert.equal('telemetry' in retro.audit, false);
});

test('round evidence: stopped run retains adopted originals, not replacements or late votes', t => {
  const box = sandbox(t);
  const dir = join(box.home, '.local/state/hj-team/runs/ab1234');
  mkdirSync(dir, { recursive: true });
  const args = ['board', 'ab1234', '--slice', 'S1', '--round'];
  const first = 'a'.repeat(250) + '\n  file.rs:12';
  const second = 'b'.repeat(250) + '\nother.rs:3';
  const events = [
    { kind: 'ready', from: 'dev', to: 'qa' },
    { from: 'qa', verdict: 'fail', summary: 'old' },
    { from: 'qa', verdict: 'fail', summary: first, artifact: '/tmp/proof.md' },
    { from: 'other', verdict: 'fail', summary: second },
    { from: 'reviewer', verdict: 'pass', summary: 'file.rs:12' },
    { from: 'ignored', verdict: 'pass', summary: 'not counted' },
  ];
  const save = () => writeFileSync(join(dir, 'events.jsonl'), events.map(e => JSON.stringify({ slice: 'S1', round: 1, ...e })).join('\n') + '\n');
  save();
  const pending = box.json([...args, '1']);
  assert.equal(pending.settled, false);
  assert.equal(pending.verdicts.qa.summary, first);
  events.push(
    { settled: true, verdicts: { qa: 'fail', other: 'fail', reviewer: 'pass' } },
    { from: 'qa', verdict: 'pass', summary: 'late' },
    { settled: true, verdicts: { qa: 'pass' } },
    { kind: 'ready', from: 'dev', to: 'qa', round: 2 },
    { from: 'qa', verdict: 'pass', summary: 'fixed', round: 2 },
    { settled: true, verdicts: { qa: 'pass' }, round: 2 },
  );
  save();
  writeFileSync(join(dir, 'meta.json'), JSON.stringify({ stoppedAt: new Date().toISOString() }));
  const result = box.json([...args, '1']);
  assert.equal(result.settled, true);
  assert.deepEqual(Object.keys(result.verdicts).sort(), ['other', 'qa', 'reviewer']);
  assert.equal(result.verdicts.qa.summary, first);
  assert.equal(result.verdicts.other.summary, second);
  assert.equal(result.verdicts.reviewer.verdict, 'pass');
  assert.equal(result.verdicts.reviewer.summary, 'file.rs:12');
  assert.deepEqual(result.late.map(v => v.summary), ['late']);
  const output = box.run([...args, '1']).stdout;
  for (const value of [first, second, '/tmp/proof.md']) assert.ok(output.includes(value));
  for (const value of ['0', '-1', '1.5', '1x', '3']) assert.notEqual(box.command([...args, value]).status, 0);
  assert.notEqual(box.command(['board', 'ab1234', '--round', '1']).status, 0);
});

for (const [count, size, queued, clipped] of [
  [1, 1000, false, false], [1, 1500, false, true], [1, 1000, true, false],
  [2, 700, true, true], [8, 800, true, true], [2, 220, false, false],
]) test(`round evidence: ${count} FAIL × ${size}, queued=${queued}`, t => {
  const box = sandbox(t);
  const runId = 'ab1234';
  const dir = join(box.home, '.local/state/hj-team/runs', runId);
  mkdirSync(dir, { recursive: true });
  const ids = Array.from({ length: count }, (_, i) => 'rev' + i);
  const roles = [role('dev'), ...ids.map(id => role(id, { readOnly: true, verify: true }))];
  mockHc(box, { terminals: [
    { address: 'tpo', state: 'live', status: 'working', turn: 2 },
    ...roles.map(({ id }) => ({ address: 't' + id, state: 'live', status: 'idle', turn: 1, cwd: box.repo, labels: launchLabels(runId, id, box.repo, 'tpo') })),
  ] });
  const poNotify = queued ? 'exceptions' : 'all';
  writeFileSync(join(dir, 'meta.json'), JSON.stringify({ runId, presetId: 'v2-squad', parent: 'tpo', projectRoot: box.repo, poNotify }));
  writeFileSync(join(dir, 'preset.json'), JSON.stringify(preset({ roles, poNotify })));
  const path = join(dir, 'events.jsonl');
  const summary = 'x'.repeat(size);
  const events = [
    ...ids.map(to => ({ kind: 'ready', from: 'dev', to })),
    ...ids.slice(1).map(from => ({ kind: 'review', from, to: 'dev', verdict: 'fail', summary, artifact: `/tmp/${from}.md` })),
  ];
  writeFileSync(path, events.map(e => JSON.stringify({ slice: 'S1', round: 1, ...e })).join('\n') + '\n');
  box.json(['send', 'dev', summary, '--slice', 'S1', '--verdict', 'fail', '--artifact', '/tmp/rev0.md', '--run', runId], { env: { HC_TERMINAL_ID: 'trev0' } });
  const log = readLog(path);
  assert.equal(log.find(e => e.settled).failHighlights.split(' | ')[0], 'rev0 ✗: ' + 'x'.repeat(199) + '…');
  const notice = queued ? log.find(e => e.item?.kind === 'settled-fail').item.summary
    : readLog(box.log).find(e => e.args[0] === 'send' && e.args.at(-2) === 'tpo').args.at(-1);
  assert.doesNotMatch(log.find(e => e.settled).failHighlights, /artifact:|\n/);
  if (queued) assert.doesNotMatch(notice, /artifact:|\n/);
  else {
    const rows = notice.split('\n').slice(1);
    assert.equal(rows.length, count);
    for (const [i, id] of ids.entries()) {
      assert.ok(rows[i].startsWith(`- ${id} ✗: `));
      assert.ok(rows[i].includes(` [artifact: /tmp/${id}.md]`));
    }
    const { slice } = box.json(['board', runId, '--slice', 'S1']);
    for (const id of ids) assert.equal(slice.verdicts[id].artifact, `/tmp/${id}.md`);
  }
  const pointer = 'hj-team board ab1234 --slice S1 --round 1';
  assert.equal(notice.includes(pointer), clipped);
  if (clipped) assert.ok(notice.indexOf(pointer) < notice.indexOf('rev0 ✗:'));
  const cap = count === 8 ? 450 : 1200;
  assert.ok(notice.includes('rev0 ✗: ' + (size > cap ? 'x'.repeat(cap - 1) + '…' : summary)));
  if (queued && clipped) assert.ok(formatPoDigestBatch({ items: [log.find(e => e.item?.kind === 'settled-fail').item] }, { runId }).digest.includes(pointer));
});

test('interrupt budget (poNotify=digest), peer mailbox, --stdin backticks, inline FAIL, and flush-po', t => {
  const box = sandbox(t);
  mockHc(box, {
    terminals: [{ address: 'tpo', name: 'po', state: 'live', status: 'working', turn: 2 }],
    trackRuns: true,
    cwd: box.repo,
  });
  box.save(preset({
    poNotify: 'digest',
    peerDelivery: 'mailbox',
    roles: [
      role('dev', { scalable: true, talksTo: ['reviewer'] }),
      role('reviewer', { readOnly: true, verify: true }),
    ],
  }));

  const launched = box.json(['launch', 'v2-squad', '--cwd', box.repo, '--roles', 'dev=2,reviewer', '--parent', 'tpo'], { env: { HC_TERMINAL_ID: 'tpo' } });
  const runId = launched.runId;
  const poEnv = { HC_TERMINAL_ID: 'tpo' };
  const devEnv = { HC_TERMINAL_ID: 'tdev' };
  const dev2Env = { HC_TERMINAL_ID: 'tdev-2' };
  const revEnv = { HC_TERMINAL_ID: 'treviewer' };

  mockHc(box, {
    terminals: [
      { address: 'tpo', name: 'po', state: 'live', status: 'working', turn: 2 },
      { address: 'tdev', name: `${runId}-dev`, cwd: box.repo, state: 'live', status: 'working', turn: 0, labels: launchLabels(runId, 'dev', box.repo, 'tpo') },
      { address: 'tdev-2', name: `${runId}-dev-2`, cwd: box.repo, state: 'live', status: 'working', turn: 0, labels: launchLabels(runId, 'dev-2', box.repo, 'tpo') },
      { address: 'treviewer', name: `${runId}-reviewer`, cwd: box.repo, state: 'live', status: 'idle', turn: 1, labels: launchLabels(runId, 'reviewer', box.repo, 'tpo') },
    ],
  });

  // 1. Send with --stdin containing backticks & shell metacharacters (zero escaping bugs).
  const s1 = box.json(['send', 'dev', '--stdin', '--accept', 'Compiles cleanly', '--run', runId], {
    env: poEnv,
    input: 'Fix `detail.rs:559` with $(echo safe) & "quotes"\n',
  });
  assert.equal(s1.slice, 'S1');
  assert.match(s1.summary, /`detail\.rs:559`/);

  // 2. Peer worker sends to working dev -> queued in peer mailbox (0 Steering PTY interrupt!).
  const peerMsg = box.json(['send', 'dev', 'FYI: finished golden v4', '--kind', 'result', '--run', runId], { env: dev2Env });
  assert.equal(peerMsg.queuedInMailbox, true);
  assert.equal(peerMsg.sent, false);

  // 3. Tier-0 silent progress report -> 0 PTY interrupts!
  const rep = box.json(['report', 'Running targeted tests', '--slice', 'S1', '--run', runId], { env: devEnv });
  assert.equal(rep.interrupts, 0);

  // 4. Routine result to parent under poNotify=digest -> queued in PO inbox (0 PTY interrupt!).
  const resToPo = box.json(['send', 'parent', 'Intermediate update', '--kind', 'result', '--slice', 'S1', '--run', runId], { env: devEnv });
  assert.equal(resToPo.queuedInPoInbox, true);
  assert.equal(resToPo.sent, false);

  // 5. dev marks S1 ready: routine ready goes to PO inbox (0 PTY interrupt) AND drains dev's peer mailbox!
  writeFileSync(join(box.repo, 'app.js'), 'export const ok = true;\n');
  const r1 = box.json(['ready', 'S1', 'Implemented fix', '--no-preview', '--run', runId], { env: devEnv });
  assert.equal(r1.queuedInPoInbox, true);
  assert.equal(r1.parentNotified, false);
  assert.equal(r1.inboxMessages.length, 1);
  assert.match(r1.inboxMessages[0].summary, /golden v4/);

  // 6. Reviewer submits FAIL -> PO gets immediate settled notification WITH inline FAIL reason!
  const beforeSends = readLog(box.log).filter(x => x.args[0] === 'send' && x.args.at(-2) === 'tpo').length;
  const revFail = box.json(['send', 'dev', 'Null pointer in edge case at app.js:1', '--slice', 'S1', '--verdict', 'fail', '--run', runId], { env: revEnv });
  assert.equal(revFail.parentSettled, true);
  const poSends = readLog(box.log).filter(x => x.args[0] === 'send' && x.args.at(-2) === 'tpo');
  assert.equal(poSends.length, beforeSends + 1);
  assert.match(poSends.at(-1).args.at(-1), /reviewer ✗: Null pointer in edge case at app\.js:1/);

  // 7. flush-po respects PO working status (skips unless idle or --force).
  const flushSkipped = box.json(['flush-po', '--run', runId], { env: poEnv });
  assert.equal(flushSkipped.flushed, false);
  assert.match(flushSkipped.skippedReason, /working/);

  // Once PO is idle, flush-po delivers 1 single coalesced digest & clears inbox.
  mockHc(box, {
    terminals: [
      { address: 'tpo', name: 'po', state: 'live', status: 'idle', turn: 3 },
      { address: 'tdev', name: `${runId}-dev`, cwd: box.repo, state: 'live', status: 'idle', turn: 1, labels: launchLabels(runId, 'dev', box.repo, 'tpo') },
    ],
  });
  const flushed = box.json(['flush-po', '--run', runId], { env: poEnv });
  assert.equal(flushed.flushed, true);
  assert.match(flushed.digest, /PO Digest/);
  const inboxAfter = box.json(['inbox', '--run', runId], { env: poEnv });
  assert.equal(inboxAfter.items.length, 0);
});

test('sparse verifyWhen routing, vendor diff exclusion, Stage-0 Write-Set & readyGate + waivers, and Wave DAG auto-unblock', t => {
  const box = sandbox(t);
  mockHc(box, {
    terminals: [{ address: 'tpo', name: 'po', state: 'live', status: 'idle', turn: 1 }],
    trackRuns: true,
    cwd: box.repo,
  });
  // Stage-0 readyGate fails if fail.flag exists (simulating external known-red test `demo_snapshot_schema_is_versioned`).
  const failFlag = join(box.cwd, 'fail.flag');
  box.save(preset({
    readyGate: `if [ -f "${failFlag}" ]; then echo "test demo_snapshot_schema_is_versioned ... FAILED"; cat "${failFlag}" >&2; exit 1; fi`,
    roles: [
      role('dev', { scalable: true }),
      role('reviewer', { readOnly: true, verify: true }),
      role('web-qa', { readOnly: true, verify: true, verifyWhen: { paths: ['ui/**'], tags: ['visual'] } }),
    ],
  }));

  const launched = box.json(['launch', 'v2-squad', '--cwd', box.repo, '--roles', 'dev=2,reviewer,web-qa', '--parent', 'tpo'], { env: { HC_TERMINAL_ID: 'tpo' } });
  const runId = launched.runId;
  const poEnv = { HC_TERMINAL_ID: 'tpo' };
  const devEnv = { HC_TERMINAL_ID: 'tdev' };
  const revEnv = { HC_TERMINAL_ID: 'treviewer' };

  mockHc(box, {
    terminals: [
      { address: 'tpo', name: 'po', state: 'live', status: 'idle', turn: 1 },
      { address: 'tdev', name: `${runId}-dev`, cwd: box.repo, state: 'live', status: 'idle', turn: 0, labels: launchLabels(runId, 'dev', box.repo, 'tpo') },
      { address: 'tdev-2', name: `${runId}-dev-2`, cwd: box.repo, state: 'live', status: 'idle', turn: 0, labels: launchLabels(runId, 'dev-2', box.repo, 'tpo') },
      { address: 'treviewer', name: `${runId}-reviewer`, cwd: box.repo, state: 'live', status: 'idle', turn: 0, labels: launchLabels(runId, 'reviewer', box.repo, 'tpo') },
      { address: 'tweb-qa', name: `${runId}-web-qa`, cwd: box.repo, state: 'live', status: 'idle', turn: 0, labels: launchLabels(runId, 'web-qa', box.repo, 'tpo') },
    ],
  });

  // 1. Wave 0 slice S1 owns `core/**`; Wave 1 slice S2 depends on S1 -> held in blocked-dep!
  const s1 = box.json(['send', 'dev', 'Update core schema v4', '--accept', 'core schema updated', '--owns', 'core/**', '--run', runId], { env: poEnv });
  const s2 = box.json(['send', 'dev-2', 'Build consumer on schema v4', '--accept', 'consumer passes', '--depends-on', s1.slice, '--owns', 'app/**', '--run', runId], { env: poEnv });
  assert.equal(s2.waitingDeps, true);
  assert.deepEqual(s2.unmetDeps, [s1.slice]);
  assert.equal(s2.sent, false);

  // 2. Write-Set conflict rejected with --strict-owns.
  const conflictRes = box.command(['send', 'dev-2', 'Overlap core', '--accept', 'ok', '--owns', 'core/schema.rs', '--strict-owns', '--run', runId], { env: poEnv });
  assert.equal(conflictRes.status, 1);
  assert.match(conflictRes.stderr, /Write-Set conflict/);

  // 3. Stage-0 Write-Set boundary rejects out-of-scope edits before waking any verifier!
  mkdirSync(join(box.repo, 'core'), { recursive: true });
  mkdirSync(join(box.repo, 'vendor/pkg'), { recursive: true });
  writeFileSync(join(box.repo, 'core/schema.rs'), 'pub const V: u32 = 4;\n');
  writeFileSync(join(box.repo, 'vendor/pkg/huge.rs'), 'x'.repeat(20000) + '\n'); // auto-excluded!
  writeFileSync(join(box.repo, 'rogue.rs'), 'bad\n');
  const oosFail = box.command(['ready', s1.slice, 'Edited rogue', '--no-preview', '--run', runId], { env: devEnv });
  assert.equal(oosFail.status, 1);
  assert.match(oosFail.stderr, /Stage-0 Write-Set gate rejected/);
  const bypass = box.command(['ready', s1.slice, 'Skip build', '--from', 'dev', '--no-gate', '--no-preview', '--run', runId], { env: poEnv });
  assert.equal(bypass.status, 1);
  assert.match(bypass.stderr, /Write-Set gate rejected/);
  rmSync(join(box.repo, 'rogue.rs'));

  // 4. Stage-0 readyGate rejects unwaived failure (0 verifier tokens!), then PASSES automatically once waived!
  writeFileSync(failFlag, '');
  const gateFail = box.command(['ready', s1.slice, 'With red gate', '--no-preview', '--run', runId], { env: devEnv });
  assert.equal(gateFail.status, 1);
  assert.match(gateFail.stderr, /Stage-0 readyGate failed for S1 \(exit 1, .*Full output: run `if \[ -f/);

  // Add declarative waiver on Blackboard.
  const waiver = box.json(['waive', 'add', 'demo_snapshot_schema_is_versioned', '--owner', s1.slice, '--reason', 'Schema regen in S1', '--run', runId], { env: poEnv });
  assert.equal(waiver.waiverId, 'W1');

  writeFileSync(failFlag, 'error[E0502]: cannot borrow');
  const mixed = box.command(['ready', s1.slice, 'Also a build error', '--no-preview', '--run', runId], { env: devEnv });
  assert.equal(mixed.status, 1);
  assert.match(mixed.stderr, /E0502/);
  const events = () => readLog(join(box.home, '.local/state/hj-team/runs', runId, 'events.jsonl'));
  assert.ok(!events().some(event => event.kind === 'ready'));
  writeFileSync(failFlag, '');

  // Now S1 ready succeeds:
  // - vendor/pkg/huge.rs is EXCLUDED from diff (only core/schema.rs!)
  // - readyGate failure is auto-waived by W1!
  // - web-qa is SKIPPED by verifyWhen (no ui/** changed!), ONLY reviewer is woken!
  const r1 = box.json(['ready', s1.slice, 'Schema v4 ready', '--no-preview', '--run', runId], { env: devEnv });
  assert.deepEqual(r1.changedFiles, ['core/schema.rs']);
  assert.deepEqual(r1.verifiers.map(v => v.id), ['reviewer']);
  assert.deepEqual(r1.skippedVerifiers.map(v => v.id), ['web-qa']);
  assert.equal(r1.waivedBy.length, 1);
  assert.deepEqual(events().find(event => event.kind === 'ready').waivedBy, r1.waivedBy);
  assert.match(r1.waivedBy[0], /Schema regen in S1/);

  // 5. Reviewer passes S1 -> S1 settles -> Wave DAG AUTOMATICALLY unblocks & delivers S2 to dev-2 AND auto-clears W1!
  const proof = 'Schema verified. ' + '📎 '.repeat(350) + 'last assertion';
  const passRes = box.json(['send', 'dev', proof, '--slice', s1.slice, '--verdict', 'pass', '--run', runId], { env: revEnv });
  const notice = readLog(box.log).find(x => x.args[0] === 'send' && x.args.at(-1).includes(`[review ${s1.slice} pass ← reviewer]`)).args.at(-1);
  assert.ok(notice.includes('Schema verified.') && notice.includes(`hj-team board ${runId} --slice ${s1.slice} --round 1`));
  assert.ok(notice.length < proof.length && !notice.includes('�'));
  const board = box.json(['board', runId, '--slice', s1.slice], { env: devEnv });
  assert.equal(board.slice.verdicts.reviewer.summary, proof);
  assert.equal(passRes.unblockedSlices.length, 1);
  assert.equal(passRes.unblockedSlices[0].slice, s2.slice);
  assert.equal(passRes.unblockedSlices[0].owner, 'dev-2');
  const dev2Sends = readLog(box.log).filter(x => x.args[0] === 'send' && x.args.at(-2) === 'tdev-2');
  assert.ok(dev2Sends.some(x => x.args.at(-1).includes(`[parent/handoff ${s2.slice}]`)));

  const waiversAfter = box.json(['waive', 'list', '--run', runId], { env: poEnv });
  assert.equal(waiversAfter.count, 0, 'waiver owned by S1 auto-cleared when S1 passed');

  mkdirSync(join(box.repo, 'app'));
  writeFileSync(join(box.repo, 'app/consumer.rs'), 'use core;');
  const skip = ['ready', s2.slice, 'PO verified separately', '--from', 'dev-2', '--no-gate', '--no-preview', '--run', runId, '--json', '--', 'app'];
  const denied = box.command(skip, { env: { HC_TERMINAL_ID: 'tdev-2' } });
  assert.equal(denied.status, 1);
  assert.match(denied.stdout, /Only parent/);
  const skipped = JSON.parse(box.command(skip, { env: poEnv }).stdout);
  assert.deepEqual(skipped.gateSkipped, { by: 'tpo', reason: 'PO verified separately' });
  for (const kind of ['ready', 'result']) {
    assert.deepEqual(events().find(e => e.slice === s2.slice && e.kind === kind).gateSkipped, skipped.gateSkipped);
  }
});

test('errors and cut text tell the agent what happened and where the rest is', async t => {
  const { readyGateError } = await import('../skills/hj-team/scripts/lib/slices.mjs');
  const timedOut = readyGateError('S1', 'cargo test', { killed: true, signal: 'SIGTERM', code: null, stdout: 'Compiling' });
  assert.match(timedOut, /timed out after 60s for S1: Compiling .*neither passed nor failed.*nothing was recorded.*run `cargo test`/);
  // `tsc` exits 2 and prints its errors on stdout.
  const failed = readyGateError('S1', 'tsc', { code: 2, stdout: `${'x'.repeat(400)}TS2322`, stderr: '' });
  assert.match(failed, /failed for S1 \(exit 2, .*…x+TS2322 \| Full output: run `tsc`/);
  assert.match(readyGateError('S1', 'tsc', { code: 2 }), /: no output \|/);
  assert.match(readyGateError('S1', 'tsc', new Error('stdout maxBuffer length exceeded')), /failed for S1 \(stdout maxBuffer length exceeded, /);

  assert.match(cliFailureMessage({ killed: true, message: 'Command failed: node' }), /Timed out after 70s\. It may already have taken effect: check team_status/);
  assert.equal(cliFailureMessage({ message: 'raw' }, { parsed: { error: { message: 'No live sender' } }, stderr: 'noise' }), 'No live sender');

  const progress = summary => formatPoDigest({ items: [{ id: 'p1', kind: 'progress', from: 'dev', summary }] }, { runId: 'abc123' });
  assert.match(progress('y'.repeat(141)), /dev: y{139}…$/m);
  assert.match(progress('y'.repeat(140)), /dev: y{140}$/m);

  const box = sandbox(t);
  const env = { HC_TERMINAL_ID: 'tpo' };
  const po = { address: 'tpo', state: 'live', status: 'idle', turn: 1 };
  mockHc(box, { terminals: [po], trackRuns: true, cwd: box.repo });
  box.save(preset());
  const { runId } = box.json(['launch', 'v2-squad', '--cwd', box.repo, '--parent', 'tpo'], { env });
  mockHc(box, { terminals: [po, { address: 'tdev', cwd: box.repo, state: 'live', status: 'idle', labels: launchLabels(runId, 'dev', box.repo, 'tpo') }] });
  for (let i = 0; i < 33; i++) writeFileSync(join(box.repo, `new-${i}.txt`), 'x');
  const refreshed = box.json(['refresh', 'dev', '--run', runId, '--context', 'continue'], { env });
  const brief = readFileSync(refreshed.briefPath, 'utf8');
  assert.match(brief, /`… \+3 more \(git status --short\)`/);
  assert.doesNotMatch(brief, /quota exhausted/);
});

test('team_status shortens only prose, on character boundaries, and names where the full text is', () => {
  const url = `https://example.test/preview?item=${'a'.repeat(400)}&view=diff`;
  const pattern = `src/${'b'.repeat(400)}.snap`;
  const long = `${'x'.repeat(299)}📎tail`;
  const { runs: [run] } = statusView([{
    runId: 'abc123', projectRoot: `/${'c'.repeat(400)}`, roles: [],
    slices: [{ id: 'S1', url, summary: long, accept: 'x'.repeat(300) }],
    facts: [{ id: 'F1', summary: 'y'.repeat(300_000) }],
    waivers: [{ id: 'W1', pattern, reason: long }],
    humanItems: [{ id: 'H1', summary: long, context: 'z'.repeat(300_000) }],
  }]);
  assert.equal(run.projectRoot.length, 401);
  assert.equal(run.slices[0].url, url);
  assert.equal(run.waivers[0].pattern, pattern);
  assert.equal(run.slices[0].accept, 'x'.repeat(300));
  // The Node broker's board.get has no human items, so their text must point at `human list`.
  for (const [text, source] of [
    [run.slices[0].summary, /team_board/], [run.waivers[0].reason, /team_board/],
    [run.humanItems[0].summary, /hj-team human list --run abc123/],
  ]) {
    assert.ok(text.startsWith(`${'x'.repeat(299)}📎`) && !text.includes('tail'));
    assert.match(text, source);
  }
  assert.ok(JSON.stringify(run).length < 5000);
});

test('status detects low-turn pi context >= 65% (turn=0 bugfix), Hindsight isolation, prefix-cache brief, and MCP server', async t => {
  const box = sandbox(t);
  mockHc(box, {
    terminals: [{ address: 'tpo', name: 'po', state: 'live', status: 'idle', turn: 1 }],
    trackRuns: true,
    cwd: box.repo,
  });
  box.save(preset({
    roles: [
      role('dev', { hindsight: 'off' }),
      role('advisor', { readOnly: true, hindsight: 'read' }),
    ],
  }));

  const launched = box.json([
    'launch', 'v2-squad', '--cwd', box.repo, '--roles', 'dev,advisor',
    '--task', 'Optimize startup font scan', '--parent', 'tpo',
  ], { env: { HC_TERMINAL_ID: 'tpo' } });
  const runId = launched.runId;
  const poEnv = { HC_TERMINAL_ID: 'tpo' };

  // Verify Hindsight env isolation & semantic-first kickoff on advisor (hindsight=read) vs dev (hindsight=off).
  const runCalls = readLog(box.log).filter(x => x.args[0] === 'run');
  const devRun = runCalls.find(x => x.args.includes('hc.team.role=dev'));
  const advRun = runCalls.find(x => x.args.includes('hc.team.role=advisor'));
  assert.ok(devRun.args.includes('HINDSIGHT_DISABLED=1'));
  assert.ok(devRun.args.includes('HINDSIGHT_RETAIN_SESSIONS=0'));
  assert.ok(!advRun.args.includes('HINDSIGHT_DISABLED=1'));
  assert.ok(advRun.args.includes('HINDSIGHT_RETAIN_SESSIONS=0'));

  const sends = readLog(box.log).filter(x => x.args[0] === 'send');
  const advKickoff = sends.find(x => x.args.at(-2) === 'tadvisor').args.at(-1);
  assert.match(advKickoff, /^Task: Optimize startup font scan — Read /);

  // Verify Prefix-Cache friendly brief layout: Role instructions come BEFORE dynamic Task!
  const devBrief = readFileSync(launched.roles.find(r => r.id === 'dev').briefPath, 'utf8');
  assert.ok(devBrief.indexOf('## Role instructions') < devBrief.indexOf('## Task'));

  // Regression test for pi turn=0 high context% bug!
  mockHc(box, {
    terminals: [
      { address: 'tpo', name: 'po', state: 'live', status: 'idle', turn: 1 },
      { address: 'tdev', name: `${runId}-dev`, cwd: box.repo, state: 'live', status: 'working', turn: 0, labels: launchLabels(runId, 'dev', box.repo, 'tpo') },
      { address: 'tadvisor', name: `${runId}-advisor`, cwd: box.repo, state: 'live', status: 'idle', turn: 1, labels: launchLabels(runId, 'advisor', box.repo, 'tpo') },
    ],
    readText: {
      tdev: 'working...\n↑956k ↓215k R95M CH98.8% $13.591 (sub) 78.4%/272k (auto)  (openai) gpt-6.2-sol • high\n',
    },
  });
  const [st] = box.json(['status', runId], { env: poEnv });
  const devRole = st.roles.find(r => r.id === 'dev');
  assert.equal(devRole.turn, 0);
  assert.equal(devRole.contextPct, 78);
  assert.equal(devRole.contextHeavy, true);

  // Verify fact add + decision log + clean Hindsight decision export!
  box.json(['fact', 'add', 'Use private dev.hj.desk.persona bundle for isolated e2e', '--key', 'bundle-id', '--run', runId], { env: poEnv });
  box.json(['decision', 'log', 'Startup font cache', '--importance', '5', '--decision', 'Skip system font enumeration', '--why', 'Saves 490ms cold boot', '--run', runId], { env: poEnv });
  const exp = box.json(['decision', 'export', '--run', runId], { env: poEnv });
  assert.equal(exp.decisionCount, 1);
  assert.equal(exp.factCount, 1);
  assert.match(exp.markdown, /Skip system font enumeration/);
  assert.match(exp.markdown, /dev\.hj\.desk\.persona/);

  // End-to-end typed MCP server JSON-RPC test (initialize, tools/list, team_board, team_fact).
  const mcpEnv = { ...box.env, HC_TERMINAL_ID: 'tpo' };
  const initResp = await handleJsonRpcMessage({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: '2025-03-26' } }, { env: mcpEnv });
  assert.equal(initResp.result.serverInfo.name, 'hj-team');
  const listResp = await handleJsonRpcMessage({ jsonrpc: '2.0', id: 2, method: 'tools/list' }, { env: mcpEnv });
  assert.ok(listResp.result.tools.some(tool => tool.name === 'team_board'));
  assert.ok(listResp.result.tools.some(tool => tool.name === 'team_send'));

  const boardResp = await handleJsonRpcMessage({
    jsonrpc: '2.0', id: 3, method: 'tools/call',
    params: { name: 'team_board', arguments: { runId } },
  }, { env: mcpEnv });
  assert.equal(boardResp.result.isError, false);
  assert.equal(boardResp.result.structuredContent.runId, runId);
  assert.equal(boardResp.result.structuredContent.facts.length, 1);
  assert.equal(boardResp.result.structuredContent.decisionCount, 1);

  // team_status keeps what its description promises and leaves finished slices, events, and editor data to the CLI.
  for (const args of [{ runId }, {}]) {
    const statusResp = await handleJsonRpcMessage({
      jsonrpc: '2.0', id: 4, method: 'tools/call', params: { name: 'team_status', arguments: args },
    }, { env: mcpEnv });
    assert.equal(statusResp.result.isError, false, statusResp.result.content[0].text);
    const { count, runs: [st2, ...others] } = statusResp.result.structuredContent;
    assert.deepEqual([count, others], [1, []]);
    assert.equal(st2.runId, runId);
    assert.equal(st2.facts.length, 1);
    assert.equal(st2.decisionCount, 1);
    const dev = st2.roles.find(r => r.id === devRole.id);
    assert.equal(dev.address, devRole.address);
    assert.equal(dev.contextPct, 78);
    assert.equal(dev.contextHeavy, true);
    for (const key of ['events', 'otherPresetRoles', 'availableRoles', 'workflow', 'poProtocol']) assert.ok(!(key in st2), key);
    assert.ok(!('latestEvent' in dev));
  }

  // Also test real stdio framing via `hj-team mcp` subprocess (NDJSON).
  const mcpStdout = await new Promise((resolvePromise, rejectPromise) => {
    const child = spawn(process.execPath, [cli, 'mcp'], { env: mcpEnv });
    let out = '';
    child.stdout.on('data', d => { out += d.toString(); });
    child.on('error', rejectPromise);
    child.on('close', () => resolvePromise(out));
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id: 10, method: 'ping' }) + '\n');
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id: 11, method: 'tools/call', params: { name: 'team_fact', arguments: { action: 'list', runId } } }) + '\n');
    child.stdin.end();
  });
  const replies = mcpStdout.trim().split('\n').map(JSON.parse);
  assert.equal(replies.length, 2);
  assert.deepEqual(replies[0].result, {});
  assert.equal(replies[1].result.structuredContent.count, 1);
});

test('SQLite WAL + UDS binary broker, priority dedupe MQ, atomic Work-Stealing DAG, Pub/Sub, Rust client, and meta-audit', async t => {
  const box = sandbox(t);
  const runsDir = join(box.home, '.local/state/hj-team/runs');
  const runId = 'b20001';
  const runDir = join(runsDir, runId);
  mkdirSync(runDir, { recursive: true });
  writeFileSync(join(runDir, 'meta.json'), JSON.stringify({ runId, presetId: 'v2-squad', parent: 'tpo', projectRoot: box.repo }));
  writeFileSync(join(runDir, 'events.jsonl'), `${JSON.stringify({
    ts: '2026-12-03T09:00:00.000Z', from: 'parent', to: 'dev', kind: 'handoff', slice: 'S1', summary: 'Init', accept: 'ok',
  })}\n`);

  const sockPath = join(box.cwd, 'broker.sock');
  const dbPath = join(box.cwd, 'broker.db');
  const flushedDigests = [];
  const server = new TeamBrokerServer({
    socketPath: sockPath,
    dbPath,
    runsDir,
    watchHcEvents: false,
    flushDebounceMs: 40,
    onPoIdleFlush: async (rid, addr, digest) => { flushedDigests.push({ rid, addr, digest }); },
  });
  await server.start();
  t.after(async () => { await server.stop(); });

  const client = new TeamBrokerClient(sockPath);
  t.after(() => client.close());

  // 1. Ping + hot RAM board cache hit
  const ping = await client.call('ping');
  assert.equal(ping.pong, true);
  const b1 = await client.call('board.get', { runId });
  assert.equal(b1.eventCount, 1);
  const b2 = await client.call('board.get', { runId });
  assert.equal(b2.mode, 'ram-hit');

  // 2. Priority MQ with in-place deduplication (P0 sorts ahead of P2, duplicate dedupeKey collapses!)
  const p1 = await client.call('mq.push', { runId, target: 'parent', priority: 2, topic: 'progress', dedupeKey: 'S1:dev', payload: { kind: 'progress', slice: 'S1', from: 'dev', summary: 'old' } });
  const p2 = await client.call('mq.push', { runId, target: 'parent', priority: 2, topic: 'progress', dedupeKey: 'S1:dev', payload: { kind: 'progress', slice: 'S1', from: 'dev', summary: 'latest' } });
  assert.equal(p2.deduplicated, true);
  assert.equal(p2.id, p1.id);
  await client.call('mq.push', { runId, target: 'parent', priority: 0, topic: 'blocked', payload: { kind: 'blocked', slice: 'S1', from: 'dev', summary: 'urgent blocker' } });
  const pulled = await client.call('mq.pull', { runId, target: 'parent', pop: true });
  assert.equal(pulled.count, 2);
  assert.equal(pulled.items[0].priority, 0);
  assert.equal(pulled.items[1].payload.summary, 'latest');

  // 3. Real-time idle-boundary auto-flush via simulated `hc events` status transition!
  server.applyHcEventLine({
    terminals: [
      { address: 'tpo', state: 'live', status: { state: 'working' } },
      { address: 'tdev', state: 'live', status: { state: 'working' }, labels: { 'hc.team.run': runId, 'hc.team.parent': 'tpo', 'hc.team.role': 'dev' } },
    ],
  });
  await client.call('mq.push', { runId, target: 'parent', priority: 2, topic: 'settled', payload: { kind: 'settled-pass', slice: 'S1', from: 'system', summary: 'all pass' } });
  server.applyHcEventLine({ method: 'event', params: { type: 'status', terminal: 'tpo', data: { status: { state: 'idle' } } } });
  await new Promise(r => setTimeout(r, 90));
  assert.equal(flushedDigests.length, 1);
  assert.match(flushedDigests[0].digest, /PO Digest #b20001/);

  // 4. Atomic Work-Stealing DAG Queue with dependsOn + Disjoint Write-Set locking
  await client.call('work.enqueue', { runId, sliceId: 'W1', priority: 1, owns: ['src/core.rs'], payload: { goal: 'Contract' } });
  await client.call('work.enqueue', { runId, sliceId: 'W2', priority: 1, owns: ['src/core.rs'], payload: { goal: 'Conflicting write-set' } });
  await client.call('work.enqueue', { runId, sliceId: 'W3', priority: 1, dependsOn: ['W1'], owns: ['src/app.rs'], payload: { goal: 'Consumer after W1' } });
  const c1 = await client.call('work.claim', { runId, worker: 'dev-1' });
  assert.equal(c1.claimed, true);
  assert.equal(c1.slice.sliceId, 'W1');
  // dev-2 cannot steal W2 (overlapping owns src/core.rs!) OR W3 (dependsOn W1!)
  const c2 = await client.call('work.claim', { runId, worker: 'dev-2' });
  assert.equal(c2.claimed, false);
  assert.equal(c2.blockedByWriteSet, 1);
  assert.equal(c2.blockedByDeps, 1);
  // Complete W1 -> both W2 and W3 become claimable atomically!
  await client.call('work.complete', { runId, sliceId: 'W1', worker: 'dev-1', gen: c1.slice.gen });
  const c3 = await client.call('work.claim', { runId, worker: 'dev-2' });
  const c4 = await client.call('work.claim', { runId, worker: 'dev-3' });
  assert.deepEqual([c3.slice.sliceId, c4.slice.sliceId].sort(), ['W2', 'W3']);

  // 5. Real-time binary Pub/Sub push
  const sub = new TeamBrokerClient(sockPath);
  t.after(() => sub.close());
  await sub.call('sub', { topic: `run:${runId}:report` });
  const pushedPromise = new Promise(res => { const off = sub.onPush(msg => { off(); res(msg); }); });
  await client.call('board.report', { runId, from: 'dev-1', slice: 'S1', summary: 'Zero-interrupt report' });
  const pushed = await pushedPromise;
  assert.equal(pushed.push, `run:${runId}:report`);
  assert.equal(pushed.data.summary, 'Zero-interrupt report');

  // 6. MCP server auto-routes `team_board` & `team_work_queue` straight through UDS broker!
  const mcpEnv = { ...box.env, HJ_TEAM_BROKER_SOCKET: sockPath };
  const mcpBoard = await handleJsonRpcMessage({ jsonrpc: '2.0', id: 20, method: 'tools/call', params: { name: 'team_board', arguments: { runId } } }, { env: mcpEnv });
  assert.equal(mcpBoard.result.isError, false);
  assert.equal(mcpBoard.result.structuredContent.runId, runId);
  const mcpWq = await handleJsonRpcMessage({ jsonrpc: '2.0', id: 21, method: 'tools/call', params: { name: 'team_work_queue', arguments: { action: 'list', runId } } }, { env: mcpEnv });
  assert.equal(mcpWq.result.structuredContent.items.length, 3);

  // 7. Zero-dep Rust UDS binary client end-to-end check (if rustc present)
  const rustSrc = fileURLToPath(new URL('../skills/hj-team/scripts/hj-team-fast.rs', import.meta.url));
  const rustBin = join(box.cwd, 'hj-team-fast');
  const compile = spawnSync('rustc', ['-O', rustSrc, '-o', rustBin], { encoding: 'utf8' });
  if (compile.status === 0) {
    const { stdout: out } = await execFileAsync(rustBin, ['--socket', sockPath, 'board', runId], { encoding: 'utf8' });
    const parsed = JSON.parse(out);
    assert.equal(parsed.ok, true);
    assert.equal(parsed.data.runId, runId);
  }

  // 8. Meta-Cognitive Self-Audit & Retrospective generation
  const audit = await auditRunMeta(runDir, { runId, meta: { runId, presetId: 'v2-squad', parent: 'tpo' }, includeHindsight: false });
  assert.equal(audit.score, 100);
  assert.equal(audit.grade, 'A');
  assert.equal(formatMetaAlertBanner(audit), '');
  const retro = renderMetaRetroMarkdown(audit, { decisions: [], facts: [] });
  assert.match(retro, /Meta-Retrospective · #b20001/);
});

test('Rust hj-teamd production chaos: Herdr restart reconnect, SIGKILL WAL recovery, offline fallback, corrupt-frame resilience, TTL leases, and live tune', async t => {
  const rustcCheck = spawnSync('rustc', ['--version'], { encoding: 'utf8' });
  if (rustcCheck.status !== 0) t.skip('rustc not installed');

  const box = sandbox(t);
  const runsDir = join(box.home, '.local/state/hj-team/runs');
  const runId = 'c80001';
  const runDir = join(runsDir, runId);
  mkdirSync(runDir, { recursive: true });
  writeFileSync(join(runDir, 'meta.json'), JSON.stringify({ runId, presetId: 'v2-squad', parent: 'tpo', projectRoot: box.repo }));
  writeFileSync(join(runDir, 'preset.json'), JSON.stringify({
    schemaVersion: 1,
    id: 'v2-squad',
    name: 'V2 Squad',
    roles: [
      role('dev', { scalable: true }),
      role('web-qa', { verify: true, readOnly: true }),
    ],
  }));
  writeFileSync(join(runDir, 'events.jsonl'), `${JSON.stringify({
    ts: '2026-12-03T10:00:00.000Z', from: 'parent', to: 'dev', kind: 'handoff', slice: 'S1', summary: 'Chaos test', accept: 'ok',
  })}\n`);
  await loadBlackboard(runDir, { runId, hasParent: true, persist: true });

  // Compile both ultra-compact Rust binaries (fast -O for test speed)
  const daemonSrc = fileURLToPath(new URL('../skills/hj-team/scripts/hj-teamd.rs', import.meta.url));
  const frontSrc = fileURLToPath(new URL('../skills/hj-team/scripts/hj-team-fast.rs', import.meta.url));
  const daemonBin = join(box.cwd, 'hj-teamd');
  const frontBin = join(box.cwd, 'hj-team');
  const c1 = spawnSync('rustc', ['--edition', '2021', '-O', '-lsqlite3', daemonSrc, '-o', daemonBin], { encoding: 'utf8' });
  assert.equal(c1.status, 0, c1.stderr);
  const c2 = spawnSync('rustc', ['--edition', '2021', '-O', frontSrc, '-o', frontBin], {
    encoding: 'utf8',
    env: { ...process.env, HJ_TEAM_BUILD_FALLBACK_SCRIPT: cli, HJ_TEAM_BUILD_NODE_BIN: process.execPath },
  });
  assert.equal(c2.status, 0, c2.stderr);

  // Startup and status notifications can describe the same exhausted runner.
  // Duplicate events coalesce; a runner that recovered before dispatch is left alone.
  const quotaLog = join(box.cwd, 'quota-checks');
  const quotaHc = join(box.cwd, 'quota-hc');
  const quotaTeam = join(box.cwd, 'quota-team');
  const quota = { state: 'error', msg: "429 You've reached your monthly Google AI Ultra allowance in third-party apps." };
  const terms = ['old', 'new', 'recovered'].map((id, i) => ({ address: 't' + id, state: 'live',
    status: i === 0 ? quota : { state: 'working' }, labels: { 'hc.team.run': runId, 'hc.team.role': id } }));
  const stream = [{ terminals: terms }, ...['tnew', 'tnew', 'trecovered', 'trecovered'].map((terminal, i) => ({
    method: 'event', params: { type: 'status', terminal, data: { status: i === 3 ? { state: 'done' } : quota } },
  }))];
  writeFileSync(quotaHc, `#!/bin/sh\ncat <<'EVENTS'\n${stream.map(e => JSON.stringify(e)).join('\n')}\nEVENTS\nexec sleep 15\n`, { mode: 0o755 });
  writeFileSync(quotaTeam, `#!/bin/sh\necho "$*" >> "${quotaLog}"\n`, { mode: 0o755 });
  const watcher = spawn(daemonBin, ['--socket', join(box.cwd, 'quota.sock'), '--db', join(box.cwd, 'quota.db'),
    '--runs-dir', runsDir, '--hc-bin', quotaHc, '--hj-team-bin', quotaTeam], { stdio: 'ignore' });
  try {
    for (let i = 0; i < 65 && (!existsSync(quotaLog) || readFileSync(quotaLog, 'utf8').trim().split('\n').length < 2); i++) {
      await new Promise(r => setTimeout(r, 100));
    }
    assert.deepEqual(readFileSync(quotaLog, 'utf8').trim().split('\n').sort(),
      ['new', 'old'].map(id => `fallback ${id} --run ${runId} --if-quota-at t${id} --json`));
  } finally { watcher.kill('SIGTERM'); }

  // Fake `hc` that crashes once (simulating Herdr restart!) then reconnects with updated snapshot
  const hcCountFile = join(box.cwd, 'hc-boots.txt');
  const fakeHc = join(box.cwd, 'fake-hc-restart.sh');
  writeFileSync(fakeHc, `#!/bin/sh
n=0
[ -f "${hcCountFile}" ] && n=$(cat "${hcCountFile}")
n=$((n + 1))
echo "$n" > "${hcCountFile}"
if [ "$n" = "1" ]; then
  echo '{"terminals":[{"address":"tdev1","state":"live","status":{"state":"working"},"labels":{"hc.team.run":"${runId}","hc.team.role":"dev","hc.team.parent":"tpo"}}]}'
  sleep 0.25
  exit 1
else
  echo '{"terminals":[{"address":"tpo","state":"live","status":{"state":"done"}},{"address":"tdev2","state":"live","status":{"state":"done"},"labels":{"hc.team.run":"${runId}","hc.team.role":"dev","hc.team.parent":"tpo"}}]}'
  # Regression: Korean 3-byte UTF-8 char straddling byte index 128 must NEVER panic hj-teamd!
  echo '{"method":"event","params":{"type":"status","terminal":"tpo","data":{"status":{"state":"done","msg":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 한국어멀티바이트경계테스트를라가나다라마바사아자차카타파하"}}}}'
  sleep 30
fi
`);
  chmodSync(fakeHc, 0o755);

  const sockPath = join(box.cwd, 'broker.sock');
  const dbPath = join(box.cwd, 'broker.db');
  const spawnDaemon = () => new Promise((resolveBoot, rejectBoot) => {
    const p = spawn(daemonBin, ['--socket', sockPath, '--db', dbPath, '--runs-dir', runsDir, '--hc-bin', fakeHc, '--no-auto-flush'], {
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let out = '';
    p.stdout.on('data', d => {
      out += d.toString();
      if (out.includes('\n')) resolveBoot(p);
    });
    p.once('error', rejectBoot);
    setTimeout(() => rejectBoot(new Error('hj-teamd boot timeout')), 5000);
  });

  let dProc = await spawnDaemon();
  t.after(() => { try { dProc.kill('SIGTERM'); } catch {} });

  const client = new TeamBrokerClient(sockPath);
  t.after(() => client.close());

  // 1. Herdr restart resilience: snapshot #1 -> crash -> auto-reconnect -> snapshot #2!
  let t1 = null;
  for (let i = 0; i < 20; i++) {
    const cur = await client.call('terminals.list', { runId });
    if (cur.source === 'hc-events-ram' && cur.terminals[0]?.address === 'tdev1') { t1 = cur; break; }
    await new Promise(r => setTimeout(r, 50));
  }
  assert.ok(t1, 'hj-teamd did not receive initial snapshot #1');
  // Wait for fake-hc #1 to crash and hj-teamd to reconnect (500ms backoff) to fake-hc #2
  let reconnected = false;
  for (let i = 0; i < 20; i++) {
    await new Promise(r => setTimeout(r, 100));
    const cur = await client.call('terminals.list', { runId });
    if (cur.source === 'hc-events-ram' && cur.terminals[0]?.address === 'tdev2') {
      reconnected = true;
      break;
    }
  }
  assert.equal(reconnected, true, 'hj-teamd did not auto-reconnect after simulated Herdr restart');

  // 2. TTL File Lease + SCARCE Compute Lease + MCP team_lease + automatic TTL expiry!
  const mcpEnv = { ...box.env, HJ_TEAM_BROKER_SOCKET: sockPath };
  const lAcq = await handleJsonRpcMessage({
    jsonrpc: '2.0', id: 1, method: 'tools/call',
    params: { name: 'team_lease', arguments: { action: 'acquire', runId, kind: 'file', pattern: 'src/core/*.rs', owner: 'dev-1', ttlMs: 1000 } },
  }, { env: mcpEnv });
  assert.equal(lAcq.result.structuredContent.acquired, true);
  // Conflicting file lease by dev-2 is rejected atomically
  const lConf = await client.call('lease.acquire', { runId, kind: 'file', pattern: 'src/core/mod.rs', owner: 'dev-2', ttlMs: 1000 });
  assert.equal(lConf.acquired, false);
  assert.equal(lConf.conflicts.length, 1);
  // SCARCE shared-compute lock (`cargo:workspace`) with 1000ms TTL + Work-Queue durability
  const rAcq = await client.call('lease.acquire', { runId, kind: 'resource', pattern: 'cargo:workspace', owner: 'dev-1', ttlMs: 60000 });
  assert.equal(rAcq.acquired, true);
  await client.call('mq.push', { runId, target: 'parent', priority: 1, topic: 'alert', payload: { msg: 'survives-sigkill' } });
  await client.call('work.enqueue', { runId, sliceId: 'W99', priority: 1, owns: ['src/app.rs'], payload: { goal: 'Durable' } });

  // 3. Corrupt/oversized/broken-pipe chaos from 15 concurrent sockets!
  await Promise.all(Array.from({ length: 15 }, (_, idx) => new Promise(res => {
    const s = createConnection(sockPath);
    s.once('connect', () => {
      if (idx % 3 === 0) {
        // Oversized 2 GiB binary frame header
        const hdr = Buffer.alloc(4);
        hdr.writeUInt32BE(0x7fffffff, 0);
        s.write(hdr);
      } else if (idx % 3 === 1) {
        // Malformed NDJSON
        s.write('{not valid json!!!\n');
      } else {
        // Truncated binary frame + immediate reset
        const hdr = Buffer.alloc(4);
        hdr.writeUInt32BE(500, 0);
        s.write(Buffer.concat([hdr, Buffer.from('{"id":1')]));
      }
      setTimeout(() => { s.destroy(); res(); }, 15);
    });
    s.once('error', () => res());
  })));
  const afterChaos = await client.call('ping');
  assert.equal(afterChaos.pong, true);
  assert.equal(afterChaos.engine, 'rust-kqueue');

  // 4. SIGKILL crash + offline frontdoor fallback + WAL recovery on restart!
  client.close();
  dProc.kill('SIGKILL');
  await new Promise(res => dProc.once('exit', res));
  // Stale socket still exists on disk! Verify frontdoor falls back cleanly to Node when daemon is dead!
  const frontEnv = { ...box.env, HJ_TEAM_BROKER_SOCKET: sockPath };
  const { stdout: fallbackOut } = await execFileAsync(frontBin, ['board', runId, '--json'], { env: frontEnv });
  const fallbackBoard = JSON.parse(fallbackOut);
  assert.equal(fallbackBoard.runId, runId);
  assert.equal(fallbackBoard.openSliceCount, 1);

  // Restart hj-teamd on SAME socket & DB: recovers stale socket + 100% SQLite WAL state!
  dProc = await spawnDaemon();
  const client2 = new TeamBrokerClient(sockPath);
  t.after(() => client2.close());
  const pulled = await client2.call('mq.pull', { runId, target: 'parent', pop: true });
  assert.equal(pulled.count, 1);
  assert.equal(pulled.items[0].payload.msg, 'survives-sigkill');
  const wq = await client2.call('work.list', { runId });
  assert.equal(wq.items.length, 1);
  assert.equal(wq.items[0].sliceId, 'W99');
  const leases = await client2.call('lease.list', { runId, kind: 'resource' });
  assert.equal(leases.items.length, 1);
  assert.equal(leases.items[0].pattern, 'cargo:workspace');

  // 5. Verify TTL lease expiration frees file cleanly (min TTL clamped to 1000ms -> wait remaining)
  await new Promise(r => setTimeout(r, 1100));
  const lAfterExpiry = await client2.call('lease.acquire', { runId, kind: 'file', pattern: 'src/core/mod.rs', owner: 'dev-2', ttlMs: 5000 });
  assert.equal(lAfterExpiry.acquired, true, 'expired file lease should be reaped automatically');

  // 6. Live `hj-team tune` updates meta.json + preset.json atomically and logs `tune` event!
  const tuned = JSON.parse((await execFileAsync(frontBin, [
    'tune', runId, '--po-notify', 'digest', '--peer-delivery', 'mailbox', '--hindsight-workers', 'off',
    '--verify-when', 'web-qa:{"paths":["**/*.tsx"],"tags":["ui"]}', '--json',
  ], { env: frontEnv })).stdout);
  assert.equal(tuned.meta.poNotify, 'digest');
  assert.equal(tuned.meta.peerDelivery, 'mailbox');
  assert.equal(tuned.presetUpdated, true);
  const updatedPreset = JSON.parse(readFileSync(join(runDir, 'preset.json'), 'utf8'));
  assert.deepEqual(updatedPreset.roles.find(r => r.id === 'web-qa').verifyWhen, { paths: ['**/*.tsx'], tags: ['ui'] });
  const evs = readLog(join(runDir, 'events.jsonl'));
  assert.ok(evs.some(e => e.kind === 'tune'));
});

test('Fable audit regressions: lossless PO digest, count-scoped splice, urgent peer ask/blocked, flush-inbox, verifyWhen r2 FAIL pinning, frontdoor parity, and SIGSTOP no-duplicate report', async t => {
  const rustcCheck = spawnSync('rustc', ['--version'], { encoding: 'utf8' });
  if (rustcCheck.status !== 0) t.skip('rustc not installed');

  // 1. P0-2: Distinct free-text worker results from SAME worker are NEVER overwritten or chopped at 80 chars!
  const longA = `First distinct worker result with full technical details about tickets.rs line 412 and why the exact fixture needs to stay intact beyond 80 chars marker-A`;
  const longB = `Second distinct worker result explaining graph.rs Arc sharing and clippy clean verification beyond 80 chars marker-B`;
  const longC = `Third distinct worker result reporting S109 headless Metal captures passed beyond 80 chars marker-C`;
  const longD = `Fourth distinct worker result reporting S110 toolbar spacing verified beyond 80 chars marker-D`;
  const longE = `Fifth distinct worker result reporting S111 selector fix beyond 80 chars marker-E`;
  const coal = coalesceInboxItems([
    { kind: 'result', from: 'dev', summary: longA },
    { kind: 'result', from: 'dev', summary: longB },
    { kind: 'result', from: 'dev', summary: longC },
    { kind: 'result', from: 'dev', summary: longD },
    { kind: 'result', from: 'dev', summary: longE },
  ], []);
  assert.equal(coal.items.length, 5, 'distinct free-text results must NOT overwrite each other');
  assert.equal(coal.collapsedDuplicates, 0);
  const dig = formatPoDigest(coal, { runId: 'f00001' });
  for (const marker of ['marker-A', 'marker-B', 'marker-C', 'marker-D', 'marker-E']) {
    assert.ok(dig.includes(marker), `digest must preserve ${marker} without 4-item cap or 80-char truncation`);
  }

  // 2. P0-3: Count-scoped po-inbox-clear / mailbox-clear splice preserves concurrently arrived items!
  const box = sandbox(t);
  const runsDir = join(box.home, '.local/state/hj-team/runs');
  const runId = 'f10001';
  const runDir = join(runsDir, runId);
  mkdirSync(runDir, { recursive: true });
  writeFileSync(join(runDir, 'meta.json'), JSON.stringify({ runId, presetId: 'v2-squad', parent: 'tpo', poNotify: 'digest', peerDelivery: 'mailbox', projectRoot: box.repo }));
  writeFileSync(join(runDir, 'events.jsonl'), [
    { ts: '2026-12-03T11:00:00Z', from: 'dev', to: 'parent', kind: 'po-inbox', item: { kind: 'result', from: 'dev', summary: 'msg 1' } },
    { ts: '2026-12-03T11:00:01Z', from: 'dev', to: 'parent', kind: 'po-inbox', item: { kind: 'result', from: 'dev', summary: 'msg 2' } },
    { ts: '2026-12-03T11:00:02Z', from: 'dev', to: 'parent', kind: 'po-inbox', item: { kind: 'result', from: 'dev', summary: 'arrived-during-deliver' } },
    { ts: '2026-12-03T11:00:03Z', from: 'system', to: 'parent', kind: 'po-inbox-clear', count: 2 },
    { ts: '2026-12-03T11:00:04Z', kind: 'human-delivery', op: 'ack', slice: 'S1', deliveryId: 'f10001.H1-1' },
  ].map(e => JSON.stringify(e)).join('\n') + '\n');
  const loadedSplice = await loadBlackboard(runDir, { runId, hasParent: true, persist: true });
  assert.deepEqual(loadedSplice.state.slices, {});
  assert.equal(loadedSplice.state.poInbox.length, 1);
  assert.equal(loadedSplice.state.poInbox[0].summary, 'arrived-during-deliver');

  // 3. P0-1 + P0-5: Live sandbox for urgent peer ask/blocked, flush-inbox, and verifyWhen r2 FAIL pinning!
  const box2 = sandbox(t);
  const preset = {
    schemaVersion: 1,
    id: 'fable-squad',
    name: 'Fable Squad',
    poNotify: 'digest',
    peerDelivery: 'mailbox',
    roles: [
      role('dev', { scalable: true, talksTo: ['reviewer', 'web-qa'] }),
      role('reviewer', { verify: true, readOnly: true }),
      role('web-qa', { verify: true, readOnly: true, verifyWhen: { paths: ['src/ui/**'] } }),
    ],
  };
  box2.save(preset);
  mockHc(box2, {
    terminals: [
      { address: 'tpo', state: 'live', status: { state: 'done' }, cwd: box2.repo },
      { address: 'tdev1', state: 'live', status: { state: 'working' }, cwd: box2.repo, labels: { 'hc.team.run': 'f20001', 'hc.team.role': 'dev', 'hc.team.parent': 'tpo' } },
      { address: 'tdev2', state: 'live', status: { state: 'working' }, cwd: box2.repo, labels: { 'hc.team.run': 'f20001', 'hc.team.role': 'dev-2', 'hc.team.parent': 'tpo' } },
      { address: 'trev', state: 'live', status: { state: 'done' }, cwd: box2.repo, labels: { 'hc.team.run': 'f20001', 'hc.team.role': 'reviewer', 'hc.team.parent': 'tpo' } },
      { address: 'tqa', state: 'live', status: { state: 'done' }, cwd: box2.repo, labels: { 'hc.team.run': 'f20001', 'hc.team.role': 'web-qa', 'hc.team.parent': 'tpo' } },
    ],
  });
  const r2Dir = join(box2.home, '.local/state/hj-team/runs', 'f20001');
  mkdirSync(r2Dir, { recursive: true });
  writeFileSync(join(r2Dir, 'meta.json'), JSON.stringify({ runId: 'f20001', presetId: 'fable-squad', parent: 'tpo', poNotify: 'digest', peerDelivery: 'mailbox', projectRoot: box2.repo }));
  writeFileSync(join(r2Dir, 'preset.json'), JSON.stringify(preset));
  writeFileSync(join(r2Dir, 'events.jsonl'), '');

  const poEnv = { ...box2.env, HC_TERMINAL_ID: 'tpo' };
  const dev1Env = { ...box2.env, HC_TERMINAL_ID: 'tdev1' };
  const qaEnv = { ...box2.env, HC_TERMINAL_ID: 'tqa' };

  // P0-1: peer `blocked` and `ask` deliver IMMEDIATELY even while target dev-2 is `working`; `result` defers to mailbox!
  const blk = box2.json(['send', 'dev-2', 'tickets.rs compile break blocks 4 devs', '--kind', 'blocked', '--run', 'f20001'], { env: dev1Env });
  assert.equal(blk.sent, true);
  assert.equal(Boolean(blk.queuedInMailbox), false);
  const resDef = box2.json(['send', 'dev-2', 'FYI formatted my hunk', '--kind', 'result', '--run', 'f20001'], { env: dev1Env });
  assert.equal(resDef.queuedInMailbox, true);
  // Once dev-2 transitions to `done`, `flush-inbox --role dev-2` delivers deferred mail cleanly!
  writeFileSync(box2.config, JSON.stringify({
    terminals: [
      { address: 'tpo', state: 'live', status: { state: 'done' }, cwd: box2.repo },
      { address: 'tdev1', state: 'live', status: { state: 'working' }, cwd: box2.repo, labels: { 'hc.team.run': 'f20001', 'hc.team.role': 'dev', 'hc.team.parent': 'tpo' } },
      { address: 'tdev2', state: 'live', status: { state: 'done' }, cwd: box2.repo, labels: { 'hc.team.run': 'f20001', 'hc.team.role': 'dev-2', 'hc.team.parent': 'tpo' } },
      { address: 'trev', state: 'live', status: { state: 'done' }, cwd: box2.repo, labels: { 'hc.team.run': 'f20001', 'hc.team.role': 'reviewer', 'hc.team.parent': 'tpo' } },
      { address: 'tqa', state: 'live', status: { state: 'done' }, cwd: box2.repo, labels: { 'hc.team.run': 'f20001', 'hc.team.role': 'web-qa', 'hc.team.parent': 'tpo' } },
    ],
  }));
  const flushed = box2.json(['flush-inbox', '--role', 'dev-2', '--run', 'f20001'], { env: poEnv });
  assert.equal(flushed.flushed, true);
  assert.equal(flushed.count, 1);

  // P0-5: r1 edits `src/ui/btn.rs` -> web-qa fails -> r2 edits ONLY `src/core/fix.rs` (outside src/ui/**) -> web-qa MUST NOT be skipped!
  box2.json(['send', 'dev', 'Fix button + logic', '--accept', 'ui+core ok', '--run', 'f20001'], { env: poEnv });
  mkdirSync(join(box2.repo, 'src/ui'), { recursive: true });
  mkdirSync(join(box2.repo, 'src/core'), { recursive: true });
  writeFileSync(join(box2.repo, 'src/ui/btn.rs'), 'pub fn btn() {}\n');
  const r1 = box2.json(['ready', 'S1', 'r1 ui change', '--no-preview', '--run', 'f20001'], { env: dev1Env });
  assert.ok(r1.verifiers.some(v => v.id === 'web-qa'), 'web-qa must run on r1 UI diff');
  box2.json(['send', 'dev', 'FAIL button a11y action missing', '--slice', 'S1', '--verdict', 'fail', '--run', 'f20001'], { env: qaEnv });
  writeFileSync(join(box2.repo, 'src/core/fix.rs'), 'pub fn helper() {}\n');
  const r2 = box2.json(['ready', 'S1', 'r2 core-only fix', '--no-preview', '--run', 'f20001'], { env: dev1Env });
  assert.ok(r2.verifiers.some(v => v.id === 'web-qa'), 'web-qa failed r1 so it MUST NOT be skipped on r2');
  assert.equal((r2.skippedVerifiers ?? []).some(s => s.id === 'web-qa'), false);

  // 4. P0-6: Frontdoor <-> Node schema parity, `--run=id`, ghost run rejection, and SIGSTOP no-duplicate report!
  const daemonSrc = fileURLToPath(new URL('../skills/hj-team/scripts/hj-teamd.rs', import.meta.url));
  const frontSrc = fileURLToPath(new URL('../skills/hj-team/scripts/hj-team-fast.rs', import.meta.url));
  const daemonBin = join(box.cwd, 'hj-teamd');
  const frontBin = join(box.cwd, 'hj-team');
  assert.equal(spawnSync('rustc', ['--edition', '2021', '-O', '-lsqlite3', daemonSrc, '-o', daemonBin], { encoding: 'utf8' }).status, 0);
  assert.equal(spawnSync('rustc', ['--edition', '2021', '-O', frontSrc, '-o', frontBin], {
    encoding: 'utf8',
    env: { ...process.env, HJ_TEAM_BUILD_FALLBACK_SCRIPT: cli, HJ_TEAM_BUILD_NODE_BIN: process.execPath },
  }).status, 0);

  const sockPath = join(box.cwd, 'broker.sock');
  const dbPath = join(box.cwd, 'broker.db');
  const dProc = await new Promise((res, rej) => {
    const p = spawn(daemonBin, ['--socket', sockPath, '--db', dbPath, '--runs-dir', runsDir, '--no-hc', '--no-auto-flush'], { stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    p.stdout.on('data', d => { out += d.toString(); if (out.includes('\n')) res(p); });
    p.once('error', rej);
  });
  t.after(() => { try { dProc.kill('SIGKILL'); } catch {} });

  const fEnv = { ...box.env, HJ_TEAM_BROKER_SOCKET: sockPath };
  // Warm board-open.json and compare Rust frontdoor vs Node HJ_TEAM_NO_BROKER=1 schema!
  const nodeBoard = JSON.parse((await execFileAsync(frontBin, ['board', runId, '--json'], { env: { ...fEnv, HJ_TEAM_NO_BROKER: '1' } })).stdout);
  const fastBoard = JSON.parse((await execFileAsync(frontBin, ['board', runId, '--json'], { env: fEnv })).stdout);
  assert.equal(fastBoard.mode, 'disk-hit');
  assert.equal(fastBoard.poNotify, nodeBoard.poNotify);
  assert.equal(fastBoard.peerDelivery, nodeBoard.peerDelivery);
  assert.deepEqual(fastBoard.poInbox, nodeBoard.poInbox);
  assert.deepEqual(fastBoard.peerInboxes, nodeBoard.peerInboxes);
  assert.deepEqual(fastBoard.openHumanItems, nodeBoard.openHumanItems);
  assert.equal(fastBoard.decisionCount, nodeBoard.decisionCount);
  assert.deepEqual(fastBoard.slices, []);

  // `--run=id` equals `--run id`
  const lEq = JSON.parse((await execFileAsync(frontBin, ['lease', 'list', `--run=${runId}`], { env: fEnv })).stdout);
  const lSp = JSON.parse((await execFileAsync(frontBin, ['lease', 'list', '--run', runId], { env: fEnv })).stdout);
  assert.deepEqual(lEq, lSp);

  // Ghost runId rejected cleanly (no ghost dir created)
  let ghostErr = false;
  try {
    await execFileAsync(frontBin, ['report', 'bad run', '--run', 'zzzz99', '--from', 'dev', '--json'], { env: fEnv });
  } catch { ghostErr = true; }
  assert.equal(ghostErr, true);
  assert.equal(existsSync(join(runsDir, 'zzzz99')), false);

  // SIGSTOP daemon for 700ms during mutating `report`: frontdoor times out AFTER send and does NOT double-write via Node!
  dProc.kill('SIGSTOP');
  let timedOut = false;
  try {
    await execFileAsync(frontBin, ['report', 'sigstop-once-only', '--run', runId, '--from', 'dev', '--json'], { env: fEnv });
  } catch { timedOut = true; }
  assert.equal(timedOut, true);
  dProc.kill('SIGCONT');
  await new Promise(r => setTimeout(r, 150));
  const postEvents = readLog(join(runDir, 'events.jsonl')).filter(e => e.summary === 'sigstop-once-only');
  assert.equal(postEvents.length, 1, 'SIGSTOP timeout after send must NEVER duplicate a mutating report');
});

test('Astra audit regressions: ID-scoped inbox ACK, bounded digest with artifacts, fail-closed waivers, gen-fenced work/leases, git mv rename, byte-budgeted pull, 0700/0600 perms, Early-Fail Stage-2 verifiers, status --open, and Rust UTF-8 inbox fast-path', async t => {
  // 1. P1 #7: matchWaivers MUST fail closed when compilation/crash error has 0 parsed test failure lines!
  const compileCrash = 'error[E0502]: cannot borrow `x` as mutable\nnote: unrelated demo_snapshot_schema_is_versioned mention\n';
  const wClosed = matchWaivers(compileCrash, [{ id: 'W1', ownerSlice: 'S1', pattern: 'demo_snapshot_schema_is_versioned', active: true }]);
  assert.equal(wClosed.allKnown, false, 'unparsed compilation error must NOT be waived');
  assert.deepEqual(wClosed.unwaived, ['unparsed-failure']);

  // 2. P1 #5: scopesOverlap parity — literal directory `src` overlaps `src/a.rs`!
  assert.equal(scopesOverlap('src', 'src/a.rs'), true);
  assert.equal(scopesOverlap('src/a.rs', 'src'), true);
  assert.equal(scopesOverlap('src', 'src2/a.rs'), false);

  // 3. P1 #2: formatPoDigestBatch preserves artifact paths, bounds batch size, and returns exact deliveredIds!
  const batchCoal = coalesceInboxItems([
    { id: 'p1', kind: 'result', from: 'dev-1', summary: 'Report A '.repeat(40), artifact: '/tmp/art-a.md' },
    { id: 'p2', kind: 'result', from: 'dev-2', summary: 'Report B '.repeat(40), artifact: '/tmp/art-b.md' },
    { id: 'p3', kind: 'result', from: 'dev-3', summary: 'Report C '.repeat(40), artifact: '/tmp/art-c.md' },
  ], []);
  const batch1 = formatPoDigestBatch(batchCoal, { runId: 'a80001', maxItems: 2, maxDigestBytes: 4000 });
  assert.equal(batch1.deliveredIds.length, 2);
  assert.deepEqual(batch1.deliveredIds, ['p1', 'p2']);
  assert.equal(batch1.remainingCount, 1);
  assert.ok(batch1.digest.includes('/tmp/art-a.md'), 'digest must preserve artifact path');
  assert.ok(batch1.digest.includes('+1 remaining in PO inbox'), 'digest must signal remaining items');

  // 4. P1 #13: createFrameDecoder rejects oversized NDJSON before newline!
  const dec = createFrameDecoder(() => {}, { maxFrameBytes: 64 });
  assert.throws(() => dec.push(Buffer.from('x'.repeat(80))), /Input buffer limit exceeded|NDJSON line too large/);

  // 5. P1 #1 & #8: ID-scoped mailbox-clear survives multi-consumer races + truncated first line recovery!
  const box = sandbox(t);
  const runsDir = join(box.home, '.local/state/hj-team/runs');
  const runId = 'a80001';
  const runDir = join(runsDir, runId);
  mkdirSync(runDir, { recursive: true });
  writeFileSync(join(runDir, 'meta.json'), JSON.stringify({ runId, presetId: 'v2-squad', parent: 'tpo', poNotify: 'digest', peerDelivery: 'mailbox', projectRoot: box.repo }));
  writeFileSync(join(runDir, 'events.jsonl'), [
    { ts: '2026-12-04T00:00:00Z', from: 'dev-1', to: 'dev-2', kind: 'mailbox-put', item: { id: 'm1', kind: 'result', from: 'dev-1', summary: 'first 한국어 메시지' } },
    { ts: '2026-12-04T00:00:01Z', from: 'dev-1', to: 'dev-2', kind: 'mailbox-put', item: { id: 'm2', kind: 'result', from: 'dev-1', summary: 'second 한국어 메시지' } },
    { ts: '2026-12-04T00:00:02Z', from: 'system', to: 'dev-2', role: 'dev-2', kind: 'mailbox-clear', ids: ['m1'] },
    { ts: '2026-12-04T00:00:03Z', from: 'system', to: 'dev-2', role: 'dev-2', kind: 'mailbox-clear', ids: ['m1'] }, // late duplicate ACK must NOT delete m2!
  ].map(e => JSON.stringify(e)).join('\n') + '\n');
  const idLoaded = await loadBlackboard(runDir, { runId, hasParent: true, persist: true });
  assert.equal(idLoaded.state.inboxes['dev-2'].length, 1);
  assert.equal(idLoaded.state.inboxes['dev-2'][0].id, 'm2');

  // Partial first line without newline recovers cleanly as empty blackboard
  const truncDir = join(runsDir, 'a80002');
  mkdirSync(truncDir, { recursive: true });
  writeFileSync(join(truncDir, 'events.jsonl'), '{"partial":true');
  const truncLoaded = await loadBlackboard(truncDir, { runId: 'a80002', hasParent: true, persist: false });
  assert.equal(truncLoaded.state.eventCount, 0);

  // 6. JS BrokerStore + TeamBrokerServer: P1 #4, #5, #10, #11, #12
  const jsSock = join(box.cwd, 'js-broker.sock');
  const jsDb = join(box.cwd, 'js-broker.db');
  const jsSrv = new TeamBrokerServer({ socketPath: jsSock, dbPath: jsDb, runsDir, watchHcEvents: false });
  await jsSrv.start();
  t.after(async () => { await jsSrv.stop(); });
  const jsCli = new TeamBrokerClient(jsSock);
  t.after(() => jsCli.close());

  // P1 #10: runId path traversal rejected + terminals.list address filter
  await assert.rejects(() => jsCli.call('board.get', { runId: '../evil' }), /invalid runId/i);
  await assert.rejects(() => jsCli.call('board.report', { runId: '../evil', from: 'dev', summary: 'x' }), /invalid runId/i);
  jsSrv.applyHcEventLine({
    terminals: [
      { address: 't1', state: 'live', status: { state: 'idle' }, labels: { 'hc.team.run': runId, 'hc.team.role': 'dev-1' } },
      { address: 't2', state: 'live', status: { state: 'idle' }, labels: { 'hc.team.run': runId, 'hc.team.role': 'dev-2' } },
    ],
  });
  const tFilt = await jsCli.call('terminals.list', { address: 't1' });
  assert.equal(tFilt.terminals.length, 1);
  assert.equal(tFilt.terminals[0].address, 't1');

  // P1 #11: board.report requestId deduplication
  const rep1 = await jsCli.call('board.report', { runId, from: 'dev-1', summary: 'deduped-report-js', requestId: 'req-js-1' });
  const rep2 = await jsCli.call('board.report', { runId, from: 'dev-1', summary: 'deduped-report-js', requestId: 'req-js-1' });
  assert.equal(rep1.interrupts, 0);
  assert.equal(rep2.interrupts, 0);
  assert.equal(readLog(join(runDir, 'events.jsonl')).filter(e => e.summary === 'deduped-report-js').length, 1);

  // P1 #4 & #5 (JS): gen fencing + bidirectional work<->lease cross-check + strict lease.renew
  await jsCli.call('work.enqueue', { runId, sliceId: 'G1', priority: 1, owns: ['src/core'], payload: { goal: 'core' } });
  const jc1 = await jsCli.call('work.claim', { runId, worker: 'dev-1', leaseMs: 1000 });
  assert.equal(jc1.claimed, true);
  assert.equal(jc1.slice.gen, 1);
  // Active work claim owns `src/core` -> lease.acquire on `src/core/mod.rs` MUST conflict!
  const jLeaseBlock = await jsCli.call('lease.acquire', { runId, kind: 'file', pattern: 'src/core/mod.rs', owner: 'dev-2', ttlMs: 5000 });
  assert.equal(jLeaseBlock.acquired, false);
  // Wrong worker or wrong gen cannot renew or complete!
  await assert.rejects(() => jsCli.call('work.complete', { runId, sliceId: 'G1', worker: 'dev-2', gen: 1 }), /not actively claimed/);
  await assert.rejects(() => jsCli.call('work.complete', { runId, sliceId: 'G1', worker: 'dev-1', gen: 99 }), /not actively claimed/);
  const jRenFail = await jsCli.call('lease.renew', { runId, kind: 'file', pattern: 'src/nonexistent.rs', owner: 'dev-1', ttlMs: 5000 });
  assert.equal(jRenFail.renewed, false);
  await jsCli.call('work.complete', { runId, sliceId: 'G1', worker: 'dev-1', gen: jc1.slice.gen });

  // P1 #12 (JS): byte-budgeted mq.pull leaves overflow items pending!
  const bigStr = 'A'.repeat(2500);
  await jsCli.call('mq.push', { runId, target: 'budget-js', priority: 1, topic: 't', payload: { body: bigStr, seq: 1 } });
  await jsCli.call('mq.push', { runId, target: 'budget-js', priority: 1, topic: 't', payload: { body: bigStr, seq: 2 } });
  await jsCli.call('mq.push', { runId, target: 'budget-js', priority: 1, topic: 't', payload: { body: bigStr, seq: 3 } });
  const jp1 = await jsCli.call('mq.pull', { runId, target: 'budget-js', pop: true, maxBytes: 4096 });
  assert.equal(jp1.count, 1);
  assert.equal(jp1.truncated, true);
  const jp2 = await jsCli.call('mq.pull', { runId, target: 'budget-js', pop: true, maxBytes: 12000 });
  assert.equal(jp2.count, 2);

  // P1 #11: TeamBrokerClient per-RPC timeout rejects stalled socket with afterSend=true
  const stallSock = join(box.cwd, 'stall.sock');
  const stallSrv = createServer(() => {}); // accepts & never responds
  await new Promise(res => stallSrv.listen(stallSock, res));
  t.after(() => stallSrv.close());
  const stallCli = new TeamBrokerClient(stallSock);
  t.after(() => stallCli.close());
  await assert.rejects(
    () => stallCli.call('ping', {}, { timeoutMs: 80 }),
    err => /timeout|timed out/i.test(err.message) && err.afterSend === true,
  );

  // 7. P1 #6 + Early-Fail 2-Stage Verifiers + status --open (end-to-end CLI sandbox!)
  const boxS2 = sandbox(t);
  boxS2.save(preset({
    poNotify: 'digest',
    peerDelivery: 'mailbox',
    hindsightWorkers: 'off',
    roles: [
      role('dev', { scalable: true, talksTo: ['reviewer', 'web-qa'] }),
      role('reviewer', { readOnly: true, verify: true, verifyStage: 1 }),
      role('web-qa', { readOnly: true, verify: true, verifyStage: 2, verifyWhen: { paths: ['src/ui/**'] } }),
    ],
  }));
  mockHc(boxS2, {
    terminals: [{ address: 'tpo', name: 'po', state: 'live', status: 'idle', turn: 1 }],
    trackRuns: true,
    cwd: boxS2.repo,
  });
  const launchedS2 = boxS2.json(['launch', 'v2-squad', '--cwd', boxS2.repo, '--roles', 'dev=2,reviewer,web-qa', '--parent', 'tpo'], { env: { HC_TERMINAL_ID: 'tpo' } });
  const s2RunId = launchedS2.runId;
  const poS2 = { HC_TERMINAL_ID: 'tpo' };
  const dev1S2 = { HC_TERMINAL_ID: 'tdev' };
  const dev2S2 = { HC_TERMINAL_ID: 'tdev-2' };
  const revS2 = { HC_TERMINAL_ID: 'treviewer' };
  const qaS2 = { HC_TERMINAL_ID: 'tweb-qa' };
  mockHc(boxS2, {
    terminals: [
      { address: 'tpo', name: 'po', state: 'live', status: 'idle', turn: 1 },
      { address: 'tdev', name: `${s2RunId}-dev`, cwd: boxS2.repo, state: 'live', status: 'idle', turn: 0, labels: launchLabels(s2RunId, 'dev', boxS2.repo, 'tpo') },
      { address: 'tdev-2', name: `${s2RunId}-dev-2`, cwd: boxS2.repo, state: 'live', status: 'idle', turn: 0, labels: launchLabels(s2RunId, 'dev-2', boxS2.repo, 'tpo') },
      { address: 'treviewer', name: `${s2RunId}-reviewer`, cwd: boxS2.repo, state: 'live', status: 'idle', turn: 0, labels: launchLabels(s2RunId, 'reviewer', boxS2.repo, 'tpo') },
      { address: 'tweb-qa', name: `${s2RunId}-web-qa`, cwd: boxS2.repo, state: 'live', status: 'idle', turn: 0, labels: launchLabels(s2RunId, 'web-qa', boxS2.repo, 'tpo') },
    ],
  });

  // Tracked UI file committed BEFORE slice handoff, then renamed via git mv DURING slice work -> BOTH old & new paths must be in changedFiles!
  mkdirSync(join(boxS2.repo, 'src/ui'), { recursive: true });
  mkdirSync(join(boxS2.repo, 'src/core'), { recursive: true });
  writeFileSync(join(boxS2.repo, 'src/ui/old_btn.rs'), 'pub fn a() {}\n');
  execFileSync('git', ['add', 'src/ui/old_btn.rs'], { cwd: boxS2.repo });
  execFileSync('git', ['commit', '-qm', 'add ui btn'], { cwd: boxS2.repo });

  const s1Obj = boxS2.json(['send', 'dev', 'Refactor button', '--accept', 'clean', '--run', s2RunId], { env: poS2 });
  const s2Obj = boxS2.json(['send', 'dev-2', 'Second slice', '--accept', 'ok', '--run', s2RunId], { env: poS2 });
  execFileSync('git', ['mv', 'src/ui/old_btn.rs', 'src/core/new_btn.rs'], { cwd: boxS2.repo });

  // P1 #6: non-owner `dev-2` rejected on S1; unknown `--verifiers` rejected!
  const wrongOwner = boxS2.command(['ready', s1Obj.slice, 'hijack', '--no-preview', '--run', s2RunId], { env: dev2S2 });
  assert.equal(wrongOwner.status, 1);
  assert.match(wrongOwner.stderr, /owned by dev/);
  const unknownVer = boxS2.command(['ready', s1Obj.slice, 'typo', '--verifiers', 'nonexistent', '--no-preview', '--run', s2RunId], { env: dev1S2 });
  assert.equal(unknownVer.status, 1);
  assert.match(unknownVer.stderr, /Unknown or non-live verifier/);

  // Round 1 ready: git mv captured BOTH `src/ui/old_btn.rs` and `src/core/new_btn.rs`!
  // Stage-1 (`reviewer`) wakes FIRST; Stage-2 (`web-qa`) is DEFERRED (NOT woken)!
  const rStage1 = boxS2.json(['ready', s1Obj.slice, 'r1 move', '--no-preview', '--run', s2RunId], { env: dev1S2 });
  assert.ok(rStage1.changedFiles.includes('src/ui/old_btn.rs'), 'git mv old path must be in changedFiles');
  assert.ok(rStage1.changedFiles.includes('src/core/new_btn.rs'), 'git mv new path must be in changedFiles');
  assert.deepEqual(rStage1.verifiers.map(v => v.id), ['reviewer']);
  assert.deepEqual(rStage1.pendingStage2Verifiers, ['web-qa']);
  const qaWakesBeforeFail = readLog(boxS2.log).filter(x => x.args[0] === 'send' && x.args.at(-2) === 'tweb-qa').length;

  // Early-Fail: Stage-1 `reviewer` sends FAIL -> settles immediately, web-qa NEVER woken!
  const s1Fail = boxS2.json(['send', 'dev', 'Missing unit test', '--slice', s1Obj.slice, '--verdict', 'fail', '--run', s2RunId], { env: revS2 });
  assert.equal(s1Fail.parentSettled, true);
  const qaWakesAfterFail = readLog(boxS2.log).filter(x => x.args[0] === 'send' && x.args.at(-2) === 'tweb-qa').length;
  assert.equal(qaWakesAfterFail, qaWakesBeforeFail, 'Early-Fail must NOT wake Stage-2 web-qa after Stage-1 FAIL');

  // Round 2 ready -> Stage-1 `reviewer` PASSES -> Stage-2 `web-qa` auto-promoted & woken!
  writeFileSync(join(boxS2.repo, 'src/core/new_btn.rs'), 'pub fn a() { /* r2 */ }\n');
  boxS2.json(['ready', s1Obj.slice, 'r2 fixed', '--no-preview', '--run', s2RunId], { env: dev1S2 });
  const s1Stage1Pass = boxS2.json(['send', 'dev', 'Stage-1 LGTM', '--slice', s1Obj.slice, '--verdict', 'pass', '--run', s2RunId], { env: revS2 });
  assert.equal(s1Stage1Pass.settled, undefined, 'slice must stay verifying while Stage-2 runs');
  assert.deepEqual(s1Stage1Pass.promotedStage2, ['web-qa']);
  const qaWakesAfterPass = readLog(boxS2.log).filter(x => x.args[0] === 'send' && x.args.at(-2) === 'tweb-qa').length;
  assert.equal(qaWakesAfterPass, qaWakesBeforeFail + 1, 'Stage-1 PASS must wake Stage-2 web-qa');

  // Stage-2 `web-qa` PASSES -> slice S1 settles DONE (queued to PO digest under poNotify=digest)!
  const s1FinalPass = boxS2.json(['send', 'dev', 'UI verified', '--slice', s1Obj.slice, '--verdict', 'pass', '--run', s2RunId], { env: qaS2 });
  assert.ok(s1FinalPass.settled, 'slice must settle after Stage-2 PASS');
  assert.equal(s1FinalPass.queuedInPoInbox, true);

  // status --open omits done S1 and returns only open S2!
  const [stOpen] = boxS2.json(['status', s2RunId, '--open'], { env: poS2 });
  assert.equal(stOpen.openSliceCount, 1);
  assert.equal(stOpen.doneSliceCount, 1);
  assert.deepEqual(stOpen.slices.map(s => s.id), [s2Obj.slice]);
  const { result: stMcp } = await handleJsonRpcMessage({
    jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'team_status', arguments: { runId: s2RunId } },
  }, { env: { ...boxS2.env, ...poS2 } });
  const [runMcp] = stMcp.structuredContent.runs;
  assert.deepEqual([runMcp.openSliceCount, runMcp.doneSliceCount], [1, 1]);
  assert.deepEqual(runMcp.slices.map(s => [s.id, s.phase, s.owner]), stOpen.slices.map(s => [s.id, s.phase, s.owner]));
  assert.ok(!('verdicts' in runMcp.slices[0]), 'team_board owns slice detail');

  // 8. Rust hj-teamd + hj-team-fast regressions (P1 #4, #5, #10, #11, #12, #17 + UTF-8 inbox fast-path)
  const rustcCheck = spawnSync('rustc', ['--version'], { encoding: 'utf8' });
  if (rustcCheck.status !== 0) return;
  const daemonSrc = fileURLToPath(new URL('../skills/hj-team/scripts/hj-teamd.rs', import.meta.url));
  const frontSrc = fileURLToPath(new URL('../skills/hj-team/scripts/hj-team-fast.rs', import.meta.url));
  const daemonBin = join(box.cwd, 'hj-teamd-a8');
  const frontBin = join(box.cwd, 'hj-team-a8');
  assert.equal(spawnSync('rustc', ['--edition', '2021', '-O', '-lsqlite3', daemonSrc, '-o', daemonBin], { encoding: 'utf8' }).status, 0);
  assert.equal(spawnSync('rustc', ['--edition', '2021', '-O', frontSrc, '-o', frontBin], {
    encoding: 'utf8',
    env: { ...process.env, HJ_TEAM_BUILD_FALLBACK_SCRIPT: cli, HJ_TEAM_BUILD_NODE_BIN: process.execPath },
  }).status, 0);

  // An emoji at the cut point must not break the Rust server's parse of the delegated status.
  boxS2.json(['fact', 'add', `${'x'.repeat(299)}📎${'y'.repeat(5000)}`, '--run', s2RunId], { env: poS2 });
  const rustStatus = spawnSync(frontBin, ['mcp'], {
    encoding: 'utf8',
    env: { ...boxS2.env, ...poS2, HJ_TEAM_FALLBACK_SCRIPT: cli, HJ_TEAM_NODE_BIN: process.execPath },
    input: `${JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'team_status', arguments: { runId: s2RunId } } })}\n`,
  });
  const { result: rustMcp } = JSON.parse(rustStatus.stdout);
  assert.equal(rustMcp.isError, false, rustMcp.content[0].text.slice(0, 300));
  assert.ok(rustMcp.structuredContent.runs[0].facts[0].summary.startsWith(`${'x'.repeat(299)}📎…`));

  const privDir = join(box.cwd, 'priv-state');
  const rSock = join(privDir, 'broker.sock');
  const rDb = join(privDir, 'broker.db');
  const dProc = await new Promise((res, rej) => {
    const p = spawn(daemonBin, ['--socket', rSock, '--db', rDb, '--runs-dir', runsDir, '--no-hc', '--no-auto-flush'], { stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    p.stdout.on('data', d => { out += d.toString(); if (out.includes('\n')) res(p); });
    p.once('error', rej);
  });
  t.after(() => { try { dProc.kill('SIGTERM'); } catch {} });

  // P1 #17: owner-only permissions 0700 on private dir, 0600 on socket & db!
  assert.equal(statSync(privDir).mode & 0o777, 0o700, 'state dir must be 0700');
  assert.equal(statSync(rSock).mode & 0o777, 0o600, 'broker.sock must be 0600');
  assert.equal(statSync(rDb).mode & 0o777, 0o600, 'broker.db must be 0600');

  const rCli = new TeamBrokerClient(rSock);
  t.after(() => rCli.close());

  // P1 #4 & #5 (Rust): gen fencing, directory scope overlap, bidirectional work<->lease cross-check, strict lease.renew!
  await rCli.call('work.enqueue', { runId, sliceId: 'R1', priority: 1, owns: ['src/core'], payload: { goal: 'rust' } });
  const rc1 = await rCli.call('work.claim', { runId, worker: 'dev-1', leaseMs: 1000 });
  assert.equal(rc1.claimed, true);
  assert.equal(rc1.slice.gen, 1);
  const rLeaseConflict = await rCli.call('lease.acquire', { runId, kind: 'file', pattern: 'src/core/mod.rs', owner: 'dev-2', ttlMs: 5000 });
  assert.equal(rLeaseConflict.acquired, false, 'Rust lease.acquire must conflict with claimed work_queue.owns directory');
  await assert.rejects(() => rCli.call('work.complete', { runId, sliceId: 'R1', worker: 'dev-2', gen: 1 }), /not actively claimed/);
  await assert.rejects(() => rCli.call('work.renew', { runId, sliceId: 'R1', worker: 'dev-1', gen: 99, leaseMs: 5000 }), /generation mismatch|not actively claimed/i);
  await rCli.call('work.complete', { runId, sliceId: 'R1', worker: 'dev-1', gen: rc1.slice.gen });

  // Strict lease.renew via Rust CLI exits 1 when lease doesn't exist!
  const rEnv = { ...box.env, HJ_TEAM_BROKER_SOCKET: rSock };
  const badRenew = spawnSync(frontBin, ['lease', 'renew', 'src/missing.rs', '--owner', 'dev-1', '--run', runId, '--json'], { encoding: 'utf8', env: rEnv });
  assert.equal(badRenew.status, 1, 'lease renew of missing lease must exit 1');
  assert.equal(JSON.parse(badRenew.stdout).renewed, false);

  // P1 #11 (Rust): board.report requestId dedupe
  await rCli.call('board.report', { runId, from: 'dev-1', summary: 'deduped-report-rs', requestId: 'req-rs-1' });
  await rCli.call('board.report', { runId, from: 'dev-1', summary: 'deduped-report-rs', requestId: 'req-rs-1' });
  assert.equal(readLog(join(runDir, 'events.jsonl')).filter(e => e.summary === 'deduped-report-rs').length, 1);

  // P1 #12 (Rust): byte-budgeted mq.pull leaves overflow items pending!
  await rCli.call('mq.push', { runId, target: 'budget-rs', priority: 1, topic: 't', payload: { body: bigStr, seq: 1 } });
  await rCli.call('mq.push', { runId, target: 'budget-rs', priority: 1, topic: 't', payload: { body: bigStr, seq: 2 } });
  const rp1 = await rCli.call('mq.pull', { runId, target: 'budget-rs', pop: true, maxBytes: 4096 });
  assert.equal(rp1.count, 1);
  assert.equal(rp1.truncated, true);
  const rp2 = await rCli.call('mq.pull', { runId, target: 'budget-rs', pop: true, maxBytes: 12000 });
  assert.equal(rp2.count, 1);

  // board.report only appends, so the disk snapshot is stale. A human queue
  // mutation must refresh it and leave the peer inbox and slice board intact.
  assert.equal((await rCli.call('board.get', { runId })).stale, true);
  const human = (...args) => box.json(['human', ...args], { env: rEnv });
  const item = human('add', 'Confirm access', '--category', 'auth', '--run', runId);
  const { delivery_id } = human('resolve', item.id, 'yes', '--run', runId);
  const beforeClaim = await rCli.call('board.get', { runId });
  human('deliver', 'claim', delivery_id, '--route', 'hc-send');
  const afterClaim = await rCli.call('board.get', { runId });
  assert.equal(afterClaim.mode, 'disk-hit');
  assert.deepEqual(afterClaim.slices, beforeClaim.slices);
  assert.deepEqual(afterClaim.peerInboxes, beforeClaim.peerInboxes);

  // Rust UTF-8 worker `inbox` fast-path (text + --json) WITHOUT Node fallback (poisoned HJ_TEAM_NODE_BIN!)
  const inboxEnv = { ...rEnv, HJ_TEAM_NODE_BIN: '/nonexistent/must-not-spawn-node' };
  const inboxText = (await execFileAsync(frontBin, ['inbox', '--role', 'dev-2', '--run', runId], { env: inboxEnv })).stdout;
  assert.ok(inboxText.includes('second 한국어 메시지'), `Rust inbox fast-path must preserve UTF-8 Korean, got: ${inboxText}`);
  const inboxJson = JSON.parse((await execFileAsync(frontBin, ['inbox', '--role', 'dev-2', '--run', runId, '--json'], { env: inboxEnv })).stdout);
  assert.equal(inboxJson.count, 1);
  assert.equal(inboxJson.items[0].id, 'm2');
});

test('RSI Iteration 2 regressions: poInboxNeedsWakeup invariants, mergePresetOverlay null delete, worktreeCargoEnv, Hindsight ingest policy, CoReMem retro, and SIM ledger', async t => {
  // 1. P0-1 & P1-1: poInboxNeedsWakeup property matrix across kinds, modes, and writer phases
  const activeSlices = [{ id: 'S1', owner: 'dev-1', phase: 'active', closed: false }];
  const queuedSlices = [{ id: 'S1', owner: 'dev-1', phase: 'done', closed: true }, { id: 'S2', owner: 'dev-1', phase: 'queued', closed: false }];
  const fixingSlices = [{ id: 'S1', owner: 'dev-1', phase: 'done', closed: true }, { id: 'S2', owner: 'dev-1', phase: 'fixing', closed: false }];
  const reviewingOnlySlices = [{ id: 'S1', owner: 'dev-1', phase: 'done', closed: true }, { id: 'S2', owner: 'dev-1', phase: 'reviewing', closed: false }];
  const blockedDepSlices = [{ id: 'S1', owner: 'dev-1', phase: 'done', closed: true }, { id: 'S2', owner: 'dev-1', phase: 'blocked-dep', closed: false }];
  const doneSlices = [{ id: 'S1', owner: 'dev-1', phase: 'done', closed: true }];

  // P0-1 pinned bug: `--kind review` to parent MUST wake PO in BOTH digest and exceptions even when sender has active work!
  for (const poNotify of ['all', 'digest', 'exceptions']) {
    const rev = coalesceInboxItems([{ id: 'r1', kind: 'review', from: 'reviewer', slice: 'S1', summary: 'needs PO review' }], []);
    assert.equal(poInboxNeedsWakeup(rev, activeSlices, { poNotify }), true, `review must wake PO in ${poNotify}`);
    const unknownKind = coalesceInboxItems([{ id: 'u1', kind: 'custom-escalation', from: 'dev-1', slice: 'S1', summary: 'escalate' }], []);
    assert.equal(poInboxNeedsWakeup(unknownKind, activeSlices, { poNotify }), true, `unknown non-FYI kind must fail-open in ${poNotify}`);
  }

  // Pure FYI (`ready-fyi`, `progress`): deferred in digest/exceptions, wakes in all
  for (const kind of ['ready-fyi', 'progress']) {
    const fyi = coalesceInboxItems([{ id: `f-${kind}`, kind, from: 'dev-1', slice: 'S1', summary: 'fyi' }], []);
    assert.equal(poInboxNeedsWakeup(fyi, activeSlices, { poNotify: 'digest' }), false, `${kind} suppressed in digest`);
    assert.equal(poInboxNeedsWakeup(fyi, doneSlices, { poNotify: 'digest' }), false, `${kind} suppressed even when no open slices`);
    assert.equal(poInboxNeedsWakeup(fyi, doneSlices, { poNotify: 'exceptions' }), false, `${kind} suppressed in exceptions`);
    assert.equal(poInboxNeedsWakeup(fyi, activeSlices, { poNotify: 'all' }), true, `${kind} ALWAYS wakes in poNotify=all`);
  }

  // P1-1: `settled-pass` suppresses ONLY when owner has active/queued/fixing work; wakes on reviewing/blocked-dep/done/unknown-owner
  const settledPass = coalesceInboxItems([{ id: 'sp-1', kind: 'settled-pass', from: 'system', slice: 'S1', summary: 'S1 passed' }], []);
  assert.equal(poInboxNeedsWakeup(settledPass, [{ id: 'S1', owner: 'dev-1', phase: 'done', closed: true }, { id: 'S2', owner: 'dev-1', phase: 'active', closed: false }], { poNotify: 'digest' }), false, 'settled-pass deferred while owner has active slice');
  assert.equal(poInboxNeedsWakeup(settledPass, queuedSlices, { poNotify: 'digest' }), false, 'settled-pass deferred while owner has queued slice');
  assert.equal(poInboxNeedsWakeup(settledPass, fixingSlices, { poNotify: 'digest' }), false, 'settled-pass deferred while owner has fixing slice');
  assert.equal(poInboxNeedsWakeup(settledPass, reviewingOnlySlices, { poNotify: 'digest' }), true, 'settled-pass MUST wake when owner only has reviewing slice');
  assert.equal(poInboxNeedsWakeup(settledPass, blockedDepSlices, { poNotify: 'digest' }), true, 'settled-pass MUST wake when owner only has blocked-dep slice');
  assert.equal(poInboxNeedsWakeup(settledPass, doneSlices, { poNotify: 'digest' }), true, 'settled-pass MUST wake when all slices done');
  assert.equal(poInboxNeedsWakeup(settledPass, doneSlices, { poNotify: 'exceptions' }), true, 'settled-pass MUST wake in exceptions when wave completes (0 open slices)');
  assert.equal(poInboxNeedsWakeup(settledPass, reviewingOnlySlices, { poNotify: 'exceptions' }), false, 'settled-pass stays quiet in exceptions while other slices remain open');
  assert.equal(poInboxNeedsWakeup(settledPass, [{ id: 'S99', owner: 'dev-2', phase: 'active', closed: false }], { poNotify: 'digest' }), true, 'settled-pass MUST fail-open when slice owner metadata is missing');
  assert.equal(poInboxNeedsWakeup(settledPass, activeSlices, { poNotify: 'all' }), true, 'settled-pass ALWAYS wakes in poNotify=all');

  // `formatPoDigestBatch` exposes actionableCount/updateCount/fyiCount/hasWakeupWork and preserves `review` as wakeup work
  const batchRev = formatPoDigestBatch(
    coalesceInboxItems([{ id: 'b1', kind: 'review', from: 'advisor', slice: 'S1', summary: 'check design' }], []),
    { runId: 'r20001' },
  );
  assert.equal(batchRev.hasWakeupWork, true);
  assert.equal(batchRev.fyiCount, 0);

  // 2. P0-2: loadBlackboard must NEVER regress an already newer on-disk eventOffset
  const box = sandbox(t);
  const runDir = join(box.home, '.local/state/hj-team/runs', 'r20002');
  mkdirSync(runDir, { recursive: true });
  writeFileSync(join(runDir, 'meta.json'), JSON.stringify({ runId: 'r20002', presetId: 'v2-squad', parent: 'tpo', poNotify: 'digest', projectRoot: box.repo }));
  const evLine1 = `${JSON.stringify({ ts: '2026-12-07T01:00:00Z', from: 'dev', to: 'parent', kind: 'po-inbox', item: { id: 'p1', kind: 'result', from: 'dev', summary: 'first' } })}\n`;
  writeFileSync(join(runDir, 'events.jsonl'), evLine1);
  await loadBlackboard(runDir, { runId: 'r20002', hasParent: true, persist: true });
  const bbAfter1 = JSON.parse(readFileSync(join(runDir, 'state.json'), 'utf8'));
  assert.equal(bbAfter1.eventOffset, Buffer.byteLength(evLine1));
  const openBoard1 = JSON.parse(readFileSync(join(runDir, 'board-open.json'), 'utf8'));
  assert.equal(openBoard1.eventOffset, Buffer.byteLength(evLine1));
  assert.equal(openBoard1.poNeedsFlush, true);

  // 3. P1-2: mergePresetOverlay null-deletes all optional v2 fields cleanly
  const basePreset = {
    schemaVersion: 1,
    id: 'test-v2',
    name: 'Test V2',
    poNotify: 'digest',
    peerDelivery: 'mailbox',
    hindsightWorkers: 'off',
    readyGate: 'cargo check',
    diffExcludes: ['Cargo.lock'],
    roles: [role('dev')],
  };
  const cleared = mergePresetOverlay(basePreset, {
    poNotify: null,
    peerDelivery: null,
    hindsightWorkers: null,
    readyGate: null,
    diffExcludes: null,
  });
  for (const field of ['poNotify', 'peerDelivery', 'hindsightWorkers', 'readyGate', 'diffExcludes']) {
    assert.equal(Object.hasOwn(cleared, field), false, `${field}: null must delete field from merged preset`);
  }

  // 4. P0-3: worktreeCargoEnv isolates target dir + disables incremental compilation
  const cargoEnv = worktreeCargoEnv('/tmp/run-x', 'dev-2', true, {});
  assert.equal(cargoEnv.CARGO_TARGET_DIR, '/tmp/run-x/cargo-target/dev-2');
  assert.equal(cargoEnv.CARGO_INCREMENTAL, '0');
  assert.deepEqual(worktreeCargoEnv('/tmp/run-x', 'dev-2', false, {}), {});
  assert.deepEqual(worktreeCargoEnv('/tmp/run-x', 'dev-2', true, { CARGO_TARGET_DIR: '/custom' }), {});

  // 5. P1-2 property invariant: `ask`, `blocked`, `settled-fail`, `review`, `human-need` are NEVER in droppedIds across any slice phase/round
  assert.ok(FYI_ONLY_KINDS.has('ready-fyi') && !FYI_ONLY_KINDS.has('ask'));
  const phases = [
    { id: 'S1', closed: false, phase: 'active', round: 2 },
    { id: 'S1', closed: false, phase: 'reviewing', round: 2 },
    { id: 'S1', closed: true, phase: 'done', round: 2 },
  ];
  for (const sl of phases) {
    const items = [
      { id: 'k-ask', kind: 'ask', slice: 'S1', round: 1, from: 'dev', summary: 'need decision' },
      { id: 'k-blk', kind: 'blocked', slice: 'S1', round: 1, from: 'dev', summary: 'compile blocked' },
      { id: 'k-fail', kind: 'settled-fail', slice: 'S1', round: 1, from: 'system', summary: 'r1 fail' },
      { id: 'k-rev', kind: 'review', slice: 'S1', round: 1, from: 'advisor', summary: 'review note' },
      { id: 'k-fyi', kind: 'ready-fyi', slice: 'S1', round: 1, from: 'dev', summary: 'stale fyi' },
    ];
    const c = coalesceInboxItems(items, [sl]);
    for (const keepId of ['k-ask', 'k-blk', 'k-fail', 'k-rev']) {
      assert.equal(c.droppedIds.includes(keepId), false, `${keepId} must NEVER be dropped in phase=${sl.phase}`);
      assert.ok(c.items.some(i => i.id === keepId), `${keepId} must be kept in phase=${sl.phase}`);
    }
    assert.equal(c.droppedIds.includes('k-fyi'), true, `stale ready-fyi should drop in phase=${sl.phase}`);
  }

  // 6. Fable Section 8: renderMetaRetroMarkdown base revision, (deleted) anchor check, honest headings, and --ingest hard rejection
  writeFileSync(join(box.repo, 'present.rs'), 'pub fn ok() {}\n');
  const fakeAudit = {
    runId: 'r20003',
    presetId: 'web-feature-squad',
    score: 82,
    grade: 'B',
    eventCount: 42,
    sliceSummary: { done: 2, open: 0, closed: 0 },
    metrics: {
      poToParentCount: 5, poMedianGapSec: 90, poBurst30Pct: 10,
      poInboxEventCount: 3, fyiOnlyPoInboxCount: 2, fyiOnlyPoInboxPct: 66.7,
      r1FirstPassYieldPct: 50, r1PassSlices: 1, settledSliceCount: 2,
      codegraphIndexed: true,
      peerChatCount: 0, peerChatPct: 0, collisionChatCount: 0, collisionPct: 0,
      verifiers: [], totalDiffFiles: 2, totalDiffBytes: 1024, vendorDiffBytes: 0,
    },
    findings: [{ id: 'run_local', severity: 'medium', metric: 'local issue', fix: 'local fix' }],
    hindsight: { findings: [{ id: 'global_diag', severity: 'high', metric: 'global diag', fix: 'global fix' }] },
  };
  const fakeSlices = [
    { id: 'S1', round: 3, owner: 'dev-1', cumulativeChangedFiles: ['present.rs', 'gone.rs'], accept: 'cargo test --lib passes' },
    { id: 'S2', round: 1, owner: 'dev-2', cumulativeChangedFiles: ['present.rs'], accept: 'passes' },
  ];
  const fullMd = renderMetaRetroMarkdown(fakeAudit, {
    slices: fakeSlices,
    decisions: [{ id: 'D1', importance: 5, decidedBy: 'po', summary: 'choose X', decision: 'X' }],
    facts: [{ id: 'F1', key: 'k', summary: 'fact', active: true }],
    baseRevision: 'git:deadbeef @ repo',
    projectRoot: box.repo,
  });
  assert.ok(fullMd.includes('- Base: git:deadbeef @ repo'));
  assert.ok(fullMd.includes('`present.rs`'));
  assert.ok(fullMd.includes('`gone.rs` (deleted)'), 'missing anchor file must be tagged (deleted)');
  assert.ok(fullMd.includes('## Decisions Logged (imp >= 3)'));
  assert.ok(fullMd.includes('## Run Facts & Constraints'));
  assert.ok(fullMd.includes('global_diag'));
  // CLI `meta-retro --ingest` must fail non-zero with explicit removal message
  const ingestRes = spawnSync(process.execPath, [cli, 'meta-retro', 'r20002', '--ingest'], { encoding: 'utf8', env: box.env });
  assert.notEqual(ingestRes.status, 0, '--ingest must exit non-zero');
  assert.match(ingestRes.stderr, /--ingest was removed/);

  // 7. P1-13: SIM Ledger state-dir per-project path, add -> resolve (keep/revert) last-line-wins folding
  const repoLedgerPath = getSimLedgerPath({ projectRoot: box.repo });
  assert.ok(repoLedgerPath.includes('/sim-ledger/') && repoLedgerPath.endsWith('.jsonl'), `expected state-dir sim-ledger path, got ${repoLedgerPath}`);
  assert.ok(!repoLedgerPath.startsWith(box.repo), 'SIM ledger must not write inside project checkout');
  const ledgerPath = join(box.cwd, 'sim-ledger.jsonl');
  const added = await appendSimLedgerEntry({
    runId: 'c7ff6c',
    rootCause: 'FYI-only PO inbox wakeups',
    target: 'skills/hj-team/scripts/blackboard.mjs',
    edit: 'Added FYI_ONLY_KINDS allowlist + active writer phase check',
    predictedDelta: '-45% PO wakeups',
    observedBefore: '185 wakeups',
    modelRoute: 'codex-high',
    verdict: 'pending',
  }, { ledgerPath });
  assert.equal(added.entry.verdict, 'pending');
  assert.ok(added.entry.id.startsWith('SIM-'));
  await assert.rejects(() => appendSimLedgerEntry({ rootCause: 'bad', verdict: 'invalid' }, { ledgerPath }), /Invalid --verdict/);
  const resolved = await resolveSimLedgerEntry(added.entry.id, {
    verdict: 'keep',
    observedAfter: '99 wakeups (-46.5%)',
  }, { ledgerPath });
  assert.equal(resolved.entry.verdict, 'keep');
  assert.equal(resolved.entry.observedAfter, '99 wakeups (-46.5%)');
  const listed = await readSimLedger({ ledgerPath, runId: 'c7ff6c', verdict: 'keep' });
  assert.equal(listed.total, 1);
  assert.equal(listed.entries[0].observedAfter, '99 wakeups (-46.5%)');
  const pendingAfter = await readSimLedger({ ledgerPath, runId: 'c7ff6c', verdict: 'pending' });
  assert.equal(pendingAfter.total, 0, 'resolved entry must no longer appear as pending');

  // 8. P1-8 disk space guard & P1-11 seed preset version/RSI defaults
  await assert.rejects(
    () => assertWorktreeCargoDiskSpace(box.cwd, 3, {
      minGbPerRole: 15,
      statfsFn: async () => ({ bavail: 10n * 1024n * 1024n, bsize: 4096n }), // ~40 GiB < 45 GiB
    }),
    /Insufficient free disk space/,
  );
  await assertWorktreeCargoDiskSpace(box.cwd, 2, {
    minGbPerRole: 15,
    statfsFn: async () => ({ bavail: 10n * 1024n * 1024n, bsize: 4096n }), // ~40 GiB >= 30 GiB
  });
  const seedWebSquad = JSON.parse(readFileSync(fileURLToPath(new URL('../presets/web-feature-squad.json', import.meta.url)), 'utf8'));
  assert.equal(seedWebSquad.version, 3);
  assert.equal(seedWebSquad.poNotify, 'digest');
  assert.equal(seedWebSquad.peerDelivery, 'mailbox');
  assert.equal(seedWebSquad.hindsightWorkers, 'off');

  // 9. P1-3 (stale --round verdict rejected) & P1-4 (dead verifier's recorded FAIL preserved on settle)
  const boxP1 = sandbox(t);
  const p1Preset = {
    schemaVersion: 1,
    id: 'p1-squad',
    name: 'P1 Squad',
    poNotify: 'digest',
    roles: [
      role('dev', { talksTo: ['reviewer', 'qa'] }),
      role('reviewer', { verify: true, readOnly: true }),
      role('qa', { verify: true, readOnly: true }),
    ],
  };
  boxP1.save(p1Preset);
  const p1Run = 'p10001';
  const p1Dir = join(boxP1.home, '.local/state/hj-team/runs', p1Run);
  mkdirSync(p1Dir, { recursive: true });
  writeFileSync(join(p1Dir, 'meta.json'), JSON.stringify({ runId: p1Run, presetId: 'p1-squad', parent: 'tpo', poNotify: 'digest', projectRoot: boxP1.repo }));
  writeFileSync(join(p1Dir, 'preset.json'), JSON.stringify(p1Preset));
  writeFileSync(join(p1Dir, 'events.jsonl'), '');
  mockHc(boxP1, {
    terminals: [
      { address: 'tpo', state: 'live', status: { state: 'done' }, cwd: boxP1.repo },
      { address: 'tdev', state: 'live', status: { state: 'done' }, cwd: boxP1.repo, labels: { 'hc.team.run': p1Run, 'hc.team.role': 'dev', 'hc.team.parent': 'tpo' } },
      { address: 'trev', state: 'live', status: { state: 'done' }, cwd: boxP1.repo, labels: { 'hc.team.run': p1Run, 'hc.team.role': 'reviewer', 'hc.team.parent': 'tpo' } },
      { address: 'tqa', state: 'live', status: { state: 'done' }, cwd: boxP1.repo, labels: { 'hc.team.run': p1Run, 'hc.team.role': 'qa', 'hc.team.parent': 'tpo' } },
    ],
  });
  const p1Po = { ...boxP1.env, HC_TERMINAL_ID: 'tpo' };
  const p1Dev = { ...boxP1.env, HC_TERMINAL_ID: 'tdev' };
  const p1Rev = { ...boxP1.env, HC_TERMINAL_ID: 'trev' };
  const p1Qa = { ...boxP1.env, HC_TERMINAL_ID: 'tqa' };
  boxP1.json(['send', 'dev', 'Implement S1', '--accept', 'works', '--run', p1Run], { env: p1Po });
  writeFileSync(join(boxP1.repo, 'README.md'), 'r1\n');
  boxP1.json(['ready', 'S1', 'r1 ready', '--no-preview', '--run', p1Run], { env: p1Dev });
  // P1-3: wrong --round (r9) must be rejected cleanly
  const staleRes = spawnSync(process.execPath, [cli, 'send', 'dev', 'late r9 verdict', '--slice', 'S1', '--round', '9', '--verdict', 'pass', '--run', p1Run], { encoding: 'utf8', env: p1Rev });
  assert.notEqual(staleRes.status, 0);
  assert.match(staleRes.stderr, /Stale verdict for S1 r9; current round is r1/);
  // P1-4: qa records FAIL then exits/disappears -> reviewer records PASS -> settled result MUST preserve qa FAIL (NOT close as passed)!
  boxP1.json(['send', 'dev', 'qa caught critical bug', '--slice', 'S1', '--round', '1', '--verdict', 'fail', '--run', p1Run], { env: p1Qa });
  // Remove tqa from live terminals (simulating crash after recording FAIL)
  writeFileSync(boxP1.config, JSON.stringify({
    terminals: [
      { address: 'tpo', state: 'live', status: { state: 'done' }, cwd: boxP1.repo },
      { address: 'tdev', state: 'live', status: { state: 'done' }, cwd: boxP1.repo, labels: { 'hc.team.run': p1Run, 'hc.team.role': 'dev', 'hc.team.parent': 'tpo' } },
      { address: 'trev', state: 'live', status: { state: 'done' }, cwd: boxP1.repo, labels: { 'hc.team.run': p1Run, 'hc.team.role': 'reviewer', 'hc.team.parent': 'tpo' } },
    ],
  }));
  const revPass = boxP1.json(['send', 'dev', 'reviewer ok', '--slice', 'S1', '--round', '1', '--verdict', 'pass', '--run', p1Run], { env: p1Rev });
  assert.match(revPass.settled, /qa ✗/, 'recorded FAIL from exited verifier must remain in settled summary');
  const p1Board = boxP1.json(['board', p1Run], { env: p1Po });
  const s1After = p1Board.slices.find(s => s.id === 'S1');
  assert.ok(s1After && !s1After.closed, 'slice must NOT close as passed when exited verifier recorded FAIL');
});

// ---- Root-cause regression tests (append to tests/hj-team-v2.test.mjs) ----
const HS_OFF_ENV = ['HINDSIGHT_DISABLE_HOOKS=1', 'HINDSIGHT_DISABLED=1', 'HINDSIGHT_RETAIN_SESSIONS=0'];
const git = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8' }).trim();
const runMeta = (box, runId) => JSON.parse(readFileSync(join(box.home, '.local/state/hj-team/runs', runId, 'meta.json'), 'utf8'));
const runEvents = (box, runId) => readLog(join(box.home, '.local/state/hj-team/runs', runId, 'events.jsonl'));

// Minimal stand-in for hj-teamd: answers the flush ops, rejects everything else (like the Node broker does for flush ops).
function fakeFlusher(sockPath) {
  const server = createServer(sock => {
    let buf = Buffer.alloc(0);
    sock.on('data', chunk => {
      buf = Buffer.concat([buf, chunk]);
      while (buf.length >= 4 && buf.length >= 4 + buf.readUInt32BE(0)) {
        const len = buf.readUInt32BE(0);
        const req = JSON.parse(buf.subarray(4, 4 + len).toString('utf8'));
        buf = buf.subarray(4 + len);
        const ok = req.op === 'po.schedule_flush' || req.op === 'mailbox.schedule_flush';
        const body = Buffer.from(JSON.stringify(ok ? { id: req.id, ok: true, data: { scheduled: false } } : { id: req.id, ok: false, error: 'unknown op' }));
        const head = Buffer.allocUnsafe(4);
        head.writeUInt32BE(body.length, 0);
        sock.write(Buffer.concat([head, body]));
      }
    });
    sock.on('error', () => {});
  });
  return new Promise(resolve => server.listen(sockPath, () => resolve(server)));
}

test('new-run defaults: digest/mailbox only with a live queue flusher, Hindsight off always, old runs untouched', async t => {
  const box = sandbox(t);
  mockHc(box, { terminals: [{ address: 'tpo', name: 'po', state: 'live', status: 'idle', turn: 1 }], trackRuns: true, cwd: box.repo });
  box.save(preset({ roles: [role('dev'), role('advisor', { readOnly: true }), role('extra', { default: false })] }));

  // No flusher reachable: deferred queues would never drain, so delivery stays direct.
  const plain = box.json(['launch', 'v2-squad', '--cwd', box.repo, '--parent', 'tpo']);
  const plainMeta = runMeta(box, plain.runId);
  assert.deepEqual([plainMeta.poNotify, plainMeta.peerDelivery, plainMeta.hindsightWorkers], ['all', 'direct', 'off']);
  const runs = readLog(box.log).filter(x => x.args[0] === 'run');
  const devArgs = runs.find(x => x.args.includes('hc.team.role=dev')).args;
  const advArgs = runs.find(x => x.args.includes('hc.team.role=advisor')).args;
  for (const kv of HS_OFF_ENV) assert.ok(devArgs.includes(kv), `dev must get ${kv}`);
  assert.ok(!advArgs.includes('HINDSIGHT_DISABLED=1') && advArgs.includes('HINDSIGHT_RETAIN_SESSIONS=0'));

  // An explicit digest/mailbox request is honoured without a flusher, but the stall risk is stated.
  const explicit = box.run(['launch', 'v2-squad', '--cwd', box.repo, '--parent', 'tpo', '--po-notify', 'digest', '--json']);
  assert.match(explicit.stderr, /no hj-teamd queue flusher is reachable/);
  assert.equal(runMeta(box, JSON.parse(explicit.stdout).runId).poNotify, 'digest');
  assert.doesNotMatch(box.run(['launch', 'v2-squad', '--cwd', box.repo, '--parent', 'tpo', '--json']).stderr, /queue flusher/);

  // A run created before the defaults existed has no keys: adding a role must not write them.
  const metaPath = join(box.home, '.local/state/hj-team/runs', plain.runId, 'meta.json');
  const { poNotify, peerDelivery, hindsightWorkers, ...legacy } = plainMeta;
  writeFileSync(metaPath, JSON.stringify(legacy));
  box.json(['launch', 'v2-squad', '--run', plain.runId, '--roles', 'extra']);
  const after = runMeta(box, plain.runId);
  assert.ok(!('poNotify' in after) && !('peerDelivery' in after) && !('hindsightWorkers' in after));
  const extraArgs = readLog(box.log).filter(x => x.args[0] === 'run').find(x => x.args.includes('hc.team.role=extra')).args;
  assert.ok(!extraArgs.some(a => a.startsWith('HINDSIGHT_')), 'legacy run keeps inherit');

  // Flusher answers: queues are safe, so new runs default to digest + mailbox.
  const sockPath = join(box.cwd, 'flusher.sock');
  const server = await fakeFlusher(sockPath);
  t.after(() => server.close());
  const env = { ...box.env, HJ_TEAM_BROKER_SOCKET: sockPath };
  const launch = async (...extra) => JSON.parse((await execFileAsync(process.execPath, [cli, 'launch', 'v2-squad', '--cwd', box.repo, ...extra, '--json'], { cwd: box.repo, env })).stdout);
  const metaOf = async (...extra) => { const m = runMeta(box, (await launch(...extra)).runId); return [m.poNotify, m.peerDelivery, m.hindsightWorkers]; };
  assert.deepEqual(await metaOf('--parent', 'tpo'), ['digest', 'mailbox', 'off']);
  assert.deepEqual(await metaOf('--no-parent'), ['all', 'mailbox', 'off'], 'no PO to digest for');
  assert.deepEqual(await metaOf('--parent', 'tpo', '--po-notify', 'all', '--peer-delivery', 'direct', '--hindsight-workers', 'full'), ['all', 'direct', 'full']);
  box.run(['preset', 'save', '--update', '--json', JSON.stringify(preset({ poNotify: 'exceptions', peerDelivery: 'direct', hindsightWorkers: 'read', roles: [role('dev')] }))]);
  assert.deepEqual(await metaOf('--parent', 'tpo'), ['exceptions', 'direct', 'read'], 'preset value wins over the default');
});

test('tree snapshot: a clean checkout snapshots to HEAD^{tree}, the real index is only read, failures are visible', t => {
  const box = sandbox(t);
  // Tracked-but-ignored file + CRLF blob under a later `text=auto eol=lf`: an empty-index `git add -A`
  // drops the first and rewrites the second, so the old snapshot of a clean tree differed from HEAD.
  writeFileSync(join(box.repo, 'crlf.txt'), 'a\r\nb\r\n');
  writeFileSync(join(box.repo, 'kept.log'), 'tracked but ignored\n');
  git(box.repo, 'add', '-f', 'crlf.txt', 'kept.log');
  git(box.repo, 'commit', '-qm', 'crlf + ignored');
  writeFileSync(join(box.repo, '.gitignore'), '*.log\n');
  writeFileSync(join(box.repo, '.gitattributes'), '* text=auto eol=lf\n');
  git(box.repo, 'add', '.gitignore', '.gitattributes');
  git(box.repo, 'commit', '-qm', 'attrs');
  git(box.repo, 'status', '--porcelain'); // refresh the stat cache like any worker session would

  mockHc(box, { terminals: [{ address: 'tpo', name: 'po', state: 'live', status: 'idle', turn: 1 }], trackRuns: true, cwd: box.repo });
  box.save(preset({ roles: [role('dev')] }));
  const { runId } = box.json(['launch', 'v2-squad', '--cwd', box.repo, '--parent', 'tpo']);
  mockHc(box, { terminals: [
    { address: 'tpo', name: 'po', state: 'live', status: 'idle', turn: 1 },
    { address: 'tdev', name: `${runId}-dev`, cwd: box.repo, state: 'live', status: 'idle', turn: 0, labels: launchLabels(runId, 'dev', box.repo, 'tpo') },
  ] });
  const poEnv = { HC_TERMINAL_ID: 'tpo' };
  const devEnv = { HC_TERMINAL_ID: 'tdev' };
  const indexPath = join(box.repo, '.git/index');
  const indexBefore = [readFileSync(indexPath).toString('base64'), statSync(indexPath).mtimeMs];

  const s1 = box.json(['send', 'dev', 'Add app', '--accept', 'ok', '--run', runId], { env: poEnv });
  assert.equal(s1.tree, `git:${git(box.repo, 'rev-parse', 'HEAD^{tree}')}`, 'clean checkout must snapshot to HEAD tree');

  writeFileSync(join(box.repo, 'app.js'), 'export const ok = true;\n');
  const r1 = box.json(['ready', 'S1', 'done', '--no-preview', '--run', runId], { env: devEnv });
  assert.deepEqual(r1.changedFiles, ['app.js']);
  assert.deepEqual([readFileSync(indexPath).toString('base64'), statSync(indexPath).mtimeMs], indexBefore, 'real index is never written');

  // Snapshot failure: handoff stays best-effort but says so; ready fails closed with a short reason and records nothing.
  writeFileSync(join(box.repo, 'locked.bin'), 'x');
  chmodSync(join(box.repo, 'locked.bin'), 0o000);
  box.command(['close', 'S1', 'done', '--run', runId], { env: poEnv }); // make sure S2 launches instead of queueing
  const s2 = box.command(['send', 'dev', 'Next', '--accept', 'ok', '--run', runId, '--json'], { env: poEnv });
  assert.equal(s2.status, 0);
  assert.match(s2.stderr, /Warning: tree snapshot failed in .* the round-1 diff falls back to HEAD/);
  assert.equal(JSON.parse(s2.stdout).tree, undefined);
  const readyCount = runEvents(box, runId).filter(e => e.kind === 'ready').length;
  const r2 = box.command(['ready', JSON.parse(s2.stdout).slice, 'done', '--no-preview', '--run', runId, '--json'], { env: devEnv });
  assert.notEqual(r2.status, 0);
  const r2Error = JSON.parse(r2.stdout).error.message;
  assert.match(r2Error, /^Tree snapshot failed in /);
  assert.ok(r2Error.length < 400, 'error must stay short');
  chmodSync(join(box.repo, 'locked.bin'), 0o600);
  assert.equal(runEvents(box, runId).filter(e => e.kind === 'ready').length, readyCount, 'failed ready records nothing');
});

function verifierRound(slice, verdicts, { pending = [], skipped = [], unsettled = false } = {}) {
  return [
    ...Object.keys(verdicts).map(to => ({ kind: 'ready', from: 'dev', to, pendingStage2Verifiers: pending })),
    ...Object.entries(verdicts).map(([from, verdict]) => ({ kind: 'review', from, verdict })),
    ...(unsettled ? [] : [{ kind: 'result', settled: true, verdicts, skippedStage2Verifiers: skipped }]),
  ].map(e => ({ slice, round: 1, ...e }));
}

test('meta-audit: Solo FAIL is descriptive even below 5% and ignores late votes', async t => {
  const events = Array.from({ length: 21 }, (_, i) => verifierRound('S' + (i + 1),
    { qa: i ? 'pass' : 'fail', reviewer: 'pass' })).flat();
  // The first round promotes Stage 2 and accepts a corrected verdict before settlement.
  events[0].pendingStage2Verifiers = ['reviewer'];
  events.splice(2, 0, { slice: 'S1', round: 1, kind: 'review', from: 'qa', verdict: 'pass' });
  events.push({ slice: 'S1', round: 1, kind: 'review', from: 'qa', verdict: 'pass' },
    { slice: 'S1', round: 1, kind: 'result', settled: true, verdicts: { qa: 'pass', reviewer: 'pass' } });
  const { dir, runId } = boardSandbox(t, events);
  const audit = await auditRunMeta(dir, { runId, includeHindsight: false });
  assert.equal(audit.score, 100);
  assert.deepEqual(audit.findings, []);
  assert.equal(audit.metrics.verifierRounds.comparableRounds, 21);
  assert.equal(audit.metrics.verifierRounds.soloFailCount, 1);
  assert.deepEqual(audit.metrics.verifiers.map(v => [v.role, v.total, v.comparableRounds, v.soloFailCount]),
    [['reviewer', 21, 21, 0], ['qa', 23, 21, 1]]);
  assert.match(renderMetaRetroMarkdown(audit), /Solo FAIL 1\/21/);
});

test('meta-audit: Solo FAIL excludes single, pending, skipped, mismatched and unsettled reviews', async t => {
  const votes = { qa: 'fail', reviewer: 'pass' };
  const events = [
    ...verifierRound('S1', { qa: 'fail' }),
    ...verifierRound('S2', votes, { pending: ['ui'] }),
    ...verifierRound('S3', { qa: 'pass', reviewer: 'pass' }, { pending: ['ui'], skipped: ['ui'] }),
    ...verifierRound('S4', votes, { unsettled: true }),
    { slice: 'S4', round: 1, kind: 'review', from: 'qa', verdict: 'pass' },
    ...verifierRound('S5', votes).filter(e => e.to !== 'reviewer'),
    ...verifierRound('S6', votes).map(e => e.from === 'qa' ? { ...e, verdict: 'pass' } : e),
  ];
  const { box, runId, dir } = boardSandbox(t, events);
  const audit = await auditRunMeta(dir, { runId, includeHindsight: false });
  const rounds = audit.metrics.verifierRounds;
  assert.equal(rounds.comparableRounds, 0);
  assert.equal(rounds.soloReviewRounds, 1);
  assert.equal(rounds.pendingStage2Rounds, 1);
  assert.equal(rounds.unsettledRounds, 1);
  const qa = audit.metrics.verifiers.find(v => v.role === 'qa');
  assert.equal(qa.soloFailCount, null);
  assert.equal(qa.soloReviewFailCount, 1);
  assert.equal(qa.earlyStage2BlockCount, 1);
  assert.equal(qa.unsettledCount, 2);
  for (const output of [renderMetaRetroMarkdown(audit), box.run(['meta-audit', runId, '--no-hindsight']).stdout]) {
    assert.match(output, /Solo FAIL n\/a.*single-review FAIL 1.*Stage 2 early blocks 1/);
  }
});

test('meta-audit: a single Stage 1 FAIL blocks pending Stage 2, not a single-review round', async t => {
  const { dir, runId } = boardSandbox(t, verifierRound('S1', { qa: 'fail' }, { pending: ['ui'] }));
  const { metrics } = await auditRunMeta(dir, { runId, includeHindsight: false });
  assert.equal(metrics.verifierRounds.pendingStage2Rounds, 1);
  assert.equal(metrics.verifierRounds.soloReviewRounds, 0);
  const [qa] = metrics.verifiers;
  assert.equal(qa.earlyStage2BlockCount, 1);
  assert.equal(qa.soloReviewFailCount, 0);
  assert.equal(qa.soloFailCount, null);
});

test('wave2: direct FAIL wraps after 240 characters or two reviewers, never splits summary delimiters', () => {
  const votes = { qa: { verdict: 'fail', summary: 'a | b', artifact: 'a.txt' }, rev: { verdict: 'fail', summary: 'c' } };
  assert.equal(formatFailNotice(votes, ['qa', 'rev'], 'both', 'lookup', false),
    'both\n- qa ✗: a | b [artifact: a.txt]\n- rev ✗: c');
  assert.equal(formatFailNotice(votes, ['qa', 'rev'], 'both', 'lookup', true), 'both | qa ✗: a | b | rev ✗: c');
  const prefix = 'qa ✗ | qa ✗: ';
  const single = n => formatFailNotice({ qa: { verdict: 'fail', summary: 'x'.repeat(n - prefix.length) } }, ['qa'], 'qa ✗', 'lookup', false);
  assert.equal(single(240), prefix + 'x'.repeat(240 - prefix.length));
  assert.match(single(241), /^qa ✗\n- qa ✗:/);
});

test('wave2: PO pressure counts one flush for 20 queued originals and their copies', async t => {
  const events = Array.from({ length: 20 }, (_, i) => [
    { kind: 'result', queuedPoInbox: true, from: 'dev' },
    { kind: 'po-inbox', from: 'system', item: { id: String(i), kind: 'result', summary: 'update' } },
  ]).flat();
  events.push({ kind: 'po-inbox-clear', from: 'system', count: 20 });
  const { dir, runId } = boardSandbox(t, events.map((e, i) => ({ ...e, to: 'parent', ts: new Date(i * 1000).toISOString() })));
  const { metrics, findings } = await auditRunMeta(dir, { runId, includeHindsight: false });
  assert.equal(metrics.poToParentCount, 1);
  assert.equal(metrics.poInboxEventCount, 20);
  assert.equal(metrics.poMedianGapSec, null);
  assert.equal(metrics.poBurst30Pct, 0);
  assert.ok(!findings.some(f => f.id === 'po-queue-saturation'));
});

test('wave2: paired ready and settled inbox notices count only on flush, keeping unrelated direct results', async t => {
  const events = [
    { kind: 'result', verifiers: ['qa'] },
    { kind: 'result', settled: true, verdicts: { qa: 'pass' } },
    { kind: 'po-inbox', item: { id: 'r', kind: 'ready-fyi', slice: 'S1', round: 1 } },
    { kind: 'po-inbox', item: { id: 's', kind: 'settled-pass', slice: 'S1', round: 1 } },
    { kind: 'result', settled: true, slice: 'S2', verdicts: { qa: 'fail' } },
    { kind: 'po-inbox', item: { id: 'f', kind: 'settled-fail', slice: 'S2', round: 1 } },
    { kind: 'po-inbox-clear', count: 3 },
    { kind: 'result', summary: 'ordinary result' },
    { kind: 'result', round: 2, settled: true },
    { kind: 'result', slice: 'S2', verifiers: ['qa'] },
  ];
  const { dir, runId } = boardSandbox(t, events.map((e, i) => ({
    to: 'parent', slice: 'S1', round: 1, ts: new Date(i * 60000).toISOString(), ...e,
  })));
  const { metrics } = await auditRunMeta(dir, { runId, includeHindsight: false });
  assert.equal(metrics.poToParentCount, 4);
  assert.equal(metrics.poInboxEventCount, 3);
  assert.equal(metrics.poMedianGapSec, 60);
});

test('wave2: R1 coverage counts distinct observed settlements without changing yield denominator', async t => {
  const observed = verifierRound('S1', { qa: 'pass' });
  const missing = verifierRound('S2', { qa: 'pass' }).map(e => ({ ...e, round: 2 }));
  const { dir, runId } = boardSandbox(t, [...observed, observed.at(-1), ...missing]);
  const audit = await auditRunMeta(dir, { runId, includeHindsight: false });
  assert.equal(audit.metrics.settledSliceCount, 2);
  assert.equal(audit.metrics.r1FirstPassYieldPct, 50);
  assert.equal(audit.metrics.r1ObservedSlices, 1);
  assert.equal(audit.metrics.r1MissingSlices, 1);
  assert.match(renderMetaRetroMarkdown(audit), /R1 observed: 1, missing: 1/);
});

test('wave2: agy splash accepts a right-hand model label but not approval, questions or quota', async () => {
  const { isTransientAgySplash, summarizeScreenTail } = await import('../skills/hj-team/scripts/lib/runtime.mjs');
  const prompt = '> | ? for shortcuts';
  const label = prompt + '   Gemini 4 Neon · high';
  assert.ok(isTransientAgySplash('/bin/agy', '▄▀▀      ▀▀▄ | ' + label));
  assert.ok(isTransientAgySplash('agy', prompt));
  const wide = '>\n? for shortcuts' + ' '.repeat(250) + 'Gemini 4 Neon · high';
  assert.ok(isTransientAgySplash('agy', summarizeScreenTail('▄▀▀   ▀▀▄\n' + wide)));
  for (const prefix of ['Approve access?', 'Continue?', 'quota exceeded']) {
    assert.equal(isTransientAgySplash('agy', summarizeScreenTail(prefix + '\n' + wide)), false);
  }
  assert.equal(isTransientAgySplash('pi', label), false);
  for (const blocked of ['Approve access? | ' + label, '> Continue? | ? for shortcuts', prompt + '   Allow command?',
    label + ' | Confirm', 'quota exceeded | ' + label, prompt + '   Gemini 4 Neon · high quota exceeded']) {
    assert.equal(isTransientAgySplash('agy', blocked), false, blocked);
  }
});

test('meta-audit: version 5 cache is rebuilt even within TTL', async t => {
  const { dir, runId, path } = boardSandbox(t, verifierRound('S1', { qa: 'pass' }));
  const cache = join(dir, 'meta-audit-cache.json');
  writeFileSync(cache, JSON.stringify({ slots: { noHs: {
    schemaVersion: 5, cacheKey: 'v5:old', savedAt: Date.now(), evSize: statSync(path).size, audit: { runId, score: -1 },
  } } }));
  const audit = await auditRunMeta(dir, { runId, meta: { projectRoot: dir }, includeHindsight: false, maxStaleMs: 60000 });
  assert.equal(audit.score, 100);
  assert.equal(JSON.parse(readFileSync(cache, 'utf8')).slots.noHs.schemaVersion, 12);
});

test('meta-audit: prescriptions follow the current Hindsight policy and missing-basetree counts only slices that take a baseline', async t => {
  const fixLines = readFileSync(fileURLToPath(new URL('../skills/hj-team/scripts/meta-audit.mjs', import.meta.url)), 'utf8')
    .split('\n').filter(line => /^\s*fix: /.test(line));
  assert.ok(fixLines.length >= 12);
  for (const line of fixLines) {
    assert.doesNotMatch(line, /hindsight_ingest_document|meta-retro|injectTimeoutMs: \d|max_tokens: \d/, `stale prescription: ${line.trim()}`);
  }

  const box = sandbox(t);
  const runDir = join(box.home, '.local/state/hj-team/runs/aud001');
  mkdirSync(runDir, { recursive: true });
  const ts = i => new Date(Date.UTC(2026, 0, 1, 0, 0, i)).toISOString();
  const events = [];
  // 12 new writable slices with a baseline, then by-design tree-less traffic that must not count as missing.
  for (let i = 1; i <= 12; i++) events.push({ ts: ts(i), from: 'parent', to: 'dev', kind: 'handoff', slice: `S${i}`, accept: 'ok', summary: 'go', tree: 'git:abc' });
  for (let i = 1; i <= 12; i++) events.push({ ts: ts(20 + i), from: 'parent', to: 'dev', kind: 'handoff', slice: `S${i}`, summary: 'follow-up guidance' });
  for (let i = 13; i <= 18; i++) events.push({ ts: ts(40 + i), from: 'parent', to: 'analyst', kind: 'handoff', slice: `S${i}`, accept: 'ok', summary: 'read-only artifact slice' });
  events.push({ ts: ts(70), from: 'parent', to: 'dev-2', kind: 'handoff', slice: 'S19', accept: 'ok', summary: 'waits', waitingDeps: true });
  writeFileSync(join(runDir, 'events.jsonl'), events.map(e => `${JSON.stringify(e)}\n`).join(''));
  const auditPreset = preset({ roles: [role('dev', { scalable: true }), role('analyst', { readOnly: true })] });
  const audit = await auditRunMeta(runDir, { runId: 'aud001', meta: { runId: 'aud001', presetId: 'v2-squad', parent: 'tpo' }, preset: auditPreset, includeHindsight: false, useCache: false });
  assert.equal(audit.metrics.nonQueuedNewHandoffs, 12);
  assert.equal(audit.metrics.missingBaseTree, 0);
  assert.ok(!audit.findings.some(f => f.id === 'missing-basetree'));
});

test('projectHasCargo skips plain files and dangling symlinks, and detects symlinked crates under crates/', async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'hj-team-cargo-')));
  const externalCrate = realpathSync(mkdtempSync(join(tmpdir(), 'hj-team-ext-crate-')));
  try {
    mkdirSync(join(root, 'crates'));
    writeFileSync(join(root, 'crates', '.DS_Store'), '');
    symlinkSync(join(root, 'does-not-exist'), join(root, 'crates', 'broken'));
    assert.equal(await projectHasCargo(root), false);

    writeFileSync(join(externalCrate, 'Cargo.toml'), '[package]\nname = "linked"\n');
    symlinkSync(externalCrate, join(root, 'crates', 'linked'));
    assert.equal(await projectHasCargo(root), true);

    rmSync(join(root, 'crates', 'linked'));
    assert.equal(await projectHasCargo(root), false);

    mkdirSync(join(root, 'crates', 'a'));
    writeFileSync(join(root, 'crates', 'a', 'Cargo.toml'), '');
    assert.equal(await projectHasCargo(root), true);
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(externalCrate, { recursive: true, force: true });
  }
});

test('looper role: isolates from auto-QA/intake, supports explicit --verifiers, excludes .hj-team from diffs, and wakes on 3rd passed slice', async t => {
  const p = preset({
    roles: [
      role('dev', { title: 'Developer', default: true }),
      role('web-qa', { title: 'Web QA', default: true, readOnly: true, verify: true }),
      role('strict-reviewer', { title: 'Strict', default: false, readOnly: true, verify: true, after: ['dev', 'looper'] }),
      role('reporter', { title: 'Reporter', default: false, readOnly: true }),
      role('looper', { title: 'Looper', default: false, skills: ['looper'] }),
    ],
  });
  assert.equal(isLooperRole(p.roles.find(r => r.id === 'looper')), true);
  assert.equal(isLooperRole(p.roles.find(r => r.id === 'dev')), false);
  const wf = defaultWorkflow(p.roles);
  assert.deepEqual(wf.loopers, ['looper']);
  assert.equal(wf.head, null);
  assert.deepEqual(wf.entry, ['dev']);
  // Implicit verifier (web-qa, after: []) and reporter must NOT fire on looper; explicit after: ['looper'] DOES.
  const loopRoutes = routeTargets(p, 'looper', new Set(['dev', 'web-qa', 'strict-reviewer', 'reporter', 'looper']));
  assert.deepEqual(loopRoutes.reviewers, ['strict-reviewer']);
  assert.deepEqual(loopRoutes.reporters, []);
  const devRoutes = routeTargets(p, 'dev', new Set(['dev', 'web-qa', 'strict-reviewer', 'reporter', 'looper']));
  assert.deepEqual(devRoutes.reviewers, ['strict-reviewer', 'web-qa']);
  assert.equal(devRoutes.reporters.length, 1);

  // Shipped starter presets with looper must isolate looper in worktree and use valid looper route.
  for (const starter of ['presets/arch-plan-review.json', 'presets/web-feature-squad.json']) {
    const sp = JSON.parse(readFileSync(fileURLToPath(new URL(`../${starter}`, import.meta.url)), 'utf8'));
    const lr = sp.roles.find(r => r.id === 'looper');
    assert.ok(lr, `${starter} should include optional looper`);
    assert.equal(lr.default, false);
    assert.equal(lr.route, 'looper');
    assert.equal(lr.worktree, true);
  }

  const box = sandbox(t);
  const repo = join(box.cwd, 'repo');
  mkdirSync(join(repo, 'src'), { recursive: true });
  execFileSync('git', ['init', '-q', repo]);
  writeFileSync(join(repo, 'src/a.js'), 'export const a = 1;\n');
  execFileSync('git', ['-C', repo, 'add', '.']);
  execFileSync('git', ['-C', repo, '-c', 'user.name=t', '-c', 'user.email=t@t', 'commit', '-qm', 'init']);

  box.save(p);
  mockHc(box, { trackRuns: true });
  const launched = box.json(['launch', 'v2-squad', '--cwd', repo, '--roles', 'dev,web-qa,looper', '--parent', 'tpo']);
  const runId = launched.runId;
  const devBrief = readFileSync(launched.roles.find(r => r.id === 'dev').briefPath, 'utf8');
  const qaBrief = readFileSync(launched.roles.find(r => r.id === 'web-qa').briefPath, 'utf8');
  const looperBrief = readFileSync(launched.roles.find(r => r.id === 'looper').briefPath, 'utf8');
  const poGuide = readFileSync(launched.poGuide, 'utf8');

  assert.match(devBrief, /Execution: DRY.*fix minor errors forward/i);
  assert.match(devBrief, /Quiet work:.*no pure ACK/i);
  assert.match(qaBrief, /Stopping rule:.*--verdict pass.*non-blocking suggestions/i);
  assert.match(qaBrief, /PASS = 1-line evidence/);
  assert.match(looperBrief, /## Looper workflow/);
  assert.match(looperBrief, /hj-team meta-sweep --cwd/);
  assert.match(looperBrief, /--before.*--after/);
  assert.doesNotMatch(looperBrief, /## Async slice workflow/);
  assert.match(poGuide, /Continuous optimization loop: looper/);
  assert.match(poGuide, /meta-sweep/);
  assert.match(poGuide, /hj-team send dev/);

  const devAddr = launched.roles.find(r => r.id === 'dev').address;
  const qaAddr = launched.roles.find(r => r.id === 'web-qa').address;
  const loopAddr = launched.roles.find(r => r.id === 'looper').address;
  const terminals = [
    { address: 'tpo', state: 'live', reported: true, status: { state: 'idle' } },
    { address: devAddr, name: `${runId}-dev`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'dev', repo, 'tpo') },
    { address: qaAddr, name: `${runId}-web-qa`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'web-qa', repo, 'tpo') },
    { address: loopAddr, name: `${runId}-looper`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'looper', repo, 'tpo') },
  ];
  mockHc(box, { terminals });
  const poEnv = { HC_TERMINAL_ID: 'tpo' };
  const devEnv = { HC_TERMINAL_ID: devAddr };
  const qaEnv = { HC_TERMINAL_ID: qaAddr };
  const loopEnv = { HC_TERMINAL_ID: loopAddr };

  // P1-2: Writing .hj-team/sim-ledger.jsonl (even manually) must NOT trip dev's --owns Stage-0 Write-Set gate!
  box.json(['send', 'dev', 'Update a.js', '--accept', 'a updated', '--owns', 'src/**'], { env: poEnv });
  writeFileSync(join(repo, 'src/a.js'), 'export const a = 2;\n');
  mkdirSync(join(repo, '.hj-team'), { recursive: true });
  writeFileSync(join(repo, '.hj-team/sim-ledger.jsonl'), '{"id":"SIM-legacy"}\n');
  const devReady = box.json(['ready', 'S1', 'Updated a.js', '--no-preview'], { env: devEnv });
  assert.deepEqual(devReady.changedFiles, ['src/a.js']);
  box.json(['send', 'dev', 'OK', '--slice', 'S1', '--verdict', 'pass'], { env: qaEnv });

  // P1-1: Looper can explicitly request a live verifier (--verifiers web-qa) even when web-qa has after: []
  box.json(['send', 'looper', 'Fix check script', '--accept', 'script ok'], { env: poEnv });
  writeFileSync(join(repo, 'src/b.js'), 'export const b = 1;\n');
  const loopReady = box.json(['ready', 'S2', 'Fixed script', '--no-preview', '--verifiers', 'web-qa'], { env: loopEnv });
  assert.deepEqual(loopReady.verifiers.map(v => v.id), ['web-qa']);
  box.json(['send', 'looper', 'OK', '--slice', 'S2', '--verdict', 'pass'], { env: qaEnv });

  // P1-3: On 3rd passed slice, idle looper receives a zero-LLM [wave-tick] wakeup!
  box.json(['send', 'dev', 'Update a.js again', '--accept', 'a=3'], { env: poEnv });
  writeFileSync(join(repo, 'src/a.js'), 'export const a = 3;\n');
  box.json(['ready', 'S3', 'a=3', '--no-preview'], { env: devEnv });
  box.json(['send', 'dev', 'OK', '--slice', 'S3', '--verdict', 'pass'], { env: qaEnv });
  const sentToLooper = readLog(box.log).filter(e => e.args[0] === 'send' && e.args.includes(loopAddr)).map(e => e.args.at(-1));
  assert.ok(sentToLooper.some(msg => /\[wave-tick\] 3 slices passed/.test(msg)), `expected wave-tick to looper, got: ${JSON.stringify(sentToLooper)}`);
});

test('meta-audit & meta-sweep: avoids path/mailbox/long-msg false positives, tracks post-settle re-touch, enforces keep measurements, and scope-keys baselines', async t => {
  const box = sandbox(t);
  const runsRoot = join(box.home, '.local/state/hj-team/runs');
  const run1 = join(runsRoot, 'swp001');
  const run2 = join(runsRoot, 'swp002');
  mkdirSync(run1, { recursive: true });
  mkdirSync(run2, { recursive: true });
  const base = Date.now() - 3600_000;
  const ts = sec => new Date(base + sec * 1000).toISOString();

  // Run 1: pure short ACK chatter + false-positive traps (shared/ path, "blocked", 120+ char "confirmed", mailbox-put/clear) + 2-round rework + post-settle re-touch
  const longConfirmed = 'Confirmed root cause in `src/shared/auth.ts` after checking lock-free queue and blocked tests; thanks for the detailed trace and repro steps across all modules.';
  const ev1 = [
    { ts: ts(0), from: 'parent', to: 'dev', kind: 'handoff', slice: 'S1', accept: 'ok', summary: 'build src/shared/a.ts', tree: 'git:1' },
    { ts: ts(10), from: 'dev', to: 'reviewer', kind: 'ready', slice: 'S1', round: 1, summary: 'r1', changedFiles: ['src/shared/a.ts'] },
    { ts: ts(40), from: 'reviewer', to: 'dev', kind: 'review', slice: 'S1', round: 1, verdict: 'fail', summary: 'bug' },
    { ts: ts(41), from: 'system', to: 'parent', kind: 'result', slice: 'S1', round: 1, settled: true, verdicts: { reviewer: 'fail' }, summary: 'reviewer ✗' },
    { ts: ts(120), from: 'dev', to: 'reviewer', kind: 'ready', slice: 'S1', round: 2, summary: 'r2', changedFiles: ['src/shared/a.ts'] },
    { ts: ts(150), from: 'reviewer', to: 'dev', kind: 'review', slice: 'S1', round: 2, verdict: 'pass', summary: 'ok' },
    { ts: ts(151), from: 'system', to: 'parent', kind: 'result', slice: 'S1', round: 2, settled: true, verdicts: { reviewer: 'pass' }, summary: 'reviewer ✓' },
    // S2 re-touches src/shared/a.ts after S1 passed (post-settle file re-touch counter-metric!)
    { ts: ts(155), from: 'parent', to: 'dev', kind: 'handoff', slice: 'S2', accept: 'ok', summary: 'fixup', tree: 'git:1b' },
    { ts: ts(156), from: 'dev', to: 'reviewer', kind: 'ready', slice: 'S2', round: 1, summary: 'r1', changedFiles: ['src/shared/a.ts'] },
    { ts: ts(157), from: 'reviewer', to: 'dev', kind: 'review', slice: 'S2', round: 1, verdict: 'pass', summary: 'ok' },
    { ts: ts(158), from: 'system', to: 'parent', kind: 'result', slice: 'S2', round: 1, settled: true, verdicts: { reviewer: 'pass' }, summary: 'reviewer ✓' },
    // False-positive traps: must NOT count as collision, ACK, or peer chat
    { ts: ts(159), from: 'dev', to: 'parent', kind: 'result', summary: longConfirmed },
    { ts: ts(159), from: 'dev', to: 'dev-2', kind: 'mailbox-put', summary: 'queued note' },
    { ts: ts(159), from: 'dev-2', to: 'dev-2', kind: 'mailbox-clear', summary: 'drained' },
    // True short ACK chatter (5 messages <= 80 chars)
    { ts: ts(160), from: 'dev', to: 'parent', kind: 'result', summary: 'Acknowledged, thanks!' },
    { ts: ts(165), from: 'dev', to: 'parent', kind: 'result', summary: 'Got it, will do.' },
    { ts: ts(170), from: 'dev', to: 'parent', kind: 'result', summary: 'Understood, noted.' },
    { ts: ts(175), from: 'dev', to: 'parent', kind: 'result', summary: 'Confirmed, standing by.' },
    { ts: ts(180), from: 'dev', to: 'parent', kind: 'result', summary: 'Thank you!' },
  ];
  writeFileSync(join(run1, 'meta.json'), JSON.stringify({ runId: 'swp001', presetId: 'v2-squad', projectRoot: box.cwd, parent: 'tpo' }));
  writeFileSync(join(run1, 'events.jsonl'), ev1.map(e => `${JSON.stringify(e)}\n`).join(''));

  // Run 2: clean r1 pass
  const ev2 = [
    { ts: ts(200), from: 'parent', to: 'dev', kind: 'handoff', slice: 'S1', accept: 'ok', summary: 'clean', tree: 'git:2' },
    { ts: ts(220), from: 'dev', to: 'reviewer', kind: 'ready', slice: 'S1', round: 1, summary: 'r1', changedFiles: ['src/clean.ts'] },
    { ts: ts(240), from: 'reviewer', to: 'dev', kind: 'review', slice: 'S1', round: 1, verdict: 'pass', summary: 'ok' },
    { ts: ts(241), from: 'system', to: 'parent', kind: 'result', slice: 'S1', round: 1, settled: true, verdicts: { reviewer: 'pass' }, summary: 'reviewer ✓' },
  ];
  writeFileSync(join(run2, 'meta.json'), JSON.stringify({ runId: 'swp002', presetId: 'v2-squad', projectRoot: box.cwd, parent: 'tpo' }));
  writeFileSync(join(run2, 'events.jsonl'), ev2.map(e => `${JSON.stringify(e)}\n`).join(''));

  const testStateDir = join(box.home, '.local/state/hj-team');
  // P1-6: keep/revert without before/after must be rejected
  await assert.rejects(
    () => appendSimLedgerEntry({ rootCause: 'unmeasured claim', verdict: 'keep' }, { projectRoot: box.cwd, stateDir: testStateDir }),
    /requires both --before and --after/,
  );
  await appendSimLedgerEntry({
    runId: 'swp001',
    rootCause: 'test bottleneck',
    target: 'scripts/check.mjs',
    verdict: 'pending',
  }, { projectRoot: box.cwd, stateDir: testStateDir });
  assert.equal(existsSync(join(box.cwd, '.hj-team')), false, 'meta-ledger must not create .hj-team inside repo');

  const audit1 = await auditRunMeta(run1, { runId: 'swp001', meta: { projectRoot: box.cwd, parent: 'tpo' }, includeHindsight: false, useCache: false });
  assert.ok(audit1.findings.some(f => f.id === 'ack-chatter'));
  assert.equal(audit1.metrics.ackChatCount, 5, 'long confirmed message must not count as pure ACK');
  assert.equal(audit1.metrics.collisionChatCount, 0, 'src/shared/ path and blocked must not trigger collision');
  assert.equal(audit1.metrics.peerChatCount, 0, 'mailbox-put/mailbox-clear must not count as peer chat');
  assert.equal(audit1.metrics.multiRoundSlices, 1);
  assert.equal(audit1.metrics.maxSliceRound, 2);
  assert.equal(audit1.metrics.reopenedFileSlices, 1);
  assert.equal(audit1.metrics.reopenedFileRatePct, 100);
  assert.equal(audit1.metrics.slowestSlices[0].id, 'S1');

  const sweepProj1 = await sweepMetaHistory({ runsDir: runsRoot, projectRoot: box.cwd, stateDir: testStateDir, includeHindsight: false, save: true });
  assert.equal(sweepProj1.summary.runsScanned, 2);
  assert.equal(sweepProj1.summary.r1PassSlices, 2);
  assert.equal(sweepProj1.summary.settledSlices, 3);
  assert.equal(sweepProj1.summary.reopenedFileSlices, 1);
  assert.equal(sweepProj1.summary.eventWeightedScore < sweepProj1.summary.avgScore, true, 'larger noisy run weighs more than small 100-score run');
  assert.equal(sweepProj1.simLedger.counts.pending, 1);
  assert.equal(sweepProj1.saved, true);
  assert.equal(sweepProj1.delta, undefined);

  // P1-5: Saving a global (*) sweep must NOT erase the project-scoped delta, AND global sweep aggregates all project ledgers!
  const sweepGlobal = await sweepMetaHistory({ runsDir: runsRoot, projectRoot: null, stateDir: testStateDir, includeHindsight: false, save: true });
  assert.equal(sweepGlobal.simLedger.counts.pending, 1, 'global sweep must aggregate project-scoped state-dir ledgers');
  const sweepProj2 = await sweepMetaHistory({ runsDir: runsRoot, projectRoot: box.cwd, stateDir: testStateDir, includeHindsight: false, save: false });
  assert.equal(sweepProj2.delta.scoreDelta, 0);
  assert.equal(sweepProj2.delta.r1YieldDelta, 0);
  assert.equal(sweepProj2.delta.reopenedFileDelta, 0);
  assert.match(formatMetaSweepText(sweepProj2), /Meta-Sweep.*weighted/);
  assert.match(formatMetaSweepText(sweepProj2), /post-settle file re-touch/);
  assert.match(formatMetaSweepText(sweepProj2), /\[PENDING\]/);
});
