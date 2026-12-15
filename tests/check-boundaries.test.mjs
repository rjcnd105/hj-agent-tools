import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, existsSync, mkdtempSync, readFileSync, rmSync, symlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import test from 'node:test';

function directory(t) {
  const path = mkdtempSync(join(tmpdir(), 'verify-only-'));
  t.after(() => rmSync(path, { recursive: true, force: true }));
  return path;
}

test('voice-context checks build locally; only deploy copies to the vault', t => {
  const source = resolve('external/obsidian-plugins/voice-context');
  const cwd = directory(t);
  for (const name of ['package.json', 'tsconfig.json', 'manifest.json', 'styles.css', 'src', 'scripts', 'test']) {
    cpSync(join(source, name), join(cwd, name), { recursive: true });
  }
  symlinkSync(join(source, 'node_modules'), join(cwd, 'node_modules'), 'dir');
  const vault = directory(t);
  const plugins = join(vault, '.obsidian/plugins');
  for (const script of ['check', 'build', 'deploy']) {
    const result = spawnSync('bun', ['--no-env-file', 'run', script], {
      cwd, env: { ...process.env, VAULT: vault }, encoding: 'utf8',
    });
    assert.equal(result.status, 0, result.error?.message ?? result.stderr);
    assert.ok(existsSync(join(cwd, 'main.js')));
    assert.equal(existsSync(plugins), script === 'deploy', script);
  }
  for (const file of ['main.js', 'manifest.json', 'styles.css']) {
    assert.deepEqual(readFileSync(join(plugins, 'voice-context', file)), readFileSync(join(cwd, file)));
  }
});

test('recorder E2E stops on a missing host without installing any tools', t => {
  const home = directory(t);
  const plan = spawnSync('just', ['--dry-run', 'e2e-ego-recorder'], { encoding: 'utf8' });
  assert.equal(plan.status, 0, plan.stderr);
  assert.equal(plan.stderr.trim(), 'node external/chrome-extensions/ego-recorder/e2e/run.mjs');
  const check = spawnSync(process.execPath, ['external/chrome-extensions/ego-recorder/e2e/run.mjs'], {
    env: { ...process.env, HOME: home }, encoding: 'utf8',
  });
  assert.equal(check.status, 2, check.stderr);
  assert.match(check.stderr, /PREFLIGHT/);
  assert.ok(!existsSync(join(home, '.local/bin')));
});
