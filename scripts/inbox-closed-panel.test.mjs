import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import http from "node:http";
import { extname } from "node:path";
import test from "node:test";
import { requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

// A message is read when its card was on the screen. Inbox beside Home stays
// loaded after it is closed, and until it is opened again it reads nothing.
const capsules = new URL("../capsules/", import.meta.url);
const types = { ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".svg": "image/svg+xml" };
const message = (name, at) => ({
  id: `direct-message:${name}`, kind: "direct_message", source_app: "chat-room", title: `New message from ${name}`,
  body: `${name} sent you a message in Chat.`, severity: "attention", read: false, created_at: at,
});

async function serve(entries) {
  const server = http.createServer(async (request, response) => {
    const headers = { "access-control-allow-origin": "null", "access-control-allow-headers": "content-type,x-elastos-home-token" };
    const { pathname } = new URL(request.url, "http://localhost");
    const send = (status, type, body) => response.writeHead(status, { ...headers, "content-type": type }).end(body);
    const origin = `http://127.0.0.1:${server.address().port}`;
    if (request.method === "OPTIONS") return response.writeHead(204, headers).end();
    if (pathname === "/") {
      return send(200, "text/html", '<!doctype html><body style="margin:0"><iframe sandbox="allow-scripts" style="border:0;width:100vw;height:100vh" src="/home"></iframe>');
    }
    // Home's own page: its style of the panel, and what it tells each app.
    if (pathname === "/home") {
      return send(200, "text/html", `<!doctype html><link rel="stylesheet" href="/apps/home-gui/style.css">
        <aside id="inbox-rail" class="wallet-rail inbox-rail"><iframe class="wallet-rail-frame is-ready" sandbox="allow-scripts"
          src="/apps/inbox/?presentation=rail&home_origin=${encodeURIComponent(origin)}#home_token=t"></iframe></aside>
        <script type="module">import { bindCapsuleLayout } from "/apps/home-gui/shell-capsule-layout.js"; bindCapsuleLayout();</script>`);
    }
    if (pathname === "/api/apps/inbox/summary") {
      return send(200, "application/json", JSON.stringify({ wallet_session: false, notifications: { entries } }));
    }
    // Like Home, it has noted what was read before it answers.
    if (pathname === "/api/apps/inbox/actions") {
      let body = ""; for await (const part of request) body += part;
      const id = JSON.parse(body).action_id.replace(/^notification-read:/, "");
      for (const entry of entries) if (entry.id === id) entry.read = true;
      return send(200, "application/json", "{}");
    }
    if (pathname === "/asked") return send(200, "text/plain", "");
    try {
      const [, app, name] = pathname.match(/^\/apps\/([a-z-]+)\/(.*)$/);
      return send(200, types[extname(name || "index.html")] || "application/octet-stream",
        await readFile(new URL(`${app}/browser/${name || "index.html"}`, capsules)));
    } catch {
      return send(404, "text/plain", "");
    }
  });
  await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
  return server;
}

test("a message that arrives while the Inbox panel is closed stays unread until the panel is open", async () => {
  const entries = [message("alma", 1)];
  const server = await serve(entries);
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true });
  try {
    const page = await browser.newPage({ viewport: { width: 1100, height: 700 } });
    page.setDefaultTimeout(10000);
    const read = [];
    page.on("request", (request) => {
      if (request.method() === "POST" && request.url().endsWith("/api/apps/inbox/actions")) read.push(request.postDataJSON().action_id);
    });
    const marked = (name) => page.waitForRequest((request) => request.method() === "POST"
      && request.url().endsWith("/api/apps/inbox/actions") && request.postDataJSON().action_id === `notification-read:direct-message:${name}`);
    const first = marked("alma");
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    await (await first).response();
    const home = page.frames().find((frame) => frame.url().endsWith("/home"));
    const inbox = page.frames().find((frame) => frame.url().includes("/apps/inbox/"));

    await home.evaluate(() => { document.querySelector("#inbox-rail").hidden = true; });
    // Inbox has heard of it once Home has answered this.
    await inbox.evaluate(() => new Promise((heard) => {
      addEventListener("message", (event) => { if (event.data?.type === "elastos:shell-layout" && !event.data.layout.visible) heard(); });
      window.parent.postMessage({ type: "elastos:shell-layout", request: true }, "*");
    }));
    entries.unshift(message("bob", 2));
    await page.evaluate(() => window.frames[0].frames[0].postMessage({ type: "elastos:runtime-events", events: [{ kind: "inbox.changed" }] }, "*"));
    // A page in a closed panel draws no pictures, and the usual wait looks only when one is drawn.
    await inbox.waitForFunction(() => document.querySelector("#entry-rows").textContent.includes("bob"), null, { polling: 50 });
    // The page asks for this after everything it asked for while it drew the card.
    await inbox.evaluate(() => fetch("/asked"));
    assert.deepEqual(read, ["notification-read:direct-message:alma"], "nobody saw the message from bob");

    const second = marked("bob");
    await home.evaluate(() => { document.querySelector("#inbox-rail").hidden = false; });
    await second;
  } finally {
    await browser.close();
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
  }
});
