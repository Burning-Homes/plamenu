import { test, expect } from '../fixtures.mjs';
import { signIn } from '../session.mjs';

test('Home fits ordered columns, preserves drafts and publishes replies in place', async ({ page }) => {
  await signIn(page);
  await expect(page.locator('.home-columns')).toHaveCount(0);
  await page.goto('/compose');
  await page.locator('textarea[name=status]').fill('A post to answer from a Home column');
  await page.locator('button[name=op][value=post]').click();
  await page.waitForURL(url => /^\/@[^/]+\/\d+$/.test(url.pathname));
  const id = new URL(page.url()).pathname.split('/').pop();

  await page.setViewportSize({ width: 1200, height: 800 });
  const requests = [];
  page.on('request', request => requests.push(new URL(request.url()).pathname));
  await page.goto('/');
  const launch = page.getByRole('button', { name: 'Home settings' });
  const dialog = page.getByRole('dialog');
  const save = dialog.getByRole('button', { name: 'Save' });
  await launch.click();
  await dialog.getByLabel('Use multiple columns').check();
  await dialog.getByLabel('View to add').selectOption('/search');
  await dialog.getByRole('button', { name: 'Add', exact: true }).click();
  await dialog.locator('li').last().getByTitle('Move up').click();
  await save.click();

  const panes = page.locator('.home-pane:visible');
  const editor = panes.locator('textarea[name=status]');
  await expect(panes).toHaveCount(2);
  await expect(editor).toBeVisible();
  await editor.fill('Unfinished draft');
  await launch.click();
  await expect(dialog.locator('fieldset').first().locator('legend')).toHaveText('Filters');
  await dialog.getByLabel('Hide replies').check();
  await save.click();
  await expect(page).toHaveURL(/exclude_replies=true/);
  await expect(editor).toHaveValue('Unfinished draft');
  await launch.click();
  await dialog.getByRole('button', { name: 'Clear filters' }).click();
  await save.click();
  await expect(page).toHaveURL(/\/$/);
  await expect(editor).toHaveValue('Unfinished draft');
  expect(requests).not.toContain('/notifications');
  expect(requests).not.toContain('/search');

  const reply = panes.first().locator(`a[data-reply-to="${id}"]`).first();
  await reply.click();
  await expect(panes.locator('[name=in_reply_to_id]')).toHaveValue(id);
  await expect(editor).toBeFocused();
  await panes.getByRole('button', { name: 'Back to new post' }).click();
  await expect(editor).toHaveValue('Unfinished draft');
  await reply.click();
  await expect(panes.locator('[name=in_reply_to_id]')).toHaveValue(id);
  await editor.fill('Answered from Home');
  await panes.locator('button[name=op][value=post]').click();
  await expect(panes.getByRole('link', { name: 'View published post' })).toBeVisible();
  await expect(editor).toHaveValue('Unfinished draft');
  await expect(page).toHaveURL(url => url.pathname === '/');

  await page.setViewportSize({ width: 320, height: 700 });
  await expect(panes).toHaveCount(0);
  await expect(page.locator('main > .column .feed')).toBeVisible();
  await expect(page.locator('main > .column a[data-reply-to]').first()).toHaveAttribute('href', /#post-/);
  await page.setViewportSize({ width: 1440, height: 800 });
  await expect(panes).toHaveCount(3);
  await expect(editor).toHaveValue('Unfinished draft');
  await page.reload();
  await expect(panes.nth(2)).toHaveAttribute('aria-label', 'Search');
  const query = panes.nth(2).getByRole('combobox', {name: 'Search', exact: true});
  await expect(query).toHaveAttribute('aria-autocomplete', 'list');
  await query.fill('developer');
  await query.press('Enter');
  await expect(panes.nth(2).locator('header a').first()).toHaveAttribute('href', '/search?q=developer');
  await expect(page).toHaveURL(url => url.pathname === '/');
  expect(requests).not.toContain('/notifications');

  await launch.click();
  await dialog.getByLabel('Use multiple columns').uncheck();
  await save.click();
  await expect(page.locator('.home-columns')).toHaveCount(0);
  await expect(page.locator('main > .column .feed')).toBeVisible();
  await page.reload();
  await expect(page.locator('.home-columns')).toHaveCount(0);
});

test('Live Home works independently of columns and skips a hidden feed', async ({ page }) => {
  await page.setViewportSize({ width: 1200, height: 800 });
  await page.clock.install();
  await signIn(page);
  const launch = page.getByRole('button', { name: 'Home settings' });
  const home = page.locator('.sidebar a.nav-link[href="/"]');
  const dialog = page.getByRole('dialog');
  const save = dialog.getByRole('button', { name: 'Save' });
  const live = dialog.getByLabel('Update feeds automatically');
  const multi = dialog.getByLabel('Use multiple columns');
  const requests = [];
  page.on('request', request => {
    if (request.resourceType() === 'fetch') requests.push(new URL(request.url()).pathname);
  });
  const tick = async () => {
    requests.length = 0;
    await page.clock.fastForward(31_000);
  };
  await tick();
  expect(requests).not.toContain('/');
  const row = await home.boundingBox();
  const gear = await launch.boundingBox();
  expect(gear.x).toBeGreaterThanOrEqual(row.x + row.width - 1);
  expect(Math.abs(gear.y - row.y)).toBeLessThan(2);
  await launch.click();
  await expect(dialog.getByRole('heading')).toHaveText('Home settings');
  await expect(dialog.locator('.home-layout__columns legend')).toContainText('beta');
  await expect(live).not.toBeChecked();
  await expect(multi).not.toBeChecked();
  await live.check();
  await save.click();
  await page.reload();
  await expect(launch).toBeVisible();
  await expect(page.locator('.home-columns')).toHaveCount(0);

  async function publishElsewhere(text) {
    const other = await page.context().newPage();
    await other.goto('/compose');
    await other.locator('textarea[name=status]').fill(text);
    await other.locator('button[name=op][value=post]').click();
    await other.waitForURL(url => /^\/@[^/]+\/\d+$/.test(url.pathname));
    const id = new URL(other.url()).pathname.split('/').pop();
    await other.close();
    await page.bringToFront();
    return page.locator(`main .feed a[data-reply-to="${id}"]`);
  }
  const singlePost = await publishElsewhere('A fresh post for the live Home test');
  await tick();
  await expect(singlePost).toBeVisible();
  await launch.click();
  await expect(live).toBeChecked();
  await expect(multi).not.toBeChecked();
  await multi.check();
  await save.click();
  const editor = page.locator('.home-pane textarea[name=status]');
  await editor.fill('Keep this draft');
  const columnPost = await publishElsewhere('A fresh post for the column test');
  await page.setViewportSize({ width: 1200, height: 200 });
  const scroller = page.locator('.home-pane__body').first();
  const offset = await scroller.evaluate(el => {
    el.scrollTop = el.scrollHeight;
    return el.scrollTop;
  });
  expect(offset).toBeGreaterThan(0);
  await tick();
  expect(requests).not.toContain('/');
  await expect(columnPost).toHaveCount(0);
  await scroller.evaluate(el => { el.scrollTop = 0; });
  await page.setViewportSize({ width: 1200, height: 800 });
  await tick();
  await expect(columnPost).toBeVisible();
  expect(requests).not.toContain('/notifications');
  expect(requests).not.toContain('/compose');
  await expect(editor).toHaveValue('Keep this draft');
  await launch.click();
  await live.uncheck();
  await save.click();
  await tick();
  expect(requests).not.toContain('/');
  await expect(editor).toHaveValue('Keep this draft');
});

test('Home stays first and reverts to page scrolling at one column', async ({ page }) => {
  await page.setViewportSize({ width: 400, height: 600 });
  await signIn(page);
  const viewer = await page.locator('body').getAttribute('data-viewer');
  const home = page.locator('main > section.column');
  const gutters = () => home.evaluate(section => {
    const rect = section.getBoundingClientRect();
    return [rect.left, document.body.clientWidth - rect.right];
  });
  const initial = await gutters();
  expect(Math.abs(initial[0] - initial[1])).toBeLessThan(1);
  await page.goto('/public');
  expect(await gutters()).toEqual(initial);
  // Restore an older saved layout in which Home was removed.
  await page.evaluate(id => {
    localStorage.setItem('plamenu.home-columns.v1.' + id, JSON.stringify({
      enabled: true, columns: [{ path: '/notifications' }, { path: '/compose' }],
    }));
  }, viewer);
  const inbox = [];
  page.on('request', request => {
    if (new URL(request.url()).pathname === '/notifications') inbox.push(request);
  });
  await page.goto('/');
  await expect(home).toBeVisible();
  await expect(page.locator('.home-columns')).toBeHidden();
  expect(await gutters()).toEqual(initial);
  expect(inbox).toHaveLength(0);

  await page.setViewportSize({ width: 800, height: 700 });
  const launch = page.getByRole('button', { name: 'Home settings' });
  const link = page.locator('.sidebar a.nav-link[href="/"]');
  await expect(launch).toBeVisible();
  const settings = await launch.boundingBox();
  const row = await link.boundingBox();
  expect(settings.y).toBeGreaterThanOrEqual(row.y + row.height - 1);
  expect(settings.width).toBeCloseTo(row.width, 0);
  await launch.click();
  const dialog = page.getByRole('dialog');
  const rows = dialog.locator('li');
  await expect(rows.first()).toContainText('Home');
  await expect(rows.first().getByRole('button')).toHaveCount(0);
  await expect(rows.nth(1).getByTitle('Move up')).toBeDisabled();
  await dialog.getByRole('button', { name: 'Save' }).click();
  await page.setViewportSize({ width: 1200, height: 800 });
  await expect(page.locator('.home-pane:visible').first()).toHaveAttribute('aria-label', 'Home');
  await expect.poll(() => inbox.length).toBe(1);
  expect(await inbox[0].headerValue('x-plamenu-viewer')).toBe(viewer);
  await launch.click();
  await rows.last().getByTitle('Remove').click();
  await rows.last().getByTitle('Remove').click();
  await dialog.getByRole('button', { name: 'Save' }).click();
  await expect(home).toBeVisible();
  await expect(page.locator('.home-columns')).toHaveCount(0);
});
