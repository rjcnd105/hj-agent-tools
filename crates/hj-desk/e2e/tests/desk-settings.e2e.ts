import { test } from '@e2e-dev/desktop';
import { expect } from 'e2e';

// A desk is one top tab, like a GitKraken project. Each demo launch starts
// from a fresh sandbox, so a rename here never outlives the test.
test.beforeEach(async ({ app, screen }) => {
  await app.open();
  await expect(screen.getByTestId('toolbar-repo')).toHaveAccessibleName('Repository shop');
});

test('the Desk tab strip opens a named New Desk dialog without changing its tabs on cancel', async ({ screen }) => {
  await screen.getByTestId('desk-add').tap();
  const dialog = screen.getByRole('dialog', 'New Desk');
  await expect(dialog.getByRole('textbox', 'Desk name')).toBeVisible();
  await dialog.getByRole('button', 'Cancel').tap();
  await expect(dialog).toBeHidden();
  await expect(screen.getByTestId('desk-tab-Shop')).toBeSelected();
});

test('renaming a desk renames its tab and keeps it chosen', async ({ screen }) => {
  await screen.getByTestId('titlebar-profile').tap();
  await screen.getByTestId('settings-desk-rename').tap();
  await screen.getByTestId('settings-desk-name').fill('Storefront');

  await screen.getByTestId('settings-desk-rename-submit').tap();

  await expect(screen.getByRole('combobox', 'Desk')).toHaveValue('Storefront');
  await expect(screen.getByTestId('desk-tab-Storefront')).toBeSelected();
  await expect(screen.getByTestId('desk-tab-Shop')).toBeHidden();
  await expect(screen.getByTestId('titlebar-profile')).toHaveAccessibleName('Accounts for Storefront');
});

test('after Jira is disconnected, the ticket list offers to connect it again', async ({ screen }) => {
  await screen.getByRole('tab', 'Pay').tap();
  await screen.getByTestId('titlebar-profile').tap();
  await screen.getByTestId('settings-connect-jira-disconnect').tap();
  await screen.getByTestId('settings-connect-jira-disconnect-confirm').tap();
  // A Connections change applies at once, so the footer only offers Close.
  await expect(screen.getByRole('dialog', 'Settings').getByRole('button', 'Cancel')).toBeHidden();
  await screen.getByTestId('settings-close').tap();

  await expect(screen.getByRole('dialog', 'Settings')).toBeHidden();
  await expect(screen.getByText('No tracker is connected to Pay')).toBeVisible();
  await screen.getByRole('button', 'Connect Jira').tap();

  await expect(screen.getByRole('combobox', 'Desk')).toHaveValue('Pay');
  await expect(screen.getByTestId('settings-connect-jira-open')).toHaveAccessibleName('Connect');
});
