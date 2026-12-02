import { test } from '@e2e-dev/desktop';
import { expect } from 'e2e';

// The demo answers every Connect check itself: it refuses the token `wrong`,
// accepts any other as "Demo User", and keeps tokens in an in-memory keychain.
// No real site or keychain is touched.
test.beforeEach(async ({ app, screen }) => {
  await app.open();
  await expect(screen.getByTestId('toolbar-repo')).toHaveAccessibleName('Repository shop');
  await screen.getByTestId('titlebar-profile').tap();
  await expect(screen.getByTestId('settings-connect-jira')).toBeVisible();
});

test('a refused Jira token keeps the form and says why', async ({ screen }) => {
  await screen.getByTestId('settings-connect-jira-open').tap();
  await screen.getByTestId('settings-connect-jira-token').fill('wrong');

  await screen.getByTestId('settings-connect-jira-submit').tap();

  await expect(screen.getByTestId('settings-connect-jira-message')).toHaveAccessibleName(/did not accept this email and token/);
  await expect(screen.getByTestId('settings-connect-jira-token')).toBeVisible();
  await expect(screen.getByTestId('settings-connect-jira-host')).toHaveValue('example.atlassian.net');
});

test('an accepted Jira token connects and closes the form', async ({ screen }) => {
  await screen.getByTestId('settings-connect-jira-open').tap();
  await screen.getByTestId('settings-connect-jira-token').fill('demo-token');

  await screen.getByTestId('settings-connect-jira-submit').tap();

  await expect(screen.getByText(/Connected as Demo User/)).toBeVisible();
  await expect(screen.getByTestId('settings-connect-jira-token')).toBeHidden();
});

test('disconnecting Jira asks first, then marks it not connected', async ({ screen }) => {
  await screen.getByTestId('settings-connect-jira-disconnect').tap();
  await screen.getByTestId('settings-connect-jira-disconnect-confirm').tap();

  await expect(screen.getByTestId('settings-connect-jira-status')).toHaveAccessibleName('Not connected');
  await expect(screen.getByTestId('settings-connect-jira-open')).toHaveAccessibleName('Connect');
});

test('disconnecting Slack falls back to the token every desk shares', async ({ screen }) => {
  await screen.getByTestId('settings-connect-slack-disconnect').tap();
  await screen.getByTestId('settings-connect-slack-disconnect-confirm').tap();

  await expect(screen.getByTestId('settings-connect-slack-status')).toHaveAccessibleName('Using the shared token');
});
