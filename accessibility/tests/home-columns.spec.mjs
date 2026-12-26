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

  await signIn(page);
  const launch = page.getByRole('button', { name: 'Home settings' });
  const home = page.locator('.sidebar a.nav-link[href="/"]');
  const dialog = page.getByRole('dialog');
  const save = dialog.getByRole('button', { name: 'Save' });
  const live = dialog.getByLabel('Update feeds automatically');
  const multi = dialog.getByLabel('Use multiple columns');
  const requests = [];
  page.on('request', request => {
    if (request.resourceType() === 'fetch' && request.method() === 'GET') requests.push(new URL(request.url()).pathname);
  });
  const row = await home.boundingBox();
  const gear = await launch.boundingBox();
  expect(gear.x).toBeGreaterThanOrEqual(row.x + row.width - 1);
  expect(Math.abs(gear.y - row.y)).toBeLessThan(2);
  await launch.click();
  await expect(dialog.getByRole('heading')).toHaveText('Home settings');
  await expect(dialog.locator('.home-layout__columns legend')).toHaveText('Columns');
  await expect(live).toBeChecked();
  await expect(multi).not.toBeChecked();
  await multi.check();
  await multi.uncheck();
  await expect(live).toBeChecked();
  await save.click();
  await page.reload();
  await expect(launch).toBeVisible();
  await expect(page.locator('.home-columns')).toHaveCount(0);

  async function publishElsewhere(text) {
    const id = await page.evaluate(async text => {
      const composer = document.querySelector('[data-compose]') ||
        new DOMParser().parseFromString(await (await fetch('/compose')).text(), 'text/html').querySelector('[data-compose]');
      const data = new FormData(composer);
      data.set('op', 'post');
      data.set('status', text);
      const response = await fetch('/web/compose', {
        method:'POST', body:data, headers:{'X-Compose-Column':'1'}, redirect:'error',
      });
      if (response.status !== 201) throw new Error('Unexpected post response');
      return response.headers.get('Location').split('/').pop();
    }, text);
    return page.locator(`main .feed a[data-reply-to="${id}"]`);
  }
  const singlePost = await publishElsewhere('A fresh post for the live Home test');
  await expect(singlePost).toBeVisible();
  await launch.click();
  await expect(live).toBeChecked();
  await expect(multi).not.toBeChecked();
  await multi.check();
  const connected = page.waitForResponse(response =>
    response.status() === 204 && new URL(response.url()).pathname === '/');
  await save.click();
  await connected;
  const editor = page.locator('.home-pane textarea[name=status]');
  await expect(page.locator('.column-tools')).not.toContainText('Live');
  await expect(page.locator('.column-status')).toBeHidden();
  await editor.fill('Keep this draft');
  await page.setViewportSize({ width: 1200, height: 200 });
  const scroller = page.locator('.home-pane__body').first();
  const offset = await scroller.evaluate(el => {
    el.scrollTop = el.scrollHeight;
    return el.scrollTop;
  });
  expect(offset).toBeGreaterThan(0);
  requests.length = 0;
  const columnPost = await publishElsewhere('A fresh post for the column test');
  const pending = page.getByRole('button', { name: 'Show updates' });
  await expect(pending).toBeVisible();
  expect(requests).not.toContain('/');
  await expect(columnPost).toHaveCount(0);
  expect(await scroller.evaluate(el => el.scrollTop)).toBe(offset);
  await pending.click();
  await expect(columnPost).toBeVisible();
  await expect(pending).toBeHidden();
  await page.setViewportSize({ width: 1200, height: 800 });
  expect(requests).not.toContain('/notifications');
  expect(requests).not.toContain('/compose');
  await expect(editor).toHaveValue('Keep this draft');
  await launch.click();
  await live.uncheck();
  await save.click();
  await expect(page.locator('.column-status')).toHaveText('Updates paused');
  requests.length = 0;
  const paused = await publishElsewhere('A post that must wait for resume');
  await expect(paused).toHaveCount(0);
  expect(requests).not.toContain('/');
  await launch.click();
  await live.check();
  await save.click();
  await expect(page.locator('.column-status')).toBeHidden();
  await expect(paused).toBeVisible();
  await expect(editor).toHaveValue('Keep this draft');
});

