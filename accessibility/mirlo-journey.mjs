// The local peer and this server are disposable. No public Mirlo instance
// is contacted, and the browser receives no credentials for Mirlo.
import { chromium, expect } from '@playwright/test';
import assert from 'node:assert/strict';

let input = '';
for await (const chunk of process.stdin) input += chunk;
const { url, token, id } = JSON.parse(input);
const app = 'https://plamenu.test';
const peer = 'https://mirlo.localhost';
const browser = await chromium.launch({ channel: process.env.PLAYWRIGHT_CHANNEL });
try {
  const context = await browser.newContext({
    serviceWorkers: 'block', // the local transport must handle frame navigations as well
    ignoreHTTPSErrors: true, // disposable Mirlo CA
    viewport: { width: 390, height: 844 },
  });
  // Chromium treats the routed .test origin as public and the peer as loopback.
  await context.grantPermissions(['local-network-access'], { origin: app });
  await context.addCookies([{ name: '__Host-plamenu_session', value: token,
    url: app, secure: true, httpOnly: true, sameSite: 'Lax' }]);
  const requests = [];
  // Present the test server at its configured HTTPS origin so the real
  // frame-src and frame-ancestors restrictions apply, including on mobile.
  await context.route('**/*', async route => {
    const request = route.request();
    const target = new URL(request.url());
    if (target.origin === app) {
      const response = await route.fetch({ url: url + target.pathname + target.search, maxRedirects: 0 });
      return route.fulfill({ response });
    }
    if (target.origin !== peer) return route.abort();
    requests.push(request);
    return route.continue();
  });
  const page = await context.newPage();
  page.setDefaultTimeout(15000);
  page.on('pageerror', error => console.error(error.message));
  await page.goto(app + '/@tones@mirlo.localhost/' + id);
  const post = page.locator('#post-' + id);
  const toggle = post.locator('details[data-mirlo] summary');
  await expect(toggle).toContainText('mirlo.localhost');
  await expect(post.locator('form.music-play-now, .status__music-tools, iframe')).toHaveCount(0);
  await expect(post.locator('.status__release a')).toHaveAttribute('href', peer + '/tones/release/intervals');
  assert.equal(requests.length, 0, 'the browser contacted the peer before consent');
  const frameResponse = page.waitForResponse(app + '/web/mirlo/' + id);
  await toggle.press('Enter');
  const response = await frameResponse;
  assert.equal(response.status(), 200);
  assert.equal(response.headers()['referrer-policy'], 'no-referrer');
  assert.ok(response.headers()['content-security-policy'].includes(
    "frame-src https://mirlo.localhost/widget/trackGroup/19; frame-ancestors 'self'"));
  const wrapper = post.frameLocator('.status__release-player iframe');
  const widget = wrapper.frameLocator('iframe');
  await expect(widget.locator('body')).toContainText('Concert A', {timeout: 15000});
  await expect(widget.locator('body')).toContainText('Private');
  await expect(widget.locator('body')).toContainText('Perfect Fifth');
  const play = widget.getByRole('button', {name:'Play', exact:true});
  await expect(play).toHaveCount(2);
  await expect(widget.getByText('Private', { exact: true })).toBeVisible();
  assert.equal(requests[0].url(), peer + '/widget/trackGroup/19?variant=card');
  assert.equal(requests[0].headers().referer, undefined);
  assert.ok(await page.evaluate(() => document.body.scrollWidth <= innerWidth));
  await play.first().click();
  await expect.poll(async () => widget.locator('audio,video').evaluateAll(nodes =>
    nodes.some(node => !node.paused && node.currentTime > 0.25 && !node.error)),
    { timeout: 15000, message: 'Mirlo preview must play in the frame' }).toBe(true);
  assert.ok(requests.some(request => request.url().includes('/tracks/129/stream/segment-')));
  assert.ok(!requests.some(request => request.url().includes('/tracks/130/stream/')));
  await toggle.click();
  await expect(post.locator('iframe')).toHaveCount(0);
  assert.ok(!page.frames().some(frame => frame.url().startsWith(peer)));
  await page.setViewportSize({width:1280, height:900});
  await toggle.click();
  await expect(widget.locator('body')).toContainText('Perfect Fifth', {timeout: 15000});
} finally {
  await browser.close();
}
