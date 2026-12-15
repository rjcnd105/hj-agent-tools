import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

function temporary(t) {
  const path = mkdtempSync(join(tmpdir(), 'inbox-verification-'));
  t.after(() => rmSync(path, { recursive: true, force: true }));
  return path;
}

test('only implicit missing Herdr installs are optional', t => {
  const home = temporary(t);
  const env = { ...process.env, HOME: home, XDG_CONFIG_HOME: join(home, '.config') };
  delete env.HERDR_APP_HOME;
  const stage = env => spawnSync('just', ['herdr-mods'], { env, encoding: 'utf8' });
  const optional = stage(env);
  assert.equal(optional.status, 0, optional.stderr);
  assert.match(optional.stdout, /mods skipped/);
  for (const target of ['', join(home, 'absent')]) {
    const explicit = stage({ ...env, HERDR_APP_HOME: target });
    assert.notEqual(explicit.status, 0);
    assert.match(explicit.stderr, /HERDR_APP_HOME/);
  }
});

test('strict evidence rejects omissions, duplicates and skipped or pending test:pass events', async t => {
  const { checkCases } = await import('../scripts/inbox-evidence.mjs');
  const fixture = join(temporary(t), 'cases.mjs');
  writeFileSync(fixture, "import test from 'node:test'; test('ok',()=>{}); test.skip('skip'); test.todo('todo');");
  const env = { ...process.env };
  delete env.NODE_TEST_CONTEXT;
  const run = spawnSync(process.execPath, ['--test', '--test-reporter=./scripts/inbox-evidence.mjs', fixture], { encoding: 'utf8', env });
  assert.equal(run.status, 0, run.stderr);
  const events = run.stdout.trim().split('\n').map(line => JSON.parse(line));
  const ok = events.find(row => row.name === 'ok');
  assert.equal(events.length, 3);
  assert.doesNotThrow(() => checkCases([ok], ['ok']));
  assert.throws(() => checkCases([ok], ['missing']), /missing/);
  assert.throws(() => checkCases([ok, ok], ['ok']), /duplicate/);
  for (const name of ['skip', 'todo']) {
    assert.throws(() => checkCases([events.find(row => row.name === name)], [name]), new RegExp(name));
  }
});
