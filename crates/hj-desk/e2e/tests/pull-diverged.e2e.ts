import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readdirSync, realpathSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from '@e2e-dev/desktop';
import { expect } from 'e2e';

test('Pull refuses divergent history and Show branch selects shop/main', async ({ app, screen }) => {
  const base = realpathSync(tmpdir());
  const demos = () => readdirSync(base, { withFileTypes: true })
    .filter(entry => entry.isDirectory() && /^hj-desk-demo-[a-zA-Z0-9]+$/.test(entry.name))
    .map(entry => entry.name);
  const existing = new Set(demos());
  await app.open();
  const pull = screen.getByTestId('toolbar-pull');
  await expect(pull).toHaveAccessibleName('Pull', { timeout: 15_000 });
  await expect(pull).toBeEnabled();
  const created = demos().filter(name => !existing.has(name));
  assert.equal(created.length, 1, 'expected exactly one fresh demo sandbox');
  const root = join(base, created[0]);
  const git = (repo: 'shop' | 'origin.git', ...args: string[]) => {
    const cwd = join(root, repo);
    assert.equal(realpathSync(cwd), cwd);
    return execFileSync('git', ['-c', 'core.hooksPath=/dev/null', ...args], {
      cwd, encoding: 'utf8',
      env: { PATH: process.env.PATH, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1', GIT_ALLOW_PROTOCOL: 'file' },
    }).trim();
  };
  assert.equal(git('shop', 'remote', 'get-url', 'origin'), join(root, 'origin.git'));
  git('origin.git', 'update-ref', 'refs/heads/main', 'refs/heads/dev');
  git('shop', 'config', 'pull.ff', 'false');
  git('shop', 'commit', '--allow-empty', '-m', 'local');
  const head = git('shop', 'rev-parse', 'HEAD');
  const capture = async (name: string) => {
    await app.screenshot(name);
    if (process.env.HJ_DESK_PULL_OUT) {
      writeFileSync(join(process.env.HJ_DESK_PULL_OUT, name + '.ax.txt'), await screen.tree());
    }
  };
  await pull.tap();
  await expect(screen.getByTestId('menu-action-failed')).toHaveAccessibleName(/Pull failed .*shop: Branches diverged/);
  await capture('diverged');
  await screen.getByRole('button', 'Show branch', { exact: true }).tap();
  await expect(screen.getByTestId('work-item-shop-main')).toBeSelected();
  assert.equal(git('shop', 'rev-parse', 'HEAD'), head);
  await capture('shop-main');
});
