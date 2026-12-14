import { test } from '@e2e-dev/desktop';
import { expect } from 'e2e';

test('a native AX client can address demo landmarks and switch panes', async ({ app, screen }) => {
  await app.open();
  await expect(screen.getByTestId('toolbar-repo')).toHaveAccessibleName('Repository shop', { timeout: 15_000 });
  for (const [id, label] of [
    ['tickets-pane', 'Tickets pane'],
    ['work-pane', 'Work pane'],
    ['pull-requests-pane', 'Pull requests pane'],
    ['graph-pane', 'Graph pane'],
    ['summary-pane', 'Summary pane'],
  ]) {
    await expect(screen.getByTestId(id)).toHaveAccessibleName(label);
  }
  await expect(screen.getByTestId('detail-pane')).toHaveCount(0);
  await expect(screen.getByTestId('desk-filter')).toHaveAccessibleName('Filter Tickets, Work, Worktrees and Pull requests');
  await screen.getByTestId('graph-show-refs').tap();
  await expect(screen.getByTestId('graph-refs-list')).toHaveAccessibleName('Repository refs');
  await expect(screen.getByTestId('graph-ref-shop-item-dev')).toHaveAccessibleName('dev');
  await screen.getByTestId('graph-show-history').tap();
  await expect(screen.getByTestId('graph-list')).toHaveAccessibleName('Commit history');
  await expect(screen.getByTestId('graph-resize-author')).toHaveAccessibleName('Resize Author');
  await screen.getByTestId('tickets-row-ABC-135').tap();
  await expect(screen.getByTestId('detail-pane')).toHaveAccessibleName('Detail pane');
  await expect(screen.getByTestId('detail-comment-input')).toHaveAccessibleName('Add a comment');
  await expect(screen.getByTestId('detail-comment-submit')).toBeDisabled();
  const closeDetail = screen.getByTestId('detail-close');
  await expect(closeDetail).toHaveAccessibleName('Close detail');
  await closeDetail.tap();
  await expect(screen.getByTestId('detail-pane')).toHaveCount(0);
  await screen.getByTestId('titlebar-bell').tap();
  await expect(screen.getByTestId('inbox')).toHaveAccessibleName('Needs you');
});

test('stage a hunk and review the index without closing Changes', async ({ app, screen }) => {
  await app.open();
  const work = screen.getByRole('list', 'Work items and refs');
  await work.getByRole('group', /^feature\/[^,]+-password-reset-mail, blocked agent(?:,|$)/).tap();
  await screen.getByTestId('detail-review-staged').tap();
  await expect(screen.getByTestId('diff-mode-diff-src/mail.ts')).toBeVisible();
  await expect(screen.getByTestId('diff-mode-diff-README.md')).toHaveCount(0);
  await screen.getByTestId('diff-unstaged').tap();
  await screen.getByRole('button', 'Stage hunk', { exact: true }).tap();
  await expect(screen.getByTestId('detail-toggle-staged-README.md')).toBeVisible();
  await screen.getByTestId('diff-staged').tap();
  await expect(screen.getByTestId('diff-mode-diff-README.md')).toBeVisible();
  await screen.getByTestId('detail-toggle-staged-README.md').tap();
  await expect(screen.getByTestId('detail-toggle-unstaged-README.md')).toBeVisible();
  await expect(screen.getByTestId('diff-mode-diff-src/mail.ts')).toBeVisible();
});

test('same-name Settings Views retain distinct native identities after reorder', async ({ app, screen }) => {
  await app.open();
  await expect(screen.getByTestId('toolbar-repo')).toHaveAccessibleName('Repository shop', { timeout: 15_000 });
  await screen.getByTestId('desk-settings').tap();
  await screen.getByTestId('settings-nav-views').tap();
  const settings = screen.getByRole('dialog', 'Settings');
  await settings.getByRole('textbox', 'Name', { exact: true }).fill('Sprint');

  const mine = settings.getByTestId('settings-view-row-mine');
  const sprint = settings.getByTestId('settings-view-row-sprint');
  const moveMineDown = mine.getByTestId('settings-view-down-mine');
  const moveSprintDown = sprint.getByTestId('settings-view-down-sprint');
  const assertDistinct = async () => {
    await expect(mine).toHaveCount(1);
    await expect(sprint).toHaveCount(1);
    await expect(mine).toHaveAccessibleName('Sprint (mine)');
    await expect(sprint).toHaveAccessibleName('Sprint (sprint)');
    await expect(mine.getByTestId('settings-view-remove-mine')).toHaveAccessibleName('Remove Sprint (mine)');
    await expect(sprint.getByTestId('settings-view-remove-sprint')).toHaveAccessibleName('Remove Sprint (sprint)');
  };
  await assertDistinct();
  await expect(moveMineDown).toBeEnabled();
  await expect(moveSprintDown).toBeDisabled();
  await moveMineDown.tap();
  await assertDistinct();
  await expect(moveMineDown).toBeDisabled();
  await expect(moveSprintDown).toBeEnabled();
  await expect(settings.getByRole('textbox', 'Name', { exact: true })).toHaveValue('Sprint');
  await settings.getByTestId('settings-cancel').tap();
});
