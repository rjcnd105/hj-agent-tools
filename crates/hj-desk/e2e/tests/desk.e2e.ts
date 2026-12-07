import { test } from '@e2e-dev/desktop';
import { expect } from 'e2e';

// Every launch gets a fresh `--demo` sandbox: two desks (Shop, Pay), fixture
// tickets, and throwaway git repositories under the temp directory.
test.beforeEach(async ({ app, screen }) => {
  await app.open();
  await expect(screen.getByTestId('toolbar-repo')).toBeVisible();
});

test('choosing the Pay desk tab shows the Pay repository', async ({ screen }) => {
  await screen.getByRole('tab', 'Pay').tap();

  await expect(screen.getByRole('tab', 'Pay')).toBeSelected();
  await expect(screen.getByRole('tab', /^Shop(?:, |$)/)).not.toBeSelected();
  await expect(screen.getByTestId('toolbar-repo')).toHaveAccessibleName('Repository pay');
});

test('opening a ticket shows its detail and a comment box', async ({ screen }) => {
  await screen.getByRole('group', /^ABC-135: /).tap();

  await expect(screen.getByText('Signup form loses the email on error', { exact: true })).toBeVisible();
  await expect(screen.getByRole('textbox', 'Add a comment')).toBeVisible();
});

test('selecting a ticket shows the action bar and opens Start with Agent', async ({ screen }) => {
  const tickets = screen.getByTestId('tickets-pane');
  await expect(tickets.getByRole('checkbox')).toHaveCount(0);

  await screen.getByRole('group', /^ABC-134: /).tap();
  await expect(screen.getByText('1 selected', { exact: true })).toBeVisible();
  await expect(screen.getByTestId('tickets-bulk-actions')).toBeVisible();

  await screen.getByTestId('tickets-bulk-start-agent').tap();
  await expect(screen.getByTestId('start-auto-dialog')).toBeVisible();
  await expect(screen.getByTestId('start-auto-mode-combined')).toBeVisible();
  await expect(screen.getByTestId('start-auto-mode-current')).toBeVisible();
});

test('grouping by sprint regroups the ticket list', async ({ screen }) => {
  await screen.getByRole('button', 'Sprint').tap();

  await expect(screen.getByRole('button', /^Collapse Sprint /).first()).toBeVisible();
  await expect(screen.getByRole('button', /^Collapse 할 일,/)).toBeHidden();
});

test('choosing the Sprint view tab selects it', async ({ screen }) => {
  await screen.getByRole('tab', 'Sprint').tap();

  await expect(screen.getByRole('tab', 'Sprint')).toBeSelected();
  await expect(screen.getByRole('tab', 'Mine')).not.toBeSelected();
});

test('creating a worktree from the Work Item menu updates its status', async ({ desktop, screen }) => {
  await expect(screen.getByTestId('toolbar-repo')).toHaveAccessibleName('Repository shop');
  // The Desk filter narrows both the Work Item list and the dedicated Worktrees pane.
  await screen.getByRole('textbox', 'Filter Tickets, Work, Worktrees and Pull requests', { exact: true }).fill('ABC-140');
  const work = screen.getByRole('list', 'Work items and refs');
  const paging = work.getByRole('group', 'feature/ABC-140-paging', { exact: true }).first();
  await expect(paging).toBeVisible();
  await expect(work.getByRole('checkbox')).toHaveCount(0);
  await expect(work.getByRole('image', 'Worktree', { exact: true })).toHaveCount(0);
  const worktrees = screen.getByTestId('worktrees-pane');
  const count = worktrees.getByTestId('worktrees-count');
  await expect(count).toHaveAccessibleName('0');

  // The headless macOS driver can only right-click elements exposing AXShowMenu.
  // GPUI tests cover pointer right-click; Return opens the same Work Item menu here.
  await paging.tap();
  await desktop.keyboard.press('Enter');
  await screen.getByRole('menuitem', 'Create worktree', { exact: true }).tap();

  const withTree = work.getByRole('group', 'feature/ABC-140-paging, Worktree', { exact: true });
  await expect(withTree.getByRole('image', 'Worktree', { exact: true })).toBeVisible();
  await expect(work.getByRole('group', /^Worktrees \(\d+\)$/)).toHaveCount(0);

  await expect(count).toHaveAccessibleName('1');
  const list = worktrees.getByTestId('worktrees-list');
  const collapse = worktrees.getByTestId('worktrees-collapse');
  await expect(list).toHaveCount(0);
  await expect(collapse).toHaveAccessibleName('Expand Worktrees');
  await collapse.tap();
  await expect(collapse).toHaveAccessibleName('Collapse Worktrees');
  // macOS exposes AccessKit ListItem as a group; the row ID contains the sandbox path.
  await expect(list.getByRole('group', /^feature-abc-140-paging, Linked worktree, Repository shop, .*\/feature-abc-140-paging, branch feature\/ABC-140-paging(?:,|$)/)).toBeVisible();
});
