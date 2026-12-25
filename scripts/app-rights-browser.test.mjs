// System > Security in a real browser: the list, the press, the keyboard and the news from Inbox.
import assert from "node:assert/strict";
import test from "node:test";
import { chromium, jsonResponse, startSystemFixtureServer } from "./system-uiux-fixture.mjs";
import { productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const PATH = "/api/apps/system/app-rights";
const send = { id: "send", does: "send messages to your contacts as you", unfinished: false };
const file = { id: "file", does: 'read "note.txt" in its own folder', unfinished: false };

test("a person takes one right back in System with the keyboard", { timeout: 90_000 }, async (t) => {
  let rights = [send, file];
  const asked = [];
  const apps = () => ({ apps: [{ launch: "app-1", app: '"Letters"', opened_by_another: false, rights }] });
  const server = await startSystemFixtureServer({
    title: "Rights of apps",
    onApiRequest: async ({ request, response, url }) => {
      if (url.pathname === `${PATH}/withdraw`) {
        let body = "";
        for await (const part of request) body += part;
        asked.push(JSON.parse(body));
        rights = rights.filter((right) => right.id !== asked.at(-1).right);
        jsonResponse(response, apps());
        return true;
      }
      if (url.pathname !== PATH) return false;
      jsonResponse(response, apps());
      return true;
    },
  });
  t.after(() => server.close());
  const browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: 1050, height: 900 } });
  await page.goto(`${server.baseUrl}/fixture?settings=security`);
  const section = page.frameLocator("#system-frame").locator("#app-rights");
  const rows = section.locator("#app-rights-list button");
  await rows.nth(1).waitFor({ state: "visible" });
  const first = section.getByRole("button", { name: 'Take back: "Letters" can send messages to your contacts as you' });
  await first.focus();
  await page.keyboard.press("Enter");
  const status = section.getByRole("status");
  await section.getByText('"Letters" can no longer send messages to your contacts as you.').waitFor();
  assert.deepEqual(asked, [{ launch: "app-1", right: "send" }]);
  assert.equal(await rows.count(), 1);
  assert.equal(await status.evaluate((node) => node === document.activeElement), true);
  // The person allows it again in Inbox while System stands open.
  rights = [file, { ...send, id: "again" }];
  await page.evaluate(() => document.querySelector("#system-frame").contentWindow.postMessage({
    type: "elastos:runtime-events", schema: "elastos.home.runtime-events/v1",
    events: [{ kind: "inbox.changed", scope: "inbox" }],
  }, "*"));
  await rows.nth(1).waitFor({ state: "visible" });
  assert.equal(await status.textContent(), "", "what was said last is no longer true");
  await page.setViewportSize({ width: 390, height: 800 });
  for (const button of await rows.all()) {
    const box = await button.boundingBox();
    assert.ok(box.x >= 0 && box.x + box.width <= 390, "the button is inside a phone's screen");
  }
});

test("Security says so when Home does not answer, and shows the list at the next look", { timeout: 60_000 }, async (t) => {
  const server = await startSystemFixtureServer({
    title: "Rights of apps",
    onApiRequest: async ({ response, url }) => {
      if (url.pathname !== PATH) return false;
      jsonResponse(response, { apps: [{ launch: "app-1", app: '"Letters"', opened_by_another: false, rights: [file] }] });
      return true;
    },
  });
  t.after(() => server.close());
  const browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: 1050, height: 900 } });
  let down = true;
  await page.route("**/app-rights-section.js*", (route) => down ? route.abort() : route.fallback());
  await page.goto(`${server.baseUrl}/fixture?settings=security`);
  const system = page.frameLocator("#system-frame"), section = system.locator("#app-rights");
  const failed = section.getByText("Home could not say what your apps may do. Open Security again to see it.", { exact: true });
  await failed.waitFor();
  down = false;
  await system.locator('.settings-sidebar-item[data-settings="about"]').click();
  await system.locator('.settings-sidebar-item[data-settings="security"]').click();
  await section.getByRole("button", { name: 'Take back: "Letters" can read "note.txt" in its own folder' }).waitFor();
  assert.equal(await failed.count(), 0);
});
