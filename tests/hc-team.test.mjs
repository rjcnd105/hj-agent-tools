import assert from 'node:assert/strict';
import { execFile, execFileSync, spawnSync } from 'node:child_process';
import { createHash, randomInt } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { createServer as createHttpServer } from 'node:http';
import { tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createServer } from 'node:net';
import { createServer as createTlsServer } from 'node:tls';
import test from 'node:test';
import { PRESET_JSON_SCHEMA, deriveSlices, diffPresetOverlay, formatSliceLine, mergePresetOverlay, parseDiffNumstat, parseRoleSelection, validatePreset } from '../skills/hc-team/scripts/hc-team.mjs';
import { attributeListeners, dnsHost, parseLsofCwd, parseLsofListen, parsePs, probeTls } from '../skills/hc-team/scripts/servers.mjs';

const cli = fileURLToPath(new URL('../skills/hc-team/scripts/hc-team.mjs', import.meta.url));
const readJson = path => JSON.parse(readFileSync(path, 'utf8'));
const sha = path => createHash('sha256').update(readFileSync(path)).digest('hex');
const routeTable = (routes = { implement: { command: ['node'] } }) => ({ schemaVersion: 1, reviewed: '2026-11-21', routes });
const readLog = path => readFileSync(path, 'utf8').trim().split('\n').filter(Boolean).map(JSON.parse);
const role = (id, more = {}) => ({ id, title: id, ...('route' in more ? {} : { command: ['node'] }), instructions: `Implement ${id}.`, ...more });
const preset = (more = {}) => ({ schemaVersion: 1, id: 'example', name: 'Example', roles: [role('dev')], ...more });
const launchLabels = (runId, id, cwd, parent) => ({
  'hc.team.run': runId, 'hc.team.preset': 'example', 'hc.team.role': id, 'hc.team.cwd': cwd,
  ...(parent ? { 'hc.team.parent': parent } : {}),
});

function sandbox(t) {
  const cwd = realpathSync(mkdtempSync(join(tmpdir(), 'hc-team-test-')));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const home = join(cwd, 'home');
  const config = join(cwd, 'fake.json');
  const log = join(cwd, 'fake.jsonl');
  const bin = join(cwd, 'bin');
  const presets = join(home, '.herdr/hj-team');
  mkdirSync(home);
  mkdirSync(bin);
  writeFileSync(config, '{}');
  writeFileSync(log, '');
  const env = { ...process.env, HOME: home, HERDR_MOD_HJ_TEAM_DIR: '', HC_TEAM_PRESETS_DIR: '', HC_TEAM_MACHINE_CONFIG: '', HC_TEAM_NO_LOGIN_SHELL: '1', HC_TERMINAL_ID: '', HC_FAKE_CONFIG: config, HC_FAKE_LOG: log, PATH: `${bin}:${process.env.PATH}` };
  const command = (args, options = {}) => spawnSync(process.execPath, [cli, ...args], {
    encoding: 'utf8', cwd, timeout: 25000, ...options, env: { ...env, ...options.env },
  });
  const commandAsync = (args, overrides = {}) => new Promise(resolve => {
    execFile(process.execPath, [cli, ...args], { cwd, timeout: 25000, env: { ...env, ...overrides } }, (error, stdout, stderr) => {
      resolve({ status: error ? error.code : 0, stdout, stderr });
    });
  });
  const run = (args, options) => {
    const result = command(args, options);
    assert.equal(result.status, 0, `${args.join(' ')}: ${result.error ?? result.stderr}\n${result.stdout}`);
    return result;
  };
  const json = (args, options) => JSON.parse(run([...args, '--json'], options).stdout);
  const save = (obj, options = {}) => run(['preset', 'save', '--json', JSON.stringify(obj)], options);
  const executable = (name, body, dir = bin) => {
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, name), `#!${process.execPath}\n${body}\n`, { mode: 0o755 });
  };
  return { cwd, home, env, presets, command, commandAsync, run, json, save, executable, log, config };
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
const send = object => console.log(JSON.stringify(object));
if (verb === 'connect') {
  const filters = request.params.labels ?? {};
  const scanned = before.some(x => x.args[0] === 'lsof');
  const started = cfg.runningServer && scanned && before.some(x => x.args[0] === 'run' && x.args.includes('hc.team.server=web'));
  const terminals = [...(cfg.terminals ?? [])];
  const readLabels = launched => Object.fromEntries(launched.args.flatMap((arg, i) => arg === '--label' ? [launched.args[i + 1].split('=')] : []));
  if (started) {
    const launched = before.find(x => x.args[0] === 'run' && x.args.includes('hc.team.server=web'));
    const labels = readLabels(launched);
    terminals.push({ address: 'tweb', pid: 99, cwd: cfg.cwd, state: 'live', labels: { ...labels, ...(!cfg.rawServer && { 'hj.url': 'http://localhost:4010' }) } });
  }
  if (cfg.trackRuns) for (const launched of before.filter(x => x.args[0] === 'run')) {
    const labels = readLabels(launched);
    const id = labels['hc.team.role'];
    if (id) terminals.push({ address: 't' + id, state: 'live', labels });
  }
  send({ jsonrpc: '2.0', id: request.id, result: { terminals: terminals.filter(t => (request.params.all || t.state === 'live') && Object.entries(filters).every(([key, value]) => t.labels?.[key] === value)) } });
} else if (verb === 'run') {
  const label = args.find(x => /^hc\.team\.(role|server)=/.test(x));
  const id = label.split('=')[1];
  if (cfg.failSpawn === id || (label.startsWith('hc.team.server=') && cfg.failServer === id)) {
    console.error('spawn_failed: test failure');
    process.exitCode = 1;
  } else {
    send({ address: 't' + id, name: flag('--name'), state: 'live' });
  }
} else if (verb === 'wait') {
  const target = rest.at(-1);
  const first = !before.some(x => x.args[0] === 'wait' && x.args.at(-1) === target);
  if ((cfg.exitDuringWait ?? []).includes(target)) send({ reason: 'exited', ended: true, exit_code: 1 });
  else if (first && (cfg.blockedOnceDuringWait ?? []).includes(target)) send({ status: 'blocked', reason: 'status', ended: true, turn: 0 });
  else if (first && (cfg.messageDuringWait ?? []).includes(target)) send({ reason: 'message', ended: false });
  else send({ status: 'idle', reason: 'status', ended: true, turn: 0 });
} else if (verb === 'read') {
  const target = rest.at(-1);
  const val = (cfg.readText ?? {})[target];
  if (Array.isArray(val)) {
    const idx = before.filter(x => x.args[0] === 'read' && x.args.at(-1) === target).length;
    console.log(val[Math.min(idx, val.length - 1)] ?? '');
  } else {
    console.log(val ?? '');
  }
} else if (verb === 'keys') {
  send({});
} else if (verb === 'send') {
  const address = rest.at(-2);
  if (cfg.failSend === address) {
    process.exitCode = 1;
    console.error('target is blocked');
  } else {
    send({ started: !(cfg.notStarted ?? []).includes(address), turn: 0 });
  }
} else if (['label', 'kill', 'rm'].includes(verb)) {
  if (verb === 'rm' && cfg.failRm === rest[0]) {
    process.exitCode = 1;
    console.error('rm failed');
  } else send({});
} else {
  throw Error('Unexpected mock call: ' + args.join(' '));
}
`);
}

function mockProcesses(box, { ps, listeners, cwds = '' }) {
  box.executable('ps', `if (JSON.stringify(process.argv.slice(2)) !== '["-axo","pid=,ppid=,args="]') process.exit(9); process.stdout.write(${JSON.stringify(ps)});`);
  box.executable('lsof', `
