import { test, expect } from '../fixtures.mjs';
import AxeBuilder from '@axe-core/playwright';
import { signIn } from '../session.mjs';

async function searchJourney(page, info) {
  await signIn(page);
  await page.goto('/search');
  await expect.soft(page.getByRole('heading', { name: 'Search', level: 1, exact: true })).toHaveCount(1, { timeout: 1500 });
  const input = page.locator('#search-q');
  await expect(input).toBeFocused();
  await input.fill('developer');
  await input.press('Enter');
  await expect(page.getByRole('heading', { name: 'People', exact: true })).toBeVisible();
  await expect(input).toHaveValue('developer');
  await page.locator('main .account-list a[href="/@developer"]').first().press('Enter');
  await expect(page).toHaveURL(/\/@developer$/);
  await page.goto('/search');
  const absent = `no_result_${info.project.name}_2026`;
  await input.fill(absent);
  await input.press('Enter');
  await expect(page.locator('main .empty')).toContainText(absent);
  await expect(input).toHaveValue(absent);
  await expect.soft(page.getByRole('heading', { name: 'Search', level: 1, exact: true })).toHaveCount(1, { timeout: 1500 });
  if (info.project.use.javaScriptEnabled !== false) {
    const result = await new AxeBuilder({page}).withTags(['wcag2a','wcag2aa','wcag21a','wcag21aa','wcag22aa']).analyze();
    expect.soft(result.violations.map(v=>({id:v.id,nodes:v.nodes.map(n=>n.target)}))).toEqual([]);
  }
}

test('search exposes its page heading and supports result and empty-state journeys', async ({page}, info) => searchJourney(page, info));
test('@no-js search exposes its page heading and supports result and empty-state journeys', async ({page}, info) => searchJourney(page, info));

async function refineAndSave(page, info) {
  await signIn(page);
  await page.goto('/search');
  await page.locator('.find-scope[data-search-scope="posts"]').press('Enter');
  await expect(page.locator('#search-q')).toHaveValue('');
  const filters = page.locator('details.find-filters');
  await filters.locator(':scope > summary').press('Enter');
  await filters.locator('select[name="f.in"]').selectOption('bookmarks');
  await filters.locator('input[name="f.from"]').fill('me');
  await filters.locator('button[type="submit"]').press('Enter');
  await expect(page.locator('.find-chip')).toHaveCount(2);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.locator('.find-chip').filter({ hasText: 'Bookmarks' }).press('Enter');
  await expect(page.locator('.find-chip')).toHaveCount(1);
  await page.goBack();
  await expect(page.locator('.find-chip')).toHaveCount(2);
  await page.locator('.find-save > summary').press('Enter');
  await page.locator('input[name="search_label"]').fill('Reading list');
  await page.locator('button[value="save"]').press('Enter');
  await expect(page).toHaveURL(/\/search\?saved=\d+$/);
  await expect(page.locator('.find-saved-head h2')).toHaveText('Reading list');
  if (info.project.use.javaScriptEnabled !== false) {
    await page.locator('[data-search-pin]').press('Enter');
    await expect(page.locator('.find-home-link')).toBeFocused();
    const savedUrl = new URL(page.url());
    await page.goto('/search?removed=' + savedUrl.searchParams.get('saved'));
    await page.goto(savedUrl.href);
    await expect(page.locator('[data-search-pin]')).toBeHidden();
    await page.locator('.find-save > summary').press('Enter');
    await page.locator('input[name="search_label"]').fill('Reading list II');
    await page.locator('button[value="update"]').press('Enter');
    await expect(page.locator('.find-saved-head h2')).toHaveText('Reading list II');
    await expect(page.locator('.find-home-link')).toBeVisible();
    await page.setViewportSize({ width: 1230, height: 850 });
    await page.locator('.find-home-link').press('Enter');
    const pane = page.locator('.home-pane').filter({ has: page.locator('[data-search-page]') });
    await expect(pane.locator('[data-search-sort]')).toHaveValue('received');
    await expect(pane.getByRole('link', {name:'Reading list II', exact:true})).toHaveCount(1);
    await expect(pane.locator('.find-saved-head')).toHaveCount(0);
    await expect(pane.locator('.find-chip')).toHaveCount(2);
    expect(await pane.evaluate(p => p.scrollWidth <= p.clientWidth + 1)).toBe(true);
    const input = pane.locator('.find-form input[name="q"]');
    await input.fill('https://apps.example/invite/do-not-log-this');
    const paths = [];
    page.on('request', request => paths.push(request.url()));
    await input.press('Enter');
    await expect(pane.locator('.find-message')).toContainText('excluded from search history');
    expect(paths.some(path => /do-not-log-this|csrf=/.test(path))).toBe(false);
    const restore = pane.getByRole('button', {name:'Return to saved search'});
    await restore.press('Enter');
    await expect(input).toBeFocused();
    await expect(pane.locator('.find-chip')).toHaveCount(2);
    await expect(restore).toBeHidden();
    expect(new URL(page.url()).pathname).toBe('/');
  }
  await page.goto('/search');
  const saved = page.locator('.find-saved-row').filter({ hasText: 'Reading list' });
  await saved.locator('summary').press('Enter');
  await saved.locator('button[value="delete"]').press('Enter');
  await expect(saved).toHaveCount(0);
  if (info.project.use.javaScriptEnabled !== false) {
    await page.goto('/');
    await expect(page.locator('.home-pane [data-search-page]')).toHaveCount(0);
    const pins = await page.evaluate(() => JSON.parse(localStorage.getItem(
      'plamenu.home-columns.v1.' + document.body.dataset.viewer
    )).columns.filter(item => item.path.startsWith('/search?saved=')));
    expect(pins).toEqual([]);
  }
}

