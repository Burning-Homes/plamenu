import { test, expect } from '../fixtures.mjs';
import { uiFixture } from '../ui-fixture.mjs';

test('A failed lookup stays beside its link in a long post and clears the mobile tab bar', async ({ page }) => {
  await page.addInitScript(() => {
    window.plamenuText = key => ({
      'browser-link-lookup-failed': 'Couldn’t open this page in Plamenu.',
      'browser-link-open-original': 'Open original',
      'browser-close': 'Close',
    })[key];
  });
  const url = 'https://example.org/article';
  const errors = await uiFixture(page, `
    <nav class="tabbar" style="height:56px"></nav>
    <main><article class="status"><div class="status__content">
      <p>${'Before the link. '.repeat(400)}
        <a href="${url}">Article</a><a class="link-lookup" aria-label="Try opening in Plamenu"
          href="/web/go?url=${encodeURIComponent(url)}">⌕</a>
        ${'After the link. '.repeat(400)}</p>
    </div></article></main>`, { '/web/go': { contentType: 'application/json', body: 'null' } });

  const lookup = page.getByRole('link', { name: 'Try opening in Plamenu' });
  const notice = page.locator('.link-notice');
  const original = notice.getByRole('link', { name: 'Open original' });
  const bar = await page.locator('.tabbar').boundingBox();
  const bottom = bar?.y ?? page.viewportSize().height;
  for (const above of [false, true]) {
    const y = above ? bottom - 44 : 24;
    await lookup.evaluate((link, y) => window.scrollBy(0, link.getBoundingClientRect().top - y), y);
    const before = await lookup.boundingBox();
    await lookup.click();
    await expect(original).toHaveAttribute('href', url);
    await expect(notice).toBeInViewport({ ratio: 1 });
    const box = await notice.boundingBox();
    expect(box.y + box.height).toBeLessThanOrEqual(bottom);
    const gap = above ? before.y - box.y - box.height : box.y - before.y - before.height;
    expect(gap).toBeGreaterThanOrEqual(0);
    expect(gap).toBeLessThanOrEqual(12);
    await notice.getByRole('button', { name: 'Close' }).click();
    await expect(lookup).toBeFocused();
    expect(await lookup.boundingBox()).toEqual(before);
  }
  expect(errors).toEqual([]);
});
