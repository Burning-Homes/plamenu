// Run against a local Mastodon post that embeds a live Plamenu room. Use a
// disposable Mastodon account: this test approves its chat login, then logs out.
import assert from 'node:assert/strict';
import { chromium, firefox } from 'playwright';

const [post, engine = 'chromium', otherPost] = process.argv.slice(2);
const { MASTODON_TEST_EMAIL: email, MASTODON_TEST_PASSWORD: password } = process.env;
if (!post || !email || !password) throw new Error('Expected post URL, MASTODON_TEST_EMAIL and MASTODON_TEST_PASSWORD');
const home = new URL(post).origin;
const browser = await ({ chromium, firefox })[engine].launch(engine === 'chromium' ? {
  channel: process.env.CHROME_CHANNEL,
} : {});
try {
  const ctx = await browser.newContext({ ignoreHTTPSErrors: process.env.ALLOW_TEST_CERT === '1' });
  const page = await ctx.newPage();
  await page.goto(home + '/auth/sign_in');
  assert.equal(new URL(page.url()).origin, home);
  await page.locator('input[type=email]').fill(email);
  await page.locator('input[type=password]').fill(password);
  await Promise.all([
    page.waitForURL(u => u.origin === home && !u.pathname.startsWith('/auth/sign_in')),
    page.locator('button[type=submit]').first().click(),
  ]);

  const player = page.frameLocator('.status-card-video iframe').first();
  const room = player.frameLocator('.stream-chat iframe');
  const chat = player.locator('.vod-controls__chat');
  const presentation = room.locator('button.xxivchat__presentation-button');
  const composer = room.locator('.xxivchat__input');
  const login = room.locator('.xxivchat__login-composer');
  const openCard = async () => {
    await page.goto(post);
    await page.locator('.status-card__actions button').first().click();
    await chat.click();
    await presentation.waitFor();
  };
  async function overlay(want) {
    if ((await presentation.getAttribute('aria-pressed') === 'true') !== want) await presentation.click();
    await player.locator(want ? '.vod-player--chat-overlay' : '.vod-player:not(.vod-player--chat-overlay)').waitFor();
  }
  async function checkSettings() {
    const menu = player.locator('.vod-controls__menu summary');
    await menu.click();
    const isAboveChat = await player.locator('.vod-controls__settings').evaluate(settings => {
      const a = settings.getBoundingClientRect();
      const b = document.querySelector('.stream-chat iframe').getBoundingClientRect();
      const x = Math.min(a.right, b.right) - 5, y = Math.min(a.bottom, b.bottom) - 5;
      return x >= Math.max(a.left, b.left) && y >= Math.max(a.top, b.top) && settings.contains(document.elementFromPoint(x, y));
    });
    assert.ok(isAboveChat, 'settings must receive clicks where they overlap the chat iframe');
    await menu.click();
  }

  await openCard();
  await login.waitFor();
  await overlay(true);
  await chat.click(); // A clipped control cannot be clicked.
  await chat.click();
  await checkSettings();
  const fullscreen = player.getByRole('button', { name: /fullscreen/i });
  await fullscreen.click();
  await player.locator('.vod-player:fullscreen').waitFor();
  await overlay(true);
  await checkSettings();
  await overlay(false);
  await fullscreen.click();
  await player.locator('.vod-player:not(:fullscreen)').waitFor();
  await overlay(false);

  await room.locator('.xxivchat__instance').fill(home);
  const [popup] = await Promise.all([
    ctx.waitForEvent('page'),
    room.getByRole('button', { name: /sign in with fediverse/i }).click(),
  ]);
  // A previous approval may send the popup straight back to chat.
  const authorize = popup.getByRole('button', { name: /authorize|allow|approve/i }).first();
  await Promise.race([
    composer.waitFor(),
    authorize.click().catch(error => { if (!popup.isClosed()) throw error; }),
  ]);
  await composer.waitFor();
  await overlay(true);
  await openCard();
  await composer.waitFor();
  assert.equal(await presentation.getAttribute('aria-pressed'), 'true');
  await checkSettings();
  if (otherPost) {
    // A different room on the same Plamenu instance must not inherit this account.
    const second = await ctx.newPage();
    await second.goto(otherPost);
    await second.locator('.status-card__actions button').first().click();
    const otherPlayer = second.frameLocator('.status-card-video iframe').first();
    await otherPlayer.locator('.vod-controls__chat').click();
    const other = otherPlayer.frameLocator('.stream-chat iframe');
    await other.locator('.xxivchat__login-composer').waitFor();
    const urls = await Promise.all([room, other].map(r => r.locator('body').evaluate(() => location.href)));
    assert.equal(new URL(urls[0]).origin, new URL(urls[1]).origin);
    assert.notEqual(new URL(urls[0]).pathname, new URL(urls[1]).pathname);
    await second.close();
  }

  await overlay(false);
  await room.locator('.xxivchat__signout-button').click();
  await login.waitFor();
  await openCard();
  await login.waitFor();
  console.log('PASS: overlay, fullscreen settings, Fediverse sign-in after refresh, and logout');
} finally {
  await browser.close();
}
