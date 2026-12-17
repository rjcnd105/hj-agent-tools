import { test } from '@e2e-dev/desktop';
import { expect } from 'e2e';

test('Fetch stays visible and leaves Work and Filter usable until completion or Stop', async ({ app, screen }) => {
  await app.open();
  const fetch = screen.getByTestId('toolbar-fetch');
  const progress = screen.getByTestId('footer-open-git-log');
  const stop = screen.getByTestId('footer-stop-activity');
  const logs = screen.getByTestId('git-logs-panel');
  await expect(fetch).toBeEnabled({ timeout: 15_000 });
  await expect(progress).toHaveCount(0);
  await fetch.tap();
  await expect(progress).toHaveAccessibleName(/Show Git logs for Fetch.*shop/);
  await progress.tap();
  await expect(logs).toBeVisible();
  // AccessKit exposes the selectable log rows as switches on macOS.
  const running = logs.getByRole('switch', /fetch --all.*Running$/);
  await expect(running).toBeVisible();

  const work = screen.getByRole('list', 'Work items and refs');
  const mail = work.getByRole('group', /^feature\/[^,]+-password-reset-mail, blocked agent(?:,|$)/);
  await mail.tap();
  await expect(mail).toBeSelected();
  const filter = screen.getByTestId('desk-filter');
  await filter.fill('ABC-140');
  await expect(filter).toHaveValue('ABC-140');
  await expect(mail).toHaveCount(0);
  await expect(work.getByRole('group', 'feature/ABC-140-paging', { exact: true }).first()).toBeVisible();
  await expect(running).toBeVisible();
  await expect(progress).toBeVisible();

  await expect(logs.getByRole('switch', /fetch --all.*Exit 0/)).toBeVisible({ timeout: 15_000 });
  await expect(progress).toHaveCount(0);
  await expect(stop).toHaveCount(0);

  await fetch.tap();
  await expect(running).toBeVisible();
  await stop.tap();
  // Stop allows five seconds for the process group to exit before escalating.
  await expect(logs.getByRole('switch', /fetch --all.*Cancelled/)).toBeVisible({ timeout: 10_000 });
  await expect(progress).toHaveCount(0);
  await expect(stop).toHaveCount(0);
});
