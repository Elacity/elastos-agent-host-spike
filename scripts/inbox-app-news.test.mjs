import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import * as http from "./lib/stand-in.mjs";
import { extname } from "node:path";
import test from "node:test";
import { requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

// Home says that an installed app has a new version. The owner updates it with
// one press, or puts it away, in the side panel and in the Inbox window.
const root = new URL("../scripts/fixtures/former-pages/inbox/browser/", import.meta.url);
const types = { ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".svg": "image/svg+xml" };
const id = "app-update-available:bafynotes";
const load = "app-update-load:bafynotes";
const news = (body, action = load) => ({
  id, kind: "app_update_available", source_app: "inbox", title: "notes 0.2.0 is available", body, severity: "info", read: false,
  created_at: 1, action_ref: action ? { app: "inbox", action_id: action } : null,
});
const first = "You have 0.1.0. Update loads the new version from the publisher with the key ab12-cd34-ef56-7890 and keeps your saved data. If it wants to do more than now, Home asks you first.";
const runs = "Home loads it now. Until it is here, you keep 0.1.0.";
const failed = "The publisher of this app does not answer right now. Try again later.";

async function serve(home) {
  const server = http.createServer(async (request, response) => {
    const headers = { "access-control-allow-origin": "null", "access-control-allow-headers": "content-type,x-elastos-home-token" };
    const { pathname, searchParams } = new URL(request.url, "http://localhost");
    const send = (status, type, body) => response.writeHead(status, { ...headers, "content-type": type }).end(body);
    if (request.method === "OPTIONS") return response.writeHead(204, headers).end();
    if (pathname === "/") {
      const origin = encodeURIComponent(`http://127.0.0.1:${server.address().port}`);
      return send(200, "text/html", `<!doctype html><body style="margin:0"><iframe sandbox="allow-forms allow-modals allow-scripts"
        style="border:0;width:100%;height:100vh" src="/apps/inbox/?presentation=${searchParams.get("view")}&home_origin=${origin}#home_token=t"></iframe>`);
    }
    if (pathname === "/api/apps/inbox/summary") {
      return send(200, "application/json", JSON.stringify({ wallet_session: false,
        notifications: { attention_count: 0, unread_count: home.entries.length, entries: home.entries } }));
    }
    if (pathname === "/api/apps/inbox/actions") {
      let body = "";
      for await (const chunk of request) body += chunk;
      const { action_id: action } = JSON.parse(body);
      home.pressed.push(action);
      const refused = home.answer(action);
      return refused ? send(409, "text/plain; charset=utf-8", refused) : send(200, "application/json", '{"message":"Done."}');
    }
    try {
      const name = pathname.replace("/apps/inbox/", "") || "index.html";
      return send(200, types[extname(name)] || "application/octet-stream", await readFile(new URL(name, root)));
    } catch {
      return send(404, "text/plain", "");
    }
  });
  await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
  return server;
}

test("a new version of an app is updated or put away at its card", async () => {
  const home = { entries: [], pressed: [], answer: () => "" };
  // First the browser: without one the test ends, and no open server holds it.
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true });
  const server = await serve(home);
  try {
    for (const [view, width] of [["rail", 380], ["window", 1100]]) {
      Object.assign(home, { entries: [news(first)], pressed: [], answer: () => "" });
      const page = await browser.newPage({ viewport: { width, height: 700 } });
      page.setDefaultTimeout(10000);
      await page.goto(`http://127.0.0.1:${server.address().port}/?view=${view}`);
      const inbox = page.frameLocator("iframe");
      const button = (name) => inbox.locator(".entry-actions[data-entry-id]").getByRole("button", { name, exact: true });
      const refresh = () => inbox.locator("#refresh").evaluate((node) => node.click());
      const open = async () => {
        if (view === "window") return inbox.locator(".entry-row").first().click();
        const all = inbox.getByRole("button", { name: "Show all" });
        if (await all.count()) await all.first().click();
      };
      await inbox.getByText("notes 0.2.0 is available").first().waitFor();
      await open();
      await inbox.getByText("Home asks you first.").first().waitFor();
      assert.deepEqual(await inbox.locator(".entry-actions[data-entry-id] button").allInnerTexts(), ["Not now", "Update"], view);
      // It is news and not a question, so nothing claims to wait for an answer.
      assert.equal(await inbox.locator("#status-text").textContent().catch(() => ""), "", view);
      if (process.env.SMOKE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SMOKE_SCREENSHOTS}/inbox-app-news-${view}.png` });

      // The publisher does not answer. The reason stands at the card, and it can be pressed again.
      home.answer = (action) => (action === load ? failed : "");
      await button("Update").click();
      await inbox.locator(".entry-refusal").waitFor();
      assert.equal(await inbox.locator(".entry-refusal").innerText(), failed, view);
      assert.equal(await button("Update").isEnabled(), true, view);

      // It loads. There is nothing to press then, and nothing of the earlier try.
      home.answer = (action) => { if (action === load) home.entries = [news(runs, "")]; return ""; };
      await button("Update").click();
      await inbox.getByText("Home loads it now.").first().waitFor();
      assert.equal(await button("Update").count(), 0, view);
      assert.equal(await button("Not now").count(), 0, view);
      assert.equal(await inbox.locator(".entry-refusal").count(), 0, view);

      home.entries = [news(first)];
      await refresh();
      await button("Not now").waitFor();
      home.answer = (action) => { if (action.startsWith("notification-dismiss:")) home.entries = []; return ""; };
      await button("Not now").click();
      await inbox.getByText("notes 0.2.0 is available").first().waitFor({ state: "detached" });
      const presses = home.pressed.filter((action) => !action.startsWith("notification-read:"));
      assert.deepEqual(presses, [load, load, `notification-dismiss:${id}`], view);
      await page.close();
    }
  } finally {
    await browser.close();
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
  }
});

// The maker of an app chooses its name, and a version is any number. Inbox shows both as they are.
test("a card says which app and which version it is about, whatever they are called", async () => {
  const named = (name, version, have) => ({ ...news(`You have ${have}. Update loads the new version.`), id: `app-update-available:${version}`,
    title: `${name} ${version} is available` });
  const entries = [named("capsule-notes", "0.404.0", "0.403.0"), named("\u05e4\u05ea\u05e7\u05d9\u05dd is available", "1.500.0", "1.2.0"),
    { id: "home-update:one", kind: "home_update_available", source_app: "system", title: "Update available", body: "ElastOS 3.500.0 is available.",
      severity: "info", read: false, created_at: 1, action_ref: null }];
  const home = { entries, pressed: [], answer: () => "" };
  // First the browser: without one the test ends, and no open server holds it.
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true });
  const server = await serve(home);
  try {
    const page = await browser.newPage({ viewport: { width: 380, height: 900 } });
    page.setDefaultTimeout(10000);
    await page.goto(`http://127.0.0.1:${server.address().port}/?view=rail`);
    const inbox = page.frameLocator("iframe");
    await inbox.locator(".entry-row-title").first().waitFor();
    const all = inbox.getByRole("button", { name: "Show all" });
    if (await all.count()) await all.first().click();
    await inbox.locator(".entry-row-title").nth(2).waitFor();
    const plain = (texts) => texts.map((text) => text.replace(/[\u2066-\u2069]/g, ""));
    assert.deepEqual(plain(await inbox.locator(".entry-row-title").allTextContents()), entries.map((entry) => entry.title));
    // The name stands by itself, so its direction does not turn the version around.
    assert.deepEqual(plain(await inbox.locator(".entry-row-title bdi").allTextContents()),
      ["capsule-notes", "\u05e4\u05ea\u05e7\u05d9\u05dd is available"]);
    const text = await inbox.locator("body").innerText();
    for (const { body } of entries) assert.ok(text.includes(body), `${body} is not in: ${text}`);
  } finally {
    await browser.close();
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
  }
});