const args = process.argv.slice(2);
require('node:fs').appendFileSync(process.env.HC_FAKE_LOG, JSON.stringify({ args: ['lsof', ...args] }) + '\\n');
if (args.join(' ') === '+c 0 -nP -iTCP -sTCP:LISTEN -F pcfnt') process.stdout.write(${JSON.stringify(listeners)});
else if (args.slice(0, 4).join(' ') === '-a -d cwd -p' && args[5] === '-Fpn') process.stdout.write(${JSON.stringify(cwds)});
else process.exit(9);`);
}

test('preset validation follows the exported schema and reports exact JSON pointers', t => {
  const box = sandbox(t);
  assert.deepEqual(box.json(['schema']), PRESET_JSON_SCHEMA);
  assert.deepEqual(validatePreset(preset()), []);
  assert.deepEqual(validatePreset([]), [{ path: '', message: 'Expected object' }]);
  const bad = preset({
    schemaVersion: 2, id: 'Bad_ID', name: 'x'.repeat(81), description: 1, 'a~/b': null,
    servers: [{ id: 'web', command: ['bun', ''], cwd: 'one/../two' }, { id: 'web', command: [] }],
    roles: [role('dev', { title: '', skills: [''], talksTo: ['dev', 'missing'], 'readyPattern': 'ready' }),
      role('dev'), role('parent', { default: 'true', readOnly: 'false' })],
  });
  const errors = validatePreset(bad);
  for (const path of ['/schemaVersion', '/id', '/name', '/description', '/a~0~1b', '/servers/0/command/1',
    '/servers/0/cwd', '/servers/1/id', '/servers/1/command', '/roles/0/title', '/roles/0/skills/0',
    '/roles/0/readyPattern', '/roles/0/talksTo/0', '/roles/0/talksTo/1', '/roles/1/id', '/roles/2/id', '/roles/2/default', '/roles/2/readOnly']) {
    assert.ok(errors.some(issue => issue.path === path && issue.message), `missing issue ${path}`);
  }
  for (const cwd of ['/absolute', '../outside', 'nested/..', 'C:\\outside', 'one\\..\\two', '']) {
    assert.ok(validatePreset(preset({ servers: [{ id: 'web', command: ['bun'], cwd }] })).some(x => x.path === '/servers/0/cwd'), cwd);
  }
  assert.ok(validatePreset(preset({ roles: [] })).some(x => x.path === '/roles'));
  assert.ok(validatePreset(preset({ roles: Array.from({ length: 13 }, (_, i) => role(`r${i}`)) })).some(x => x.path === '/roles'));
  const result = box.command(['preset', 'validate', '--json', JSON.stringify(bad)]);
  assert.equal(result.status, 1);
  assert.deepEqual(JSON.parse(result.stdout).error.issues, errors);
});

test('overlay shallow-merges roles, replaces servers and arrays, and validates final references at launch', t => {
  const box = sandbox(t);
  const global = preset({
    roles: [role('dev', { talksTo: ['qa'], owns: ['src/**'], skills: ['existing'], checkpoints: ['old'] }), role('qa')],
    servers: [{ id: 'web', command: ['bun', 'dev'], cwd: 'app' }, { id: 'api', command: ['node', 'api.js'] }],
  });
  const merged = mergePresetOverlay(global, {
    name: 'Project name', description: '',
    roles: [{ id: 'dev', default: false, command: ['codex'], skills: [], owns: ['new/**'], talksTo: ['review'], checkpoints: ['new'] },
      { id: 'qa', remove: true }, role('review')],
    servers: [{ id: 'web', command: ['node', 'web.js'] }, { id: 'api', remove: true }, { id: 'extra', command: ['bun'] }],
  });
  assert.deepEqual(merged, {
    ...global, name: 'Project name', description: '',
    roles: [role('dev', { default: false, command: ['codex'], skills: [], owns: ['new/**'], talksTo: ['review'], checkpoints: ['new'] }), role('review')],
    servers: [{ id: 'web', command: ['node', 'web.js'] }, { id: 'extra', command: ['bun'] }],
  });
  assert.deepEqual(validatePreset(merged), []);
  assert.deepEqual(global.roles[0].skills, ['existing']);
  assert.throws(() => mergePresetOverlay(global, { id: 'x' }), /Invalid overlay/);
  box.save(global);
  const { overlayDir } = box.json(['init-project', global.id]);
  writeFileSync(join(overlayDir, 'preset.json'), JSON.stringify({ roles: [{ id: 'qa', remove: true }] }));
  const result = box.command(['launch', global.id, '--dry-run', '--json']);
  assert.equal(result.status, 1);
  assert.deepEqual(JSON.parse(result.stdout).error.issues, [{ path: '/roles/0/talksTo/0', message: 'Unknown role qa' }]);
});

test('mergePresetOverlay removes inherited fields with null without accepting null on new rows', () => {
  const global = preset({
    description: 'Global description', po: 'Global protocol', preview: { url: 'http://localhost:3000' },
    servers: [{ id: 'web', command: ['node'] }],
    roles: [role('dev', { after: ['qa'] }), role('qa')],
  });
  const { description, po, preview, servers, ...withoutOptionalFields } = global;
  assert.deepEqual(mergePresetOverlay(global, { description: null, po: null, preview: null, servers: null }), withoutOptionalFields);
  assert.deepEqual(mergePresetOverlay(global, { preview: { url: null }, roles: [{ id: 'dev', after: null }] }), {
    ...global, preview: {}, roles: [role('dev'), role('qa')],
  });
  assert.deepEqual(global.roles[0].after, ['qa']);

  for (const [overlay, path] of [
    [{ name: null }, '/name'],
    [{ roles: [role('new-role', { title: null })] }, '/roles/2/title'],
    [{ servers: [{ id: 'web', command: null }] }, '/servers/0/command'],
  ]) {
    assert.ok(validatePreset(mergePresetOverlay(global, overlay), null).some(issue => issue.path === path), path);
  }
});

test('diffPresetOverlay round-trips mixed role, server, route, and field changes', () => {
  const global = preset({
    description: 'Global', po: 'Global protocol', preview: { url: 'http://localhost:3000' },
    servers: [{ id: 'web', command: ['node', 'old'] }, { id: 'api', command: ['node', 'api'] }],
    roles: [role('dev', { default: true, skills: ['old'], owns: ['src/**'] }),
      role('reviewer', { route: 'review' }), role('legacy')],
  });
  const target = preset({
    po: 'Project protocol', preview: {},
    servers: [{ id: 'web', command: ['node', 'new'] }, { id: 'mock', command: ['node', 'mock'] }],
    roles: [role('dev', { default: false, route: 'review' }), role('reviewer', { command: ['node', 'review'] }), role('perf')],
  });
  assert.deepEqual(validatePreset(global, null), []);
  assert.deepEqual(validatePreset(target, null), []);
  assert.deepEqual(diffPresetOverlay(global, global), {});
  const diff = diffPresetOverlay(global, target);
  const { roles, servers, ...fields } = diff;
  assert.deepEqual(fields, { description: null, po: 'Project protocol', preview: { url: null } });
  assert.deepEqual(Object.fromEntries(servers.map(row => [row.id, row])), {
    api: { id: 'api', remove: true }, web: { id: 'web', command: ['node', 'new'] }, mock: { id: 'mock', command: ['node', 'mock'] },
  });
  assert.deepEqual(Object.fromEntries(roles.map(row => [row.id, row])), {
    legacy: { id: 'legacy', remove: true }, dev: { id: 'dev', default: false, route: 'review', skills: null, owns: null },
    reviewer: { id: 'reviewer', command: ['node', 'review'] }, perf: role('perf'),
  });
  assert.deepEqual(mergePresetOverlay(global, diff), target);
});

test('diffPresetOverlay distinguishes absent and empty preview and servers values', () => {
  const url = 'http://localhost:3000';
  const web = { id: 'web', command: ['node'] };
  const cases = [
    ['preview url to empty', { preview: { url } }, { preview: {} }, { preview: { url: null } }],
    ['preview url to absent', { preview: { url } }, {}, { preview: null }],
    ['preview absent to empty', {}, { preview: {} }, { preview: {} }],
    ['servers to absent', { servers: [web] }, {}, { servers: null }],
    ['servers to empty', { servers: [web] }, { servers: [] }, { servers: [{ id: 'web', remove: true }] }],
    ['servers absent to empty', {}, { servers: [] }, { servers: [] }],
  ];
  for (const [name, from, to, expectedDiff] of cases) {
    const global = preset(from), target = preset(to);
    const diff = diffPresetOverlay(global, target);
    assert.deepEqual(diff, expectedDiff, name);
    assert.deepEqual(mergePresetOverlay(global, diff), target, name);
  }
});

test('diffPresetOverlay rejects ID, schema, and unrepresentable role or server order changes', () => {
  const global = preset({
    roles: [role('dev'), role('reviewer')],
    servers: [{ id: 'web', command: ['node'] }, { id: 'api', command: ['node'] }],
  });
  const cases = [
    ['id', { ...global, id: 'other' }],
    ['schemaVersion', { ...global, schemaVersion: 2 }],
    ['inherited role order', { ...global, roles: [...global.roles].reverse() }],
    ['new role before inherited', { ...global, roles: [role('new-role'), ...global.roles] }],
    ['inherited server order', { ...global, servers: [...global.servers].reverse() }],
    ['new server before inherited', { ...global, servers: [{ id: 'mock', command: ['node'] }, ...global.servers] }],
  ];
  for (const [name, target] of cases) {
    assert.throws(() => diffPresetOverlay(global, target), error => {
      assert.match(error.message, /Invalid project override/, name);
      assert.ok(error.issues?.length, name);
      return true;
    }, name);
  }
});

test('seed and preset CRUD honor HERDR_MOD_HJ_TEAM_DIR and HC_TEAM_PRESETS_DIR, validate all input forms, and never overwrite implicitly', t => {
  const box = sandbox(t);
  const dir = join(box.cwd, 'custom presets');
  const legacyDir = join(box.cwd, 'legacy presets');
  const env = { HERDR_MOD_HJ_TEAM_DIR: dir, HC_TEAM_PRESETS_DIR: legacyDir };
  const options = { env };
  assert.equal(box.json(['preset', 'list'], { env: { HERDR_MOD_HJ_TEAM_DIR: '   ', HC_TEAM_PRESETS_DIR: legacyDir } }).presetsDir, legacyDir);
  // Every shipped preset (`_` files are routing data, not presets), so adding one doesn't break this test.
  const expected = readdirSync(fileURLToPath(new URL('../presets/', import.meta.url)))
    .filter(name => name.endsWith('.json') && !name.startsWith('_')).map(name => name.slice(0, -5)).sort();
  assert.deepEqual(box.json(['seed'], options), { presetsDir: dir, created: expected, skipped: [] });
  const list = box.json(['preset', 'list'], options);
  assert.equal(list.presetsDir, dir);
  assert.equal(list.projectRoot, box.cwd);
  assert.deepEqual(list.presets.map(x => x.id), expected);
  assert.ok(list.presets.every(x => x.defaultRoles.length > 0 && !x.hasOverlay && x.globalPreset && x.preset));
  assert.match(list.routesReviewed, /^\d{4}-\d{2}-\d{2}$/);
  assert.equal(list.routesSha, sha(join(dir, '_routes.json')));
  assert.deepEqual(new Set(list.presets.flatMap(x => x.preset.roles.map(y => y.command[0]))), new Set(['pi', 'claude', 'agy']));
  assert.deepEqual(box.json(['preset', 'list']), { presetsDir: box.presets, projectRoot: box.cwd, routesReviewed: null, routes: {}, routesSha: null, presets: [], errors: [] });
  const stored = box.json(['preset', 'get', 'web-feature-squad'], options);
  assert.deepEqual(stored, readJson(join(dir, 'web-feature-squad.json')));
  const altered = { ...stored, name: 'Personal preset' };
  const input = JSON.stringify(altered);
  const denied = box.command(['preset', 'save', '--json', input], options);
  assert.equal(denied.status, 1);
  assert.match(JSON.parse(denied.stdout).error.message, /--update/);
  assert.deepEqual(box.json(['preset', 'get', stored.id], options), stored);
  box.run(['preset', 'save', '--stdin', '--update'], { input, env });
  assert.deepEqual(box.json(['seed'], options).skipped, expected);
  assert.equal(box.json(['preset', 'get', stored.id], options).name, altered.name);
  const path = join(dir, 'web-feature-squad.json');
  assert.deepEqual(box.json(['preset', 'validate', '--file', path], options), { valid: true, id: stored.id });
  assert.deepEqual(box.json(['preset', 'validate', '--stdin'], { env, input }), { valid: true, id: stored.id });
  assert.equal(box.command(['preset', 'validate', '--file', path, '--stdin', '--json'], { env, input }).status, 1);
  const newFile = join(box.cwd, 'arbitrary.json');
  writeFileSync(newFile, JSON.stringify(preset()));
  assert.equal(box.json(['preset', 'save', '--file', newFile], options).path, join(dir, 'example.json'));
  assert.deepEqual(box.json(['preset', 'delete', 'example'], options), { id: 'example', path: join(dir, 'example.json') });
  assert.deepEqual(readdirSync(dir).sort(), ['_models.md', '_routes.json', ...expected.map(id => `${id}.json`)]);
});

test('init-project finds the Git root and is idempotent, with QA sections by ID or skill', t => {
  const box = sandbox(t);
  execFileSync('git', ['init', '-q', box.cwd]);
  const subdir = join(box.cwd, 'nested', 'feature');
  mkdirSync(subdir, { recursive: true });
  box.save(preset({ roles: [role('web-qa'), role('browser-verifier', { skills: ['ego-recorder'] }), role('dev')] }));
  const init = box.json(['init-project', 'example', '--cwd', subdir]);
  assert.equal(init.overlayDir, join(box.cwd, 'docs/agent-presets/example'));
  assert.deepEqual(init.created, ['preset.json', 'shared.md', 'roles/web-qa.md', 'roles/browser-verifier.md', 'roles/dev.md', 'tools/README.md']);
  assert.deepEqual(init.skipped, []);
  for (const id of ['web-qa', 'browser-verifier']) {
    const text = readFileSync(join(init.overlayDir, `roles/${id}.md`), 'utf8');
    for (const section of ['Base URLs & Dev Server', 'Login & Test Accounts', 'Key User Journeys', '`ego-rec` Recordings Inventory',
      '`input-replay` Gesture Targets & Viewports', 'Known Flaky Areas', 'hc-team servers --run', 'never write credentials', 'selector']) {
      assert.ok(text.includes(section), `missing ${section}`);
    }
  }
  assert.doesNotMatch(readFileSync(join(init.overlayDir, 'roles/dev.md'), 'utf8'), /Key User Journeys/);
  writeFileSync(join(init.overlayDir, 'shared.md'), 'Keep my edit.');
  writeFileSync(join(init.overlayDir, 'preset.json'), '{"name":"Overlay name","roles":[{"id":"dev","default":false}]}');
  assert.deepEqual(box.json(['init-project', 'example', '--cwd', subdir]), { ...init, created: [], skipped: init.created });
  assert.equal(readFileSync(join(init.overlayDir, 'shared.md'), 'utf8'), 'Keep my edit.');
  const { presets: [item] } = box.json(['preset', 'list', '--cwd', subdir]);
  assert.equal(item.globalPreset.name, 'Example');
  assert.equal(item.preset.name, 'Overlay name');
  assert.equal(item.hasOverlay, true);
  assert.deepEqual(item.defaultRoles, ['web-qa', 'browser-verifier']);
  assert.deepEqual(box.json(['preset', 'get', 'example', '--merged', '--cwd', subdir]), item.preset);
});

test('preset save bumps the global version only on content changes; update-project syncs the override under its own version', t => {
  const box = sandbox(t);
  execFileSync('git', ['init', '-q', box.cwd]);
  const update = body => box.json(['preset', 'save', '--json', JSON.stringify(body), '--update']);
  const get = () => box.json(['preset', 'get', 'example']);
  box.save(preset({ roles: [role('dev'), role('reviewer')] }));
  assert.equal(get().version, undefined);
  // Unchanged content and spelled-out defaults keep the version; a real change bumps it from the implicit 1.
  assert.equal(update(get()).version, 1);
  assert.equal(update({ ...get(), roles: get().roles.map(row => ({ ...row, default: true })) }).version, 1);
  assert.equal(update({ ...get(), version: 9 }).version, 1);
  assert.equal(get().version, undefined);
  assert.equal(update({ ...get(), description: 'v2' }).version, 2);
  assert.equal(get().version, 2);

  const missing = box.command(['update-project', 'example', '--json']);
  assert.equal(missing.status, 1);
  assert.match(JSON.parse(missing.stdout).error.message, /No project override for example; run hc-team init-project example first/);
  const init = box.json(['init-project', 'example']);
  const configPath = join(init.overlayDir, 'preset.json');
  assert.deepEqual(readJson(configPath), { version: 1, baseVersion: 2 });
  const current = box.json(['update-project', 'example']);
  assert.equal(current.changed, false);
  assert.equal(current.version, 1);
  assert.deepEqual(current.created, []);
  assert.equal(box.json(['overlay', 'show', 'example']).outdated, false);

  // The project edits its override (override v2), then the global preset moves to v3 with a new role.
  const shown = box.json(['overlay', 'show', 'example']);
  box.json(['overlay', 'save', 'example', '--json', JSON.stringify({ description: 'Project', roles: [{ id: 'dev', default: false }] }),
    '--update', '--expected-sha', shown.overlaySha]);
  assert.deepEqual(readJson(configPath), { version: 2, baseVersion: 2, description: 'Project', roles: [{ id: 'dev', default: false }] });
  update({ ...get(), roles: [...get().roles, role('qa')] });
  const outdated = box.json(['overlay', 'show', 'example']);
  assert.deepEqual([outdated.version, outdated.baseVersion, outdated.outdated], [2, 2, true]);
  const [listed] = box.json(['preset', 'list']).presets;
  assert.deepEqual([listed.globalVersion, listed.overlay.version, listed.overlay.baseVersion, listed.overlay.outdated], [3, 2, 2, true]);

  const before = readFileSync(configPath, 'utf8');
  const dry = box.json(['update-project', 'example', '--dry-run']);
  // Catching up to a new global version restarts the override revision: v2.2 → v3.1.
  assert.deepEqual([dry.dryRun, dry.changed, dry.previousVersion, dry.version, dry.previousBaseVersion, dry.baseVersion], [true, true, 2, 1, 2, 3]);
  assert.deepEqual(dry.created, ['roles/qa.md']);
  assert.equal(readFileSync(configPath, 'utf8'), before);
  assert.equal(existsSync(join(init.overlayDir, 'roles/qa.md')), false);

  const synced = box.json(['update-project', 'example']);
  assert.deepEqual([synced.changed, synced.version, synced.baseVersion], [true, 1, 3]);
  assert.deepEqual(synced.created, ['roles/qa.md']);
  assert.match(readFileSync(join(init.overlayDir, 'roles/qa.md'), 'utf8'), /Key User Journeys/);
  assert.deepEqual(readJson(configPath), { version: 1, baseVersion: 3, description: 'Project', roles: [{ id: 'dev', default: false }] });
  assert.equal(box.json(['overlay', 'show', 'example']).outdated, false);
  assert.equal(box.json(['update-project', 'example']).changed, false);
  assert.match(box.run(['update-project', 'example']).stdout, /up to date \(v3\.1\)/);

  // Removing a global role leaves the override's partial row stale and its doc orphaned until --prune.
  const shown2 = box.json(['overlay', 'show', 'example']);
  box.json(['overlay', 'save', 'example', '--json', JSON.stringify({ description: 'Project', roles: [{ id: 'dev', default: false }, { id: 'reviewer', default: false }] }),
    '--update', '--expected-sha', shown2.overlaySha]);
  update({ ...get(), roles: get().roles.filter(row => row.id !== 'reviewer') });
  const stale = box.json(['update-project', 'example']);
  assert.deepEqual([stale.previousBaseVersion, stale.previousVersion, stale.baseVersion, stale.version], [3, 2, 4, 1]);
  assert.deepEqual(stale.stale, { roles: ['reviewer'], servers: [] });
  assert.equal(stale.pruned, false);
  assert.deepEqual(stale.orphanDocs, ['roles/reviewer.md']);
  assert.deepEqual(readJson(configPath).roles, [{ id: 'dev', default: false }, { id: 'reviewer', default: false }]);
  assert.match(box.run(['update-project', 'example']).stdout, /role reviewer \(pass --prune to remove\)/);
  const pruned = box.json(['update-project', 'example', '--prune']);
  // Same base: pruning is another revision of v4.
  assert.deepEqual([pruned.pruned, pruned.version, pruned.baseVersion], [true, 2, 4]);
  assert.match(box.run(['update-project', 'example']).stdout, /up to date \(v4\.2\)/);
  assert.deepEqual(readJson(configPath), { version: 2, baseVersion: 4, description: 'Project', roles: [{ id: 'dev', default: false }] });
  assert.ok(existsSync(join(init.overlayDir, 'roles/reviewer.md')));
});

test('launch dry-run resolves argv and Codex flags before --; only queries hc to validate an implicit parent', t => {
  const box = sandbox(t);
  const codexDir = join(box.home, '.cache/.bun/bin');
  box.executable('codex', 'process.exit(99);', codexDir);
  mockHc(box, { terminals: [
    { address: 'tparent', state: 'live', reported: true },
    { address: 'tshell', state: 'live', reported: false, status: null },
    { address: 'remote/tparent', state: 'live', reported: true },
  ] });
  const reviewer = role('reviewer', { command: ['codex', '-c', 'model_reasoning_effort="xhigh"', '--', '--no-daemon'] });
  box.save(preset({ roles: [role('dev'), reviewer, role('optional', { default: false })], servers: [{ id: 'web', command: ['node'], cwd: 'web' }] }));
  const args = ['launch', 'example', '--dry-run', '--with-servers'];
  const isolatedPath = `${dirname(box.log)}/bin:${dirname(process.execPath)}:/usr/bin:/bin`;
  const plan = box.json(args, { env: { HC_TERMINAL_ID: 'tparent', PATH: isolatedPath } });
  assert.match(plan.runId, /^[a-z0-9]{6}$/);
  assert.equal(plan.parent, 'tparent');
  assert.deepEqual(plan.roles.map(x => x.id), ['dev', 'reviewer']);
  assert.equal(plan.roles[1].name, `${plan.runId}-reviewer`);
  assert.deepEqual(plan.roles[1].labels, launchLabels(plan.runId, 'reviewer', box.cwd, 'tparent'));
  assert.deepEqual(plan.roles[1].command, [join(codexDir, 'codex'), '--no-daemon', ...reviewer.command.slice(1)]);
  assert.match(basename(plan.roles[1].briefPath), /^reviewer-[a-f0-9]{6}\.md$/);
  assert.equal(plan.servers[0].cwd, join(box.cwd, 'web'));
  const serverLabels = launchLabels(plan.runId, 'unused', box.cwd, 'tparent');
  delete serverLabels['hc.team.role'];
  assert.deepEqual(plan.servers[0].labels, { ...serverLabels, 'hc.team.server': 'web' });
  assert.deepEqual(box.json(['preset', 'get', 'example']).roles[1].command, reviewer.command);
  const choice = box.json([...args, '--roles', 'optional', '--no-parent'], { env: { HC_TERMINAL_ID: 'tparent' } });
  assert.equal(choice.parent, null);
  assert.equal(choice.roles[0].id, 'optional');
  assert.ok(!('hc.team.parent' in choice.roles[0].labels));
  assert.equal(box.json(args, { env: { HC_TERMINAL_ID: 'tshell' } }).parent, null);
  assert.equal(box.json(args, { env: { HC_TERMINAL_ID: 'remote/tparent' } }).parent, null);
  assert.ok(readLog(box.log).every(row => row.args[0] === 'connect'));
  assert.ok(!readdirSync(box.home).includes('.local'));
  assert.equal(box.command([...args, '--roles', 'missing']).status, 1);
});

test('launch starts servers first, continues readiness after a message, never repeats a submitted brief, and preserves the snapshot', t => {
  const box = sandbox(t);
  const initial = preset({
    roles: [role('dev', { command: ['custom-agent'], owns: ['src/**'] }), role('qa'), role('broken'), role('extra', { default: false })],
    servers: [{ id: 'web', command: ['node', 'server.mjs'] }],
  });
  box.save(initial);
  box.executable('custom-agent', 'process.exit(99);');
  mockHc(box, { runningServer: true, cwd: box.cwd, failSpawn: 'broken', notStarted: ['tdev'], messageDuringWait: ['tqa'] });
  mockProcesses(box, { ps: '99 1 node server.mjs\n', listeners: 'p99\ncnode\nn*:4010\n' });
  const result = box.json(['launch', 'example', '--with-servers', '--task', 'Line one.\nLine two.', '--parent', 'tparent']);
  assert.deepEqual(result.servers, [{ id: 'web', address: 'tweb', name: `${result.runId}--web`, ready: true, urls: ['http://localhost:4010'], reason: null }]);
  const [dev, qa, broken] = result.roles;
  assert.deepEqual(result.roles.map(r => [r.id, r.address, r.sent]), [['dev', 'tdev', true], ['qa', 'tqa', true], ['broken', null, false]]);
  assert.equal(dev.started, false);
  assert.equal(dev.reason, 'submitted; did not enter working state');
  assert.equal(qa.reason, null);
  assert.match(broken.reason, /spawn_failed/);
  const brief = readFileSync(dev.briefPath, 'utf8');
  assert.match(brief, /Line one\.\nLine two\./);
  assert.match(brief, /src\/\*\*/);
  assert.match(brief, /docs\/agent-presets\/example\/shared\.md/);
  const snapshot = join(result.runDir, 'preset.json');
  const original = readFileSync(snapshot, 'utf8');
  assert.deepEqual(JSON.parse(original).roles[0].command, ['custom-agent']);
  const commands = readLog(box.log).map(row => row.args);
  const runs = commands.filter(args => args[0] === 'run');
  assert.ok(runs[0].includes('hc.team.server=web'));
  assert.ok(runs[1].includes('hc.team.parent=tparent'));
  assert.ok(commands.some(args => args[0] === 'wait' && args.includes('45')));
  assert.equal(commands.filter(args => args[0] === 'lsof').length, 2);
  const sends = commands.filter(args => args[0] === 'send');
  assert.equal(sends.filter(args => args.at(-2) === 'tdev').length, 1);
  assert.equal(sends.filter(args => args.at(-2) === 'tqa').length, 1);
  assert.equal(sends.find(args => args.at(-2) === 'tdev').at(-1), `Read ${dev.briefPath}. Task: Line one. Line two.`);
  assert.equal(commands.filter(args => args[0] === 'wait' && args.at(-1) === 'tqa').length, 2);
  assert.ok(!commands.some(args => args[0] === 'kill' || args[0] === 'rm'));
  box.run(['preset', 'save', '--json', JSON.stringify(preset()), '--update']);
  const additional = box.json(['launch', 'example', '--run', result.runId, '--roles', 'extra']);
  assert.equal(additional.runId, result.runId);
  assert.equal(additional.roles[0].sent, true);
  assert.equal(readFileSync(snapshot, 'utf8'), original);
});

test('send infers sender, warns without blocking, records events, and status/stop query exact run labels', t => {
  const box = sandbox(t);
  const runId = 'abc123';
  const snapshot = join(box.home, '.local/state/hc-team/runs', runId, 'preset.json');
  mkdirSync(dirname(snapshot), { recursive: true });
  writeFileSync(snapshot, JSON.stringify(preset({ roles: [role('dev'), role('qa')] })));
  const terminals = [
    { address: 't1', name: `${runId}-dev`, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'dev', box.cwd) },
    { address: 't2', name: `${runId}-qa`, state: 'live', labels: launchLabels(runId, 'qa', box.cwd) },
    { address: 't3', name: `${runId}-old`, state: 'finished', labels: launchLabels(runId, 'old', box.cwd) },
    { address: 't4', name: 'other', state: 'live', labels: launchLabels('other1', 'qa', box.cwd) },
  ];
  mockHc(box, { terminals });
  const summary = `Ready | use this\n${'x'.repeat(125)}`;
  const message = box.run(['send', 'qa', summary, '--kind', 'review', '--artifact', 'review.md', '--json'], { env: { HC_TERMINAL_ID: 't1' } });
  assert.match(message.stderr, /dev\.talksTo does not include qa/);
  assert.equal(JSON.parse(message.stdout).address, 't2');
  const noParent = box.json(['send', 'parent', 'Finished', '--run', runId, '--from', 'dev', '--kind', 'result']);
  assert.equal(noParent.sent, false);
  assert.equal(noParent.address, null);
  const log = readLog(box.log);
  assert.deepEqual(log.filter(x => x.args[0] === 'label').map(x => x.args.slice(1)), [
    ['t1', `hc.team.last=review|qa|${summary.replace('|', '/').replace('\n', ' ').slice(0, 120)}`],
    ['t2', `hc.team.task=dev|review|${summary.replace('|', '/').replace('\n', ' ').slice(0, 120)}`],
    ['t1', 'hc.team.last=result|parent|Finished'],
  ]);
  assert.deepEqual(log.filter(x => x.args[0] === 'send').map(x => x.args.slice(-2)), [['t2', `[review] ${summary} (artifact: review.md)`]]);
  const [run] = box.json(['status', runId]);
  assert.equal(run.runId, runId);
  assert.deepEqual(run.roles.map(r => r.id), ['dev', 'qa']);
  assert.equal(run.roles[0].latestEvent.summary, 'Finished');
  const [event] = run.events;
  assert.deepEqual(event, { ts: event.ts, from: 'dev', to: 'qa', kind: 'review', summary, artifact: 'review.md' });
  assert.ok(Number.isFinite(Date.parse(event.ts)));
  const statusText = box.run(['status', runId]).stdout.trim().split('\n');
  assert.equal(statusText.length, 2);
  assert.match(statusText[0], /Finished/);
  assert.deepEqual(box.json(['stop', runId]), { runId, stopped: ['t1', 't2', 't3'] });
  const requests = readLog(box.log);
  assert.ok(requests.some(x => x.request?.params?.labels?.['hc.team.run'] === runId));
  assert.ok(requests.some(x => x.request?.params?.all === true));
  for (const [verb, expected] of [['kill', ['t1', 't2']], ['rm', ['t1', 't2', 't3']]]) {
    assert.deepEqual(requests.filter(x => x.args[0] === verb).map(x => x.args[1]).sort(), expected);
  }
  mockHc(box, { terminals, failSend: 't2' });
  const blocked = box.command(['send', 'qa', 'Still there?', '--run', runId, '--from', 'dev', '--json']);
  assert.equal(blocked.status, 1);
  assert.match(JSON.parse(blocked.stdout).error.message, /blocked/);
  assert.equal(readLog(box.log).filter(x => x.args[0] === 'label').length, 3);
  assert.equal(readLog(join(dirname(snapshot), 'events.jsonl')).length, 2);
  assert.ok(log.findIndex(x => x.args[0] === 'send') < log.findIndex(x => x.args[0] === 'label'));
});

test('route table validates, reports usage and raw SHAs, guards writes, and resolves project overrides', t => {
  const box = sandbox(t);
  const path = join(box.presets, '_routes.json');
  const table = routeTable({ implement: { command: ['node'], why: 'fast' }, review: { command: ['node', 'review'] } });
  const { routesSha } = box.json(['routes', 'save', '--stdin'], { input: JSON.stringify(table) });
  assert.equal(routesSha, sha(path));
  const authored = preset({ roles: [role('dev', { route: 'implement' }), role('reviewer')] });
  box.save(authored);
  const globalFile = join(box.presets, 'example.json');
  writeFileSync(globalFile, `\n${JSON.stringify(authored)}\n`);
  assert.deepEqual(box.json(['routes']), {
    routesPath: path, reviewed: table.reviewed, routes: table.routes, routesSha,
    modelsPath: join(box.presets, '_models.md'), modelsText: '', modelsSha: null,
    usage: { implement: ['example.dev'], review: [] }, literalRoles: ['example.reviewer'],
  });
  const savedModels = box.json(['models', 'save', '--text', '# Models\n- claude-6']);
  assert.equal(savedModels.modelsPath, join(box.presets, '_models.md'));
  assert.equal(savedModels.modelsSha, sha(savedModels.modelsPath));
  assert.equal(box.json(['routes']).modelsText, '# Models\n- claude-6\n');
  assert.equal(box.command(['models', 'save', '--text', '# stale', '--expected-sha', '0'.repeat(64)]).status, 1);
  const updatedModels = box.json(['models', 'save', '--text', '# Models v2', '--expected-sha', savedModels.modelsSha]);
  assert.equal(updatedModels.modelsSha, sha(savedModels.modelsPath));
  const { overlayDir } = box.json(['init-project', 'example']);
  const overlay = { roles: [{ id: 'dev', command: ['node', 'local'] }, { id: 'reviewer', route: 'review' }] };
  writeFileSync(join(overlayDir, 'preset.json'), JSON.stringify(overlay));
  const { presets: [row] } = box.json(['preset', 'list']);
  assert.deepEqual(row.globalPreset, authored);
  assert.equal(row.globalSha, sha(globalFile));
  assert.deepEqual(row.preset.roles.map(({ command, route }) => [command, route]), [[['node', 'local'], undefined], [['node', 'review'], 'review']]);
  assert.deepEqual(box.json(['preset', 'get', 'example', '--merged']), row.preset);
  const noSource = { id: 'dev', title: 'dev', instructions: 'work' };
  for (const invalid of [noSource, { ...noSource, route: 'implement', command: ['node'] }]) {
    assert.deepEqual(validatePreset(preset({ roles: [invalid] }), table.routes), [{ path: '/roles/0', message: 'Specify exactly one of route or command' }]);
  }
  const unknown = preset({ roles: [role('dev', { route: 'missing' })] });
  for (const verb of ['validate', 'save']) {
    const result = box.command(['preset', verb, `--json=${JSON.stringify(unknown)}`]);
    assert.equal(result.status, 1);
    assert.deepEqual(JSON.parse(result.stdout).error.issues, [{ path: '/roles/0/route', message: 'Unknown route missing; available routes: implement, review' }]);
  }
  const invalid = box.command(['routes', 'save', '--json', JSON.stringify(routeTable({ Invalid: { command: [''] }, other: { command: [] } }))]);
  assert.equal(invalid.status, 1);
  assert.deepEqual(JSON.parse(invalid.stdout).error.issues.map(x => x.path), ['/routes/Invalid', '/routes/Invalid/command/0', '/routes/other/command']);
  const badDate = box.command(['routes', 'save', '--json', JSON.stringify({ ...table, reviewed: '2026-02-31' })]);
  assert.equal(badDate.status, 1);
  assert.equal(JSON.parse(badDate.stdout).error.issues[0].path, '/reviewed');
  const stale = box.command(['routes', 'save', '--expected-sha=old', '--json', JSON.stringify(table)]);
  assert.equal(stale.status, 1);
  assert.match(JSON.parse(stale.stdout).error.message, /Conflict/);
  assert.equal(sha(path), routesSha);
  const edited = join(box.cwd, 'edited.json');
  writeFileSync(edited, JSON.stringify({ ...table, reviewed: '2026-11-22', routes: { implement: table.routes.implement } }));
  assert.notEqual(box.json(['routes', 'save', `--file=${edited}`, `--expected-sha=${routesSha}`]).routesSha, routesSha);
  const unresolved = box.json(['preset', 'list']).presets[0].preset.roles[1];
  assert.equal(unresolved.routeError, 'unknown route: review');
  assert.ok(!Object.hasOwn(unresolved, 'command'));
});

test('overlay show and preset list report none, docs, config, and broken without resolving authored routes', t => {
  const box = sandbox(t);
  box.run(['routes', 'save', '--json', JSON.stringify(routeTable({
    implement: { command: ['node', 'implement'] }, review: { command: ['node', 'review'] },
  }))]);
  const global = preset({
    description: 'Global description', po: 'Global protocol',
    roles: [role('dev', { route: 'implement', default: true }), role('reviewer', { default: true })],
    servers: [{ id: 'web', command: ['node', 'old'] }, { id: 'api', command: ['node', 'api'] }],
  });
  box.save(global);
  const dir = join(box.cwd, 'docs/agent-presets/example');
  const configPath = join(dir, 'preset.json');
  const show = () => box.json(['overlay', 'show', 'example', '--cwd', box.cwd]);
  const list = () => box.json(['preset', 'list', '--cwd', box.cwd]);
  const none = show();
  assert.equal(none.id, 'example');
  assert.equal(none.projectRoot, box.cwd);
  assert.equal(none.dir, dir);
  assert.equal(none.configPath, configPath);
  assert.equal(none.state, 'none');
  assert.deepEqual(none.globalPreset, global);
  assert.equal(none.globalSha, sha(join(box.presets, 'example.json')));
  assert.equal(none.overlaySha, null);
  assert.equal(none.overlayPreset, null);
  assert.equal(none.summary, null);
  assert.equal(none.docs, null);
  assert.equal(none.error, null);
  assert.equal(none.mergedPreset.roles[0].route, 'implement');
  assert.ok(!Object.hasOwn(none.mergedPreset.roles[0], 'command'));
  const baseline = list().presets[0];
  assert.equal(baseline.overlayDir, dir);
  assert.equal(baseline.hasOverlay, false);
  assert.deepEqual(baseline.overlay, { state: 'none', dir, summary: null, docs: null, error: null, version: null, baseVersion: null, outdated: false });
  assert.deepEqual(baseline.preset.roles[0].command, ['node', 'implement']);

  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, 'shared.md'), 'Shared only');
  const sharedOnly = show();
  assert.equal(sharedOnly.state, 'docs');
  assert.equal(sharedOnly.overlaySha, null);
  assert.deepEqual(sharedOnly.docs, { shared: true, roles: [], tools: [], other: 0 });
  assert.equal(sharedOnly.summary.count, 0);
  assert.equal(list().presets[0].hasOverlay, false);

  box.json(['init-project', 'example']);
  let docs = show();
  assert.equal(docs.state, 'docs');
  assert.equal(docs.summary.count, 0);
  assert.deepEqual(docs.docs.roles, ['dev', 'reviewer']);
  assert.equal(list().presets[0].hasOverlay, true);
  assert.match(box.run(['preset', 'list']).stdout, /\(overlay\)/);
  rmSync(configPath);
  docs = show();
  assert.equal(docs.state, 'docs');
  assert.equal(docs.overlaySha, null);
  assert.equal(docs.overlayPreset, null);
  assert.equal(docs.docs.shared, true);
  assert.equal(list().presets[0].hasOverlay, false);
  writeFileSync(configPath, JSON.stringify({ name: global.name }));
  assert.equal(show().state, 'docs');
  assert.equal(list().presets[0].overlay.summary.count, 0);

  writeFileSync(join(dir, 'roles', 'ignore.txt'), 'not a role document');
  writeFileSync(join(dir, 'tools', '.hidden'), 'hidden');
  writeFileSync(join(dir, 'tools', 'seed.sh'), 'seed');
  writeFileSync(join(dir, 'notes.txt'), 'other');
  const override = {
    description: 'Project description', po: 'Project protocol',
    roles: [{ id: 'dev', route: 'review', default: false }, { id: 'reviewer', remove: true }, role('perf')],
    servers: [{ id: 'web', command: ['node', 'new'] }, { id: 'api', remove: true }, { id: 'mock', command: ['node', 'mock'] }],
  };
  writeFileSync(configPath, JSON.stringify(override));
  const config = show();
  assert.equal(config.state, 'config');
  assert.equal(config.overlaySha, sha(configPath));
  assert.deepEqual(config.overlayPreset, override);
  assert.deepEqual(config.docs, { shared: true, roles: ['dev', 'reviewer'], tools: ['README.md', 'seed.sh'], other: 1 });
  const summary = structuredClone(config.summary);
  summary.fields.sort();
  summary.roles.changed[0].fields.sort();
  assert.deepEqual(summary, {
    fields: ['description', 'po'],
    roles: { added: ['perf'], removed: ['reviewer'], changed: [{ id: 'dev', fields: ['default', 'route'] }] },
    servers: { added: ['mock'], removed: ['api'], changed: ['web'] }, count: 8,
  });
  assert.equal(config.mergedPreset.roles[0].route, 'review');
  assert.ok(!Object.hasOwn(config.mergedPreset.roles[0], 'command'));
  const configRow = list().presets[0];
  assert.equal(configRow.overlay.state, 'config');
  assert.deepEqual(configRow.overlay.summary, config.summary);
  assert.deepEqual(configRow.preset.roles[0].command, ['node', 'review']);
  assert.match(box.run(['preset', 'list']).stdout, /\(overlay: 8 changes\)/);

  const invalid = { roles: [{ id: 'dev', command: [] }] };
  writeFileSync(configPath, JSON.stringify(invalid));
  const broken = show();
  assert.equal(broken.state, 'broken');
  assert.equal(broken.outdated, false, 'a broken override needs a repair, not an update');
  assert.deepEqual(broken.overlayPreset, invalid);
  assert.equal(broken.overlaySha, sha(configPath));
  assert.equal(broken.mergedPreset, null);
  assert.equal(broken.summary, null);
  assert.equal(broken.error.path, configPath);
  assert.match(broken.error.message, /\/roles\/0\/command/);
  const brokenList = list();
  assert.equal(brokenList.presets.length, 1);
  assert.equal(brokenList.presets[0].overlay.state, 'broken');
  assert.deepEqual(brokenList.presets[0].preset, baseline.preset);
  assert.equal(brokenList.presets[0].roleCount, baseline.roleCount);
  assert.deepEqual(brokenList.presets[0].defaultRoles, baseline.defaultRoles);
  assert.deepEqual(brokenList.errors, [{ id: 'example', ...broken.error }]);
  assert.match(box.run(['preset', 'list']).stdout, /\(overlay: broken\)/);
  const launch = box.command(['launch', 'example', '--cwd', box.cwd, '--dry-run', '--json']);
  assert.equal(launch.status, 1);
  assert.match(JSON.parse(launch.stdout).error.message, /Invalid|overlay/i);
  assert.equal(box.command(['preset', 'get', 'example', '--merged', '--json']).status, 1);
  assert.equal(box.command(['init-project', 'example', '--json']).status, 1);
  box.save(preset({ id: 'healthy', roles: [role('qa')] }));
  assert.deepEqual(box.json(['roles', '--cwd', box.cwd]).roles.map(row => row.ref), ['healthy.qa']);

  writeFileSync(configPath, '{');
  const malformed = show();
  assert.equal(malformed.state, 'broken');
  assert.equal(malformed.overlaySha, sha(configPath));
  assert.equal(malformed.overlayPreset, null);
  assert.equal(malformed.mergedPreset, null);
  assert.equal(malformed.error.path, configPath);
  assert.equal(box.command(['overlay', 'show', 'missing', '--json']).status, 1);
});

test('overlay summary counts deleted inherited servers and a preview key as changes', t => {
  const box = sandbox(t);
  box.save(preset({
    preview: { url: 'http://localhost:3000' },
    servers: [{ id: 'web', command: ['node'] }, { id: 'api', command: ['node'] }],
  }));
  box.json(['overlay', 'save', 'example', '--stdin'], { input: JSON.stringify({ preview: { url: null }, servers: null }) });
  const shown = box.json(['overlay', 'show', 'example']);
  assert.equal(shown.state, 'config');
  assert.deepEqual(shown.mergedPreset.preview, {});
  assert.ok(!Object.hasOwn(shown.mergedPreset, 'servers'));
  assert.deepEqual(shown.summary.fields, ['preview']);
  assert.deepEqual([...shown.summary.servers.removed].sort(), ['api', 'web']);
  assert.deepEqual(shown.summary.servers.added, []);
  assert.deepEqual(shown.summary.servers.changed, []);
  assert.equal(shown.summary.count, 3);
  assert.deepEqual(box.json(['preset', 'list']).presets[0].overlay.summary, shown.summary);
});

test('preset listing isolates malformed and dangling global files and a broken overlay', t => {
  const box = sandbox(t);
  box.save(preset());
  box.save(preset({ id: 'bad-overlay' }));
  const { overlayDir } = box.json(['init-project', 'bad-overlay']);
  writeFileSync(join(overlayDir, 'preset.json'), '{"roles":[{"id":"dev","command":[]}]}');
  writeFileSync(join(box.presets, 'bad-json.json'), '{');
  symlinkSync(join(box.cwd, 'missing.json'), join(box.presets, 'bad-link.json'));
  const { presets, errors } = box.json(['preset', 'list']);
  assert.deepEqual(presets.map(row => row.id), ['bad-overlay', 'example']);
  assert.equal(presets[0].overlay.state, 'broken');
  assert.deepEqual(errors.map(row => [row.id, row.path]), [
    ['bad-json', join(box.presets, 'bad-json.json')], ['bad-link', join(box.presets, 'bad-link.json')],
    ['bad-overlay', join(overlayDir, 'preset.json')],
  ]);
  assert.match(errors[2].message, /\/roles\/0\/command/);
});

test('overlay save validates raw input, requires reviewed SHAs, and writes repository-readable files', t => {
  const box = sandbox(t);
  box.save(preset({ roles: [role('dev', { default: true })] }));
  const path = join(box.cwd, 'docs/agent-presets/example/preset.json');
  const jsonInput = obj => ['overlay', 'save', 'example', '--json', JSON.stringify(obj)];
  const bad = box.command(jsonInput({ roles: [{ id: 'dev', command: [] }] }));
  assert.equal(bad.status, 1);
  assert.equal(JSON.parse(bad.stdout).error.message, 'Invalid project override');
  assert.ok(JSON.parse(bad.stdout).error.issues.some(issue => issue.path === '/roles/0/command'));
  assert.equal(existsSync(path), false);

  const raw = { name: 'Project', roles: [{ id: 'dev', default: false }] };
  const created = box.command(jsonInput(raw));
  assert.equal(created.status, 0, `${created.stderr}\n${created.stdout}`);
  const saved = JSON.parse(created.stdout);
  assert.equal(saved.id, 'example');
  assert.equal(saved.path, path);
  assert.equal(saved.dir, dirname(path));
  assert.equal(saved.written, true);
  assert.equal(saved.state, 'config');
  assert.equal(saved.overlaySha, sha(path));
  assert.equal(readFileSync(path, 'utf8'), `${JSON.stringify({ version: 1, baseVersion: 1, ...raw }, null, 2)}\n`);
  assert.equal(saved.version, 1);
  assert.equal(saved.baseVersion, 1);
  assert.equal(statSync(path).mode & 0o777, 0o644);
  assert.deepEqual(readdirSync(dirname(path)), ['preset.json']);

  const before = readFileSync(path, 'utf8');
  const update = { description: 'New description' };
  const runUpdate = flags => box.command(['overlay', 'save', 'example', ...flags, ...jsonInput(update).slice(3)]);
  const exists = runUpdate([]);
  assert.equal(exists.status, 1);
  assert.match(JSON.parse(exists.stdout).error.message, /already exists; pass --update/);
  const noSha = runUpdate(['--update']);
  assert.equal(noSha.status, 1);
  assert.match(JSON.parse(noSha.stdout).error.message, /--update requires --expected-sha/);
  const noUpdate = runUpdate(['--expected-sha', saved.overlaySha]);
  assert.equal(noUpdate.status, 1);
  assert.match(JSON.parse(noUpdate.stdout).error.message, /--expected-sha requires --update/);
  const stale = runUpdate(['--update', '--expected-sha', '0'.repeat(64)]);
  assert.equal(stale.status, 1);
  assert.match(JSON.parse(stale.stdout).error.message, /Conflict: preset\.json changed/);
  const staleGlobal = runUpdate(['--update', '--expected-sha', saved.overlaySha, '--expected-global-sha', '0'.repeat(64)]);
  assert.equal(staleGlobal.status, 1);
  assert.match(JSON.parse(staleGlobal.stdout).error.message, /Conflict: global preset example changed/);
  assert.equal(readFileSync(path, 'utf8'), before);

  const updated = runUpdate(['--update', '--expected-sha', saved.overlaySha]);
  assert.equal(updated.status, 0, updated.stdout);
  assert.deepEqual(readJson(path), { version: 2, baseVersion: 1, ...update });
  assert.notEqual(JSON.parse(updated.stdout).overlaySha, saved.overlaySha);
  const inputPath = join(box.cwd, 'override-input.json');
  const fromFile = { po: 'Read the project instructions.' };
  writeFileSync(inputPath, JSON.stringify(fromFile));
  const fromFileSaved = box.json(['overlay', 'save', 'example', '--file', inputPath, '--update', '--expected-sha', JSON.parse(updated.stdout).overlaySha]);
  assert.deepEqual(readJson(path), { version: 3, baseVersion: 1, ...fromFile });
  // Input version fields are ignored, and an unchanged body keeps the version.
  box.json(['overlay', 'save', 'example', '--json', JSON.stringify({ version: 40, baseVersion: 40, ...fromFile }),
    '--update', '--expected-sha', fromFileSaved.overlaySha]);
  assert.deepEqual(readJson(path), { version: 3, baseVersion: 1, ...fromFile });
});

test('overlay save can repair malformed JSON using its reviewed overlay SHA', t => {
  const box = sandbox(t);
  box.save(preset());
  const dir = join(box.cwd, 'docs/agent-presets/example');
  mkdirSync(dir, { recursive: true });
  const path = join(dir, 'preset.json');
  writeFileSync(path, '{');
  const broken = box.json(['overlay', 'show', 'example']);
  assert.equal(broken.state, 'broken');
  assert.equal(broken.overlaySha, sha(path));
  box.json(['overlay', 'save', 'example', '--stdin', '--update', '--expected-sha', broken.overlaySha],
    { input: JSON.stringify({ description: 'Repaired' }) });
  assert.deepEqual(readJson(path), { version: 2, description: 'Repaired' });
  assert.equal(box.json(['overlay', 'show', 'example']).state, 'config');
});

test('overlay save --merged round-trips full presets and skips an empty diff on first save', t => {
  const box = sandbox(t);
  box.save(preset({ roles: [role('dev', { default: true })] }));
  const show = () => box.json(['overlay', 'show', 'example']);
  const path = join(box.cwd, 'docs/agent-presets/example/preset.json');
  const base = show();
  const baseRuntime = box.json(['preset', 'get', 'example', '--merged']);
  const noChange = box.json(['overlay', 'save', 'example', '--merged', '--stdin', '--expected-global-sha', base.globalSha],
    { input: JSON.stringify(base.mergedPreset) });
  assert.equal(noChange.written, false);
  assert.equal(existsSync(path), false);

  const target = { ...base.mergedPreset, description: 'Project details', roles: [
    { ...base.mergedPreset.roles[0], default: false, skills: ['project-skill'] },
    { ...base.mergedPreset.roles[0], id: 'qa', title: 'qa', instructions: 'Implement qa.' },
  ] };
  const result = box.json(['overlay', 'save', 'example', '--merged', '--stdin', '--expected-global-sha', base.globalSha],
    { input: JSON.stringify(target) });
  assert.equal(result.written, true);
  assert.equal(result.state, 'config');
  assert.deepEqual(show().mergedPreset, target);
  assert.deepEqual(box.json(['preset', 'get', 'example', '--merged']), {
    ...baseRuntime, description: target.description, roles: [
      { ...baseRuntime.roles[0], default: false, skills: ['project-skill'] },
      { ...baseRuntime.roles[0], id: 'qa', title: 'qa', instructions: 'Implement qa.' },
    ],
  });
  assert.deepEqual(readJson(path), { version: 1, baseVersion: 1, description: 'Project details',
    roles: [{ id: 'dev', default: false, skills: ['project-skill'] }, target.roles[1]] });
});

test('overlay save --merged preserves unrelated role overrides; raw updates replace the entire file', t => {
  const box = sandbox(t);
  box.run(['routes', 'save', '--json', JSON.stringify(routeTable({
    implement: { command: ['node', 'implement'] }, review: { command: ['node', 'review'] },
  }))]);
  box.save(preset({ roles: [role('dev', { route: 'implement' }), role('reviewer')] }));
  const path = join(box.cwd, 'docs/agent-presets/example/preset.json');
  const raw = { roles: [{ id: 'dev', route: 'review' }, { id: 'reviewer', remove: true }] };
  box.json(['overlay', 'save', 'example', '--stdin'], { input: JSON.stringify(raw) });
  const shown = box.json(['overlay', 'show', 'example']);
  const target = { ...shown.mergedPreset, description: 'Only description changed' };
  const updated = box.json(['overlay', 'save', 'example', '--merged', '--stdin', '--update', '--expected-sha', shown.overlaySha,
    '--expected-global-sha', shown.globalSha], { input: JSON.stringify(target) });
  assert.equal(updated.written, true);
  const saved = readJson(path);
  assert.equal(saved.description, target.description);
  assert.deepEqual(Object.fromEntries(saved.roles.map(row => [row.id, row])), Object.fromEntries(raw.roles.map(row => [row.id, row])));
  const after = box.json(['overlay', 'show', 'example']);
  assert.deepEqual(after.mergedPreset, target);
  assert.deepEqual(after.summary.roles, shown.summary.roles);
  assert.deepEqual(box.json(['preset', 'get', 'example', '--merged']).roles[0].command, ['node', 'review']);

  const replacement = { description: 'Raw replacement' };
  box.json(['overlay', 'save', 'example', '--stdin', '--update', '--expected-sha', after.overlaySha],
    { input: JSON.stringify(replacement) });
  assert.deepEqual(readJson(path), { version: 3, baseVersion: 1, ...replacement });
  const replaced = box.json(['overlay', 'show', 'example']);
  assert.equal(replaced.mergedPreset.roles[0].route, 'implement');
  assert.deepEqual(replaced.mergedPreset.roles.map(row => row.id), ['dev', 'reviewer']);
  assert.deepEqual(replaced.summary.roles, { added: [], removed: [], changed: [] });
});

test('overlay save refuses an escaped docs, agent-presets, or preset directory before writing', t => {
  const box = sandbox(t);
  box.save(preset());
  const outside = join(box.cwd, 'outside');
  mkdirSync(outside);
  for (const [i, ancestor] of ['docs', 'docs/agent-presets', 'docs/agent-presets/example'].entries()) {
    const root = join(box.cwd, `save-project-${i}`);
    const linkPath = join(root, ancestor);
    mkdirSync(dirname(linkPath), { recursive: true });
    symlinkSync(outside, linkPath, 'dir');
    const result = box.command(['overlay', 'save', 'example', '--cwd', root, '--stdin', '--json'],
      { input: JSON.stringify({ name: 'Escaped' }) });
    assert.equal(result.status, 1, ancestor);
    assert.match(JSON.parse(result.stdout).error.message, /escapes project root/, ancestor);
    assert.deepEqual(readdirSync(outside), [], ancestor);
  }
});

test('overlay remove dry-runs, then removes the reviewed tree and prunes only empty parents', t => {
  const box = sandbox(t);
  box.save(preset());
  const dir = join(box.cwd, 'docs/agent-presets/example');
  mkdirSync(join(dir, 'roles'), { recursive: true });
  writeFileSync(join(dir, 'preset.json'), '{}\n');
  writeFileSync(join(dir, 'shared.md'), 'shared');
  writeFileSync(join(dir, 'roles/dev.md'), 'role');
  const args = ['overlay', 'remove', 'example', '--cwd', box.cwd];
  const plan = box.json(args);
  assert.equal(plan.mode, 'all');
  assert.equal(plan.dryRun, true);
  assert.equal(plan.exists, true);
  assert.equal(plan.projectRoot, box.cwd);
  assert.equal(plan.dir, dir);
  assert.equal(plan.truncated, false);
  assert.equal(plan.fileCount, 3);
  assert.equal(plan.bytes, 13);
  assert.match(plan.planSha, /^[a-f0-9]{64}$/);
  assert.deepEqual(plan.removed, []);
  const types = Object.fromEntries(plan.entries.map(entry => [entry.path, entry.type]));
  assert.deepEqual(types, { 'preset.json': 'file', roles: 'dir', 'roles/dev.md': 'file', 'shared.md': 'file' });
  assert.equal(plan.entries.find(entry => entry.path === 'shared.md').bytes, 6);
  assert.equal(readFileSync(join(dir, 'roles/dev.md'), 'utf8'), 'role');
  assert.equal(readFileSync(join(dir, 'preset.json'), 'utf8'), '{}\n');
  assert.match(box.run(args).stdout, /Dry run: pass --yes to remove 3 files/);
  const configPlan = box.json([...args, '--config-only']);
  assert.equal(plan.configPlanSha, configPlan.planSha);
  assert.match(plan.configPlanSha, /^[a-f0-9]{64}$/);
  const removed = box.json([...args, '--yes', '--expected-plan', plan.planSha]);
  assert.equal(removed.dryRun, false);
  assert.equal(removed.state, 'none');
  assert.ok(removed.removed.includes('preset.json'));
  assert.equal(existsSync(dir), false);
  assert.equal(existsSync(join(box.cwd, 'docs/agent-presets')), false);
  assert.equal(existsSync(join(box.cwd, 'docs')), false);

  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, 'shared.md'), 'other overlay');
  writeFileSync(join(box.cwd, 'docs/keep.md'), 'keep');
  box.json([...args, '--yes']);
  assert.equal(existsSync(dir), false);
  assert.equal(readFileSync(join(box.cwd, 'docs/keep.md'), 'utf8'), 'keep');
  assert.equal(existsSync(join(box.cwd, 'docs/agent-presets')), false);
  const missing = box.json(args);
  assert.equal(missing.exists, false);
  assert.equal(missing.planSha, null);
  assert.deepEqual(missing.removed, []);
  assert.equal(box.json([...args, '--yes']).exists, false);
});

test('overlay remove --config-only preserves documents and works after the global preset is deleted', t => {
  const box = sandbox(t);
  box.save(preset());
  const { overlayDir } = box.json(['init-project', 'example']);
  const configPath = join(overlayDir, 'preset.json');
  writeFileSync(configPath, JSON.stringify({ description: 'Project' }));
  rmSync(join(box.presets, 'example.json'));
  const args = ['overlay', 'remove', 'example', '--config-only'];
  const plan = box.json(args);
  assert.equal(plan.mode, 'config');
  assert.equal(plan.fileCount, 1);
  assert.deepEqual(plan.entries.map(entry => entry.path), ['preset.json']);
  assert.match(plan.planSha, /^[a-f0-9]{64}$/);
  const removed = box.json([...args, '--yes', '--expected-plan', plan.planSha]);
  assert.equal(removed.state, 'docs');
  assert.deepEqual(removed.removed, ['preset.json']);
  assert.equal(existsSync(configPath), false);
  assert.equal(existsSync(join(overlayDir, 'shared.md')), true);
  assert.equal(existsSync(join(overlayDir, 'roles/dev.md')), true);
  const again = box.json(args);
  assert.equal(again.exists, false);
  assert.equal(again.planSha, null);
  assert.deepEqual(again.removed, []);
});

test('overlay remove all-mode configPlanSha matches config-only for absent, empty, and truncated inventories', t => {
  const box = sandbox(t);
  const dir = join(box.cwd, 'docs/agent-presets/example');
  const args = ['overlay', 'remove', 'example'];
  const plans = () => [box.json(args), box.json([...args, '--config-only'])];
  let [all, config] = plans();
  assert.equal(all.exists, false);
  assert.equal(all.planSha, null);
  assert.equal(config.planSha, null);
  assert.equal(all.configPlanSha, config.planSha);

  mkdirSync(dir, { recursive: true });
  [all, config] = plans();
  assert.equal(all.exists, true);
  assert.deepEqual(all.entries, []);
  assert.equal(all.fileCount, 0);
  assert.match(all.planSha, /^[a-f0-9]{64}$/);
  assert.equal(config.exists, false);
  assert.equal(config.planSha, null);
  assert.equal(all.configPlanSha, config.planSha);

  const configPath = join(dir, 'preset.json');
  writeFileSync(configPath, '');
  [all, config] = plans();
  assert.equal(config.entries[0].bytes, 0);
  assert.match(config.planSha, /^[a-f0-9]{64}$/);
  assert.equal(all.configPlanSha, config.planSha);
  assert.notEqual(all.planSha, null);

  writeFileSync(configPath, '{}');
  for (let i = 0; i < 210; i++) writeFileSync(join(dir, `a${String(i).padStart(3, '0')}`), 'x');
  [all, config] = plans();
  assert.equal(all.fileCount, 211);
  assert.equal(all.bytes, 212);
  assert.equal(all.truncated, true);
  assert.equal(all.entries.length, 200);
  assert.ok(!all.entries.some(entry => entry.path === 'preset.json'));
  assert.match(config.planSha, /^[a-f0-9]{64}$/);
  assert.equal(all.configPlanSha, config.planSha);
  assert.equal(box.json(args).configPlanSha, all.configPlanSha);
  writeFileSync(configPath, '[]');
  const [changedAll, changedConfig] = plans();
  assert.equal(changedAll.configPlanSha, changedConfig.planSha);
  assert.notEqual(changedAll.configPlanSha, all.configPlanSha);
  assert.notEqual(changedAll.planSha, all.planSha);
});

test('overlay remove rejects stale plans after additions, same-size edits, deletions, or disappearance', async t => {
  const changes = {
    addition: dir => writeFileSync(join(dir, 'roles/new.md'), 'new'),
    'same-size edit': dir => writeFileSync(join(dir, 'roles/dev.md'), 'EDIT'),
    deletion: dir => rmSync(join(dir, 'roles/dev.md')),
    disappearance: dir => rmSync(dir, { recursive: true }),
  };
  for (const [name, change] of Object.entries(changes)) await t.test(name, t => {
    const box = sandbox(t);
    box.save(preset());
    const dir = join(box.cwd, 'docs/agent-presets/example');
    mkdirSync(join(dir, 'roles'), { recursive: true });
    writeFileSync(join(dir, 'preset.json'), '{}');
    writeFileSync(join(dir, 'roles/dev.md'), 'role');
    writeFileSync(join(dir, 'shared.md'), 'shared');
    const args = ['overlay', 'remove', 'example'];
    const plan = box.json(args);
    assert.equal(box.json(args).planSha, plan.planSha);
    const missingYes = box.command([...args, '--expected-plan', plan.planSha, '--json']);
    assert.equal(missingYes.status, 1);
    assert.match(JSON.parse(missingYes.stdout).error.message, /--expected-plan requires --yes/);
    change(dir);
    const changed = box.json(args);
    assert.notEqual(changed.planSha, plan.planSha);
    const rejected = box.command([...args, '--yes', '--expected-plan', plan.planSha, '--json']);
    assert.equal(rejected.status, 1);
    assert.match(JSON.parse(rejected.stdout).error.message, /changed since it was reviewed/);
    const after = box.json(args);
    assert.equal(after.planSha, changed.planSha);
    assert.deepEqual(after.entries, changed.entries);
    if (name === 'disappearance') {
      assert.equal(existsSync(dir), false);
    } else {
      assert.equal(readFileSync(join(dir, 'preset.json'), 'utf8'), '{}');
      assert.equal(readFileSync(join(dir, 'shared.md'), 'utf8'), 'shared');
      if (name === 'addition') assert.equal(readFileSync(join(dir, 'roles/new.md'), 'utf8'), 'new');
      if (name === 'same-size edit') assert.equal(readFileSync(join(dir, 'roles/dev.md'), 'utf8'), 'EDIT');
      if (name === 'deletion') assert.equal(existsSync(join(dir, 'roles/dev.md')), false);
      box.json([...args, '--yes', '--expected-plan', changed.planSha]);
      assert.equal(existsSync(dir), false);
    }
  });
});

test('overlay remove --config-only rejects a same-size edit until the new config plan is reviewed', t => {
  const box = sandbox(t);
  box.save(preset());
  const { overlayDir } = box.json(['init-project', 'example']);
  const configPath = join(overlayDir, 'preset.json');
  writeFileSync(configPath, '{"name":"A"}');
  const args = ['overlay', 'remove', 'example'];
  const all = box.json(args);
  const config = box.json([...args, '--config-only']);
  assert.equal(all.configPlanSha, config.planSha);
  writeFileSync(configPath, '{"name":"B"}');
  const denied = box.command([...args, '--config-only', '--yes', '--expected-plan', all.configPlanSha, '--json']);
  assert.equal(denied.status, 1);
  assert.match(JSON.parse(denied.stdout).error.message, /changed since it was reviewed/);
  assert.equal(readFileSync(configPath, 'utf8'), '{"name":"B"}');
  assert.equal(existsSync(join(overlayDir, 'shared.md')), true);
  const next = box.json(args);
  assert.notEqual(next.configPlanSha, all.configPlanSha);
  assert.equal(next.configPlanSha, box.json([...args, '--config-only']).planSha);
  box.json([...args, '--config-only', '--yes', '--expected-plan', next.configPlanSha]);
  assert.equal(existsSync(configPath), false);
  assert.equal(box.json(['overlay', 'show', 'example']).state, 'docs');
});

test('overlay remove rejects symlinked ancestors and target directories, including aliases inside the root', t => {
  const box = sandbox(t);
  const cases = [
    ['docs', 'agent-presets/example', false],
    ['docs/agent-presets', 'example', false],
    ['docs/agent-presets/example', '', false],
    ['docs', 'agent-presets/example', true],
    ['docs/agent-presets', 'example', true],
    ['docs/agent-presets/example', '', true],
  ];
  for (const [i, [ancestor, suffix, inside]] of cases.entries()) {
    const root = join(box.cwd, `remove-project-${i}`);
    const linkPath = join(root, ancestor);
    const actual = inside ? join(root, 'alias') : join(box.cwd, `outside-${i}`);
    mkdirSync(dirname(linkPath), { recursive: true });
    mkdirSync(join(actual, suffix), { recursive: true });
    const marker = join(actual, suffix, 'keep.md');
    writeFileSync(marker, 'keep');
    symlinkSync(actual, linkPath, 'dir');
    for (const flags of [[], ['--yes'], ['--config-only', '--yes']]) {
      const result = box.command(['overlay', 'remove', 'example', '--cwd', root, ...flags, '--json']);
      assert.equal(result.status, 1, `${ancestor}: ${flags}`);
      assert.match(JSON.parse(result.stdout).error.message, /escapes project root/, ancestor);
      assert.equal(readFileSync(marker, 'utf8'), 'keep');
    }
  }
  for (const id of ['../x', '']) {
    const result = box.command(['overlay', 'remove', id, '--yes', '--json']);
    assert.equal(result.status, 1, JSON.stringify(id));
  }
});

test('overlay remove unlinks internal symlinks without removing outside targets', t => {
  const box = sandbox(t);
  const outside = join(box.cwd, 'outside.txt');
  writeFileSync(outside, 'outside');
  const dir = join(box.cwd, 'docs/agent-presets/example');
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, 'preset.json'), '{}');
  symlinkSync(outside, join(dir, 'external-link'));
  const args = ['overlay', 'remove', 'example'];
  const plan = box.json(args);
  assert.equal(plan.entries.find(entry => entry.path === 'external-link').type, 'symlink');
  box.json([...args, '--yes', '--expected-plan', plan.planSha]);
  assert.equal(existsSync(dir), false);
  assert.equal(readFileSync(outside, 'utf8'), 'outside');

  mkdirSync(dir, { recursive: true });
  const configPath = join(dir, 'preset.json');
  symlinkSync(outside, configPath);
  const configPlan = box.json([...args, '--config-only']);
  assert.equal(configPlan.entries[0].type, 'symlink');
  assert.equal(box.json(args).configPlanSha, configPlan.planSha);
  box.json([...args, '--config-only', '--yes', '--expected-plan', configPlan.planSha]);
  assert.equal(existsSync(configPath), false);
  assert.equal(readFileSync(outside, 'utf8'), 'outside');

  symlinkSync(join(box.cwd, 'missing-target'), configPath);
  const dangling = box.json([...args, '--config-only']);
  assert.equal(dangling.entries[0].type, 'symlink');
  assert.equal(box.json(args).configPlanSha, dangling.planSha);
  box.json([...args, '--config-only', '--yes', '--expected-plan', dangling.planSha]);
  assert.deepEqual(readdirSync(dir), []);

  mkdirSync(configPath);
  writeFileSync(join(configPath, 'keep'), 'not a config file');
  const directory = box.command([...args, '--config-only', '--yes', '--json']);
  assert.equal(directory.status, 1);
  assert.equal(readFileSync(join(configPath, 'keep'), 'utf8'), 'not a config file');
});

test('preset update rejects target changes and stale edits; new saves and seed publish without replacing', async t => {
  const box = sandbox(t);
  box.save(preset());
  box.save(preset({ id: 'other' }));
  const example = join(box.presets, 'example.json');
  const other = join(box.presets, 'other.json');
  const originalOther = readFileSync(other, 'utf8');
  const oldSha = sha(example);
  const update = (obj, expectedId, expectedSha) => box.command(['preset', 'save', '--update', '--expected-id', expectedId, '--expected-sha', expectedSha, '--json', JSON.stringify(obj)]);
  const retarget = update(preset({ id: 'other', name: 'overwrite' }), 'example', sha(other));
  assert.equal(retarget.status, 1);
  assert.match(JSON.parse(retarget.stdout).error.message, /expected preset ID example, got other/);
  assert.equal(readFileSync(other, 'utf8'), originalOther);
  writeFileSync(example, `${readFileSync(example, 'utf8')} `);
  const stale = update(preset({ name: 'stale' }), 'example', oldSha);
  assert.equal(stale.status, 1);
  assert.match(JSON.parse(stale.stdout).error.message, /Conflict/);
  assert.equal(readJson(example).name, 'Example');
  assert.equal(update(preset({ name: 'updated' }), 'example', sha(example)).status, 0);

  mkdirSync(join(box.presets, '.race.json.save-lock'));
  const saves = await Promise.all(['first', 'second'].map(name => box.commandAsync(['preset', 'save', '--json', JSON.stringify(preset({ id: 'race', name }))])));
  assert.deepEqual(saves.map(s => s.status).sort(), [0, 1]);
  assert.equal(readJson(join(box.presets, 'race.json')).name, saves[0].status === 0 ? 'first' : 'second');
  assert.ok(!readdirSync(box.presets).some(name => name.startsWith('.tmp-')));

  const from = join(box.cwd, 'seed');
  mkdirSync(from);
  writeFileSync(join(from, 'example.json'), JSON.stringify(preset({ name: 'seed' })));
  writeFileSync(join(from, '_routes.json'), JSON.stringify(routeTable()));
  writeFileSync(join(from, '_models.md'), '# seed models\n');
  assert.deepEqual(box.json(['seed', `--from=${from}`]).skipped, ['example']);
  const catalog = join(box.presets, '_routes.json');
  const models = join(box.presets, '_models.md');
  assert.equal(sha(catalog), sha(join(from, '_routes.json')));
  assert.equal(sha(models), sha(join(from, '_models.md')));
  writeFileSync(catalog, JSON.stringify(routeTable({ personal: { command: ['node'] } })));
  writeFileSync(models, '# personal notes\n');
  box.json(['seed', `--from=${from}`]);
  assert.deepEqual(Object.keys(readJson(catalog).routes), ['personal']);
  assert.equal(readFileSync(models, 'utf8'), '# personal notes\n');
  assert.equal(readJson(example).name, 'updated');
});

test('init-project refuses each escaped ancestor before touching any project or outside files', t => {
  const box = sandbox(t);
  box.save(preset());
  const outside = join(box.cwd, 'outside');
  mkdirSync(outside);
  for (const [i, ancestor] of ['docs', 'docs/agent-presets', 'docs/agent-presets/example', 'docs/agent-presets/example/roles', 'docs/agent-presets/example/tools'].entries()) {
    const root = join(box.cwd, `project-${i}`);
    const linkPath = join(root, ancestor);
    mkdirSync(dirname(linkPath), { recursive: true });
    symlinkSync(outside, linkPath, 'dir');
    const result = box.command(['init-project', 'example', '--cwd', root, '--json']);
    assert.equal(result.status, 1);
    assert.match(JSON.parse(result.stdout).error.message, /escapes project root/);
    assert.deepEqual(readdirSync(outside), []);
    assert.ok(!existsSync(join(root, 'docs/agent-presets/example/shared.md')));
    assert.ok(!existsSync(join(root, 'docs/agent-presets/example/preset.json')));
  }
});

test('launch freezes routed commands and the original parent and cwd even after all terminals finish', t => {
  const box = sandbox(t);
  const table = routeTable({ implement: { command: ['node', 'initial'] }, obsolete: { command: ['node'] } });
  box.run(['routes', 'save', '--json', JSON.stringify(table)]);
  box.save(preset({ roles: [role('dev', { route: 'implement' }), role('extra', { route: 'implement', default: false }), role('broken', { route: 'obsolete' })] }));
  delete table.routes.obsolete;
  box.run(['routes', 'save', '--json', JSON.stringify(table)]);
  mockHc(box);
  const initial = box.json(['launch', 'example', '--parent', 'tparent']);
  assert.deepEqual(initial.roles.map(r => [r.sent, r.reason]), [[true, null], [false, 'unknown route: obsolete']]);
  assert.deepEqual(readJson(join(initial.runDir, 'meta.json')), {
    runId: initial.runId, presetId: 'example', projectRoot: box.cwd, parent: 'tparent',
  });
  const snapshot = readJson(join(initial.runDir, 'preset.json'));
  assert.equal(snapshot.roles[0].route, 'implement');
  assert.deepEqual(snapshot.roles[0].command, ['node', 'initial']);
  table.routes.implement.command[1] = 'updated';
  table.routes.obsolete = { command: ['node'] };
  box.run(['routes', 'save', '--json', JSON.stringify(table)]);
  const other = join(box.cwd, 'other');
  mkdirSync(other);
  const conflictingArgs = ['launch', 'example', '--run', initial.runId, '--roles', 'extra', `--cwd=${other}`, '--no-parent'];
  const dry = box.json([...conflictingArgs, '--dry-run']);
  assert.equal(dry.projectRoot, box.cwd);
  assert.equal(dry.parent, 'tparent');
  assert.equal(dry.roles[0].command.at(-1), 'initial');
  mockHc(box, { terminals: [{ address: 'elsewhere/textra', state: 'live', labels: launchLabels(initial.runId, 'extra', other) }] });
  const resumed = box.json(conflictingArgs, { env: { HC_TERMINAL_ID: 'tcaller' } });
  assert.equal(resumed.projectRoot, box.cwd);
  assert.equal(resumed.parent, 'tparent');
  assert.equal(resumed.roles[0].sent, true);
  const run = readLog(box.log).find(row => row.args.includes('hc.team.role=extra')).args;
  assert.equal(run.at(-1), 'initial');
  assert.ok(run.includes('hc.team.parent=tparent'));
  assert.deepEqual(readJson(join(initial.runDir, 'preset.json')), snapshot);
  const unresolved = box.command(['launch', 'example', '--run', initial.runId, '--roles', 'broken', '--json']);
  assert.equal(unresolved.status, 1);
  assert.equal(JSON.parse(unresolved.stdout).roles[0].reason, 'unknown route: obsolete');
});

test('concurrent role launches cannot share a brief or spawn twice, and a later launch rechecks live state', async t => {
  const box = sandbox(t);
  box.save(preset({ roles: [role('dev', { default: false })] }));
  mockHc(box, { trackRuns: true });
  const initial = box.json(['launch', 'example']);
  const args = ['launch', 'example', '--run', initial.runId, '--roles', 'dev', '--json'];
  const raced = await Promise.all(['A', 'B'].map(task => box.commandAsync([...args, `--task=${task}`])));
  assert.deepEqual(raced.map(r => r.status).sort(), [0, 1]);
  const winner = raced[0].status === 0 ? 0 : 1;
  const { roles: [roleResult] } = JSON.parse(raced[winner].stdout);
  const { roles: [denied] } = JSON.parse(raced[1 - winner].stdout);
  assert.match(denied.reason, /already (?:in progress|live)/);
  assert.deepEqual(readdirSync(join(initial.runDir, 'briefs')), [basename(roleResult.briefPath)]);
  assert.match(basename(roleResult.briefPath), /^dev-[0-9a-f]{6}\.md$/);
  assert.match(readFileSync(roleResult.briefPath, 'utf8'), new RegExp(`## Task\n${winner === 0 ? 'A' : 'B'}\n`));
  const duplicate = box.command(args);
  assert.equal(duplicate.status, 1);
  assert.match(JSON.parse(duplicate.stdout).roles[0].reason, /already live/);
  assert.equal(readLog(box.log).filter(row => row.args[0] === 'run').length, 1);
  assert.deepEqual(readdirSync(join(initial.runDir, 'locks')), []);
  mockHc(box); // The old terminal has finished.
  const replacement = JSON.parse(box.run([...args, '--task=Replacement']).stdout).roles[0];
  assert.notEqual(replacement.briefPath, roleResult.briefPath);
  assert.match(readFileSync(replacement.briefPath, 'utf8'), /## Task\nReplacement\n/);
  assert.match(readFileSync(roleResult.briefPath, 'utf8'), new RegExp(`## Task\n${winner === 0 ? 'A' : 'B'}\n`));
});