test('Staging enables old paused feeds once and preserves later opt-outs', async ({ page }) => {
  await page.setViewportSize({ width: 1200, height: 800 });
  await signIn(page);
  const launch = page.getByRole('button', { name: 'Home settings' });
  const dialog = page.getByRole('dialog');
  const live = dialog.getByLabel('Update feeds automatically');
  const status = page.locator('.column-status');
  await page.evaluate(() => {
    localStorage.setItem('plamenu.home-columns.v1.' + document.body.dataset.viewer, JSON.stringify({
      enabled: true, live: false, columns: [{ path: '/' }, { path: '/compose' }],
    }));
  });
  if (!await page.locator('body').getAttribute('data-feed-defaults')) {
    // Ordinary builds keep the old choice. Simulate the staging marker
    // only when the candidate isn't itself a staging build.
    await page.reload();
    await expect(status).toHaveText('Updates paused');
    await page.addInitScript(() => {
      document.addEventListener('DOMContentLoaded', () => { document.body.dataset.feedDefaults = '1'; });
    });
  }
  await page.reload();
  await expect(page.locator('.home-pane')).toHaveCount(2);
  await expect(page.locator('.home-pane textarea[name=status]')).toBeVisible();
  await expect(status).toBeHidden();
  await launch.click();
  await expect(live).toBeChecked();
  await live.uncheck();
  await dialog.getByRole('button', { name: 'Save' }).click();
  await expect(status).toHaveText('Updates paused');
  await page.reload();
  await expect(status).toHaveText('Updates paused');
  await expect(page.locator('body')).toHaveAttribute('data-live-notifications', 'true');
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
  await page.locator('.drawer__toggle').click();
  const link = page.locator('.drawer__panel a.nav-link[href="/"]');
  await expect(launch).toBeVisible();
  const settings = await launch.boundingBox();
  const row = await link.boundingBox();
  expect(settings.x).toBeGreaterThanOrEqual(row.x + row.width - 1);
  expect(Math.abs(settings.y - row.y)).toBeLessThan(2);
  await launch.click();
  await expect(page.locator('.drawer__panel')).toBeHidden();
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

test('Overflow switches visible streams and keeps drafts even on narrow screens', async ({ page, browserName }, info) => {
  await page.setViewportSize({ width: 1200, height: 780 });
  // Observe the default connection from the first document load.
  await page.addInitScript(() => {
    window.commands = [];
    window.connections = 0;
    const name = window.SharedWorker ? 'SharedWorker' : 'WebSocket';
    window[name] = class extends window[name] {
      constructor(...args) {
        super(...args);
        window.connections++;
        const channel = this.port || this;
        const method = this.port ? 'postMessage' : 'send';
        const send = channel[method].bind(channel);
        channel[method] = (message, ...rest) => {
          if (typeof message === 'string' && message.startsWith('{')) window.commands.push(JSON.parse(message));
          send(message, ...rest);
        };
      }
    };
  });
  await signIn(page);
  await page.getByRole('button', {name:'Home settings'}).click();
  const dialog = page.getByRole('dialog');
  const tag = dialog.getByRole('textbox', {name:'Hashtag'});
  await tag.fill('../invalid');
  await tag.press('Enter');
  await expect(dialog.getByRole('alert')).toContainText('hashtag');
  await tag.fill('#Harbour');
  await tag.press('Enter');
  await expect(dialog.getByLabel('Update feeds automatically')).toBeChecked();
  await dialog.getByRole('button', {name:'Save'}).click();
  const picker = page.locator('.column-switcher');
  const draft = page.locator('.home-pane textarea[name=status]');
  await draft.fill('Waiting to post');
  await picker.getByRole('button', {name:'#harbour'}).click();
  const pane = page.locator('.home-pane[aria-label="#harbour"]');
  await expect(pane.locator('.column')).toBeVisible();
  await expect.poll(() => page.evaluate(() => window.commands)).toContainEqual({type:'subscribe', stream:'hashtag', tag:'harbour'});
  await expect(pane.locator('header a').first()).toHaveAttribute('href','/tags/harbour');
  expect(await page.evaluate(() => window.connections)).toBe(1);
  const status = page.locator('.column-status');
  await expect(status).toBeHidden();
  if (browserName === 'chromium') {
    await page.context().setOffline(true);
    await expect(status).toHaveText('Offline');
    await expect(status).toBeVisible();
    await page.locator('.column-tools').screenshot({path:info.outputPath('columns-offline.png')});
    await page.context().setOffline(false);
    await expect.poll(() => page.evaluate(() => window.commands.filter(
      command => command.type === 'subscribe' && command.stream === 'hashtag').length)).toBe(2);
    await expect(status).toBeHidden();
    await expect(status).toBeEmpty();
    await page.locator('.column-tools').screenshot({path:info.outputPath('columns-recovered.png')});
  }
  await page.setViewportSize({width: 360,height:720});
  await expect(page.locator('.home-pane:visible')).toHaveCount(1);
  await picker.getByRole('button', {name:'New post'}).click();
  await expect(draft).toHaveValue('Waiting to post');
  await picker.getByRole('button', {name:'Home'}).click();
  await expect(page.locator('main > section.column')).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.locator('.column-tools > button').click();
  await dialog.getByLabel('Update feeds automatically').uncheck();
  await dialog.getByRole('button', {name:'Save'}).click();
  await page.reload();
  await expect(page.locator('.column-status')).toHaveText('Updates paused');
  await expect(picker.getByRole('button', {name:'#harbour'})).toBeVisible();
});