test('refine and save a filter-only search, then use it in Home', refineAndSaveTest);
test('@no-js refine and save a filter-only search', refineAndSaveTest);
async function refineAndSaveTest({page}, info) { await refineAndSave(page, info); }

async function settingsJourney(page, info) {
  await signIn(page);
  await page.goto('/search');
  const field = page.locator('#search-q');
  await field.fill('notification volume');
  const enhanced = info.project.use.javaScriptEnabled !== false;
  if (enhanced) {
    const suggestion = page.locator('[role="option"][data-target$="#setting-notification-volume"]');
    await expect(suggestion).toBeVisible();
    await field.press('ArrowDown');
    await expect(field).toHaveAttribute('aria-activedescendant', /-0$/);
    await field.press('Escape');
    await expect(suggestion).toHaveCount(0);
    await expect(field).toHaveValue('notification volume');
  }
  await field.press('Enter');
  await page.locator('a[href$="#setting-notification-volume"]').first().press('Enter');
  await expect(page).toHaveURL(/\/settings\/preferences#setting-notification-volume$/);
  const target = page.locator('#setting-notification-volume');
  if (enhanced) {
    const first = page.locator('#setting-live-notifications input[type=checkbox]');
    const sound = page.locator('#setting-notification-sound input[type=checkbox]');
    if (!await first.isChecked()) {
      await expect(first).toBeFocused();
      await first.check();
    }
    if (!await sound.isChecked()) {
      await expect(sound).toBeFocused();
      await sound.check();
    }
    await expect(target.locator('input[type=range]')).toBeFocused();
    await expect(target).toHaveClass(/setting-found/);
  }
  await expect(target).toBeVisible();
  await page.goBack();
  await expect(field).toHaveValue('notification volume');
  await expect(page.locator('a[href*="/admin/settings?open=posting"]')).toHaveCount(0);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
}

test('setting suggestions and a keyboard path through prerequisites', async ({page}, info) => settingsJourney(page, info));
test('@no-js open the matching setting at its fragment', async ({page}, info) => settingsJourney(page, info));

async function durationsAndActors(page, info) {
  await signIn(page);
  await page.setViewportSize({width: 320, height: 800});
  await page.goto('/search?scope=videos');
  const filters = page.locator('details.find-filters');
  const toggle = filters.locator(':scope > summary');
  await toggle.press('Enter');
  const apply = filters.locator('button[type="submit"]');
  // A sticky action is in the viewport even underneath the fixed tab bar.
  // Check the actual tap target before Playwright can scroll it into view.
  await expect.poll(() => apply.evaluate(button => {
    const rect = button.getBoundingClientRect();
    const hit = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
    return hit?.closest('button') === button;
  })).toBe(true);
  await filters.locator('input[name="min.duration"]').fill('5');
  await filters.locator('input[name="max.duration"]').fill('20');
  await expect(filters.locator('select[name="unit.duration"]')).toHaveValue('m');
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await filters.locator('button[type="submit"]').press('Enter');
  await expect(page.locator('.find-chip')).toContainText('5m–20m');
  await toggle.press('Enter');
  await expect(filters.locator('input[name="max.duration"]')).toHaveValue('20');
  if (info.project.use.javaScriptEnabled !== false) {
    await filters.locator('input[name="max.duration"]').fill('15');
    await filters.locator('[data-search-cancel]').press('Enter');
    await toggle.press('Enter');
    await expect(filters.locator('input[name="max.duration"]')).toHaveValue('20');
  }
  await toggle.press('Enter');
  await page.locator('.find-tabs [data-search-scope="all"]').press('Enter');
  await expect(page.locator('.find-message li')).toContainText('Duration');
  await page.locator('.find-message .button').press('Enter');
  await expect(page.locator('.find-chip')).toHaveCount(0);
  await page.locator('.find-scope[data-search-scope="posts"]').press('Enter');
  await toggle.press('Enter');
  const author = filters.locator('input[name="f.from"]');
  if (info.project.use.javaScriptEnabled !== false) {
    await author.fill('developer');
    await expect(filters.locator('[data-handle="@developer"]')).toBeVisible();
    await author.press('ArrowDown');
    await author.press('Enter');
    await expect(author).toHaveValue('@developer');
    await expect(filters.locator('[role=option]')).toHaveCount(0);
  } else {
    await author.fill('@developer');
  }
  await filters.locator('button[type="submit"]').press('Enter');
  await expect(page.locator('.find-chip')).toContainText('@developer');
}

test('set a duration and pick an author without typing operators', async ({page}, info) => durationsAndActors(page, info));
test('@no-js set a duration and search by author', async ({page}, info) => durationsAndActors(page, info));

test('abandoned suggestions never replace later input or submit on their own', async ({page}) => {
  await signIn(page);
  await page.goto('/search');
  const q = page.locator('#search-q');
  const hits = page.locator('.find-bar [role=option]');
  const slow = page.waitForRequest(r => r.url().endsWith('/web/search/suggestions'));
  const requests = [];
  let deliver;
  const paused = new Promise(resolve => { deliver = resolve; });
  await page.route('**/web/search/suggestions', async route => {
    requests.push(route.request().postData());
    if (requests.length === 1) await paused;
    await route.continue().catch(() => {});
  });
  await q.fill('developer');
  await slow;
  await q.fill('notification volume');
  await expect(hits.first()).toHaveAttribute('data-target', /setting-notification-volume$/);
  deliver();
  await q.press('Escape');
  await expect(hits).toHaveCount(0);
  await q.fill('type:vid');
  await expect(hits.first()).toHaveAttribute('data-value', 'type:videos ');
  await q.press('ArrowDown');
  await q.press('Enter');
  await expect(q).toHaveValue('type:videos ');
  await expect(page).toHaveURL(/\/search$/);
  expect(requests).toHaveLength(2);
});

test('a mixed search keeps the exact hashtag and its post actionable', async ({page}, info) => {
  await signIn(page);
  const tag = 'searchjourney' + info.project.name.replaceAll('-', '') + Date.now();
  await page.goto('/compose');
  await page.locator('textarea[name=status]').fill('Search beside the harbour #' + tag);
  await page.locator('button[name=op][value=post]').press('Enter');
  await page.waitForURL(url => url.pathname.startsWith('/@'));
  const permalink = new URL(page.url()).pathname;
  await page.goto('/search?q=' + encodeURIComponent('#' + tag));
  const hits = page.locator('[data-search-hit]');
  await expect(hits.first()).toHaveAttribute('data-search-type', 'tags');
  await expect(hits.first().getByRole('link')).toHaveAccessibleName(new RegExp('#' + tag));
  await expect(page.locator('.find-post__body').first()).toHaveAttribute('href', permalink);
  const scan = await new AxeBuilder({page}).include('.find-page')
    .withTags(['wcag2a','wcag2aa','wcag21a','wcag21aa','wcag22aa']).analyze();
  expect(scan.violations.map(v=>({id:v.id,nodes:v.nodes.map(n=>n.target)}))).toEqual([]);
  await hits.first().getByRole('link').press('Enter');
  await expect(page).toHaveURL(url => url.pathname === '/tags/' + tag);

  await page.goto('/search?scope=posts&q=' + encodeURIComponent('#' + tag));
  const filters = page.locator('details.find-filters');
  await filters.locator(':scope > summary').press('Enter');
  await filters.getByLabel('Full posts').check();
  await filters.locator('button[type="submit"]').press('Enter');
  const post = page.locator('.find-page article.status');
  await expect(post).toHaveCount(1);
  await expect(post.locator('a[data-reply-to]')).toHaveAccessibleName('Reply, 0');
  const favourite = post.locator('[data-action=favourite] button');
  await expect(favourite).toHaveAccessibleName('Favourite, 0');
  await favourite.press('Enter');
  await expect(favourite).toHaveAccessibleName('Remove favourite, 1');
  const fullScan = await new AxeBuilder({page}).include('.find-page')
    .withTags(['wcag2a','wcag2aa','wcag21a','wcag21aa','wcag22aa']).analyze();
  expect(fullScan.violations.map(v=>({id:v.id,nodes:v.nodes.map(n=>n.target)}))).toEqual([]);
});

test('search preferences are destinations and never toggle themselves', async ({page}) => {
  await signIn(page);
  await page.goto('/search?q=recent+searches&scope=settings');
  const link = page.locator('a[href$="#setting-search-history"]');
  await link.press('Enter');
  const history = page.locator('input[data-history-enable]');
  await expect(history).toBeFocused();
  await expect(history).not.toBeChecked();
  await history.check();
  await page.locator('#search-q').fill('harbour');
  await page.locator('#search-q').press('Enter');
  await expect(page).toHaveURL(/\/search\?q=harbour$/);
  await page.goto('/search');
  await expect(page.locator('.find-history a')).toHaveText('harbour');
  await page.locator('[data-history-clear]').press('Enter');
  await expect(page.locator('.find-history')).toBeHidden();
});

test('@no-js search explains device preferences at their destination', async ({page}) => {
  await signIn(page);
  await page.goto('/search?q=recent+searches&scope=settings');
  await page.locator('a[href$="#setting-search-history"]').press('Enter');
  // Playwright omits noscript from its parent text matcher.
  const notice = page.locator('.find-preferences noscript p');
  await expect(notice).toBeVisible();
  await expect(notice).toContainText('JavaScript');
  await expect(page.locator('input[data-history-enable]')).toBeVisible();
  await expect(page.locator('input[data-history-enable]')).toBeDisabled();
});

test('typing again in Home preserves the edit through a slow search', async ({page}) => {
  await signIn(page);
  await page.setViewportSize({width: 1250, height: 870});
  await page.goto('/search');
  await page.evaluate(() => {
    localStorage.setItem('plamenu.home-columns.v1.' + document.body.dataset.viewer,
      JSON.stringify({ enabled: true, live: true, columns: [{ path: '/' }, { path: '/search' }] }));
  });
  await page.goto('/');
  const input = page.locator('.home-pane form[role=search] input[name=q]');
  await expect(input).toBeVisible();
  let resume;
  const paused = new Promise(resolve => { resume = resolve; });
  await page.route('**/search', async route => {
    if (route.request().method() === 'POST') await paused;
    await route.continue().catch(() => {});
  });
  const submitted = page.waitForRequest(r => r.url().endsWith('/search') && r.method() === 'POST');
  await input.fill('developer');
  await input.press('Enter');
  const old = await submitted;
  const stopped = page.waitForEvent('requestfailed', r => r === old);
  await input.fill('second draft');
  resume();
  await stopped;
  await expect(input).toHaveValue('second draft');
  await input.press('Enter');
  await expect(page.locator('.home-pane .find-empty')).toContainText('second draft');
  await expect(input).toHaveValue('second draft');
});