test('launch treats --help as task text, protects single executable argv and separates same-ID role/server names', t => {
  const box = sandbox(t);
  const executable = join(box.cwd, 'with spaces', 'agent');
  const shellSyntax = join(box.cwd, 'agent;path');
  box.executable('agent', '', dirname(executable));
  box.executable(basename(shellSyntax), '', box.cwd);
  box.save(preset({ roles: [role('web', { command: [executable] }), role('meta', { default: false, command: [shellSyntax] })],
    servers: [{ id: 'web', command: ['node'] }] }));
  mockHc(box, { failServer: 'web' });
  const result = box.json(['launch', 'example', '--task=--help', '--with-servers']);
  assert.equal(result.roles[0].name, `${result.runId}-web`);
  assert.equal(result.servers[0].name, `${result.runId}--web`);
  assert.match(result.servers[0].reason, /spawn_failed/);
  const run = readLog(box.log).find(row => row.args.includes('hc.team.role=web')).args;
  assert.deepEqual(run.slice(run.indexOf('--') + 1), ['/usr/bin/env', executable]);
  assert.match(readFileSync(result.roles[0].briefPath, 'utf8'), /## Task\n--help\n/);
  const other = box.json(['launch', 'example', '--roles', 'meta', '--task', '--help']);
  assert.match(readFileSync(other.roles[0].briefPath, 'utf8'), /## Task\n--help\n/);
  const meta = readLog(box.log).find(row => row.args.includes('hc.team.role=meta')).args;
  assert.deepEqual(meta.slice(meta.indexOf('--') + 1), ['/usr/bin/env', shellSyntax]);
  assert.match(box.run(['launch', '--help']).stdout, /^Usage:/);
  mockHc(box, { failSpawn: 'web' });
  const failed = box.command(['launch', 'example', '--with-servers', '--json']);
  assert.equal(failed.status, 1);
  for (const report of [...JSON.parse(failed.stdout).roles, ...JSON.parse(failed.stdout).servers]) {
    assert.equal(report.address, null);
    assert.match(report.reason, /spawn_failed/);
  }
  mockHc(box, {
    exitDuringWait: ['tweb'],
    readText: { tweb: '\n\nmise ERROR failed to parse template\nField USER_HOST is not defined in env.\n' },
  });
  const exited = box.command(['launch', 'example', '--json']);
  assert.equal(exited.status, 1);
  assert.match(JSON.parse(exited.stdout).roles[0].reason, /Terminal not ready: exited \(mise ERROR failed to parse template \| Field USER_HOST is not defined in env\.\)/);
});

test('machine config resolves per-machine executables and injects env; launch --notify-parent briefs parent on standby runs', t => {
  const box = sandbox(t);
  const customDir = join(box.cwd, 'alt-agents');
  box.executable('alt-agent', 'process.exit(0);', customDir);
  box.save(preset({ roles: [role('dev', { command: ['alt-agent', '--fast'] })] }));
  mockHc(box);
  const saved = box.json(['machine', 'save', '--json', JSON.stringify({
    schemaVersion: 1,
    executables: { 'alt-agent': join(customDir, 'alt-agent') },
    env: { USER_HOST: 'lab-box' },
  })]);
  assert.equal(saved.path, join(box.home, '.config/hc-team/machine.json'));
  const shown = box.json(['machine', 'show']);
  assert.equal(shown.exists, true);
  assert.equal(shown.executables.find(row => row.name === 'alt-agent').source, 'machine');
  const launched = box.json(['launch', 'example', '--parent', 'tparent', '--notify-parent']);
  assert.equal(launched.roles[0].sent, true);
  assert.equal(launched.parentNotified, true);
  const brief = readFileSync(launched.roles[0].briefPath, 'utf8');
  assert.match(brief, /Stand by for instructions from parent \(tparent\)/);
  assert.match(brief, /## Lifecycle\nResident teammate for run .* until the team is disbanded .* or parent \(tparent\) closes/);
  const log = readLog(box.log);
  const runArgs = log.find(row => row.args[0] === 'run').args;
  assert.ok(runArgs.includes('--parent') && runArgs.includes('tparent') && !runArgs.includes('--outlive-parent'));
  assert.deepEqual(runArgs.slice(runArgs.indexOf('--') + 1), ['/usr/bin/env', 'USER_HOST=lab-box', join(customDir, 'alt-agent'), '--fast']);
  const parentSend = log.find(row => row.args[0] === 'send' && row.args.at(-2) === 'tparent');
  assert.ok(parentSend);
  assert.match(parentSend.args.at(-1), /Active resident roles:\n- dev \(tdev\)/);
  assert.match(parentSend.args.at(-1), /Do NOT `hc kill` \/ `hc rm` them after finishing a task/);
  assert.match(parentSend.args.at(-1), /parent session closes/);
});

test('login shell probe parses sentinel PATH past stdout noise and spawnTerminal wraps command in user shell exec', t => {
  const box = sandbox(t);
  const shellDir = join(box.cwd, 'fake-shell');
  const agentDir = join(box.cwd, 'shell-only-agents');
  box.executable('shell-agent', 'process.exit(0);', agentDir);
  box.executable('zsh', `
const script = process.argv[3] || '';
if (script.includes('__HC_TEAM_PATH__')) {
  process.stdout.write('welcome banner noise\\n__HC_TEAM_PATH__' + ${JSON.stringify(agentDir)} + '__HC_TEAM_PATH__trailing noise\\n');
}
`, shellDir);
  box.save(preset({ roles: [role('dev', { command: ['shell-agent', '--ok'] })] }));
  mockHc(box);
  const env = {
    HC_TEAM_NO_LOGIN_SHELL: '',
    SHELL: join(shellDir, 'zsh'),
    PATH: `${dirname(box.log)}/bin:${dirname(process.execPath)}:/usr/bin:/bin`,
  };
  const dry = box.json(['launch', 'example', '--dry-run'], { env });
  assert.deepEqual(dry.roles[0].command, [join(agentDir, 'shell-agent'), '--ok']);
  const launched = box.json(['launch', 'example'], { env });
  assert.equal(launched.roles[0].sent, true);
  const runArgs = readLog(box.log).find(row => row.args[0] === 'run').args;
  assert.deepEqual(runArgs.slice(runArgs.indexOf('--') + 1), [join(shellDir, 'zsh'), '-ilc', 'exec "$@"', 'hc-team', join(agentDir, 'shell-agent'), '--ok']);
});

test('brief injects role tools, resolved SKILL.md paths, global _tools.md, and overlay helper scripts', t => {
  const box = sandbox(t);
  const skillDir = join(box.home, '.agents/skills/my-tool');
  mkdirSync(skillDir, { recursive: true });
  const skillFile = join(skillDir, 'SKILL.md');
  writeFileSync(skillFile, '# My Tool\n');
  const globalTools = join(box.presets, '_tools.md');
  mkdirSync(box.presets, { recursive: true });
  writeFileSync(globalTools, '# Global Tools\n');
  const overlayTools = join(box.cwd, 'docs/agent-presets/example/tools');
  mkdirSync(overlayTools, { recursive: true });
  writeFileSync(join(overlayTools, 'README.md'), '# helpers\n');
  const helperScript = join(overlayTools, 'check.sh');
  writeFileSync(helperScript, '#!/bin/sh\n');
  box.save(preset({
    roles: [role('qa', {
      skills: ['my-tool', 'missing-skill'],
      tools: ['ego-browser nodejs (never Playwright)', 'hc-team servers --run <runId>'],
    })],
  }));
  mockHc(box);
  const launched = box.json(['launch', 'example', '--task', 'Check UI']);
  assert.equal(launched.roles[0].sent, true);
  const brief = readFileSync(launched.roles[0].briefPath, 'utf8');
  assert.match(brief, /## Preferred tools & scripts \(use first\)/);
  assert.match(brief, /ego-browser nodejs \(never Playwright\)/);
  assert.ok(brief.includes(`my-tool -> ${skillFile}`));
  assert.ok(brief.includes('- missing-skill'));
  assert.ok(brief.includes(`${globalTools} (global verified CLI/script playbook)`));
  assert.ok(brief.includes(`${helperScript} (project helper script)`));
});

test('scalable roles fan out into isolated git worktrees with per-role distinct-port servers and send routing', t => {
  const box = sandbox(t);
  execFileSync('git', ['init', '-q', box.cwd]);
  execFileSync('git', ['-C', box.cwd, 'config', 'user.email', 'test@example.com']);
  execFileSync('git', ['-C', box.cwd, 'config', 'user.name', 'Test']);
  writeFileSync(join(box.cwd, 'README.md'), 'init\n');
  execFileSync('git', ['-C', box.cwd, 'add', '.']);
  execFileSync('git', ['-C', box.cwd, 'commit', '-q', '-m', 'init']);
  box.save(preset({
    servers: [{ id: 'web', command: ['node', 'srv.js', '--port', '{port}'], cwd: '.' }],
    roles: [
      role('worker', { scalable: true, worktree: true, ownServer: true, talksTo: ['lead'] }),
      role('lead', { default: false, talksTo: ['worker'] }),
    ],
  }));
  mockHc(box);
  // Reject count > 1 on non-scalable role.
  assert.equal(box.command(['launch', 'example', '--roles', 'lead=2', '--dry-run', '--json']).status, 1);

  const launched = box.json(['launch', 'example', '--roles', 'worker=3', '--with-servers']);
  assert.equal(launched.roles.length, 3);
  assert.deepEqual(launched.roles.map(r => r.id), ['worker-1', 'worker-2', 'worker-3']);
  assert.equal(launched.servers.length, 3);
  assert.deepEqual(launched.servers.map(s => s.forRole), ['worker-1', 'worker-2', 'worker-3']);
  const ports = launched.servers.map(s => s.port);
  assert.equal(new Set(ports).size, 3);
  assert.ok(ports.every(port => port >= 20000 && port < 49152));
  for (let i = 0; i < 3; i++) {
    const wt = launched.roles[i].worktree;
    assert.ok(wt && readFileSync(join(wt, 'README.md'), 'utf8') === 'init\n');
    const brief = readFileSync(launched.roles[i].briefPath, 'utf8');
    assert.ok(brief.includes(`Worktree: ${wt}`));
    assert.ok(brief.includes(`PORT=${ports[i]}`));
  }
  const runCalls = readLog(box.log).filter(row => row.args[0] === 'run').map(row => row.args);
  const serverRuns = runCalls.filter(args => args.includes('--label') && args.some(a => a.startsWith('hc.team.server=')));
  assert.equal(serverRuns.length, 3);
  for (let i = 0; i < 3; i++) {
    const srvArgs = serverRuns.find(args => args.includes(`hc.team.server=web-worker-${i + 1}`));
    assert.ok(srvArgs);
    assert.ok(srvArgs.includes(`PORT=${ports[i]}`));
    assert.ok(srvArgs.includes(String(ports[i])));
  }

  // Re-launching a single dead scaled instance (--run <id> --roles worker-2) targets only worker-2
  // and reuses its live server without inventing a new port.
  const runId = launched.runId;
  mockHc(box, {
    terminals: [
      { address: 'tw1', state: 'live', labels: launchLabels(runId, 'worker-1', box.cwd) },
      { address: 'tw3', state: 'live', labels: launchLabels(runId, 'worker-3', box.cwd) },
      { address: 'ts2', state: 'live', labels: { 'hc.team.run': runId, 'hc.team.preset': 'example', 'hc.team.server': 'web-worker-2', 'hc.team.cwd': box.cwd } },
    ],
  });
  const relaunched = box.json(['launch', 'example', '--run', runId, '--roles', 'worker-2', '--with-servers']);
  assert.deepEqual(relaunched.roles.map(r => r.id), ['worker-2']);
  assert.equal(relaunched.servers[0].address, 'ts2');
  assert.equal(relaunched.servers[0].port, undefined);

  // Verify hc-team send works between scaled instances (worker-1 -> worker-2).
  mockHc(box, {
    terminals: [
      { address: 'tw1', state: 'live', labels: launchLabels(runId, 'worker-1', box.cwd) },
      { address: 'tw2', state: 'live', labels: launchLabels(runId, 'worker-2', box.cwd) },
    ],
  });
  const sent = box.json(['send', 'worker-2', 'API ready'], { env: { HC_TERMINAL_ID: 'tw1' } });
  assert.equal(sent.sent, true);
  assert.equal(sent.address, 'tw2');

  // Server relative executable resolves against server.cwd, and long server+role names stay unique <= 32 chars.
  const subDir = join(box.cwd, 'app');
  mkdirSync(subDir, { recursive: true });
  box.executable('dev', 'process.exit(0);', subDir);
  box.save(preset({
    id: 'long-srv',
    servers: [{ id: 'development-http', command: ['./dev'], cwd: 'app' }],
    roles: [role('implementer', { scalable: true, ownServer: true })],
  }));
  const longDry = box.json(['launch', 'long-srv', '--roles', 'implementer=2', '--with-servers', '--dry-run']);
  assert.equal(longDry.servers.length, 2);
  assert.ok(longDry.servers.every(s => s.reason === null && s.name.length <= 32));
  assert.equal(new Set(longDry.servers.map(s => s.name)).size, 2);
});

test('status, send, and stop exclude remote run collisions; plain-shell parent is event-only', t => {
  const box = sandbox(t);
  const runId = 'local1';
  const dir = join(box.home, '.local/state/hc-team/runs', runId);
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, 'preset.json'), JSON.stringify(preset({ roles: [role('dev'), role('qa')] })));
  const terminals = [
    { address: 'remote/tdev', state: 'live', labels: launchLabels(runId, 'dev', box.cwd) },
    { address: 'remote/tqa', state: 'live', labels: launchLabels(runId, 'qa', box.cwd) },
    { address: 'tdev', state: 'live', labels: launchLabels(runId, 'dev', box.cwd, 'tshell') },
    { address: 'tshell', state: 'live', reported: false, status: null },
  ];
  mockHc(box, { terminals });
  const env = { HC_TERMINAL_ID: 'tdev' };
  assert.deepEqual(box.json(['status'])[0].roles.map(row => row.address), ['tdev']);
  assert.equal(box.json(['send', 'parent', 'Record only'], { env }).sent, false);
  assert.equal(box.command(['send', 'qa', 'Remote only', '--json'], { env }).status, 1);
  assert.equal(readLog(join(dir, 'events.jsonl')).length, 1);
  let log = readLog(box.log);
  assert.deepEqual(log.filter(row => row.args[0] === 'label').map(row => row.args[1]), ['tdev']);
  assert.ok(!log.some(row => row.args[0] === 'send'));
  terminals[3].reported = true;
  mockHc(box, { terminals });
  assert.equal(box.json(['send', 'parent', 'Deliver to agent'], { env }).address, 'tshell');
  log = readLog(box.log);
  assert.deepEqual(log.filter(row => row.args[0] === 'send').map(row => row.args.at(-2)), ['tshell']);
  assert.deepEqual(box.json(['stop', runId]).stopped, ['tdev']);
});

test('stop aborts before killing unlisted descendants and persists unfinished cleanup for retry', t => {
  const box = sandbox(t);
  const runId = 'parent';
  const journal = join(box.home, '.local/state/hc-team/runs', runId, 'stopping.json');
  const owner = { address: 'towner', state: 'live', labels: launchLabels(runId, 'dev', box.cwd) };
  const terminals = [owner, { address: 'tmiddle', state: 'live', parent: owner.address },
    { address: 'tchild', state: 'live', parent: 'tmiddle', labels: launchLabels('child1', 'dev', box.cwd) }];
  mockHc(box, { terminals, failRm: owner.address });
  const protectedStop = box.command(['stop', runId, '--json']);
  assert.equal(protectedStop.status, 1);
  const { message } = JSON.parse(protectedStop.stdout).error;
  for (const name of ['tmiddle', 'child1/tchild', '--force']) assert.ok(message.includes(name));
  assert.ok(readLog(box.log).every(row => row.args[0] === 'connect'));
  assert.ok(!existsSync(journal));
  const forced = box.command(['stop', runId, '--force', '--json']);
  assert.equal(forced.status, 1);
  assert.deepEqual(readJson(journal), ['towner']);
  assert.deepEqual(readLog(box.log).filter(row => row.args[0] === 'kill').map(row => row.args[1]), ['towner']);
  mockHc(box, { terminals: [{ address: owner.address, state: 'finished' }, { address: 'told', state: 'finished', labels: owner.labels }] });
  assert.deepEqual(box.json(['stop', runId]).stopped, ['towner', 'told']);
  assert.equal(readLog(box.log).filter(row => row.args[0] === 'kill').length, 1);
  assert.ok(!existsSync(journal));
});

test('connect reads a complete matching JSON-RPC frame above 8 MiB and never exposes partial frames', t => {
  const box = sandbox(t);
  box.executable('hc', `
    require('node:fs').readFileSync(0);
    console.log('{"jsonrpc":"2.0","id":22,"result":{}}');
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: 1, result: { terminals: [], padding: 'x'.repeat(9 * 1024 * 1024) } }) + '\\n',
      () => setTimeout(() => {}, 8000));
  `);
  assert.deepEqual(box.json(['status']), []);
  for (const [size, diagnostic] of [[32, /closed before a complete response/], [65 * 1024 * 1024, /exceeds 64 MiB/]]) {
    box.executable('hc', `require('node:fs').readFileSync(0); process.stdout.write('PRIVATE_PARTIAL_RESPONSE '); process.stdout.write(Buffer.alloc(${size}, 120));`);
    const result = box.command(['status', '--json']);
    assert.equal(result.status, 1);
    assert.match(JSON.parse(result.stdout).error.message, diagnostic);
    assert.doesNotMatch(result.stdout + result.stderr, /PRIVATE_PARTIAL_RESPONSE/);
  }
});

test('real server snapshot attributes expected TCP ports and removes worker and ephemeral agent sockets', () => {
  const fixture = readJson(new URL('./fixtures/servers-snapshot.json', import.meta.url));
  const ps = parsePs(fixture.ps);
  const listeners = parseLsofListen(fixture.lsof);
  const { byTerminal, unattributed } = attributeListeners(fixture.terminals, ps, listeners);
  assert.deepEqual(byTerminal.t6m.map(x => x.port), [4431, 4432, 4433, 4434, 4435, 4436, 4437]);
  assert.deepEqual(byTerminal.t4z.map(x => x.port), [443]);
  assert.deepEqual(byTerminal.t7b.map(x => x.port), [3460, 9443]);
  const kept = [...Object.values(byTerminal).flat(), ...unattributed];
  assert.ok(kept.every(x => x.port < 49152));
  const ephemeral = listeners.filter(x => x.port >= 49152);
  for (const agent of [/claude/i, /antigravity|\bagy\b/i, /codex/i]) {
    assert.ok(ephemeral.some(x => agent.test(ps.get(x.pid)?.args ?? '')), `fixture missing ${agent} ephemeral listener`);
  }
  assert.ok(!Object.keys(byTerminal).some(key => key.includes('/')));
});

test('pure parsing tolerates process names with spaces, unknown fields, duplicate binds, and remote PID collisions', () => {
  const ps = parsePs(' 4 2 next-server (v16.3.6)\n5 4 worker name\n6 3 detached\n2 1 shell\n');
  assert.deepEqual(ps.get(4), { ppid: 2, args: 'next-server (v16.3.6)' });
  const listeners = parseLsofListen('p4\ncnext-server (v16.3.6)\nf10\nn[::1]:443\nxunknown\nn127.0.0.1:443\np5\ncworker name\nn*:5000\np6\ncother\nn*:4000\n');
  assert.deepEqual(listeners, [
    { pid: 4, port: 443, comm: 'next-server (v16.3.6)', bindHost: '::1', family: 6 },
    { pid: 4, port: 443, comm: 'next-server (v16.3.6)', bindHost: '127.0.0.1', family: 4 },
    { pid: 5, port: 5000, comm: 'worker name', bindHost: '*', family: 4 },
    { pid: 6, port: 4000, comm: 'other', bindHost: '*', family: 4 },
  ]);
  assert.deepEqual(parseLsofListen('p1\ncapp\nf4\ntIPv6\nn*:1234\nf5\ntIPv6\nn[::]:1234\nf6\ntIPv4\nn*:1234\nn*:1234\n')
    .map(x => [x.bindHost, x.family]), [['*', 6], ['::', 6], ['*', 4]]);
  const { byTerminal, unattributed } = attributeListeners([{ address: 'tlocal', pid: 2 }, { address: 'remote/t1', pid: 3 }], ps, listeners);
  assert.deepEqual(byTerminal, { tlocal: listeners.slice(0, 2) });
  assert.deepEqual(unattributed, [listeners[3]]);
  assert.deepEqual([...parseLsofCwd('p6\nfcwd\nn/folder with spaces/dev\nqignored\n')], [[6, '/folder with spaces/dev']]);
  assert.equal(dnsHost('DNS:localhost., DNS:*.example.com, IP Address:127.0.0.1, DNS:app.example.com, DNS:second.example.org'), 'app.example.com');
  assert.equal(dnsHost('DNS:LOCALHOST, DNS:*.example.com'), 'localhost');
});

test('TLS probing returns no protocol within the timeout for a listener that never handshakes', async t => {
  const server = createServer();
  const sockets = new Set();
  server.on('connection', socket => { sockets.add(socket); socket.once('close', () => sockets.delete(socket)); });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  t.after(() => { for (const socket of sockets) socket.destroy(); server.close(); });
  assert.equal(await probeTls(server.address().port, 40), null);
});

test('server scanner probes IPv6 binds, requires HEAD for HTTP, and only uses loopback TLS SANs', async t => {
  const box = sandbox(t);
  const methods = [];
  const http = createHttpServer((req, res) => { methods.push([req.method, req.url]); res.writeHead(405); res.end(); });
  const tcp = createServer();
  const sockets = new Set();
  tcp.on('connection', socket => { sockets.add(socket); socket.once('close', () => sockets.delete(socket)); });
  const tls = san => {
    const key = join(box.cwd, `${san}.key`), cert = join(box.cwd, `${san}.crt`), config = join(box.cwd, `${san}.conf`);
    writeFileSync(config, `[req]\ndistinguished_name=dn\nx509_extensions=ext\nprompt=no\n[dn]\nCN=local-test\n[ext]\nsubjectAltName=DNS:${san}\n`);
    execFileSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1', '-config', config, '-out', cert, '-keyout', key], { stdio: 'ignore' });
    return createTlsServer({ key: readFileSync(key), cert: readFileSync(cert) }, socket => socket.end());
  };
  const tlsPublic = tls('192.0.2.1');
  const tlsLocal = tls('127.0.0.1');
  t.after(() => { for (const socket of sockets) socket.destroy(); });
  async function listen(server, host) {
    for (let i = 0; i < 20; i++) {
      const port = randomInt(20000, 49152);
      const error = await new Promise(resolve => {
        const onError = error => resolve(error);
        server.once('error', onError);
        server.listen({ port, host, ipv6Only: host.includes(':') }, () => { server.off('error', onError); resolve(null); });
      });
      if (!error) { t.after(() => server.close()); return port; }
      if (error.code !== 'EADDRINUSE') throw error;
    }
    assert.fail('Could not bind a non-ephemeral test port');
  }
  const [httpPort, rawPort, publicPort, localPort] = await Promise.all([
    listen(http, '::1'), listen(tcp, '127.0.0.1'), listen(tlsPublic, '::'), listen(tlsLocal, '::1'),
  ]);
  const term = { address: 'tweb', pid: 99, cwd: box.cwd, state: 'live' };
  mockHc(box, { terminals: [term] });
  mockProcesses(box, { ps: '99 1 app\n', listeners: `p99\ncapp\nf1\ntIPv6\nn[::1]:${httpPort}\nf2\ntIPv4\nn127.0.0.1:${rawPort}\nf3\ntIPv6\nn*:${publicPort}\nf4\ntIPv6\nn[::1]:${localPort}\n` });
  const result = await box.commandAsync(['servers', '--json']);
  assert.equal(result.status, 0, result.stderr + result.stdout);
  const urls = Object.fromEntries(JSON.parse(result.stdout).byTerminal.tweb.map(row => [row.port, row.url]));
  assert.deepEqual(urls, {
    [httpPort]: `http://[::1]:${httpPort}`, [publicPort]: `https://localhost:${publicPort}`, [localPort]: `https://127.0.0.1:${localPort}`,
  });
  assert.deepEqual(methods, [['HEAD', '/']]);
  const override = `https://explicit.test:${rawPort}`;
  mockHc(box, { terminals: [{ ...term, labels: { 'hj.url': override } }] });
  const labeled = await box.commandAsync(['servers', '--json']);
  assert.equal(labeled.status, 0, labeled.stderr + labeled.stdout);
  assert.ok(JSON.parse(labeled.stdout).byTerminal.tweb.some(row => row.url === override));

  // Readiness may use a raw TCP listener without exposing it as a browser URL.
  box.save(preset({ servers: [{ id: 'web', command: ['node'] }], roles: [role('dev', { default: false })] }));
  mockHc(box, { runningServer: true, rawServer: true, cwd: box.cwd });
  mockProcesses(box, { ps: '99 1 node\n', listeners: `p99\ncnode\nn127.0.0.1:${rawPort}\n` });
  const launched = await box.commandAsync(['launch', 'example', '--with-servers', '--json']);
  assert.equal(launched.status, 0, launched.stderr + launched.stdout);
  assert.deepEqual(JSON.parse(launched.stdout).servers.map(({ ready, urls, reason }) => [ready, urls, reason]), [[true, [], null]]);
});

test('servers JSON uses label URLs, PID/port cache, a single detached cwd batch, and run filtering', t => {
  const box = sandbox(t);
  const runId = 'abc123';
  const sibling = `${box.cwd}-elsewhere`;
  mockHc(box, { terminals: [
    { address: 't1', state: 'live', pid: 10, cwd: box.cwd, labels: { 'hc.team.run': runId, 'hj.urls': '["https://via.test:8443/path","https://via.test:8443/path"]' } },
    { address: 't2', state: 'live', pid: 20, cwd: '/other-project', labels: { 'hj.url': 'https://other.test' } },
  ] });
  mockProcesses(box, {
    ps: '11 10 app\n21 20 app\n30 1 detached\n40 1 detached\n',
    listeners: 'p11\ncnext-server\nn*:80\nn*:8443\np21\ncproxy\nn*:443\np30\ncbun\nn*:4000\np40\ncbun\nn*:4001\n',
    cwds: `p30\nfcwd\nn${box.cwd}/deep\np40\nfcwd\nn${sibling}\n`,
  });
  const cache = join(box.home, '.local/state/hc-team/tls-cache.json');
  mkdirSync(dirname(cache), { recursive: true });
  const at = Date.now();
  writeFileSync(cache, JSON.stringify({
    'v2:11:80:4:*': { at, protocol: 'http', host: 'localhost' },
    'v2:11:8443:4:*': { at, protocol: 'http', host: 'localhost' },
    'v2:30:4000:4:*': { at, protocol: 'https', host: 'localhost' },
    'v2:40:4001:4:*': { at, protocol: 'http', host: 'localhost' },
  }));
  const result = box.json(['servers']);
  assert.deepEqual(result.byTerminal.t1.map(x => x.url), ['http://localhost', 'https://via.test:8443/path']);
  assert.deepEqual(result.byTerminal.t2.map(x => x.url), ['https://other.test']);
  assert.deepEqual(result.detached, [{ url: 'https://localhost:4000', port: 4000, protocol: 'https', host: 'localhost', pid: 30, comm: 'bun', bindHost: '*', family: 4, cwd: `${box.cwd}/deep` }]);
  assert.ok(Number.isInteger(result.updatedAt));
  assert.deepEqual(box.json(['servers', '--spaces', JSON.stringify([sibling])]).detached.map(x => x.pid), [30, 40]);
  const filtered = box.json(['servers', '--run', runId]);
  assert.deepEqual(Object.keys(filtered.byTerminal), ['t1']);
  // --run includes project-scoped detached listeners (under box.cwd) while excluding out-of-project siblings.
  assert.deepEqual(filtered.detached.map(x => x.pid), [30]);
  const cwdCalls = readLog(box.log).filter(x => x.args[0] === 'lsof' && x.args[1] === '-a');
  assert.equal(cwdCalls.length, 3);
  assert.equal(cwdCalls[0].args.at(-2), '30,40');
});

test('parent PO send infers run and sender, blocks impersonation, and gives 3-way self-correcting errors', t => {
  const box = sandbox(t);
  box.save(preset({
    roles: [
      role('dev', { title: 'Developer', scalable: true, owns: ['src/**'] }),
      role('designer', { title: 'Designer', default: false, readOnly: true }),
    ],
  }));
  mockHc(box, { trackRuns: true });
  const launched = box.json(['launch', 'example', '--parent', 'tpo', '--roles', 'dev=2', '--notify-parent']);
  const runId = launched.runId;
  // Notify-parent includes active roles, available preset roles, and 4-step PO dispatch protocol.
  const notify = readLog(box.log).findLast(x => x.args[0] === 'send' && x.args.at(-2) === 'tpo');
  assert.ok(notify);
  assert.match(notify.args.at(-1), /Active resident roles:/);
  assert.match(notify.args.at(-1), /Available preset roles to add:\n- designer: Designer · read-only/);
  assert.match(notify.args.at(-1), /PO dispatch protocol/);

  // Parent sends to active role without --run or --from.
  const poEnv = { HC_TERMINAL_ID: 'tpo' };
  const terminals = [
    { address: 'tpo', state: 'live', reported: true, status: { state: 'idle' } },
    { address: 'tother', state: 'live', reported: true, status: { state: 'idle' } },
    { address: 'tdev1', name: `${runId}-dev-1`, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'dev-1', box.cwd, 'tpo') },
    { address: 'tdev2', name: `${runId}-dev-2`, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'dev-2', box.cwd, 'tpo') },
  ];
  mockHc(box, { terminals });
  const noAcceptErr = box.command(['send', 'dev-1', 'Implement login', '--json'], { env: poEnv });
  assert.equal(noAcceptErr.status, 1);
  assert.match(JSON.parse(noAcceptErr.stdout).error.message, /--accept/);
  const sent = box.json(['send', 'dev-1', 'Implement login', '--accept', 'Login submits 200'], { env: poEnv });
  assert.equal(sent.from, 'parent');
  assert.equal(sent.to, 'dev-1');
  assert.equal(sent.slice, 'S1');
  assert.equal(sent.sent, true);
  const sendLog = readLog(box.log);
  assert.match(sendLog.findLast(x => x.args[0] === 'send').args.at(-1), /^\[parent\/handoff S1\] Implement login \| accept: Login submits 200 \| When done: hc-team ready S1 /);
  // Parent send never overwrites hc.team.last on the parent terminal, and labels target with hc.team.task.
  assert.equal(sendLog.some(x => x.args[0] === 'label' && x.args[1] === 'tpo'), false);
  assert.ok(sendLog.some(x => x.args[0] === 'label' && x.args[1] === 'tdev1' && x.args[2] === 'hc.team.task=parent|handoff|S1: Implement login'));

  // Impersonation blocked both ways.
  assert.equal(box.command(['send', 'dev-1', 'Spoof', '--run', runId, '--from', 'parent', '--json'], { env: { HC_TERMINAL_ID: 'tother' } }).status, 1);
  assert.equal(box.command(['send', 'dev-2', 'Spoof', '--run', runId, '--from', 'dev-1', '--json'], { env: poEnv }).status, 1);
  assert.equal(box.command(['send', 'parent', 'Loop', '--run', runId, '--json'], { env: poEnv }).status, 1);

  // Self-correcting error branch 1: scaled instances running.
  const scaledErr = box.command(['send', 'dev', 'Pick one', '--json'], { env: poEnv });
  assert.equal(scaledErr.status, 1);
  assert.match(JSON.parse(scaledErr.stdout).error.message, /scaled instances \(dev-1, dev-2\)/);

  // Self-correcting error branch 2: unlaunched preset role -> suggests hc-team launch --run.
  const unlaunchedErr = box.command(['send', 'designer', 'Audit UI', '--json'], { env: poEnv });
  assert.equal(unlaunchedErr.status, 1);
  assert.match(JSON.parse(unlaunchedErr.stdout).error.message, new RegExp(`hc-team launch example --run ${runId} --roles designer`));

  // Self-correcting error branch 3: out-of-preset role -> suggests hc-team spawn.
  const unknownErr = box.command(['send', 'secops', 'Check CSP', '--json'], { env: poEnv });
  assert.equal(unknownErr.status, 1);
  assert.match(JSON.parse(unknownErr.stdout).error.message, new RegExp(`hc-team spawn --run ${runId} --id secops`));

  // Parent status includes availableRoles, latestIncoming, and PO dispatch hints in text output.
  const [st] = box.json(['status'], { env: poEnv });
  assert.equal(st.runId, runId);
  assert.deepEqual(st.availableRoles.map(r => r.id), ['designer']);
  assert.equal(st.roles.find(r => r.id === 'dev-1').latestIncoming?.summary, 'Implement login');
  const poStatusText = box.run(['status'], { env: poEnv }).stdout;
  assert.match(poStatusText, /available \(.*\): designer/);
  assert.match(poStatusText, /PO dispatch \(.*\):/);
});

