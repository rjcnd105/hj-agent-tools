import { test } from '@e2e-dev/desktop';
import { expect } from 'e2e';

test('reviews two checked pull requests and opens a result', async ({ app, screen }) => {
  await app.open();
  await expect(screen.getByTestId('toolbar-repo')).toHaveAccessibleName('Repository shop');

  await screen.getByRole('checkbox', 'Select pull request #7 for review').check();
  await screen.getByRole('checkbox', 'Select pull request #5 for review').check();
  await expect(screen.getByTestId('work-bulk-count')).toHaveAccessibleName('2 selected');
  await screen.getByRole('button', 'Review 2 pull requests', { exact: true }).tap();
  const sheet = screen.getByRole('dialog', 'Review 2 pull requests', { exact: true });
  await expect(sheet).toBeVisible();
  await sheet.getByRole('button', 'Start 2 reviews', { exact: true }).tap();

  const reviews = screen.getByTestId('menu-reviews-log');
  const rows = reviews.getByRole('button', /^#(?:5|7) /);
  await expect(rows).toHaveCount(2);
  await reviews.getByRole('button', /^#7 /).tap();
  await expect(screen.getByTestId('diff-review-panel')).toBeVisible();
});
