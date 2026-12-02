import { test } from '@e2e-dev/desktop';
import { expect } from 'e2e';

// The first row is GitKraken's tab strip with desks in place of projects:
// desk tabs, +, the full tab list, then the bell, Settings and the profile.
test.beforeEach(async ({ app, screen }) => {
  await app.open();
  await expect(screen.getByTestId('toolbar-repo')).toHaveAccessibleName('Repository shop');
});

test('the tab list switches to the chosen desk', async ({ screen }) => {
  await screen.getByTestId('titlebar-desk-list').tap();
  await screen.getByRole('menuitem', 'Pay').tap();

  await expect(screen.getByRole('tab', 'Pay')).toBeSelected();
  await expect(screen.getByTestId('toolbar-repo')).toHaveAccessibleName('Repository pay');
  await expect(screen.getByTestId('titlebar-profile')).toHaveAccessibleName('Accounts for Pay');
});

test('the bell shows Needs you independently of the activity log', async ({ screen }) => {
  await expect(screen.getByTestId('titlebar-bell')).toHaveAccessibleName('Needs you, 1 blocked, 1 done');
  await expect(screen.getByRole('tab', 'Activity')).toBeHidden();

  await screen.getByTestId('titlebar-bell').tap();

  await expect(screen.getByTestId('inbox')).toBeVisible();
  await expect(screen.getByTestId('inbox-count')).toHaveAccessibleName('1 blocked · 1 done');
  await expect(screen.getByRole('tab', 'Activity')).toBeHidden();
});

test('the profile opens the connections of the active desk', async ({ screen }) => {
  await screen.getByTestId('titlebar-profile').tap();

  const settings = screen.getByRole('dialog', 'Settings');
  await expect(settings.getByRole('combobox', 'Desk')).toHaveValue('Shop');
  await expect(settings.getByTestId('settings-connect-jira')).toBeVisible();
  await expect(settings.getByTestId('settings-connect-slack')).toBeVisible();
});