test('hc-team spawn adds ad-hoc resident roles into a run, blocks preset bypass, and integrates with send/status/stop', t => {
  const box = sandbox(t);
  box.run(['routes', 'save', '--json', JSON.stringify(routeTable({ implement: { command: ['node'] }, investigate: { command: ['node', '--trace'] } }))]);
  box.save(preset({ roles: [role('dev', { route: 'implement' }), role('reviewer', { route: 'investigate', default: false, readOnly: true })] }));
  mockHc(box, { trackRuns: true });
  const launched = box.json(['launch', 'example', '--parent', 'tpo', '--roles', 'dev']);
  const runId = launched.runId;
  const poEnv = { HC_TERMINAL_ID: 'tpo' };

  const baseTerminals = [
    { address: 'tpo', state: 'live', reported: true, status: { state: 'idle' } },
    { address: 'tdev', name: `${runId}-dev`, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'dev', box.cwd, 'tpo') },
  ];
  mockHc(box, { terminals: baseTerminals });

  // Bypassing step 3 (preset role) is rejected with exact launch --run hint.
  const bypass = box.command(['spawn', '--id', 'reviewer', '--agent', 'investigate', '--task', 'Review diff', '--json'], { env: poEnv });
  assert.equal(bypass.status, 1);
  assert.match(JSON.parse(bypass.stdout).error.message, new RegExp(`hc-team launch example --run ${runId} --roles reviewer`));

  // Unknown route lists valid route names.
  const badRoute = box.command(['spawn', '--id', 'dba', '--agent', 'nonexistent', '--task', 'Check indexes', '--json'], { env: poEnv });
  assert.equal(badRoute.status, 1);
  assert.match(JSON.parse(badRoute.stdout).error.message, /available routes: implement, investigate/);

  // Valid ad-hoc spawn succeeds, infers runId from parent, attaches to parent without --outlive-parent, and records adhoc in snapshot.
  const spawned = box.json(['spawn', '--id', 'dba', '--title', 'DB Specialist', '--agent', 'investigate', '--task', 'Audit query plans', '--read-only', '--owns', 'db/**'], { env: poEnv });
  assert.equal(spawned.runId, runId);
  assert.equal(spawned.role.id, 'dba');
  assert.equal(spawned.role.sent, true);
  assert.equal(spawned.role.adhoc, true);
  const brief = readFileSync(spawned.role.briefPath, 'utf8');
  assert.match(brief, /## Lifecycle\nResident teammate for run/);
  assert.match(brief, /Read-only/);
  assert.match(brief, /db\/\*\*/);

  // Spawned ad-hoc role works with parent send, status (excluded from availableRoles), and stop.
  mockHc(box, { terminals: [
    ...baseTerminals,
    { address: 'tdba', name: `${runId}-dba`, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'dba', box.cwd, 'tpo') },
  ] });
  const msg = box.json(['send', 'dba', 'Also check migrations'], { env: poEnv });
  assert.equal(msg.sent, true);
  assert.equal(msg.from, 'parent');
  const [st] = box.json(['status'], { env: poEnv });
  assert.ok(st.roles.some(r => r.id === 'dba' && r.adhoc === true));
  assert.deepEqual(st.availableRoles.map(r => r.id), ['reviewer']);
  const stopped = box.json(['stop', runId]);
  assert.deepEqual(stopped.stopped.sort(), ['tdba', 'tdev']);

  // Calling launch --run --notify-parent from the parent itself skips self-notification.
  mockHc(box, { terminals: baseTerminals });
  const selfAdd = box.json(['launch', 'example', '--run', runId, '--roles', 'reviewer', '--task', 'Review PR', '--notify-parent'], { env: poEnv });
  assert.equal(selfAdd.parentNotified, undefined);
});

