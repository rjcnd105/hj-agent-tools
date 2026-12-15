import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { closeSync, mkdirSync, mkdtempSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { MCP_TOOLS } from '../skills/hc-team/scripts/hc-team-mcp.mjs';
import { checkCases } from './inbox-evidence.mjs';

process.chdir(fileURLToPath(new URL('../', import.meta.url)));
const out = mkdtempSync(join(resolve(process.env.VERIFY_OUT || tmpdir()), 'verify-inbox-'));
console.log('Evidence:', out);
const scratch = mkdtempSync(join(tmpdir(), 'inbox-build-'));
const result = { ok: false, node: process.version, platform: process.platform, builds: {}, staged: {}, tests: {} };
const hash = file => createHash('sha256').update(readFileSync(file)).digest('hex');
const required = [
  'ADE and hc-team fence superseded answers and expired claims across two windows',
  'one linked report, three windows, one durable answer and one notification',
  'MCP reads the report at the configured location, suppresses a later push, but does not finish the work',
  'two independent windows pick up a pending notice when the author becomes idle',
  ...['saved', 'claimed', 'expired', 'sent', 'reused address'].map(phase => 'report recovery with no journal after ' + phase),
  ...['run', 'standalone'].map(scope => 'hc-team ' + scope + ': two windows race a choice, blank journal does not replay it'),
];

function run(name, bin, args, overrides = {}) {
  const env = { ...process.env };
  for (const key of ['HC_TEAM_INBOX_TEST_BIN', 'HC_TEAM_FALLBACK_SCRIPT', 'ADE_INBOX_LEGACY_BIN', 'NODE_TEST_CONTEXT']) delete env[key];
  const log = join(out, name + '.log');
  const fd = openSync(log, 'wx', 0o600);
  try {
    const p = spawnSync(bin, args, { env: { ...env, ...overrides }, stdio: ['ignore', fd, fd], timeout: 600_000 });
    if (p.error) throw p.error;
    if (p.status !== 0) throw Error(name + ' failed (' + (p.signal || p.status) + '): ' + log);
  } finally { closeSync(fd); }
}

function test(name, file, cases, env) {
  const log = join(out, name + '.jsonl');
  run(name, process.execPath, ['--test', '--test-reporter=./scripts/inbox-evidence.mjs',
    '--test-reporter-destination=' + log, file], env);
  const rows = readFileSync(log, 'utf8').trim().split('\n').map(row => JSON.parse(row));
  checkCases(rows, cases);
  result.tests[name] = rows.length;
  console.log(name, rows.length, 'passed');
}

try {
  const target = resolve(process.env.CARGO_TARGET_DIR || 'crates/ade/target');
  run('build-ade', 'cargo', ['build', '--locked', '--manifest-path', 'crates/ade/Cargo.toml', '--target-dir', target]);
  const ade = join(target, 'debug/ade');
  result.builds.ade = hash(ade);
  const home = join(scratch, 'stage');
  mkdirSync(home);
  run('stage', process.env.JUST_BIN || 'just', ['herdr-mods'], { HOME: scratch, XDG_CONFIG_HOME: join(scratch, '.config'), HERDR_APP_HOME: home });
  for (const [dest, src] of Object.entries({
    'hj-inbox/main.js': 'herdr/hj-inbox/main.js',
    'hj-inbox/decision-inbox.js': 'herdr/lib/decision-inbox.js',
    'hj-inbox/artifacts-settings.js': 'herdr/hj-artifacts/settings.js',
    'hj-inbox/artifact-links.js': 'herdr/hj-artifacts/links.js',
    'hj-team/inbox-view.js': 'herdr/hj-inbox/view.js',
    'hj-team/model-pool.js': 'skills/hc-team/scripts/model-pool.mjs',
    'hj-config/settings-hj-artifacts.js': 'herdr/hj-artifacts/settings.js',
  })) {
    const digest = hash(join(home, 'mods', dest));
    if (hash(src) !== digest) throw Error('staged content mismatch: ' + dest);
    result.staged[dest] = digest;
  }
  const registry = join(home, 'mods/hj-config/settings-index.js');
  if (!readFileSync(registry, 'utf8').includes('./settings-hj-artifacts.js')) throw Error('missing settings registration');
  result.staged['hj-config/settings-index.js'] = hash(registry);

  const suite = 'tests/decision-inbox.e2e.test.mjs';
  const cli = resolve('skills/hc-team/scripts/hc-team.mjs');
  result.builds.cli = hash(cli);
  test('node', suite, required, { ADE_INBOX_TEST_BIN: ade });
  if (process.platform === 'darwin') {
    const native = join(scratch, 'hc-team');
    if (readFileSync('skills/hc-team/scripts/hc_team_mcp_tools.json', 'utf8') !== JSON.stringify(MCP_TOOLS))
      throw Error('stale embedded MCP tools');
    run('build-hc-team', 'rustc', ['--edition', '2021', 'skills/hc-team/scripts/hc-team-fast.rs', '-o', native],
      { HC_TEAM_BUILD_NODE_BIN: process.execPath, HC_TEAM_BUILD_FALLBACK_SCRIPT: cli });
    result.builds.native = hash(native);
    test('native', suite, required, { ADE_INBOX_TEST_BIN: ade, HC_TEAM_INBOX_TEST_BIN: native });
  }
  test('recovery', 'tests/herdr-mods/hj-artifacts-delivery.test.mjs',
    ['M13 × M14: every persisted cut resumes from the ADE ledger'], { ADE_DELIVERY_TEST_BIN: ade });
  result.ok = true;
} finally {
  writeFileSync(join(out, 'summary.json'), JSON.stringify(result, null, 2) + '\n');
  rmSync(scratch, { recursive: true, force: true });
}
