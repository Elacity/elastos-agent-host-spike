import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import * as http from "./lib/stand-in.mjs";
import { extname } from "node:path";
import test from "node:test";
import { requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

// Home refuses to approve an update. The owner reads why, and what to do, at
// the card itself: in the side panel and in the Inbox window.
const root = new URL("../scripts/fixtures/former-pages/inbox/browser/", import.meta.url);
const types = { ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".svg": "image/svg+xml" };
const advice = "The files of this app now carry another publisher's signature. Get the app again from the publisher with the key 40ab-502d-1c2e-9f00. Your saved data is still there.";
const update = {
  id: "app-update-request:bafynotes", kind: "app_update_request", source_app: "inbox", title: "Update notes to 0.2.0",
  body: "Publisher: did:key:zNotes\nBundle: bafynotes\nRequested permissions\nread on notes", severity: "attention", read: false,
  created_at: 1, action_ref: { app: "inbox", action_id: "app-update-approve:bafynotes" },
  request_binding: { cid: "bafynotes", version: "0.2.0", asks: [] },
};

// The card about Browser keeps its id from the question to the last answer.
const browserCard = (consent) => ({
  id: "browser-internet:permission", source_app: "browser", created_at: 1,
  kind: consent === "requested" ? "browser_internet_request" : "browser_internet_decision",
  title: consent === "requested" ? "Allow Browser to use the internet?" : "Browser internet access",
  body: { requested: "Browser asks.", granted: "Browser can open websites.", revoked: "Turned off." }[consent],
  severity: consent === "requested" ? "attention" : "info", read: consent !== "requested",
  action_ref: { app: "inbox", action_id: { requested: "browser-internet-allow:one", granted: "browser-internet-turn-off:one",
    revoked: "browser-internet-request" }[consent] },
});
// Home's part of a passkey question: the person confirms or cancels.
const passkey = `<script>window.confirms = false;
  addEventListener("message", ({ data, source }) => {
    if (data?.type !== "elastos.home.passkey-step-up.request/v1") return;
    source.postMessage({ type: "elastos.home.passkey-step-up.result/v1", requestId: data.requestId,
      ...(window.confirms ? { stepUpToken: "t" } : { error: "Passkey cancelled." }) }, "*");
  });</script>`;

let summaries = 0;

async function serve(browser = null) {
  const server = http.createServer(async (request, response) => {
    const headers = { "access-control-allow-origin": "null", "access-control-allow-headers": "content-type,x-elastos-home-token" };
    const { pathname, searchParams } = new URL(request.url, "http://localhost");
    const send = (status, type, body) => response.writeHead(status, { ...headers, "content-type": type }).end(body);
    if (request.method === "OPTIONS") return response.writeHead(204, headers).end();
    if (pathname === "/") {
      const home = encodeURIComponent(`http://127.0.0.1:${server.address().port}`);
      return send(200, "text/html", `<!doctype html><body style="margin:0"><iframe sandbox="allow-forms allow-modals allow-scripts"
        style="border:0;width:100%;height:100vh" src="/apps/inbox/?presentation=${searchParams.get("view")}&home_origin=${home}#home_token=t"></iframe>${passkey}`);
    }
    if (browser && pathname === "/api/apps/inbox/summary") {
      return send(200, "application/json", JSON.stringify({ wallet_session: false,
        notifications: { attention_count: 0, unread_count: 0, entries: [browserCard(browser.consent)] } }));
    }
    if (browser && pathname === "/api/apps/browser/internet") {
      return send(200, "application/json", JSON.stringify({ status: browser.consent, request: { request_id: "one" } }));
    }
    if (browser && pathname === "/api/apps/inbox/actions") {
      let body = "";
      for await (const chunk of request) body += chunk;
      const { action_id: action, step_up_token: token } = JSON.parse(body);
      assert.equal(token, "t");
      browser.consent = action === "browser-internet-allow:one" ? "granted" : "revoked";
      return send(200, "application/json", "{}");
    }
    if (pathname === "/api/apps/inbox/summary") {
      summaries += 1;
      return send(200, "application/json", JSON.stringify({ wallet_session: false,
        notifications: { attention_count: 1, unread_count: 1, entries: [update] } }));
    }
    if (pathname === "/api/apps/inbox/actions") return send(403, "text/plain; charset=utf-8", advice);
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

test("a refused update says at its card how to get the app back", async () => {
  const server = await serve();
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true });
  try {
    for (const [view, width] of [["rail", 380], ["window", 1100]]) {
      const page = await browser.newPage({ viewport: { width, height: 700 } });
      page.setDefaultTimeout(10000);
      await page.goto(`http://127.0.0.1:${server.address().port}/?view=${view}`);
      const inbox = page.frameLocator("iframe");
      if (view === "rail") await inbox.getByRole("button", { name: "Show all" }).click();
      else await inbox.locator(".entry-row").first().click();
      // Twice: the second answer takes the place of the first.
      for (let press = 0; press < 2; press += 1) {
        const note = inbox.locator(".entry-refusal");
        const earlier = press ? await note.elementHandle() : null;
        await inbox.locator('[data-action-id="app-update-approve:bafynotes"]').click();
        await earlier?.waitForElementState("hidden");
        await note.waitFor();
        assert.equal(await note.count(), 1, view);
        assert.equal(await note.innerText(), advice, view);
        const cut = await note.evaluate((node) => node.scrollWidth > node.clientWidth + 1 || node.scrollHeight > node.clientHeight + 1);
        assert.equal(cut, false, `${view}: the sentence is cut off`);
        // Its last line is on the screen, and not below the edge of the list.
        const seen = await note.evaluate((node) => {
          const box = node.getBoundingClientRect();
          return document.elementFromPoint(box.left + 4, box.bottom - 4) === node;
        });
        assert.equal(seen, true, `${view}: the end of the sentence is not on the screen`);
      }
      // A refresh draws the cards again. The request still waits, so its answer stays.
      const before = summaries;
      const note = await inbox.locator(".entry-refusal").elementHandle();
      await inbox.locator("#refresh").evaluate((button) => button.click());
      await note.evaluate((node) => new Promise((gone) => {
        const look = () => (node.isConnected ? setTimeout(look, 20) : gone());
        look();
      }));
      assert.ok(summaries > before, `${view}: nothing was read again`);
      assert.deepEqual(await inbox.locator(".entry-refusal").allInnerTexts(), [advice], `${view}: after a refresh`);
      if (view === "rail") {
        // It only unfolds the card and asks Home nothing.
        await inbox.getByRole("button", { name: "Show all" }).click();
        await inbox.locator('[data-action-id="app-update-approve:bafynotes"]').waitFor();
        assert.deepEqual(await inbox.locator(".entry-refusal").allInnerTexts(), [advice], "after Show all");
      }
      if (process.env.SMOKE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SMOKE_SCREENSHOTS}/inbox-refusal-${view}.png` });
      await page.close();
    }
  } finally {
    await browser.close();
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
  }
});

test("an answered card does not keep what an earlier press was told", async () => {
  const home = { consent: "requested" };
  const server = await serve(home);
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true });
  try {
    for (const [view, width] of [["rail", 380], ["window", 1100]]) {
      home.consent = "requested";
      const page = await browser.newPage({ viewport: { width, height: 700 } });
      page.setDefaultTimeout(10000);
      await page.goto(`http://127.0.0.1:${server.address().port}/?view=${view}`);
      const inbox = page.frameLocator("iframe");
      const note = inbox.locator(".entry-refusal");
      const allow = async () => inbox.locator(".entry-actions[data-entry-id]").getByRole("button", { name: "Allow", exact: true }).click();
      const turnOff = async () => {
        await inbox.locator(".entry-actions[data-entry-id] .danger").click();
        await inbox.locator('#browser-internet-confirm [value="off"]').click();
      };
      for (const [press, says] of [[allow, /^Browser can open websites/], [turnOff, /^Turned off/]]) {
        await page.evaluate(() => { window.confirms = false; });
        await press();
        await note.filter({ hasText: "Passkey cancelled." }).waitFor();
        await page.evaluate(() => { window.confirms = true; });
        await press();
        await inbox.locator(view === "rail" ? "#entry-rows" : "#entry-detail").getByText(says).waitFor();
        assert.deepEqual(await note.allInnerTexts(), [], `${view}: ${says} stands above an old error`);
      }
      await page.close();
    }
  } finally {
    await browser.close();
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
  }
});