test('1~N scalable role starts 1 resident by default, exposes scalableRoles, auto-assigns next ordinal on --run, and blocks dev/dev-1 collision', t => {
  const box = sandbox(t);
  box.save(preset({
    roles: [
      role('dev', { title: 'Developer', default: true, scalable: true }),
      role('reviewer', { title: 'Reviewer', default: false, readOnly: true }),
    ],
  }));
  mockHc(box, { trackRuns: true });
  // Default launch starts bare `dev` (ordinal 1) for a 1~N role.
  const launched = box.json(['launch', 'example', '--parent', 'tpo', '--notify-parent']);
  const runId = launched.runId;
  assert.deepEqual(launched.roles.map(r => r.id), ['dev']);
  const notify = readLog(box.log).findLast(x => x.args[0] === 'send' && x.args.at(-2) === 'tpo');
  assert.match(notify.args.at(-1), /Scale-out available \(1~N \/ 0~N\): dev \(1\/8, next dev-2\)/);

  const poEnv = { HC_TERMINAL_ID: 'tpo' };
  mockHc(box, { terminals: [
    { address: 'tpo', state: 'live', reported: true, status: { state: 'idle' } },
    { address: 'tdev', name: `${runId}-dev`, state: 'live', status: { state: 'working' }, labels: launchLabels(runId, 'dev', box.cwd, 'tpo') },
  ] });
  const [st] = box.json(['status'], { env: poEnv });
  assert.deepEqual(st.availableRoles.map(r => r.id), ['reviewer']);
  assert.equal(st.scalableRoles.length, 1);
  assert.deepEqual(st.scalableRoles[0], {
    role: 'dev', live: ['dev'], next: 'dev-2', remaining: 7,
    command: `hc-team launch example --run ${runId} --roles dev --task "<task>" --json`,
  });
  assert.match(box.run(['status'], { env: poEnv }).stdout, /scale-out \(.*\): dev \(1\/8 -> dev-2\)/);

  // Explicit dev-1 is rejected while bare dev (ordinal 1) is live.
  const collision = box.command(['launch', 'example', '--run', runId, '--roles', 'dev-1', '--json'], { env: poEnv });
  assert.equal(collision.status, 1);
  assert.match(JSON.parse(collision.stdout).error.message, /already live as ordinal 1/);

  // Bare --roles dev on existing run auto-allocates dev-2 (and respects finished dev-2 -> dev-3).
  const scaled = box.json(['launch', 'example', '--run', runId, '--roles', 'dev', '--task', 'Parallel feature'], { env: poEnv });
  assert.deepEqual(scaled.roles.map(r => r.id), ['dev-2']);
  assert.equal(scaled.roles[0].sent, true);

  mockHc(box, { terminals: [
    { address: 'tpo', state: 'live', reported: true, status: { state: 'idle' } },
    { address: 'tdev', name: `${runId}-dev`, state: 'live', labels: launchLabels(runId, 'dev', box.cwd, 'tpo') },
    { address: 'tdev2', name: `${runId}-dev-2`, state: 'finished', labels: launchLabels(runId, 'dev-2', box.cwd, 'tpo') },
  ] });
  const scaledAfterFinished = box.json(['launch', 'example', '--run', runId, '--roles', 'dev', '--task', 'Next feature'], { env: poEnv });
  assert.deepEqual(scaledAfterFinished.roles.map(r => r.id), ['dev-3']);
});

