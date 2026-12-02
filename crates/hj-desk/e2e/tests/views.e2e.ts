import { test } from '@e2e-dev/desktop';
import { expect } from 'e2e';

// The demo uses its own settings file, memory Trackers, and a fake hc runner.
test.beforeEach(async ({ app, screen }) => {
  await app.open();
  await expect(screen.getByTestId('tickets-view-add')).toBeEnabled({ timeout: 15_000 });
});

test('a query can be tested before adding a selected view', async ({ screen }) => {
  await screen.getByTestId('tickets-view-add').tap();
  await screen.getByRole('menuitem', 'Write a query…').tap();
  await screen.getByRole('textbox', 'Name').fill('Payment tickets');
  await screen.getByTestId('view-field-query').fill('PAY');
  await screen.getByRole('button', 'Test', { exact: true }).tap();
  await expect(screen.getByText('3 tickets', { exact: true })).toBeVisible();
  await expect(screen.getByText('PAY-21: Refund webhook retries forever', { exact: true })).toBeVisible();

  await screen.getByRole('button', 'Add view').tap();
  await expect(screen.getByRole('tab', 'Payment tickets')).toBeSelected();
  await expect(screen.getByRole('group', /^PAY-21: /)).toBeVisible();
});

test('the demo Herdr agent writes a view which the settings watcher selects', async ({ screen }) => {
  await screen.getByTestId('tickets-view-add').tap();
  await screen.getByRole('menuitem', 'Make with an agent in Herdr…').tap();
  await expect(screen.getByText(/Tool limit: View test and Create-only View commands/)).toBeVisible();
  await screen.getByTestId('view-ask-text').fill('Open bugs assigned to me');
  await screen.getByRole('button', 'Ask agent').tap();

  const pending = screen.getByText(/Making .* in Herdr/);
  await expect(pending).toBeVisible();
  await expect(screen.getByTestId('tickets-view-agent')).toBeEnabled();
  await expect(screen.getByRole('tab', 'My agent view')).toBeSelected();
  await expect(pending).toBeHidden();
  await expect(screen.getByRole('group', /^ABC-134: /)).toBeVisible();
});
