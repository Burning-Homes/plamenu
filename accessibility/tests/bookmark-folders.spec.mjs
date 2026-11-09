import { test, expect } from '../fixtures.mjs';
import { signIn } from '../session.mjs';

// Both renderings save on the first click and apply each folder choice immediately.
for (const enhanced of [true, false]) {
  const surface = enhanced ? 'post menu' : 'standalone page @no-js';
  test(`bookmark folders: select, revisit and remove using the ${surface}`, async ({ page }) => {
    await signIn(page);
    await page.goto('/settings/preferences');
    const pref = page.getByRole('checkbox', { name: /^Use bookmark folders/ });
    await expect(pref).not.toBeChecked();
    await pref.check();
    await page.locator('form[action="/web/settings/preferences"] button[type=submit]').click();
    await page.waitForURL('**/settings/preferences?saved=1');

    await page.goto('/bookmarks');
    await page.getByRole('link', { name: 'Manage bookmark folders' }).click();
    const manager = page.locator('form[action="/web/bookmark-folders"]');
    await manager.getByLabel('New folder name').fill('Read later');
    await manager.getByRole('button', { name: 'Create folder' }).click();
    await expect(page.getByRole('heading', { name: 'Read later' })).toBeVisible();

    const rename = page.getByRole('button', { name: 'Rename folder' });
    const del = page.getByRole('button', { name: 'Delete folder' });
    const [renameBox, deleteBox] = await Promise.all([rename.boundingBox(), del.boundingBox()]);
    expect(Math.abs(renameBox.y - deleteBox.y)).toBeLessThan(2);
    if (test.info().project.name === 'chromium-mobile') {
      await page.locator('.bookmark-folders__item').screenshot({ path: test.info().outputPath('folder-actions.png') });
    }

    await page.goto('/compose');
    await page.locator('textarea[name=status]').fill('A post in two bookmark folders.');
    await page.locator('button[name=op][value=post]').click();
    await page.waitForURL(url => /\/@[^/]+\/\d+/.test(url.pathname));
    const post = page.url();
    const trigger = page.locator('[data-bookmark-picker]').first();
    const panel = enhanced ? page.locator('.bookmark-pop [data-bookmark-panel]') : page.locator('main [data-bookmark-panel]');
    const remove = panel.getByRole('button', { name: 'Remove bookmark' });
    const reading = panel.getByRole('button', { name: 'Read later', exact: true });
    const recipes = panel.getByRole('button', { name: 'Recipes', exact: true });
    const status = new URL(post).pathname.split('/').pop();
    const bookmarkPath = `/web/statuses/${status}/bookmark`;
    const changePath = `/web/statuses/${status}/bookmark-folders/change`;
    const requests = [];
    page.on('request', request => {
      const path = new URL(request.url()).pathname;
      if (path.startsWith(bookmarkPath)) requests.push(path);
    });
    if (enhanced) {
      // Keep the save off the server until the real menu has opened, accepted
      // a folder choice, closed, and reopened with that choice still checked.
      let release;
      const gate = new Promise(resolve => { release = resolve; });
      await page.route('**' + bookmarkPath, async route => { await gate; await route.continue(); }, { times: 1 });
      const saved = page.waitForResponse(res => new URL(res.url()).pathname === bookmarkPath && res.status() === 204);
      const changed = page.waitForResponse(res => new URL(res.url()).pathname === changePath && res.status() === 204);
      try {
        await trigger.press('Enter');
        await expect(remove).toBeVisible();
        await expect(trigger).toHaveAccessibleName('Edit saved bookmark');
        await reading.click();
        await expect(reading).toHaveAttribute('aria-pressed', 'true');
        await page.keyboard.press('Escape');
        await trigger.press('Enter');
        await expect(reading).toHaveAttribute('aria-pressed', 'true');
        expect(requests).toEqual([bookmarkPath]);
      } finally {
        release();
      }
      await Promise.all([saved, changed]);
      await expect(reading).toBeEnabled();
    } else {
      await trigger.press('Enter');
      await expect(remove).toBeVisible();
    }
    const listing = await page.request.get('/bookmarks');
    expect(await listing.text()).toContain('A post in two bookmark folders.');
    if (enhanced) {
      await expect(page).toHaveURL(post);
      await expect(page.getByRole('dialog')).toHaveCount(0);
      const [icon, popup] = await Promise.all([trigger.boundingBox(), page.locator('.bookmark-pop').boundingBox()]);
      expect(Math.min(Math.abs(icon.y - (popup.y + popup.height)), Math.abs(popup.y - (icon.y + icon.height)))).toBeLessThan(12);
      expect(popup.x).toBeGreaterThanOrEqual(0);
      expect(popup.x + popup.width).toBeLessThanOrEqual(page.viewportSize().width);
      // Dismissing the menu never undoes the initial save.
      await page.keyboard.press('Escape');
      await expect(trigger).toBeFocused();
      await expect(trigger).toHaveAccessibleName('Edit saved bookmark');
      await trigger.press('Enter');
    }
    // Removing the bookmark also clears all of its folder choices.
    await remove.click();
    await expect(trigger).toHaveAccessibleName('Bookmark');
    await trigger.press('Enter');
    await reading.click();
    await expect(reading).toHaveAttribute('aria-pressed', 'true');
    await panel.getByRole('textbox', { name: 'New folder name' }).fill('Recipes');
    await panel.getByRole('button', { name: 'Create folder' }).click();
    await expect(recipes).toHaveAttribute('aria-pressed', 'true');
    await expect(reading).toHaveAttribute('aria-pressed', 'true');
    if (test.info().project.name === 'chromium-desktop') {
      await page.screenshot({ path: test.info().outputPath('bookmark-menu.png') });
    }
    await reading.click();
    await expect(reading).toHaveAttribute('aria-pressed', 'false');
    await expect(reading).toBeEnabled();
    if (enhanced) {
      await page.mouse.click(2, 2);
      await expect(panel).toBeHidden();
    } else {
      await panel.getByRole('link', { name: 'Back' }).click();
    }
    await page.reload();
    const previousRequests = requests.length;
    await trigger.press('Enter');
    await expect(reading).toHaveAttribute('aria-pressed', 'false');
    await expect(recipes).toHaveAttribute('aria-pressed', 'true');
    if (enhanced) expect(requests.slice(previousRequests)).toEqual([]);

    await page.goto('/bookmarks');
    await page.getByRole('link', { name: 'Recipes', exact: true }).click();
    await expect(page.getByRole('heading', { name: 'Recipes' })).toBeVisible();
    await expect(page.getByText('A post in two bookmark folders.', { exact: true })).toBeVisible();
    await trigger.press('Enter');
    await remove.click();
    await expect(page.getByText('No bookmarks in this folder yet.')).toBeVisible();
    await page.goto(post);
    await expect(trigger).toHaveAccessibleName('Bookmark');
    if (enhanced) {
      // A failed save rolls the bookmark back, reports the failure even if
      // dismissed, and drops any folder edit that depended on that save.
      let fail;
      const gate = new Promise(resolve => { fail = resolve; });
      await page.route('**' + bookmarkPath, async route => { await gate; await route.fulfill({ status: 503 }); }, { times: 1 });
      const beforeFailure = requests.length;
      try {
        await trigger.press('Enter');
        await reading.click();
        await page.keyboard.press('Escape');
      } finally {
        fail();
      }
      await expect(trigger).toHaveAccessibleName('Bookmark');
      await expect(page.getByRole('alert')).toBeVisible();
      expect(requests.slice(beforeFailure)).toEqual([bookmarkPath]);
      await trigger.press('Enter');
      await expect(reading).toHaveAttribute('aria-pressed', 'false');
      await remove.click();
      await expect(trigger).toHaveAccessibleName('Bookmark');
    }
  });
}