test('async slice pipeline: queues S2, captures clean git diff + preview URL, fans out to verify roles, settles atomically, and loops r2', async t => {
  const box = sandbox(t);
  const repo = join(box.cwd, 'repo');
  mkdirSync(repo, { recursive: true });
  execFileSync('git', ['init', '-q', repo]);
  execFileSync('git', ['-C', repo, 'config', 'user.email', 'test@example.com']);
  execFileSync('git', ['-C', repo, 'config', 'user.name', 'Test']);
  writeFileSync(join(repo, 'index.html'), '<h1>Home</h1>\n');
  writeFileSync(join(repo, 'unrelated.txt'), 'original\n');
  execFileSync('git', ['-C', repo, 'add', '.']);
  execFileSync('git', ['-C', repo, 'commit', '-q', '-m', 'init']);
  // Pre-existing unrelated dirty edit should be automatically excluded from slice diff.
  writeFileSync(join(repo, 'unrelated.txt'), 'dirty before slice\n');

  box.save(preset({
    preview: { url: 'http://localhost:4321' },
    roles: [
      role('dev', { title: 'Developer', default: true }),
      role('qa', { title: 'QA', default: true, readOnly: true, verify: true }),
      role('perf', { title: 'Perf', default: true, readOnly: true, verify: true }),
      role('reviewer', { title: 'Reviewer', default: true, readOnly: true, verify: true }),
      role('advisor', { title: 'Advisor', default: true, readOnly: true }),
    ],
  }));
  mockHc(box, { trackRuns: true });
  const launched = box.json(['launch', 'example', '--cwd', repo, '--parent', 'tpo', '--notify-parent']);
  const runId = launched.runId;
  assert.ok(existsSync(launched.poGuide));
  assert.match(readFileSync(launched.poGuide, 'utf8'), /hc-team send dev/);
  assert.match(launched.next, /hc-team send dev/);

  // Verify brief injects async slice workflow for writer and async verification workflow for verify roles only.
  const devBrief = readFileSync(launched.roles.find(r => r.id === 'dev').briefPath, 'utf8');
  const qaBrief = readFileSync(launched.roles.find(r => r.id === 'qa').briefPath, 'utf8');
  const advisorBrief = readFileSync(launched.roles.find(r => r.id === 'advisor').briefPath, 'utf8');
  assert.match(devBrief, /## Async slice workflow/);
  assert.match(qaBrief, /## Async verification workflow/);
  assert.doesNotMatch(advisorBrief, /## Async verification workflow/);

  const terminals = [
    { address: 'tpo', state: 'live', reported: true, status: { state: 'idle' } },
    { address: 'tdev', name: `${runId}-dev`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'dev', repo, 'tpo') },
    { address: 'tqa', name: `${runId}-qa`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'qa', repo, 'tpo') },
    { address: 'tperf', name: `${runId}-perf`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'perf', repo, 'tpo') },
    { address: 'trev', name: `${runId}-reviewer`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'reviewer', repo, 'tpo') },
    { address: 'tadv', name: `${runId}-advisor`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'advisor', repo, 'tpo') },
  ];
  mockHc(box, { terminals });
  const poEnv = { HC_TERMINAL_ID: 'tpo' };
  const devEnv = { HC_TERMINAL_ID: 'tdev' };

  // PO sends S1 and S2 back-to-back: S1 delivers immediately, S2 queues behind S1 without pasting into tdev.
  const s1 = box.json(['send', 'dev', 'Add Hello S1 banner', '--accept', 'GET / includes Hello S1'], { env: poEnv });
  assert.equal(s1.slice, 'S1');
  assert.equal(s1.sent, true);
  assert.ok(s1.tree?.startsWith('git:'));
  const s2 = box.json(['send', 'dev', 'Add /about page', '--accept', 'GET /about includes About S2'], { env: poEnv });
  assert.equal(s2.slice, 'S2');
  assert.equal(s2.sent, false);
  assert.equal(s2.queued, true);
  assert.equal(s2.queuedBehind, 'S1');

  // Dev implements S1 (modifying index.html + creating a new untracked file) and runs ready S1.
  writeFileSync(join(repo, 'index.html'), '<div id="banner">Hello S1</div>\n<h1>Home</h1>\n');
  writeFileSync(join(repo, 'banner.css'), '#banner { color: blue; }\n');
  const readyRes = box.json(['ready', 'S1', 'Open / and verify banner'], { env: devEnv });
  assert.equal(readyRes.slice, 'S1');
  assert.equal(readyRes.round, 1);
  assert.equal(readyRes.url, 'http://localhost:4321');
  assert.deepEqual(readyRes.verifiers.map(v => v.id), ['perf', 'qa', 'reviewer']);
  assert.equal(readyRes.parentNotified, true);
  assert.deepEqual(readyRes.nextSlice, { slice: 'S2', summary: 'Add /about page', accept: 'GET /about includes About S2' });
  const diffText = readFileSync(readyRes.diff, 'utf8');
  assert.match(diffText, /Hello S1/);
  assert.match(diffText, /banner\.css/);
  assert.doesNotMatch(diffText, /unrelated\.txt/);

  // Non-verify advisor was NOT fanned out to; parent got exactly 1 ready notification.
  const logAfterReady = readLog(box.log).filter(x => x.args[0] === 'send');
  assert.equal(logAfterReady.some(x => x.args.at(-2) === 'tadv'), false);
  const parentReadyMsg = logAfterReady.findLast(x => x.args.at(-2) === 'tpo')?.args.at(-1);
  assert.match(parentReadyMsg, /^\[S1 r1 ready\] preview: http:\/\/localhost:4321/);

  // Verifiers reply concurrently; settled notification fires exactly once when all 3 finish.
  const [v1, v2, v3] = await Promise.all([
    box.commandAsync(['send', 'dev', 'Banner OK', '--slice', 'S1', '--verdict', 'pass', '--json'], { HC_TERMINAL_ID: 'tqa' }),
    box.commandAsync(['send', 'dev', 'TTFB 12ms', '--slice', 'S1', '--verdict', 'pass', '--json'], { HC_TERMINAL_ID: 'tperf' }),
    box.commandAsync(['send', 'dev', 'Missing aria-label', '--slice', 'S1', '--verdict', 'fail', '--json'], { HC_TERMINAL_ID: 'trev' }),
  ]);
  for (const r of [v1, v2, v3]) assert.equal(r.status, 0, r.stderr + r.stdout);
  const settledEvents = readLog(join(launched.runDir, 'events.jsonl')).filter(e => e.settled === true);
  assert.equal(settledEvents.length, 1);
  assert.deepEqual(settledEvents[0].verdicts, { perf: 'pass', qa: 'pass', reviewer: 'fail' });

  // Dev fixes S1 and re-readies S1 -> round 2 with incremental diff.
  writeFileSync(join(repo, 'index.html'), '<div id="banner" aria-label="Notice">Hello S1</div>\n<h1>Home</h1>\n');
  const r2 = box.json(['ready', 'S1', 'Added aria-label to banner'], { env: devEnv });
  assert.equal(r2.round, 2);
  assert.equal(r2.nextSlice, null);
  const r2Diff = readFileSync(r2.diff, 'utf8');
  assert.match(r2Diff, /aria-label="Notice"/);
  assert.doesNotMatch(r2Diff, /banner\.css/);

  // Status derives slice board cleanly in JSON and text.
  const [st] = box.json(['status', runId], { env: poEnv });
  assert.deepEqual(st.slices.map(s => [s.id, s.state, s.round]), [['S1', 'ready', 2], ['S2', 'active', 0]]);
  assert.match(box.run(['status', runId], { env: poEnv }).stdout, /slices \(.*\): S1 r2 ready/);

  // No role reviews or continues the advisor, so its result closes on delivery to the parent agent
  // instead of waiting on a verdict nobody can give.
  const advice = join(launched.runDir, 'advice.md');
  writeFileSync(advice, '# Advice\n');
  const advReady = box.json(['ready', 'S3', 'Advice written', '--artifact', advice], { env: { HC_TERMINAL_ID: 'tadv' } });
  assert.deepEqual(advReady.verifiers, []);
  assert.equal(advReady.parentNotified, true);
  assert.match(readLog(box.log).findLast(x => x.args[0] === 'send' && x.args.at(-2) === 'tpo').args.at(-1), /^\[S3 r1 ready\].*delivered to you: Advice written; S3 closed\. Next stage: split it into slices for dev with `hc-team send dev "<slice goal>" --accept "<observable check>" --upstream S3 --run \w+`\.$/);
  const phases = Object.fromEntries(deriveSlices(readLog(join(launched.runDir, 'events.jsonl'))).map(s => [s.id, s.phase]));
  assert.equal(phases.S3, 'done');

  // A writer whose reviewers are all gone still waits: the parent is told which role to bring back.
  mockHc(box, { terminals: terminals.filter(t => !['tqa', 'tperf', 'trev'].includes(t.address)) });
  writeFileSync(join(repo, 'index.html'), '<div id="banner" aria-label="Notice">Hello S1</div>\n<h1>Home page</h1>\n');
  const lone = box.json(['ready', 'S1', 'Reworded heading'], { env: devEnv });
  assert.deepEqual(lone.verifiers, []);
  assert.match(readLog(box.log).findLast(x => x.args[0] === 'send' && x.args.at(-2) === 'tpo').args.at(-1), /reviewer not live \(qa, perf, reviewer\) → review it yourself or hc-team launch example /);
  assert.equal(deriveSlices(readLog(join(launched.runDir, 'events.jsonl'))).find(s => s.id === 'S1').phase, 'needs-human');
});

test('deliver retries Enter via hc keys when TUI prompt sits unsubmitted, and skips retry when empty or working', t => {
  const box = sandbox(t);
  const runId = 'ret123';
  const dir = join(box.home, '.local/state/hc-team/runs', runId);
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, 'preset.json'), JSON.stringify(preset({ roles: [role('dev'), role('qa', { readOnly: true })] })));
  const terminals = [
    { address: 't1', name: `${runId}-dev`, state: 'live', labels: launchLabels(runId, 'dev', box.cwd) },
    { address: 't2', name: `${runId}-qa`, state: 'live', labels: launchLabels(runId, 'qa', box.cwd) },
  ];
  mockHc(box, {
    terminals,
    notStarted: ['t2'],
    readText: { t2: ['❯ [handoff] Check login flow', '✻ Working… (esc to interrupt)'] },
  });
  const res = box.json(['send', 'qa', 'Check login flow', '--kind', 'handoff'], { env: { HC_TERMINAL_ID: 't1' } });
  assert.equal(res.started, true);
  assert.equal(res.reason, null);
  assert.ok(readLog(box.log).some(x => x.args[0] === 'keys' && x.args[1] === 't2' && x.args[2] === 'Enter'));

  // When screen already shows working state, never send Enter.
  mockHc(box, {
    terminals,
    notStarted: ['t2'],
    readText: { t2: '❯ [handoff] Check again\n✻ Thinking… (esc to interrupt)' },
  });
  const beforeKeys = readLog(box.log).filter(x => x.args[0] === 'keys').length;
  const res2 = box.json(['send', 'qa', 'Check again', '--kind', 'handoff'], { env: { HC_TERMINAL_ID: 't1' } });
  assert.equal(res2.started, false);
  assert.equal(readLog(box.log).filter(x => x.args[0] === 'keys').length, beforeKeys);
});

test('parseDiffNumstat, deriveSlices, and formatSliceLine handle edge cases cleanly', () => {
  assert.deepEqual(parseDiffNumstat('12\t3\tsrc/a.js\n-\t-\timg.png\n'), {
    files: 2, insertions: 12, deletions: 3, summary: '2 files, +12/-3', large: false,
  });
  assert.equal(parseDiffNumstat('301\t0\tbig.js\n').large, true);
  const slices = deriveSlices([
    { ts: '2026-11-27T00:00:00Z', from: 'parent', to: 'dev', kind: 'handoff', slice: 'S1', summary: 'Banner', accept: 'Shows S1' },
    { ts: '2026-11-27T00:00:01Z', from: 'parent', to: 'dev', kind: 'handoff', slice: 'S2', summary: 'About', accept: 'Shows S2', queued: true },
    { ts: '2026-11-27T00:00:10Z', from: 'dev', to: 'qa', kind: 'ready', slice: 'S1', round: 1, url: 'http://localhost:3000', diff: '/d/r1.diff', stat: '1 file, +5/-0' },
    { ts: '2026-11-27T00:00:10Z', from: 'dev', to: 'reviewer', kind: 'ready', slice: 'S1', round: 1, url: 'http://localhost:3000', diff: '/d/r1.diff', stat: '1 file, +5/-0' },
    { ts: '2026-11-27T00:00:15Z', from: 'qa', to: 'dev', kind: 'review', slice: 'S1', round: 1, verdict: 'pass', summary: 'OK' },
  ]);
  assert.equal(formatSliceLine(slices[0]), 'S1 r1 ready · qa ✓ · reviewer … · http://localhost:3000');
  assert.equal(formatSliceLine(slices[1]), 'S2 queued (dev)');
});

