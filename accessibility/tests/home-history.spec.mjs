import { test, expect } from '../fixtures.mjs';
import { signIn } from '../session.mjs';

// Playwright normally launches Chromium with its native history cache disabled.
// Exercise full Chrome with the production default, including a real WS upgrade.
test.use({launchOptions: async ({browserName}, use) => {
  await use(browserName === 'chromium'
    ? {channel:'chromium', ignoreDefaultArgs:['--disable-back-forward-cache']} : {});
}});

test('Live feeds keep a deep reading position across native navigation', async ({page, browserName}) => {
  test.setTimeout(150_000);
  await page.setViewportSize({width:1536, height:820});
  await signIn(page);
  await expect(page.locator('body')).toHaveAttribute('data-live-notifications', 'true');
  await page.goto('/compose');
  // Use real multipart submissions, so the fixture exercises pagination over
  // more than the first page and the speculative second page.
  async function publish(start, count) {
    await page.evaluate(async ([start, count]) => {
      const editor = document.querySelector('[data-compose]');
      async function submit(i) {
        const data = new FormData(editor);
        data.set('status', 'Reading position fixture ' + i + ' #readingposition');
        data.set('op', 'post');
        data.set('visibility', 'public');
        const result = await fetch(editor.action, {
          method:'POST', body:data, headers:{'X-Compose-Column':'1'}, redirect:'error',
        });
        if (result.status !== 201) throw new Error('Failed to create post ' + i + ': ' + result.status);
      }
      for (let i = start; i < start + count; i += 4) {
        await Promise.all(Array.from({length: Math.min(4, start + count - i)}, (_, offset) => submit(i + offset)));
      }
    }, [start,count]);
  }
  await publish(0, 48);
  await page.evaluate(() => {
    localStorage.setItem('plamenu.home-columns.v1.' + document.body.dataset.viewer, JSON.stringify({
      // A dedicated tag keeps both scrollports on our test posts. The
      // public feed also contains thousands of unrelated video fixtures.
      enabled:true, columns:[
        {path:'/'}, {path:'/tags/readingposition', title:'#readingposition'}, {path:'/compose'},
      ],
    }));
  });
  await page.goto('/');
  const panes = page.locator('.home-pane__body');
  await expect(page.locator('.column-status')).toBeHidden();
  const draft = page.locator('textarea[name=status]');
  await draft.fill('A draft beside the feed');
  // Move both native scrollports in the same frame. WebKit's automation
  // scroll-into-view helper also scrolls ancestors and waits for stability.
  for (const index of [35, 42]) {
    await page.waitForFunction(index => {
      const feeds = document.querySelectorAll('.home-pane__body .feed');
      return feeds.length === 2 && [...feeds].every(feed => feed.querySelectorAll('article.status').length > index + 1);
    }, index);
    await page.evaluate(index => {
      document.querySelectorAll('.home-pane__body .feed').forEach((feed, i) => {
        feed.querySelectorAll('article.status')[index + i].scrollIntoView({block:'center'});
      });
    }, index);
  }
  const link = panes.first().locator('.status__time').nth(42);
  const offsets = () => panes.evaluateAll(nodes => nodes.map(pane => pane.scrollTop));
  const before = await offsets();
  expect(Math.min(...before.slice(0,2))).toBeGreaterThan(3000);
  const position = browserName === 'chromium' ? await link.boundingBox() : null;
  await publish(48,1);
  await expect(page.locator('.feed-updates:visible')).toHaveCount(2);
  expect(await offsets()).toEqual(before);
  // Other automated engines can disable the page cache in their test builds.
  // They still exercise the multi-page, two-stream reading-position invariant.
  if (browserName === 'chromium') {
    await page.evaluate(() => {
      window.addEventListener('pageshow', event => { window.restoredFromCache = event.persisted; });
    });
    await link.click();
    await page.waitForURL(url => /^\/@[^/]+\/\d+$/.test(url.pathname));
    await page.goBack({waitUntil:'commit'});
    await expect.poll(() => page.evaluate(() => window.restoredFromCache)).toBe(true);
    expect(await offsets()).toEqual(before);
    expect(await link.boundingBox()).toEqual(position);
    await expect(draft).toHaveValue('A draft beside the feed');
    await expect(page.locator('.column-status')).toBeHidden();
  }
  await page.locator('.feed-updates:visible').first().click({timeout:30_000});
  await expect(panes.first().locator('.feed article.status').first()).toContainText('Reading position fixture 48');
  expect((await offsets())[1]).toBe(before[1]);
  await expect(draft).toHaveValue('A draft beside the feed');
});
