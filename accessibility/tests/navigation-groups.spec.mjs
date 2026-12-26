import { test, expect } from '../fixtures.mjs';
import { signIn } from '../session.mjs';

const destinations = {
  collections: ['Bookmarks', 'Favourites', 'Account Collections', 'Post Collections'],
  community: ['People', 'Groups', 'Discover'],
  media: ['Videos', 'Music', 'Apps'],
};

async function openMenu(page) {
  if (await page.locator('.sidebar').isVisible()) return page.locator('.sidebar');
  const drawer = page.locator('[data-drawer]');
  if (await drawer.getAttribute('open') === null) {
    await drawer.locator('summary.drawer__toggle').press('Enter');
  }
  return drawer.locator('.drawer__panel');
}

function group(menu, name) {
  return menu.locator(`[data-nav-group="${name}"]`);
}

async function toggle(menu, name) {
  await group(menu, name).locator('summary').press('Enter');
}

test('navigation remembers individual choices and reveals deep links without saving them', async ({ page }) => {
  await signIn(page);
  let menu = await openMenu(page);
  await expect(menu.locator('.nav-group[open]')).toHaveCount(0);
  for (const [name, titles] of Object.entries(destinations)) {
    await toggle(menu, name);
    await expect(group(menu, name).locator('a .nav-link__label')).toHaveText(titles);
  }
  await expect(menu.locator('.nav-group[open]')).toHaveCount(3);
  await expect(menu.locator('.account__link')).toBeInViewport();
  await expect(menu.locator('.nav-system a[href="/settings"]')).toBeInViewport();
  await toggle(menu, 'community');
  // Both copies share the user's choices, including the hidden copy.
  await expect(page.locator('[data-nav-group][open]')).toHaveCount(4);
  await menu.locator('a[href="/settings"]').press('Enter');
  await page.waitForURL(url => url.pathname.startsWith('/settings'));
  await expect(page.locator('main a[href="/settings/collections"]')).toHaveCount(0);
  menu = await openMenu(page);
  await expect(group(menu, 'collections')).toHaveAttribute('open', '');
  await expect(group(menu, 'media')).toHaveAttribute('open', '');
  await expect(group(menu, 'community')).not.toHaveAttribute('open', '');
  await page.goto('/people');
  menu = await openMenu(page);
  await expect(group(menu, 'community')).toHaveAttribute('open', '');
  await expect(menu.locator('a[aria-current="page"]')).toHaveText('People');
  await page.goto('/search');
  menu = await openMenu(page);
  await expect(group(menu, 'community')).not.toHaveAttribute('open', '');
  await expect(group(menu, 'collections')).toHaveAttribute('open', '');
  await toggle(menu, 'collections');
  await expect(page.locator('[data-nav-group="collections"][open]')).toHaveCount(0);
  await page.reload();
  menu = await openMenu(page);
  await expect(group(menu, 'collections')).not.toHaveAttribute('open', '');
  await expect(group(menu, 'media')).toHaveAttribute('open', '');
});

test('resizing swaps the full menu without losing groups or leaving an open overlay', async ({ page }, info) => {
  await page.setViewportSize({ width: 752, height: 934 });
  await page.emulateMedia({ colorScheme: 'dark' });
  await signIn(page);
  const toggleMenu = page.locator('.drawer__toggle');
  const panel = page.locator('.drawer__panel');
  const sidebar = page.locator('.sidebar');
  await expect(sidebar).toBeHidden();
  await expect(page.locator('.tabbar > a')).toHaveCount(4);
  const feed = await page.locator('main').boundingBox();
  await page.screenshot({ path: info.outputPath('narrow-home.png') });
  await toggleMenu.click();
  await expect(panel.locator('.account__link')).toBeInViewport();
  await expect(panel.locator('.compose-btn span')).toBeVisible();
  expect(await page.locator('main').boundingBox()).toEqual(feed);
  await page.screenshot({ path: info.outputPath('narrow-menu.png') });
  for (const name of Object.keys(destinations)) await toggle(panel, name);
  await expect(panel.locator('.nav-link__label:visible')).toHaveText(
    await sidebar.locator('.nav-link__label').allTextContents()
  );
  await page.keyboard.press('Escape');
  await expect(toggleMenu).toBeFocused();
  await expect(panel).toBeHidden();
  await toggleMenu.click();
  await page.mouse.click(700, 200);
  await expect(panel).toBeHidden();
  await expect(toggleMenu).toBeFocused();
  await toggleMenu.click();
  await page.locator('.tabbar > a').first().focus();
  await expect(panel).toBeHidden();
  await toggleMenu.click();
  await page.setViewportSize({ width: 1200, height: 934 });
  await expect(sidebar.locator('.nav-group[open]')).toHaveCount(3);
  await expect(page.locator('[data-drawer]')).not.toHaveAttribute('open', '');
  await page.setViewportSize({ width: 752, height: 934 });
  await expect(toggleMenu).toBeVisible();
  await expect(panel).toBeHidden();
});

for (const mode of ['', ' @no-js']) {
  test('standalone Account Collections, legacy bookmarks and keyboard access' + mode, async ({ page }) => {
    await signIn(page);
    const menu = await openMenu(page);
    await toggle(menu, 'collections');
    await menu.locator('a[href="/account-collections"]').press('Enter');
    await expect(page).toHaveURL(/\/account-collections$/);
    const main = page.locator('main');
    await expect(main.locator('h1')).toHaveText('Account Collections');
    await expect(main.locator('.settings__head')).toHaveCount(0);
    await main.getByRole('link', { name: 'New collection' }).press('Enter');
    await main.locator('input[name=name]').fill('Field naturalists');
    await main.getByRole('button', { name: 'Create collection' }).press('Enter');
    await page.waitForURL(url => /^\/account-collections\/\d+$/.test(url.pathname));
    const path = new URL(page.url()).pathname;
    await main.locator('.ac-edit summary').press('Enter');
    await main.locator('input[name=name]').fill('Field observers');
    await main.getByRole('button', { name: 'Save changes' }).press('Enter');
    await expect(main.locator('h1')).toHaveText('Field observers');
    await page.goto(path.replace('/account-collections', '/settings/collections') + '?saved=1');
    await expect(page).toHaveURL(url => url.pathname === path && url.search === '?saved=1');
    await expect(main.locator('h1')).toHaveText('Field observers');
    const active = await openMenu(page);
    await expect(group(active, 'collections')).toHaveAttribute('open', '');
    await expect(active.locator('a[aria-current="page"]')).toHaveText('Account Collections');
    await expect(active.locator('a[aria-current="page"]')).toBeInViewport();
  });
}
