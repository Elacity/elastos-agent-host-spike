#!/usr/bin/env node
// Run against the source Home served by content_sandbox_browser_capsule_scripts.
// Documents and headers come from the product gateway, with no route fulfillment.
import assert from 'node:assert/strict';
import { describe } from 'node:test';
import { createServer } from 'node:http';
import { mkdir, readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { importProductSmokePlaywright, productSmokeLaunchOptions } from './product-smoke-browser.mjs';

const playwright = await importProductSmokePlaywright();
const origin = process.env.ELASTOS_CAPSULE_SCRIPT_URL;
const token = process.env.ELASTOS_CAPSULE_SCRIPT_TOKEN;
assert.ok(origin && token, 'the Rust source Home supplies its URL and disposable session');
const engines = (process.env.ELASTOS_CAPSULE_SCRIPT_ENGINES || 'chromium,webkit').split(',');
const failures = [];
let foreignRequests = 0;
const foreign = createServer((_request, response) => {
  foreignRequests++;
  response.writeHead(200, {
    'content-type': 'text/javascript',
    'access-control-allow-origin': '*',
    'cross-origin-resource-policy': 'cross-origin',
  });
  response.end('globalThis.foreignScriptExecuted = true;');
});
await new Promise(resolve => foreign.listen(0, '127.0.0.1', resolve));
const foreignUrl = `http://127.0.0.1:${foreign.address().port}/foreign.js`;
try {
  for (const engine of engines) {
    assert.ok(['chromium', 'webkit'].includes(engine), `supported engine: ${engine}`);
    const browser = await playwright[engine].launch({ headless: true,
      ...(engine === 'chromium' ? { channel: 'chromium', ...productSmokeLaunchOptions() } : {}) });
    try {
      const context = await browser.newContext({ viewport: { width: 1280, height: 900 } });
      context.setDefaultTimeout(10_000);
      context.setDefaultNavigationTimeout(15_000);
      await context.addCookies([{
        name: process.env.ELASTOS_CAPSULE_SCRIPT_COOKIE_NAME,
        value: token, url: origin, httpOnly: false, sameSite: 'Lax',
      }]);
      // Positive control: this origin really serves an executable script.
      const control = await context.newPage();
      await control.goto(`${origin}/healthz`);
      await control.addScriptTag({ url: foreignUrl });
      assert.equal(await control.evaluate(() => globalThis.foreignScriptExecuted), true);
      await control.close();
      const page = await context.newPage();
      const host = await page.goto(`${origin}/home/`, { waitUntil: 'domcontentloaded' });
      assert.equal(host.status(), 200);
      assert.equal(host.headers()['content-security-policy'], "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' blob: data:; connect-src 'self'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'");
      // Documents is a typed Bus v2 app; its web projection is a named refusal,
      // not a generic missing-capsule 404.
      for (const path of ['/apps/documents/', '/apps/documents/documents.js']) {
        const removed = await context.request.get(`${origin}${path}`);
        assert.equal(removed.status(), 404, `${path}: removed web projection status`);
        assert.equal(await removed.text(), 'web_projection_removed: documents', `${path}: named refusal`);
      }
      // Home draws everything itself. A frame that somebody puts into its page stays empty, also for Home's own address:
      // the page's rules refuse it, and the server is not even asked.
      for (const inside of [`${origin}/healthz`, `${origin}/apps/elacity-player/`, `${origin}/home/`]) {
        let asked = 0;
        const counts = request => { if (request.url() === inside) asked += 1; };
        page.on('request', counts);
        const refused = await page.evaluate(url => new Promise(resolve => {
          const timer = setTimeout(() => resolve(null), 5000);
          document.addEventListener('securitypolicyviolation', event => {
            if (event.effectiveDirective === 'frame-src') { clearTimeout(timer); resolve(event.effectiveDirective); }
          }, { once: true });
          const frame = document.createElement('iframe');
          frame.className = 'planted-frame';
          frame.src = url;
          document.body.append(frame);
        }), inside);
        assert.equal(refused, 'frame-src', `${inside} in a frame of Home is refused by its rules`);
        await page.waitForTimeout(300);
        assert.equal(asked, 0, `${inside}: nobody asked the server for the content of the frame`);
        assert.equal(await page.evaluate(() => {
          try { return document.querySelector('.planted-frame').contentDocument?.body?.textContent || ''; } catch { return ''; }
        }), '', 'the frame has content');
        page.off('request', counts);
        await page.evaluate(() => document.querySelector('.planted-frame').remove());
      }
      console.log(`BOUNDARY ${engine} home: no frame inside`);
      // The five apps with a page of their own stand in a tab.
      const rules = JSON.parse(await readFile(new URL('./fixtures/tab-rules.json', import.meta.url), 'utf8'));
      // Custody is offered only where the owner has protected content on (home-tab-pages-smoke.mjs opens it).
      for (const app of Object.keys(rules).filter(name => name !== 'custody')) {
        const frame = await context.newPage();
        try {
          const served = await frame.goto(`${origin}/apps/${app}/`, { waitUntil: 'domcontentloaded' });
          assert.equal(served.status(), 200);
          assert.equal(await frame.evaluate(() => self.origin), 'null', `${app}: opaque origin`);
          const policy = served.headers()['content-security-policy'];
          assert.equal(policy, rules[app].replaceAll('HOME', origin), `${app}: the rules of its page`);
          assert.ok(!policy.includes('allow-same-origin'), `${app}: sandbox keeps origin isolation`);
          // Observe a CSP violation as well as the absence of script effects.
          // CORS, COEP or an unavailable server alone cannot satisfy this check.
          const before = foreignRequests;
          const blocked = await frame.evaluate(url => new Promise(resolve => {
            const timer = setTimeout(() => resolve(null), 5000);
            document.addEventListener('securitypolicyviolation', event => {
              if ([url, new URL(url).origin].includes(event.blockedURI) && event.effectiveDirective.startsWith('script-src')) {
                clearTimeout(timer);
                resolve({ directive: event.effectiveDirective, executed: !!globalThis.foreignScriptExecuted });
              }
            });
            const script = document.createElement('script');
            script.src = url;
            document.body.append(script);
          }), foreignUrl);
          assert.ok(blocked, `${app}: foreign script refused by script-src`);
          assert.equal(blocked.executed, false);
          assert.equal(foreignRequests, before, `${app}: foreign server received no script request`);
          console.log(`BOUNDARY ${engine} ${app}: origin null; foreign script blocked`);
          // Its own program runs. Without an opening it has nothing to show, and says so.
          await frame.waitForFunction(() => /\S/.test(document.body.innerText) && performance.getEntriesByType('resource')
            .some(({ name, responseStatus }) => /\.m?js(\?|$)/.test(name) && (responseStatus ?? 200) === 200));
          // DEMO-ISSUES A: under the policy Runtime serves, the Player's own
          // attach opens a MediaSource. Chromium takes it only as a blob: URL,
          // which the Player's media-src must allow.
          if (app === 'elacity-player' && engine === 'chromium') {
            const attached = await frame.evaluate(async () => {
              const { attachMediaSource } = await import(document.querySelector('script[src*="player.js"]').src);
              const video = document.createElement('video');
              const mediaSource = new MediaSource();
              const objectUrl = attachMediaSource(video, mediaSource, URL);
              const opened = await new Promise(resolve => {
                const timer = setTimeout(() => resolve(false), 5000);
                mediaSource.addEventListener('sourceopen', () => { clearTimeout(timer); resolve(true); }, { once: true });
              });
              if (objectUrl) URL.revokeObjectURL(objectUrl);
              return { opened, blob: objectUrl.startsWith('blob:'), srcObject: video.srcObject === mediaSource };
            });
            assert.deepEqual(attached, { opened: true, blob: true, srcObject: false }, `${app}: MediaSource opens under the served policy`);
            console.log(`MEDIA ${engine} ${app}: MediaSource opened through blob:`);
          }
          assert.equal(await frame.evaluate(() => self.origin), 'null');
          console.log(`PASS ${engine} ${browser.version()} ${app}: scripts run; origin null; foreign script blocked`);
        } catch (error) {
          failures.push(`${engine} ${app}: ${String(error.message).replace(/home_token=[^\s"'&]+/g, 'home_token=<redacted>')}`);
          console.error(`FAIL ${engine} ${app}: script/isolation regression`);
        } finally {
          await frame.close();
        }
      }
      if (process.env.ELASTOS_CAPSULE_SCRIPT_SCREENSHOTS) {
        await mkdir(process.env.ELASTOS_CAPSULE_SCRIPT_SCREENSHOTS, { recursive: true });
        for (const width of [1280, 390]) {
          await page.setViewportSize({ width, height: 900 });
          await page.screenshot({ path: join(process.env.ELASTOS_CAPSULE_SCRIPT_SCREENSHOTS, `${engine}-${width}.png`) });
        }
      }
      await context.close();
    } finally {
      await browser.close();
    }
  }
} finally {
  await new Promise(resolve => foreign.close(resolve));
}
assert.deepEqual(failures, [], failures.join('\n'));
// Each imported test owns its fixtures and contexts. Overlap two top-level
// tests so the layout and paint sweeps share the bounded harness time.
process.env.WALLET_VIEW_BROWSER_SMOKE='1';
let loaded = false;
await describe('capsule script browser regressions', { concurrency: 2 }, async () => {
  // The Rust content-sandbox harness installs and requires Chromium and WebKit.
  await import('./wallet-connection-view-layout.test.mjs');
  // The bounded Rust smoke and standalone default run 48 origin cases.
  // WALLET_VIEW_FULL_MATRIX=1 runs all 480; add WALLET_VIEW_EXHAUSTIVE_PAINT=1 for every paint check.
  await import('./wallet-connection-view-origin.test.mjs');

  await import('./wallet-connection-view-round4.test.mjs');
  await import('./wallet-connection-view-live-needs.test.mjs');

  await import('./wallet-connection-view-round5.test.mjs');
  loaded = true;
});
// Node reports a suite that throws while it loads, and still ends with 0.
assert.ok(loaded, 'every browser regression was loaded');