test('cross-preset role catalog and spawn --from import roles into the same async slice/ready/verify workflow', t => {
  const box = sandbox(t);
  const repo = join(box.cwd, 'repo');
  mkdirSync(repo, { recursive: true });
  execFileSync('git', ['init', '-q', repo]);
  execFileSync('git', ['-C', repo, 'config', 'user.email', 'test@example.com']);
  execFileSync('git', ['-C', repo, 'config', 'user.name', 'Test']);
  writeFileSync(join(repo, 'index.html'), '<h1>Home</h1>\n');
  execFileSync('git', ['-C', repo, 'add', '.']);
  execFileSync('git', ['-C', repo, 'commit', '-q', '-m', 'init']);

  box.run(['routes', 'save', '--json', JSON.stringify(routeTable({
    implement: { command: ['node'] },
    review: { command: ['node', '--check'] },
  }))]);
  box.save(preset({
    id: 'web-squad',
    po: 'Relay live user questions to dev.',
    preview: { url: 'http://localhost:4500' },
    roles: [
      role('dev', { title: 'Frontend Dev', route: 'implement' }),
      role('reviewer', { title: 'Code Reviewer', route: 'review', readOnly: true, verify: true }),
    ],
  }));
  box.save(preset({
    id: 'perf-lab',
    name: 'Perf Lab',
    roles: [
      role('perf-auditor', {
        title: 'Perf Auditor', route: 'review', readOnly: true, verify: true,
        skills: ['web-perf'], tools: ['curl -w'], instructions: 'Measure TTFB and payload size.',
      }),
      role('reviewer', { title: 'Perf Code Reviewer', route: 'review', readOnly: true, verify: true }),
    ],
  }));
  box.save(preset({
    id: 'backend-squad',
    name: 'Backend Squad',
    roles: [
      role('api-dev', { title: 'API Developer', route: 'implement', instructions: 'Build API endpoints.' }),
    ],
  }));

  // `hc-team roles` enumerates every role across all presets.
  const catalog = box.json(['roles', '--cwd', repo]);
  assert.deepEqual(catalog.roles.map(r => r.ref).sort(), [
    'backend-squad.api-dev', 'perf-lab.perf-auditor', 'perf-lab.reviewer', 'web-squad.dev', 'web-squad.reviewer',
  ]);

  mockHc(box, { trackRuns: true });
  const launched = box.json(['launch', 'web-squad', '--cwd', repo, '--parent', 'tpo', '--notify-parent']);
  const runId = launched.runId;
  const poEnv = { HC_TERMINAL_ID: 'tpo' };

  // PO.md and --notify-parent both surface other-preset roles with exact spawn --from commands.
  const poMd = readFileSync(launched.poGuide, 'utf8');
  assert.match(poMd, /perf-lab\.perf-auditor/);
  assert.match(poMd, /backend-squad\.api-dev/);
  assert.match(poMd, /## Preset PO protocol\nRelay live user questions to dev\./);
  const notify = readLog(box.log).findLast(x => x.args[0] === 'send' && x.args.at(-2) === 'tpo');
  assert.match(notify.args.at(-1), /Preset PO protocol: Relay live user questions to dev\./);
  assert.match(notify.args.at(-1), /Roles in other presets/);
  assert.match(notify.args.at(-1), /perf-lab\.perf-auditor/);

  const baseTerminals = [
    { address: 'tpo', state: 'live', reported: true, status: { state: 'idle' } },
    { address: 'tdev', name: `${runId}-dev`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'dev', repo, 'tpo') },
    { address: 'treviewer', name: `${runId}-reviewer`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'reviewer', repo, 'tpo') },
  ];
  mockHc(box, { terminals: baseTerminals });

  // status surfaces otherPresetRoles in JSON and parent text output.
  const [st] = box.json(['status', runId], { env: poEnv });
  assert.ok(st.otherPresetRoles.some(r => r.ref === 'perf-lab.perf-auditor' && r.verify === true && !r.idConflict));
  assert.ok(st.otherPresetRoles.some(r => r.ref === 'perf-lab.reviewer' && r.idConflict === true));
  assert.match(box.run(['status', runId], { env: poEnv }).stdout, /other presets \(.*\):.*perf-lab\.perf-auditor/);

  // Sending directly to an unimported cross-preset role suggests the exact spawn --from command.
  const crossErr = box.command(['send', 'perf-auditor', 'Audit TTFB', '--json'], { env: poEnv });
  assert.equal(crossErr.status, 1);
  assert.match(JSON.parse(crossErr.stdout).error.message, new RegExp(`hc-team spawn --run ${runId} --from perf-lab\\.perf-auditor`));

  // Refuses same-preset --from and colliding role IDs without --id.
  const samePresetErr = box.command(['spawn', '--from', 'web-squad.reviewer', '--json'], { env: poEnv });
  assert.equal(samePresetErr.status, 1);
  assert.match(JSON.parse(samePresetErr.stdout).error.message, /hc-team launch web-squad/);
  const collideErr = box.command(['spawn', '--from', 'perf-lab.reviewer', '--json'], { env: poEnv });
  assert.equal(collideErr.status, 1);
  assert.match(JSON.parse(collideErr.stdout).error.message, /--id <uniqueId>/);

  // Import perf-lab.perf-auditor on standby (no --task needed), preserving verify/skills/tools/overlay links.
  const imported = box.json(['spawn', '--from', 'perf-lab.perf-auditor'], { env: poEnv });
  assert.equal(imported.role.id, 'perf-auditor');
  assert.equal(imported.role.verify, true);
  assert.equal(imported.role.readOnly, true);
  assert.equal(imported.role.sourcePreset, 'perf-lab');
  assert.equal(imported.role.sent, true);
  const importedBrief = readFileSync(imported.role.briefPath, 'utf8');
  assert.match(importedBrief, /## Async verification workflow/);
  assert.match(importedBrief, /curl -w/);
  assert.match(importedBrief, /docs\/agent-presets\/perf-lab\/roles\/perf-auditor\.md/);

  // Now ready S1 automatically fans out in parallel to BOTH reviewer AND imported perf-auditor!
  mockHc(box, { terminals: [
    ...baseTerminals,
    { address: 'tperf-auditor', name: `${runId}-perf-auditor`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'perf-auditor', repo, 'tpo') },
  ] });
  const s1 = box.json(['send', 'dev', 'Add banner', '--accept', 'Banner renders'], { env: poEnv });
  assert.equal(s1.slice, 'S1');
  writeFileSync(join(repo, 'index.html'), '<div id="banner">Hi</div>\n<h1>Home</h1>\n');
  const readyRes = box.json(['ready', 'S1', 'Check /'], { env: { HC_TERMINAL_ID: 'tdev' } });
  assert.deepEqual(readyRes.verifiers.map(v => v.id), ['perf-auditor', 'reviewer']);

  // Imported verifier sends --verdict pass without talksTo stderr warning and settles S1 cleanly.
  const r1 = box.run(['send', 'dev', 'Diff OK', '--slice', 'S1', '--verdict', 'pass', '--json'], { env: { HC_TERMINAL_ID: 'treviewer' } });
  const r2 = box.run(['send', 'dev', 'TTFB 4ms', '--slice', 'S1', '--verdict', 'pass', '--json'], { env: { HC_TERMINAL_ID: 'tperf-auditor' } });
  assert.equal(r2.stderr.trim(), '');
  assert.equal(JSON.parse(r2.stdout).settled, 'perf-auditor ✓ · reviewer ✓');
});

test('waitForRole waits out transient Signing in... blocked status and excludes failed roles from Active list', t => {
  const box = sandbox(t);
  box.save(preset({ roles: [role('motion-dev'), role('broken')] }));
  mockHc(box, {
    trackRuns: true,
    blockedOnceDuringWait: ['tmotion-dev'],
    exitDuringWait: ['tbroken'],
    readText: { 'tmotion-dev': 'Welcome to the Antigravity CLI.\n⣷  Signing in...' },
  });
  const launched = box.json(['launch', 'example', '--parent', 'tpo', '--notify-parent']);
  assert.equal(launched.roles.find(r => r.id === 'motion-dev').sent, true);
  assert.equal(launched.roles.find(r => r.id === 'broken').sent, false);
  const notify = readLog(box.log).findLast(x => x.args[0] === 'send' && x.args.at(-2) === 'tpo').args.at(-1);
  assert.match(notify, /Active resident roles:\n- motion-dev \(tmotion-dev\)/);
  assert.doesNotMatch(notify, /Active resident roles:[\s\S]*- broken \(tbroken\)[\s\S]*Unavailable:/);
  assert.match(notify, /Unavailable:\n- broken: failed/);
});

test('multi-stage async pipeline: DAG validation, artifact snapshots, gated takeover, R1/R2 termination, cross-preset effAfter, and parity fixture', async t => {
  const { deriveSlices, findAfterCycle, describePresetFlow } = await import(new URL('../skills/hc-team/scripts/hc-team.mjs', import.meta.url));
  const box = sandbox(t);
  const repo = join(box.cwd, 'repo');
  mkdirSync(repo, { recursive: true });
  execFileSync('git', ['init', '-q'], { cwd: repo });
  execFileSync('git', ['config', 'user.email', 'test@example.com'], { cwd: repo });
  execFileSync('git', ['config', 'user.name', 'Test'], { cwd: repo });
  writeFileSync(join(repo, 'app.js'), 'export const v = 1;\n');
  execFileSync('git', ['add', '.'], { cwd: repo });
  execFileSync('git', ['commit', '-q', '-m', 'init'], { cwd: repo });

  // 1. Static validation rejects self-ref, verify upstream, unknown role, and non-verify cycles.
  const badCycle = preset({
    id: 'bad-cycle',
    roles: [
      role('a', { after: ['b'] }),
      role('b', { after: ['a'] }),
    ],
  });
  assert.deepEqual(findAfterCycle(badCycle.roles), ['a', 'b', 'a']);
  const saveCycle = box.command(['preset', 'save', '--json', JSON.stringify(badCycle)]);
  assert.equal(saveCycle.status, 1);
  assert.match(saveCycle.stdout, /Circular after dependency: a -> b -> a/);

  const badVerifyUp = preset({
    id: 'bad-verify-up',
    roles: [
      role('critic', { readOnly: true, verify: true }),
      role('builder', { after: ['critic'] }),
    ],
  });
  const saveVerifyUp = box.command(['preset', 'save', '--json', JSON.stringify(badVerifyUp)]);
  assert.equal(saveVerifyUp.status, 1);
  assert.match(saveVerifyUp.stdout, /verify role/);

  // 2. Save valid arch-plan-review + cross-preset web-feature-squad.
  const archPreset = preset({
    id: 'arch-plan-review',
    name: 'Plan -> Build -> Review',
    roles: [
      role('architect', { title: 'Architect', readOnly: true }),
      role('builder', { title: 'Builder', after: ['architect'] }),
      role('critic', { title: 'Critic', readOnly: true, verify: true, after: ['architect', 'builder'] }),
    ],
  });
  assert.deepEqual(describePresetFlow(archPreset.roles), {
    chains: ['architect [critic] ✓→ builder [critic]'],
    loose: [],
    reporters: [],
  });
  box.save(archPreset);
  box.save(preset({
    id: 'web-feature-squad',
    name: 'Web Squad',
    roles: [
      role('dev', { title: 'Dev' }),
      role('web-qa', { title: 'Web QA', readOnly: true, verify: true, after: ['dev'] }),
    ],
  }));

  mockHc(box, { trackRuns: true });
  const launched = box.json(['launch', 'arch-plan-review', '--cwd', repo, '--parent', 'tpo', '--notify-parent']);
  const runId = launched.runId;
  const runDir = launched.runDir;
  const poMd = readFileSync(launched.poGuide, 'utf8');
  assert.match(poMd, /architect \[critic\] ✓→ builder \[critic\]/);

  const baseTerminals = [
    { address: 'tpo', state: 'live', reported: true, status: { state: 'idle' } },
    { address: 'tarch', name: `${runId}-architect`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'architect', repo, 'tpo') },
    { address: 'tbuild', name: `${runId}-builder`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'builder', repo, 'tpo') },
    { address: 'tcritic', name: `${runId}-critic`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'critic', repo, 'tpo') },
  ];
  mockHc(box, { terminals: baseTerminals });
  const poEnv = { HC_TERMINAL_ID: 'tpo' };
  const archEnv = { HC_TERMINAL_ID: 'tarch' };
  const buildEnv = { HC_TERMINAL_ID: 'tbuild' };
  const criticEnv = { HC_TERMINAL_ID: 'tcritic' };

  // Step 1: PO sends S1 (active) and S2 (queued) to readOnly architect with --accept.
  const s1 = box.json(['send', 'architect', 'Plan login', '--accept', 'Login plan covers auth'], { env: poEnv });
  assert.equal(s1.slice, 'S1');
  assert.equal(s1.queued, undefined);
  const s2 = box.json(['send', 'architect', 'Plan logout', '--accept', 'Logout clears cookie'], { env: poEnv });
  assert.equal(s2.slice, 'S2');
  assert.equal(s2.queued, true);
  assert.equal(s2.queuedBehind, 'S1');

  // Step 2: architect writes plan1.md and runs ready S1 --artifact --next-accept.
  const planPath = join(runDir, 'slices', 'S1', 'plan1.md');
  mkdirSync(dirname(planPath), { recursive: true });
  writeFileSync(planPath, '# Plan v1\nAuth login flow.\n');
  // Missing --next-accept must be refused because builder takes over after architect.
  const noNextAccept = box.command(['ready', 'S1', 'Draft v1', '--artifact', planPath, '--json'], { env: archEnv });
  assert.equal(noNextAccept.status, 1);
  assert.match(noNextAccept.stdout, /--next-accept/);

  const r1Ready = box.json(['ready', 'S1', 'Draft v1', '--artifact', planPath, '--next-accept', 'npm test login'], { env: archEnv });
  assert.deepEqual(r1Ready.verifiers.map(v => v.id), ['critic']);
  assert.equal(r1Ready.spawnedSlices, undefined);
  assert.equal(r1Ready.nextSlice.slice, 'S2');
  assert.equal(readFileSync(r1Ready.artifact, 'utf8'), '# Plan v1\nAuth login flow.\n');

  // Step 3: critic fails S1 r1 -> no child spawned; architect edits original plan1.md and re-readies r2 -> r1 snapshot stays immutable.
  const failR1 = box.json(['send', 'architect', 'Add token refresh', '--slice', 'S1', '--verdict', 'fail'], { env: criticEnv });
  assert.equal(failR1.spawnedSlices, undefined);
  writeFileSync(planPath, '# Plan v2\nAuth login + refresh.\n');
  const r2Ready = box.json(['ready', 'S1', 'Added refresh', '--artifact', planPath, '--next-accept', 'npm test login'], { env: archEnv });
  assert.equal(r2Ready.round, 2);
  assert.equal(readFileSync(r1Ready.artifact, 'utf8'), '# Plan v1\nAuth login flow.\n');
  assert.equal(readFileSync(r2Ready.artifact, 'utf8'), '# Plan v2\nAuth login + refresh.\n');

  // Step 4: critic passes S1 r2 -> auto spawns S3 for builder AFTER S1 settled event, delivering r2 artifact path to tbuild.
  const passR2 = box.json(['send', 'architect', 'Plan approved', '--slice', 'S1', '--verdict', 'pass'], { env: criticEnv });
  assert.deepEqual(passR2.spawnedSlices, [{ slice: 'S3', owner: 'builder', upstream: 'S1', queued: false }]);
  const eventsAfterS1 = readFileSync(join(runDir, 'events.jsonl'), 'utf8').trim().split('\n').map(l => JSON.parse(l));
  const settledIdx = eventsAfterS1.findIndex(e => e.slice === 'S1' && e.round === 2 && e.settled === true);
  const childIdx = eventsAfterS1.findIndex(e => e.slice === 'S3' && e.kind === 'handoff');
  assert.ok(settledIdx >= 0 && childIdx > settledIdx);
  assert.equal(eventsAfterS1[childIdx].upstream, 'S1');
  assert.equal(eventsAfterS1[childIdx].input, r2Ready.artifact);
  const buildDelivery = readLog(box.log).findLast(x => x.args[0] === 'send' && x.args.at(-2) === 'tbuild');
  assert.match(buildDelivery.args.at(-1), new RegExp(r2Ready.artifact.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')));

  // Step 5: architect readies S2 while builder's S3 is still active (pipelined overlap!).
  const plan2Path = join(runDir, 'slices', 'S2', 'plan2.md');
  mkdirSync(dirname(plan2Path), { recursive: true });
  writeFileSync(plan2Path, '# Logout plan\nClear session cookie.\n');
  const s2Ready = box.json(['ready', 'S2', 'Logout plan ready', '--artifact', plan2Path, '--next-accept', 'npm test logout'], { env: archEnv });
  assert.deepEqual(s2Ready.verifiers.map(v => v.id), ['critic']);

  // Step 6: builder edits code and readies S3 -> fans out to critic only (0 children); critic passes -> S3 done.
  writeFileSync(join(repo, 'app.js'), 'export const v = 2;\nexport function login() { return true; }\n');
  const s3Ready = box.json(['ready', 'S3', 'Implemented login', '--no-preview'], { env: buildEnv });
  assert.deepEqual(s3Ready.verifiers.map(v => v.id), ['critic']);
  assert.equal(s3Ready.spawnedSlices, undefined);
  const s3Pass = box.json(['send', 'builder', 'Code clean', '--slice', 'S3', '--verdict', 'pass'], { env: criticEnv });
  assert.equal(s3Pass.settled, 'critic ✓');
  const slicesAfterS3 = deriveSlices(readFileSync(join(runDir, 'events.jsonl'), 'utf8').trim().split('\n').map(l => JSON.parse(l)));
  assert.equal(slicesAfterS3.filter(s => s.upstream === 'S1' && s.owner === 'builder').length, 1);
  assert.equal(slicesAfterS3.find(s => s.id === 'S3').phase, 'done');

  // Step 7: R1 closed refusal on S1 + R2 3-round cap + PO reset on S4.
  const closedErr = box.command(['ready', 'S1', 'Edit again', '--artifact', planPath, '--next-accept', 'x', '--json'], { env: archEnv });
  assert.equal(closedErr.status, 1);
  assert.match(closedErr.stdout, /closed/);

  const s4 = box.json(['send', 'builder', 'Hard fix', '--accept', 'Edge case passes'], { env: poEnv });
  for (let r = 1; r <= 3; r++) {
    writeFileSync(join(repo, 'app.js'), `export const v = ${r + 10};\n`);
    box.json(['ready', s4.slice, `Attempt ${r}`, '--no-preview'], { env: buildEnv });
    box.json(['send', 'builder', `Fail ${r}`, '--slice', s4.slice, '--verdict', 'fail'], { env: criticEnv });
  }
  const capErr = box.command(['ready', s4.slice, 'Attempt 4', '--no-preview', '--json'], { env: buildEnv });
  assert.equal(capErr.status, 1);
  assert.match(capErr.stdout, /3-round cap/);
  // PO guidance resets round budget so Attempt 4 succeeds.
  box.json(['send', 'builder', 'Use mutex lock', '--slice', s4.slice], { env: poEnv });
  writeFileSync(join(repo, 'app.js'), 'export const v = 99;\n');
  const r4Ok = box.json(['ready', s4.slice, 'Fixed with mutex', '--no-preview'], { env: buildEnv });
  assert.equal(r4Ok.round, 4);

  // Step 8: cross-preset spawn --from web-feature-squad.web-qa (after: ['dev'] not in arch-plan-review) -> reviews builder, skips readOnly architect.
  const importedQa = box.json(['spawn', '--from', 'web-feature-squad.web-qa'], { env: poEnv });
  assert.deepEqual(importedQa.role.after, []);
  mockHc(box, {
    terminals: [
      ...baseTerminals,
      { address: 'tweb-qa', name: `${runId}-web-qa`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'web-qa', repo, 'tpo') },
    ],
  });
  const s5 = box.json(['send', 'architect', 'Plan profile', '--accept', 'Profile plan'], { env: poEnv });
  const plan5 = join(runDir, 'slices', s5.slice, 'p5.md');
  mkdirSync(dirname(plan5), { recursive: true });
  writeFileSync(plan5, '# Profile\n');
  const s5Ready = box.json(['ready', s5.slice, 'Profile plan done', '--artifact', plan5, '--next-accept', 'Profile works'], { env: archEnv });
  assert.deepEqual(s5Ready.verifiers.map(v => v.id), ['critic']);
  box.json(['send', 'builder', 'Fix', '--slice', s4.slice, '--verdict', 'pass'], { env: criticEnv });
  const s6 = box.json(['send', 'builder', 'Build footer', '--accept', 'Footer renders'], { env: poEnv });
  writeFileSync(join(repo, 'app.js'), 'export const v = 100;\n');
  const s6Ready = box.json(['ready', s6.slice, 'Footer done', '--no-preview'], { env: buildEnv });
  assert.deepEqual(s6Ready.verifiers.map(v => v.id), ['critic', 'web-qa']);

  // Shared CLI/UI parity fixture assertions.
  const fixtureEvents = readFileSync(new URL('./fixtures/pipeline-events.jsonl', import.meta.url), 'utf8')
    .trim().split('\n').map(l => JSON.parse(l));
  const derived = deriveSlices(fixtureEvents);
  const byId = Object.fromEntries(derived.map(s => [s.id, { phase: s.phase, upstream: s.upstream, verdicts: Object.fromEntries(Object.entries(s.verdicts).map(([k, v]) => [k, v.verdict])) }]));
  assert.deepEqual(byId, {
    S1: { phase: 'done', upstream: null, verdicts: { critic: 'pass' } },
    S2: { phase: 'active', upstream: null, verdicts: {} },
    S3: { phase: 'done', upstream: 'S1', verdicts: { critic: 'pass' } },
    S4: { phase: 'needs-human', upstream: null, verdicts: { critic: 'fail' } },
    S5: { phase: 'needs-human', upstream: null, verdicts: {} },
    S6: { phase: 'fixing', upstream: null, verdicts: { critic: 'fail' } },
    S7: { phase: 'queued', upstream: null, verdicts: {} },
    S8: { phase: 'reviewing', upstream: null, verdicts: {} },
  });
});

