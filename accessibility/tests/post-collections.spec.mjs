import { test, expect } from '../fixtures.mjs';
import { signIn } from '../session.mjs';

for (const enhanced of [true, false]) {
  test(`post collection order and removal ${enhanced ? 'in place' : 'with forms @no-js'}`, async ({ page }) => {
    await signIn(page);
    await page.goto('/post-collections/new');
    await page.locator('.pc-editor input[name=title]').fill('Field notes');
    await page.locator('.pc-editor button[type=submit]').click();
    await page.waitForURL(url => /^\/post-collections\/\d+$/.test(url.pathname));
    const collection = page.url();
    const navigations = [];
    page.on('request', request => {
      if (request.isNavigationRequest() && request.frame() === page.mainFrame()) {
        navigations.push(request.url());
      }
    });

    for (const text of ['First sighting', 'Second sighting']) {
      await page.goto('/compose');
      await page.locator('textarea[name=status]').fill(text);
      await page.locator('button[name=op][value=post]').click();
      await page.waitForURL(url => /^\/@[^/]+\/\d+$/.test(url.pathname));
      const id = new URL(page.url()).pathname.split('/').pop();
      await page.goto('/post-collections/add/' + id);
      const picker = page.locator('[data-pc-picker]').filter({ hasText: 'Field notes' });
      navigations.length = 0;
      await picker.getByRole('button', { name: 'Add', exact: true }).press('Enter');
      await expect(picker.getByRole('button', { name: 'Remove' })).toBeVisible();
      if (enhanced) expect(navigations).toEqual([]);
    }

    await page.goto(collection);
    const rows = page.locator('.pc-item');
    const action = (row, name) => row.locator('.pc-tools').getByRole('button', { name, exact: true });
    const first = rows.filter({ hasText: 'First sighting' });
    const second = rows.filter({ hasText: 'Second sighting' });
    await expect(rows).toHaveCount(2);
    navigations.length = 0;
    await expect(action(first, 'Move up')).toBeDisabled();
    await expect(action(second, 'Move down')).toBeDisabled();
    if (enhanced) {
      await first.evaluate(node => { node.dataset.retained = 'true'; });
      await page.route('**/web/post-collections/*', route => route.fulfill({ status: 422 }), { times: 1 });
      await action(first, 'Move down').press('Enter');
      await expect(first.getByRole('alert')).toBeVisible();
      await expect(rows.first()).toContainText('First sighting');
    }
    await action(first, 'Move down').press('Enter');
    await expect(rows.first()).toContainText('Second sighting');
    await expect(action(first, 'Move down')).toBeDisabled();
    if (enhanced) {
      await expect(first).toHaveAttribute('data-retained', 'true');
      await expect(action(first, 'Move up')).toBeFocused();
      await expect(first.getByRole('alert')).toHaveCount(0);
    }
    await action(first, 'Move up').press('Enter');
    await expect(rows.first()).toContainText('First sighting');
    await action(second, 'Remove').press('Enter');
    await expect(rows).toHaveCount(1);
    await expect(action(first, 'Move down')).toBeDisabled();
    await action(first, 'Remove').press('Enter');
    await expect(rows).toHaveCount(0);
    await expect(page.locator('.pc-contents')).toContainText('Add to collection');
    if (enhanced) expect(navigations).toEqual([]);
    await page.reload();
    await expect(page.locator('.pc-contents')).toContainText('Add to collection');
  });
}
