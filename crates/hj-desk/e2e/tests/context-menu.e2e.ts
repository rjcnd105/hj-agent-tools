import { test } from '@e2e-dev/desktop';
import { expect } from 'e2e';

// macOS AccessKit exposes no AXShowMenu. Enter opens the same Work row
// menu without taking over the real pointer; GPUI tests cover right-click.
test.beforeEach(async ({ app, screen }) => {
  await app.open();
  await expect(screen.getByTestId('toolbar-repo')).toBeVisible();
});

test('the selected ticket\'s actions are its right-click menu', async ({ screen }) => {
  await screen.getByRole('group', /^ABC-135: /).tap();

  await screen.getByTestId('toolbar-actions').tap();

  const palette = screen.getByRole('dialog');
  await expect(palette.getByText('Assign to me', { exact: true })).toBeVisible();
  await palette.getByRole('textbox', 'Search actions…').fill('Copy key');
  await expect(palette.getByText('Copy key', { exact: true })).toBeVisible();
});

test('the Work row menu keeps everyday commands direct and groups alternatives', async ({ screen, desktop }) => {
  const work = screen.getByRole('list', 'Work items and refs');
  const row = work.getByRole('group', /^feature\/[^,]+-password-reset-mail, blocked agent(?:,|$)/);
  await expect(row).toBeVisible();
  await row.tap();
  await desktop.keyboard.press('Enter');

  const menu = screen.getByRole('menu');
  // Section labels are presentational. GPUI tests check their layout; AX exposes the actions.
  await expect(menu).toBeVisible();
  const actions = menu.getByRole('menuitem');
  await expect(actions.first()).toHaveAccessibleName('Go to agent (pi, blocked)');
  for (const label of ['Start with Agent…', 'Copy branch name', 'Compare with current branch', 'Pull (fast-forward only)', 'Push']) {
    await expect(menu.getByRole('menuitem', label, { exact: true })).toBeVisible();
  }
  for (const label of ['Open with', 'Copy', 'Branch settings', 'Merge & rebase', 'Create here', 'Graph']) {
    await expect(menu.getByRole('menuitem', label, { exact: true })).toBeVisible();
  }
  for (const label of ['Open in Zed', 'Copy path', 'Rename…', 'Create tag here…', 'Hide in graph']) {
    await expect(menu.getByRole('menuitem', label, { exact: true })).toHaveCount(0);
  }
  await expect(actions.last()).toHaveAccessibleName('Delete branch');
});

test('a Work branch compares both directions without a checkout', async ({ screen, desktop }) => {
  const work = screen.getByRole('list', 'Work items and refs');
  await work.getByRole('group', 'dev', { exact: true }).tap();
  await desktop.keyboard.press('Enter');

  const menu = screen.getByRole('menu');
  await expect(menu.getByRole('menuitem', 'Checkout dev', { exact: true })).toBeVisible();
  await expect(menu.getByRole('menuitem', 'Compare with working directory')).toBeVisible();
  await menu.getByRole('menuitem', 'Compare with current branch').tap();

  const scope = screen.getByTestId('diff-scope-label');
  const editor = screen.getByTestId('diff-open-comparison');
  await expect(scope).toHaveAccessibleName('main → dev');
  await expect(editor).toHaveAccessibleName('Open in Zed');
  await screen.getByTestId('diff-swap').tap();
  await expect(scope).toHaveAccessibleName('dev → main');
  await expect(editor).toBeVisible();
  await desktop.keyboard.press('Escape');
  await expect(screen.getByTestId('changes-pane')).toHaveCount(0);
  await expect(screen.getByRole('combobox', 'Branch main', { exact: true })).toHaveValue('main');
});

test('checking out a local branch from its actions moves the toolbar branch', async ({ screen, desktop }) => {
  const work = screen.getByRole('list', 'Work items and refs');
  const dev = work.getByRole('group', 'dev', { exact: true });
  await expect(dev).toBeVisible();
  await dev.tap();
  await screen.getByTestId('toolbar-actions').tap();

  const palette = screen.getByRole('dialog');
  await palette.getByRole('textbox', 'Search actions…').fill('Checkout dev');
  await expect(palette.getByText('Checkout dev', { exact: true })).toBeVisible();
  await desktop.keyboard.press('Enter');

  await expect(screen.getByRole('combobox', 'Branch dev', { exact: true })).toHaveValue('dev');
});

test('the Pull split button lists fetch and the three pulls', async ({ screen }) => {
  await screen.getByTestId('toolbar-pull-menu').tap();

  await expect(screen.getByRole('menuitem', 'Fetch all remotes')).toBeVisible();
  await expect(screen.getByRole('menuitem', 'Pull (fast-forward only)')).toBeVisible();
  await expect(screen.getByRole('menuitem', 'Pull (rebase)')).toBeVisible();
});