test('1:1 paired roles enforce schema, co-scaling, ordinal-matched ready/talksTo routing, briefs, and missing-partner recovery', t => {
  const box = sandbox(t);
  // Validation rejects invalid paired definitions.
  const badNoScalable = box.command(['preset', 'validate', '--json', JSON.stringify(preset({
    roles: [
      role('fixer', { scalable: true }),
      role('reviewer', { readOnly: true, verify: true, paired: true, after: ['fixer'] }),
    ],
  })), '--json']);
  assert.equal(badNoScalable.status, 1);
  assert.match(badNoScalable.stdout, /paired requires scalable: true/);

  const badTarget = box.command(['preset', 'validate', '--json', JSON.stringify(preset({
    roles: [
      role('fixer', { scalable: false }),
      role('reviewer', { readOnly: true, verify: true, scalable: true, paired: true, after: ['fixer'] }),
    ],
  })), '--json']);
  assert.equal(badTarget.status, 1);
  assert.match(badTarget.stdout, /paired target fixer must have scalable: true/);

  const badMultiAfter = box.command(['preset', 'validate', '--json', JSON.stringify(preset({
    roles: [
      role('a', { scalable: true }),
      role('b', { scalable: true }),
      role('reviewer', { readOnly: true, verify: true, scalable: true, paired: true, after: ['a', 'b'] }),
    ],
  })), '--json']);
  assert.equal(badMultiAfter.status, 1);
  assert.match(badMultiAfter.stdout, /paired requires exactly one target role in after/);

  // Valid 1:1 paired preset + shared N:1 QA role.
  const p = preset({
    id: 'paired-team',
    roles: [
      role('triage', { title: 'Triage', readOnly: true, talksTo: ['fixer', 'reviewer'] }),
      role('fixer', { title: 'Fixer', scalable: true, talksTo: ['reviewer', 'triage'] }),
      role('reviewer', { title: 'Reviewer', readOnly: true, verify: true, scalable: true, paired: true, after: ['fixer'], talksTo: ['fixer'] }),
      role('qa', { title: 'Shared QA', default: false, readOnly: true, verify: true, after: ['fixer'] }),
    ],
  });
  box.save(p);

  // Co-expansion on dry-run launch: fixer=3 auto-expands reviewer-1..3; explicit reviewer matches too; mismatch fails; --no-pair opts out.
  const dry3 = box.json(['launch', 'paired-team', '--roles', 'triage,fixer=3', '--dry-run']);
  assert.deepEqual(dry3.roles.map(r => r.id), ['triage', 'fixer-1', 'fixer-2', 'fixer-3', 'reviewer-1', 'reviewer-2', 'reviewer-3']);
  const dry3WithRev = box.json(['launch', 'paired-team', '--roles', 'triage,fixer=3,reviewer', '--dry-run']);
  assert.deepEqual(dry3WithRev.roles.map(r => r.id), ['triage', 'fixer-1', 'fixer-2', 'fixer-3', 'reviewer-1', 'reviewer-2', 'reviewer-3']);
  const dryMismatch = box.command(['launch', 'paired-team', '--roles', 'fixer=3,reviewer=2', '--dry-run', '--json']);
  assert.equal(dryMismatch.status, 1);
  assert.match(dryMismatch.stdout, /Paired role reviewer must match fixer's count \(3\)/);
  const dryNoPair = box.json(['launch', 'paired-team', '--roles', 'fixer=2', '--no-pair', '--dry-run']);
  assert.deepEqual(dryNoPair.roles.map(r => r.id), ['fixer-1', 'fixer-2']);

  // Live run: default launch starts triage + fixer + reviewer (ord 1), then --run --roles fixer adds fixer-2 + reviewer-2!
  const repo = join(box.cwd, 'repo');
  mkdirSync(repo, { recursive: true });
  execFileSync('git', ['init', '-q'], { cwd: repo });
  execFileSync('git', ['config', 'user.email', 'test@example.com'], { cwd: repo });
  execFileSync('git', ['config', 'user.name', 'Test'], { cwd: repo });
  writeFileSync(join(repo, 'app.js'), 'export const v = 1;\n');
  execFileSync('git', ['add', '.'], { cwd: repo });
  execFileSync('git', ['commit', '-q', '-m', 'init'], { cwd: repo });
  mockHc(box, { trackRuns: true });
  const launched = box.json(['launch', 'paired-team', '--cwd', repo, '--parent', 'tpo', '--notify-parent']);
  const runId = launched.runId;
  assert.deepEqual(launched.roles.map(r => r.id), ['triage', 'fixer', 'reviewer']);
  const poGuideText = readFileSync(launched.poGuide, 'utf8');
  // The workflow covers the launched roles; qa is not launched, so it is not in the flow.
  assert.match(poGuideText, /- New work → triage → you: split the result into slices for fixer with/);
  assert.match(poGuideText, /- fixer \[1:1 reviewer\]\n/);

  const poEnv = { HC_TERMINAL_ID: 'tpo' };
  const liveOrd1 = [
    { address: 'tpo', state: 'live', reported: true, status: { state: 'idle' } },
    { address: 'ttri', name: `${runId}-triage`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'triage', repo, 'tpo') },
    { address: 'tf1', name: `${runId}-fixer`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'fixer', repo, 'tpo') },
    { address: 'tr1', name: `${runId}-reviewer`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'reviewer', repo, 'tpo') },
  ];
  mockHc(box, { terminals: liveOrd1 });
  const [st1] = box.json(['status'], { env: poEnv });
  assert.equal(st1.scalableRoles.length, 1);
  assert.deepEqual(st1.scalableRoles[0].pairedRoles, ['reviewer']);
  assert.deepEqual(st1.scalableRoles[0].nextPair, ['fixer-2', 'reviewer-2']);

  // Scale-out adds fixer-2 AND reviewer-2 together with 1:1 pair briefs!
  const scaled = box.json(['launch', 'paired-team', '--run', runId, '--roles', 'fixer', '--task', 'Batch 2'], { env: poEnv });
  assert.deepEqual(scaled.roles.map(r => r.id), ['fixer-2', 'reviewer-2']);
  assert.match(readFileSync(scaled.roles[0].briefPath, 'utf8'), /Paired 1:1 with `reviewer-2`/);
  assert.match(readFileSync(scaled.roles[1].briefPath, 'utf8'), /Paired 1:1 with `fixer-2`/);

  // Strict 1:1 ready routing & talksTo boundary check.
  const live2Pairs = [
    ...liveOrd1,
    { address: 'tf2', name: `${runId}-fixer-2`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'fixer-2', repo, 'tpo') },
    { address: 'tr2', name: `${runId}-reviewer-2`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, 'reviewer-2', repo, 'tpo') },
  ];
  mockHc(box, { terminals: live2Pairs });
  const s1 = box.json(['send', 'fixer', 'Fix bug 1', '--accept', 'Bug 1 fixed'], { env: poEnv });
  const s2 = box.json(['send', 'fixer-2', 'Fix bug 2', '--accept', 'Bug 2 fixed'], { env: poEnv });
  writeFileSync(join(repo, 'a.txt'), 'fix1\n');
  const r1 = box.json(['ready', s1.slice, 'Bug 1 ready', '--no-preview'], { env: { HC_TERMINAL_ID: 'tf1' } });
  assert.deepEqual(r1.verifiers.map(v => v.id), ['reviewer'], 'ord 1 fixer routes ONLY to ord 1 reviewer');
  writeFileSync(join(repo, 'b.txt'), 'fix2\n');
  const r2 = box.json(['ready', s2.slice, 'Bug 2 ready', '--no-preview'], { env: { HC_TERMINAL_ID: 'tf2' } });
  assert.deepEqual(r2.verifiers.map(v => v.id), ['reviewer-2'], 'ord 2 fixer-2 routes ONLY to ord 2 reviewer-2');

  // talksTo: fixer-2 -> reviewer-2 has ZERO warning; fixer-2 -> reviewer (ord 1) warns about 1:1 mismatch!
  const okSend = box.command(['send', 'reviewer-2', 'Check edge case', '--kind', 'ask', '--json'], { env: { HC_TERMINAL_ID: 'tf2' } });
  assert.equal(okSend.status, 0);
  assert.equal(okSend.stderr.trim(), '');
  const wrongSend = box.command(['send', 'reviewer', 'Wrong partner', '--kind', 'ask', '--json'], { env: { HC_TERMINAL_ID: 'tf2' } });
  assert.equal(wrongSend.status, 0);
  assert.match(wrongSend.stderr, /fixer-2 is paired 1:1 with reviewer-2, not reviewer/);

  // Missing paired reviewer: if reviewer-2 dies, fixer-2 ready does NOT fall back to reviewer (ord 1).
  mockHc(box, { terminals: live2Pairs.filter(x => x.address !== 'tr2') });
  const s3 = box.json(['send', 'fixer-2', 'Fix bug 3', '--accept', 'Bug 3 fixed'], { env: poEnv });
  writeFileSync(join(repo, 'c.txt'), 'fix3\n');
  const r3 = box.json(['ready', s3.slice, 'Bug 3 ready', '--no-preview'], { env: { HC_TERMINAL_ID: 'tf2' } });
  assert.deepEqual(r3.verifiers, []);
  const parentNote = readLog(box.log).findLast(x => x.args[0] === 'send' && x.args.at(-2) === 'tpo').args.at(-1);
  assert.match(parentNote, /paired reviewer not live \(reviewer-2\)/);
  assert.match(parentNote, /--roles reviewer-2/);

  // Peer 1:1 bundle without `after` (`paired: "<bundleId>"`): validates >=2 scalable roles, co-scales, pairs send by ordinal.
  const soloBundle = validatePreset({
    schemaVersion: 1, id: 'bad-pod', name: 'Bad Pod',
    roles: [{ id: 'fe', title: 'FE', command: ['pi'], scalable: true, paired: 'pod', instructions: 'FE.' }],
  }, null);
  assert.ok(soloBundle.some(i => /requires at least 2 roles/.test(i.message)));
  const podPreset = {
    schemaVersion: 1, id: 'pod-team', name: 'Pod Team',
    roles: [
      { id: 'fe', title: 'FE', command: ['pi'], default: true, scalable: true, paired: 'pod', talksTo: ['be'], instructions: 'FE.' },
      { id: 'be', title: 'BE', command: ['pi'], default: true, scalable: true, paired: 'pod', talksTo: ['fe'], instructions: 'BE.' },
    ],
  };
  assert.deepEqual(validatePreset(podPreset, null), []);
  assert.deepEqual(parseRoleSelection('fe=2', podPreset, 'pod-team').map(r => r.id), ['fe-1', 'fe-2', 'be-1', 'be-2']);
  assert.deepEqual(parseRoleSelection('fe=2', podPreset, 'pod-team', { noPair: true }).map(r => r.id), ['fe-1', 'fe-2']);
  assert.throws(() => parseRoleSelection('fe=2,be=1', podPreset, 'pod-team'), /must match fe's count \(2\)/);
});

test('a live reporter receives every finished slice as a report slice without the PO asking', async t => {
  const { describePresetFlow } = await import(new URL('../skills/hc-team/scripts/hc-team.mjs', import.meta.url));
  const box = sandbox(t);
  const repo = join(box.cwd, 'repo');
  mkdirSync(repo, { recursive: true });
  execFileSync('git', ['init', '-q', repo]);
  execFileSync('git', ['-C', repo, 'config', 'user.email', 'test@example.com']);
  execFileSync('git', ['-C', repo, 'config', 'user.name', 'Test']);
  writeFileSync(join(repo, 'app.js'), 'export const v = 1;\n');
  execFileSync('git', ['-C', repo, 'add', '.']);
  execFileSync('git', ['-C', repo, 'commit', '-q', '-m', 'init']);

  const roles = [
    role('dev', { title: 'Developer' }),
    role('qa', { title: 'QA', readOnly: true, verify: true, after: ['dev'] }),
    role('docs', { title: 'Docs' }),
    role('triage', { title: 'Triage', readOnly: true }),
    role('reporter', { title: 'Reporter', readOnly: true }),
  ];
  assert.deepEqual(describePresetFlow(roles), { chains: ['dev [qa]'], loose: ['docs', 'triage'], reporters: ['reporter'] });
  box.save(preset({ roles }));

  mockHc(box, { trackRuns: true });
  const launched = box.json(['launch', 'example', '--cwd', repo, '--parent', 'tpo', '--notify-parent']);
  const runId = launched.runId;
  const poGuide = readFileSync(launched.poGuide, 'utf8');
  assert.match(poGuide, /Every finished slice ⇒ reporter \(auto report\)/);
  assert.match(poGuide, /\*\*Report flow\*\*: Reports go to reporter without asking/);
  assert.doesNotMatch(poGuide, /send reporter "<slice goal>"/, 'the reporter is never the writer example');
  const launchNote = readLog(box.log).findLast(x => x.args[0] === 'send' && x.args.at(-2) === 'tpo')?.args.at(-1) ?? '';
  assert.match(launchNote, /Every finished slice ⇒ reporter \(auto report\)/);
  assert.match(launchNote, /Reports go to reporter without asking/);

  const live = [
    { address: 'tpo', state: 'live', reported: true, status: { state: 'idle' } },
    ...['dev', 'qa', 'docs', 'triage', 'reporter'].map(id => ({
      address: `t-${id}`, name: `${runId}-${id}`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, id, repo, 'tpo'),
    })),
  ];
  mockHc(box, { terminals: live });
  const poEnv = { HC_TERMINAL_ID: 'tpo' };
  const sends = () => readLog(box.log).filter(x => x.args[0] === 'send');
  const lastTo = address => sends().findLast(x => x.args.at(-2) === address)?.args.at(-1);
  const events = () => readLog(join(launched.runDir, 'events.jsonl'));
  const reportSliceCount = () => new Set(events().filter(e => e.kind === 'handoff' && e.to === 'reporter').map(e => e.slice)).size;

  const [status] = box.json(['status', runId], { env: poEnv });
  assert.equal(status.roles.find(r => r.id === 'reporter').report, true);
  assert.match(box.run(['status', runId], { env: poEnv }).stdout, /PO reports \(.*\): Reports go to reporter without asking/);

  // A reviewed slice that settles all-pass becomes a report slice for the reporter.
  const s1 = box.json(['send', 'dev', 'Add v2', '--accept', 'v is 2'], { env: poEnv });
  writeFileSync(join(repo, 'app.js'), 'export const v = 2;\n');
  const r1 = box.json(['ready', s1.slice, 'v bumped', '--no-preview'], { env: { HC_TERMINAL_ID: 't-dev' } });
  assert.deepEqual(r1.verifiers.map(v => v.id), ['qa']);
  assert.equal(r1.reportSlices, undefined, 'a slice under review is not finished yet');
  box.json(['send', 'dev', 'Looks right', '--slice', s1.slice, '--verdict', 'pass'], { env: { HC_TERMINAL_ID: 't-qa' } });
  const report1 = events().find(e => e.kind === 'handoff' && e.to === 'reporter' && e.upstream === s1.slice);
  assert.ok(report1, 'settle creates a report slice');
  assert.match(report1.summary, /^Report finished S1 from dev \(verified r1: qa ✓\): Add v2 \| Update this run's single report artifact/);
  assert.match(lastTo('t-reporter'), /Report finished S1 from dev/);
  assert.match(lastTo('tpo'), new RegExp(`\\[S1 r1 settled\\] qa ✓ → report: ${report1.slice}→reporter; relay its link to the user when it readies\\.`));

  // Unreviewed writer output that closes on delivery is reported too; read-only notes are not.
  const s3 = box.json(['send', 'docs', 'Write the changelog', '--accept', 'Changelog lists v2'], { env: poEnv });
  writeFileSync(join(repo, 'CHANGELOG.md'), '- v2\n');
  const r3 = box.json(['ready', s3.slice, 'Changelog written', '--no-preview'], { env: { HC_TERMINAL_ID: 't-docs' } });
  assert.deepEqual(r3.verifiers, []);
  assert.equal(r3.reportSlices.length, 1);
  assert.equal(r3.reportSlices[0].owner, 'reporter');
  assert.notEqual(r3.reportSlices[0].slice, report1.slice);
  assert.match(lastTo('tpo'), /delivered to you: Changelog written; S\d+ closed\. Report: S\d+→reporter \(queued\); relay its link/);

  const triage = box.json(['send', 'triage', 'Rank the backlog', '--accept', 'Ranked list'], { env: poEnv });
  const notes = join(launched.runDir, 'notes.md');
  writeFileSync(notes, '# Notes\n');
  const triageReady = box.json(['ready', triage.slice, 'Backlog ranked', '--artifact', notes], { env: { HC_TERMINAL_ID: 't-triage' } });
  assert.equal(triageReady.reportSlices, undefined);

  // The reporter's own result goes to the PO with its link and never loops into another report.
  const reportReady = box.json(['ready', report1.slice, 'Report: https://example.test/r/1', '--artifact', notes],{ env: { HC_TERMINAL_ID: 't-reporter' } });
  assert.equal(reportReady.reportSlices, undefined);
  assert.match(lastTo('tpo'), /delivered to you: Report: https:\/\/example\.test\/r\/1/);
  assert.equal(reportSliceCount(), 2);

  // Without a live reporter nothing is reported and nothing is flagged as missing.
  mockHc(box, { terminals: live.filter(x => x.address !== 't-reporter') });
  const s5 = box.json(['send', 'dev', 'Add v3', '--accept', 'v is 3'], { env: poEnv });
  writeFileSync(join(repo, 'app.js'), 'export const v = 3;\n');
  box.json(['ready', s5.slice, 'v bumped again', '--no-preview'], { env: { HC_TERMINAL_ID: 't-dev' } });
  box.json(['send', 'dev', 'Fine', '--slice', s5.slice, '--verdict', 'pass'], { env: { HC_TERMINAL_ID: 't-qa' } });
  assert.match(lastTo('tpo'), new RegExp(`\\[${s5.slice} r1 settled\\] qa ✓ → All checks passed\\.$`));
  assert.equal(reportSliceCount(), 2);
});

test('every launched role has a default-workflow stage: analysis roles take new work in order before the writers', async t => {
  const { defaultWorkflow } = await import(new URL('../skills/hc-team/scripts/hc-team.mjs', import.meta.url));
  const box = sandbox(t);
  const repo = join(box.cwd, 'repo');
  mkdirSync(repo, { recursive: true });
  execFileSync('git', ['init', '-q', repo]);
  execFileSync('git', ['-C', repo, 'config', 'user.email', 'test@example.com']);
  execFileSync('git', ['-C', repo, 'config', 'user.name', 'Test']);
  writeFileSync(join(repo, 'app.js'), 'export const v = 1;\n');
  execFileSync('git', ['-C', repo, 'add', '.']);
  execFileSync('git', ['-C', repo, 'commit', '-q', '-m', 'init']);

  const roles = [
    role('triage', { title: 'Triage', readOnly: true }),
    role('fixer', { title: 'Fixer' }),
    role('reviewer', { title: 'Reviewer', readOnly: true, verify: true, after: ['fixer'] }),
    role('docs', { title: 'Docs' }),
    role('advisor', { title: 'Advisor', readOnly: true }),
  ];
  const wf = defaultWorkflow(roles);
  assert.equal(wf.head, 'triage');
  assert.deepEqual(wf.intake, ['triage', 'advisor']);
  assert.deepEqual(wf.entry, ['fixer', 'docs']);
  assert.deepEqual(wf.loose, ['docs']);
  // A read-only lead that the pipeline already starts from comes first; analysis follows it.
  const led = defaultWorkflow([role('investigator', { readOnly: true }), role('fixer', { after: ['investigator'] }), role('advisor', { readOnly: true })]);
  assert.equal(led.head, null);
  assert.deepEqual(led.intakeAfter.get('advisor'), ['investigator']);
  box.save(preset({ roles }));

  mockHc(box, { trackRuns: true });
  const launched = box.json(['launch', 'example', '--cwd', repo, '--parent', 'tpo', '--notify-parent']);
  const runId = launched.runId;
  const poGuide = readFileSync(launched.poGuide, 'utf8');
  assert.match(poGuide, /## Default Workflow\nEvery active role has a stage here/);
  assert.match(poGuide, /- New work → triage → advisor → you: split the result into slices for fixer, docs with `--upstream S<n>`/);
  assert.match(poGuide, /- Also takes slices: docs/);
  assert.match(poGuide, /1\. \*\*New work goes through the workflow\*\*: New work starts at `triage`: send each new user request to `triage` first/);
  assert.match(poGuide, /hc-team send fixer "<slice goal>" --accept "<observable check>" --upstream S<n>/);
  assert.doesNotMatch(poGuide, /Direct PO dispatch only/);
  const launchNote = readLog(box.log).findLast(x => x.args[0] === 'send' && x.args.at(-2) === 'tpo')?.args.at(-1) ?? '';
  assert.match(launchNote, /Default workflow \(every active role has a stage; use each without being asked\): New work → triage → advisor → you/);
  assert.match(launchNote, /\n1\. New work starts at `triage`/);
  assert.match(launched.next, /send new work to triage first/);

  const live = [
    { address: 'tpo', state: 'live', reported: true, status: { state: 'idle' } },
    ...['triage', 'fixer', 'reviewer', 'docs', 'advisor'].map(id => ({
      address: `t-${id}`, name: `${runId}-${id}`, cwd: repo, state: 'live', status: { state: 'idle' }, labels: launchLabels(runId, id, repo, 'tpo'),
    })),
  ];
  mockHc(box, { terminals: live });
  const poEnv = { HC_TERMINAL_ID: 'tpo' };
  const lastTo = address => readLog(box.log).filter(x => x.args[0] === 'send').findLast(x => x.args.at(-2) === address)?.args.at(-1);
  const events = () => readLog(join(launched.runDir, 'events.jsonl'));
  const notes = join(launched.runDir, 'notes.md');
  writeFileSync(notes, '# Notes\n');

  const statusText = box.run(['status', runId], { env: poEnv }).stdout;
  assert.match(statusText, /workflow \(.*\): New work → triage → advisor → you/);
  assert.match(statusText, /PO dispatch \(.*\): 1\) New work -> hc-team send triage/);

  // New work sent straight to a writer is flagged; the analysis head is not.
  const direct = box.run(['send', 'fixer', 'Fix the crash', '--accept', 'No crash', '--json'], { env: poEnv });
  assert.match(direct.stderr, /Warning: this run's default workflow starts new work at triage/);
  assert.match(JSON.parse(direct.stdout).workflowHint, /send the request there first/);
  const s2 = box.json(['send', 'triage', 'Sort the error spike', '--accept', 'Groups ranked'], { env: poEnv });
  assert.equal(s2.workflowHint, undefined);
  assert.match(s2.next, /routes automatically to advisor/);

  // triage → advisor is automatic; the last analysis result comes back with the split step.
  const triageReady = box.json(['ready', s2.slice, 'Two groups', '--artifact', notes, '--next-accept', 'Each group has a fix plan'], { env: { HC_TERMINAL_ID: 't-triage' } });
  assert.deepEqual(triageReady.spawnedSlices.map(c => c.owner), ['advisor']);
  const s3 = triageReady.spawnedSlices[0].slice;
  assert.equal(events().find(e => e.slice === s3 && e.kind === 'handoff').upstream, s2.slice);
  const advisorReady = box.json(['ready', s3, 'Plan: fix A then B', '--artifact', notes], { env: { HC_TERMINAL_ID: 't-advisor' } });
  assert.match(advisorReady.nextStage, new RegExp(`split it into slices for fixer, docs with \`hc-team send fixer "<slice goal>" --accept "<observable check>" --upstream ${s3} --run ${runId}\``));
  assert.match(lastTo('tpo'), /delivered to you: Plan: fix A then B; S\d+ closed\. Next stage: split it into slices for fixer, docs/);

  // A slice split from the analysis result carries it as input and raises no warning.
  const split = box.run(['send', 'fixer', 'Fix group A', '--accept', 'A fixed', '--upstream', s3, '--json'], { env: poEnv });
  assert.doesNotMatch(split.stderr, /default workflow/);
  assert.equal(events().findLast(e => e.to === 'fixer' && e.kind === 'handoff').upstream, s3);

  // Without the advisor, triage is the whole analysis stage and nothing is reported missing.
  mockHc(box, { terminals: live.filter(x => x.address !== 't-advisor') });
  const s5 = box.json(['send', 'triage', 'Sort the next spike', '--accept', 'Groups ranked'], { env: poEnv });
  const alone = box.json(['ready', s5.slice, 'One group', '--artifact', notes], { env: { HC_TERMINAL_ID: 't-triage' } });
  assert.equal(alone.spawnedSlices, undefined);
  assert.match(alone.nextStage, /split it into slices for fixer, docs/);
  assert.doesNotMatch(lastTo('tpo'), /not live/);
});

test('roles added mid-run join the default workflow: launch --run, scale-out, and spawn rewrite PO.md and name each stage', t => {
  const box = sandbox(t);
  const repo = join(box.cwd, 'repo');
  mkdirSync(repo, { recursive: true });
  execFileSync('git', ['init', '-q', repo]);
  box.run(['routes', 'save', '--json', JSON.stringify(routeTable({ implement: { command: ['node'] } }))]);
  box.save(preset({ id: 'other', name: 'Other', roles: [role('analyst', { readOnly: true }), role('reporter')] }));
  box.save(preset({ roles: [
    role('triage', { readOnly: true }),
    role('fixer', { scalable: true }),
    role('reviewer', { readOnly: true, verify: true, after: ['fixer'] }),
    role('advisor', { readOnly: true, default: false }),
    role('docs', { default: false }),
  ] }));
  mockHc(box, { trackRuns: true, terminals: [{ address: 'tpo', state: 'live', reported: true, status: { state: 'idle' } }] });
  const launched = box.json(['launch', 'example', '--cwd', repo, '--parent', 'tpo', '--notify-parent']);
  const runId = launched.runId;
  const flow = () => readFileSync(launched.poGuide, 'utf8').match(/## Default Workflow\n[\s\S]*?\n\n/)[0];
  assert.match(flow(), /- New work → triage → you: split the result into slices for fixer with/);

  // The UI's add-role path: a preset role and a scale-out instance join the stages, and the PO hears it.
  box.json(['launch', 'example', '--cwd', repo, '--run', runId, '--roles', 'advisor,docs,fixer=2', '--notify-parent']);
  assert.match(flow(), /- New work → triage → advisor → you: split the result into slices for fixer, fixer-2, fixer-3, docs with/);
  assert.match(flow(), /- Also takes slices: docs\n/);
  const note = readLog(box.log).findLast(x => x.args[0] === 'send' && x.args.at(-2) === 'tpo').args.at(-1);
  assert.match(note, /^\[hc-team\] Added roles to Example[^\n]*\nDefault workflow \(every active role has a stage; use each without being asked\): New work → triage → advisor → you/);

  // spawn imports and ad-hoc roles get a stage too, and PO.md follows.
  const poEnv = { HC_TERMINAL_ID: 'tpo' };
  const analyst = box.json(['spawn', '--run', runId, '--from', 'other.analyst'], { env: poEnv });
  assert.match(analyst.next, /^Imported\/spawned analyst \(takes slices you split from the triage → advisor analysis\) from other\.analyst\. Send slices via `hc-team send analyst "<goal>" --accept "<observable check>" --upstream S<n> --run \w+`\. Default workflow: New work → triage → advisor/);
  assert.equal(analyst.poGuide, launched.poGuide);
  assert.match(flow(), /- Also takes slices: docs, analyst\n/);
  const reporter = box.json(['spawn', '--run', runId, '--from', 'other.reporter'], { env: poEnv });
  assert.match(reporter.next, /\(auto report: every finished slice now reaches it as a report slice\) from other\.reporter\. Relay its report link; do not send it slices\./);
  assert.match(flow(), /- Every finished slice ⇒ reporter \(auto report\)\n/);
  assert.match(readFileSync(launched.poGuide, 'utf8'), /5\. \*\*Report flow\*\*/);
  const dba = box.json(['spawn', '--run', runId, '--id', 'dba', '--agent', 'implement', '--task', 'Audit indexes', '--read-only'], { env: poEnv });
  assert.match(dba.next, /^Imported\/spawned dba \(takes slices you split from the triage → advisor analysis\)\./);
  assert.match(flow(), /- Also takes slices: docs, analyst, dba\n/);
  assert.doesNotMatch(readFileSync(launched.poGuide, 'utf8'), /direct PO dispatch/i);
  const [st] = box.json(['status', runId], { env: poEnv });
  assert.deepEqual(st.workflow.intake, ['triage', 'advisor']);
  assert.ok(st.workflow.lines.includes('Every finished slice ⇒ reporter (auto report)'));
});
