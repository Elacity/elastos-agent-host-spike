import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import http from "node:http";
import { extname } from "node:path";
import test from "node:test";
import { runtimeView } from "./lib/wallet-runtime-browser.mjs";
import { requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

// A message is read when its card was on the screen. Inbox beside Home stays
// loaded after it is closed, and until it is opened again it reads nothing.
const capsules = new URL("../capsules/", import.meta.url);
const types = { ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".svg": "image/svg+xml" };
const message = (name, at) => ({
  id: `direct-message:${name}`, kind: "direct_message", source_app: "chat-room", title: `New message from ${name}`,
  body: `${name} sent you a message in Chat.`, severity: "attention", read: false, created_at: at,
});

async function until(done, label) {
  for (const deadline = Date.now() + 8000; !(await done());) {
    assert.ok(Date.now() < deadline, `Timed out: ${label}`);
    await new Promise((next) => setTimeout(next, 25));
  }
}

async function serve(entries, noted, view = "presentation=rail") {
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
      return send(200, "text/html", `<!doctype html><link rel="stylesheet" href="/apps/home/gui/style.css">
        <aside id="inbox-rail" class="wallet-rail inbox-rail"><iframe class="wallet-rail-frame is-ready" sandbox="allow-scripts"
          src="/apps/inbox/?${view}&home_origin=${encodeURIComponent(origin)}#home_token=t"></iframe></aside>
        <script type="module">import { bindCapsuleLayout } from "/apps/home/gui/shell-capsule-layout.js"; bindCapsuleLayout();</script>`);
    }
    if (pathname === "/api/apps/inbox/summary") {
      return send(200, "application/json", JSON.stringify({ wallet_session: false, notifications: { entries } }));
    }
    if (pathname === "/api/apps/inbox/actions") {
      // Home notes the message as read before it answers.
      const { action_id: action } = JSON.parse(Buffer.concat(await request.toArray()).toString());
      for (const entry of entries) if (action === `notification-read:${entry.id}`) entry.read = true;
      await noted;
      return send(200, "application/json", "{}");
    }
    if (pathname === "/asked") return send(200, "text/plain", "");
    try {
      const [, app, name] = pathname.match(/^\/apps\/([a-z-]+)\/(.*)$/);
      return send(200, types[extname(name || "index.html")] || "application/octet-stream",
        await readFile(new URL(`${app}/browser/${name || "index.html"}`, app === "inbox" ? new URL("./fixtures/former-pages/", import.meta.url) : capsules)));
    } catch {
      return send(404, "text/plain", "");
    }
  });
  await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
  return server;
}

test("a message that arrives while the Inbox panel is closed stays unread until the panel is open", async () => {
  const entries = [message("alma", 1)];
  let answer;
  const server = await serve(entries, new Promise((done) => { answer = done; }));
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
    const marking = await first;
    const home = page.frames().find((frame) => frame.url().endsWith("/home"));
    const inbox = page.frames().find((frame) => frame.url().includes("/apps/inbox/"));
    // The panel is closed and opened again while Home still notes the message.
    await inbox.evaluate(() => {
      window.heard = [];
      addEventListener("message", (event) => { if (event.data?.type === "elastos:shell-layout") window.heard.push(event.data.layout.visible); });
    });
    await home.evaluate(() => {
      for (const visible of [false, true]) window.frames[0].postMessage({ type: "elastos:shell-layout", layout: { visible } }, "*");
    });
    await inbox.waitForFunction(() => window.heard.slice(-2).join() === "false,true", null, { polling: 50 });
    // The page asks for this after everything that it asked for by then.
    await inbox.evaluate(() => fetch("/asked"));
    assert.deepEqual(read, ["notification-read:direct-message:alma"], "Home is asked once");
    answer();
    await marking.response();
    assert.equal(entries[0].read, true);

    await home.evaluate(() => { document.querySelector("#inbox-rail").hidden = true; });
    // Inbox has heard of it once Home has answered this.
    await inbox.evaluate(() => new Promise((heard) => {
      addEventListener("message", (event) => { if (event.data?.type === "elastos:shell-layout" && !event.data.layout.visible) heard(); });
      window.parent.postMessage({ type: "elastos:shell-layout", request: true }, "*");
    }));
    entries.unshift(message("bob", 2));
    await page.evaluate(() => window.frames[0].frames[0].postMessage({ type: "elastos:runtime-events", events: [{ kind: "inbox.changed" }] }, "*"));
    // A hidden frame draws no picture, so a look with each picture would be only one look.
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

test("only what the list shows is read, and only when Home noted it", async (t) => {
  const update = { id: "home-update:bafy", kind: "home_update_available", source_app: "system", title: "Update available",
    body: "A new version is ready.", severity: "info", read: false, created_at: 2 };
  const state = { presentation: "window", entries: [message("alma", 1)], refuse: true };
  const asked = [];
  state.answer = (path, input) => {
    if (path !== "POST /api/apps/inbox/actions") return undefined;
    asked.push(input.action_id);
    if (state.refuse && input.action_id.includes("alma")) return { body: {}, status: 503 };
    for (const entry of state.entries) if (input.action_id === `notification-read:${entry.id}`) entry.read = true;
    return { body: { message: "Saved." } };
  };
  const { page, frame } = await runtimeView(t, "inbox", state);
  const rows = frame.locator("#entry-rows > *"), filter = (name) => frame.locator(`[data-filter="${name}"]`);
  const refresh = () => page.evaluate(() => document.querySelector("#app").contentWindow
    .postMessage({ type: "elastos:runtime-events", events: [{ kind: "inbox.changed", scope: "inbox" }] }, "*"));
  const unread = (text) => rows.filter({ hasText: text }).evaluate((row) => row.classList.contains("entry-row-unread"));
  const settled = (id, times) => until(() => asked.filter((action) => action === `notification-read:${id}`).length === times, `${id} is asked for`);
  await rows.filter({ hasText: "alma" }).waitFor();
  await settled("direct-message:alma", 1);
  await page.waitForTimeout(300);
  assert.equal(await unread("alma"), true, "Home did not note it");

  // The list shows what needs an answer when news arrives.
  await filter("review").click();
  await settled("direct-message:alma", 2);
  state.entries.push(update);
  state.refuse = false;
  await refresh();
  await until(async () => !(await unread("alma")), "the message that stands there is read");
  assert.equal(asked.includes("notification-read:home-update:bafy"), false, "nobody saw the news");
  assert.equal(await rows.filter({ hasText: "Update available" }).count(), 0);
  await filter("all").click();
  await settled("home-update:bafy", 1);
  await until(async () => !(await unread("Update available")), "now it stands there");
});

test("one question alone marks no message that it does not show", async () => {
  const question = { id: "community:asked", kind: "community_presence_request", source_app: "chat-room", title: "Say hello to the Community?",
    body: "", severity: "attention", read: true, created_at: 2, action_ref: { app: "inbox", action_id: "community-presence-always:asked" } };
  const server = await serve([message("alma", 1), question], undefined, "presentation=question&question=community");
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true });
  try {
    const page = await browser.newPage({ viewport: { width: 1100, height: 700 } });
    page.setDefaultTimeout(10000);
    const read = [];
    page.on("request", (request) => {
      if (request.method() === "POST" && request.url().endsWith("/api/apps/inbox/actions")) read.push(request.postDataJSON().action_id);
    });
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    const home = page.frames().find((frame) => frame.url().endsWith("/home"));
    const inbox = page.frames().find((frame) => frame.url().includes("/apps/inbox/"));
    await inbox.getByText("Say hello to the Community?").waitFor();
    // The person goes away from the question and comes back to it.
    await inbox.evaluate(() => {
      window.heard = [];
      addEventListener("message", (event) => { if (event.data?.type === "elastos:shell-layout") window.heard.push(event.data.layout.visible); });
    });
    for (const visible of [false, true]) {
      await home.evaluate((shown) => { document.querySelector("#inbox-rail").hidden = !shown; }, visible);
      await inbox.evaluate(() => window.parent.postMessage({ type: "elastos:shell-layout", request: true }, "*"));
      await inbox.waitForFunction((last) => window.heard.at(-1) === last, visible, { polling: 50 });
    }
    // The page asks for this after everything that it asked for by then.
    await inbox.evaluate(() => fetch("/asked"));
    assert.equal(await inbox.locator("body").evaluate((body) => body.innerText.includes("alma")), false);
    assert.deepEqual(read, [], "nobody saw alma's message");
  } finally {
    await browser.close();
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
  }
});

test("a read or a dismiss is for the message that stood there, and one silent answer holds up no other", async (t) => {
  const state = { presentation: "window", entries: [{ ...message("alma", 5), severity: "info" }, message("bob", 6)] };
  const asked = [], held = {};
  state.answer = async (path, input) => {
    if (path !== "POST /api/apps/inbox/actions") return undefined;
    asked.push(input);
    if (input.action_id.endsWith(":alma") && input.seen === 5) await new Promise((done) => { held.alma = done; });
    return { body: { message: "Saved." } };
  };
  const { page, frame } = await runtimeView(t, "inbox", state);
  const tell = (data) => page.evaluate((sent) => document.querySelector("#app").contentWindow.postMessage(sent, "*"), data);
  const row = (name) => frame.locator("#entry-rows > *").filter({ hasText: name });
  const unread = (name) => row(name).evaluate((node) => node.classList.contains("entry-row-unread"));
  const answered = () => page.waitForResponse((response) => response.request().method() === "POST" && response.url().endsWith("/inbox/actions"));
  await until(() => held.alma, "alma is asked for");
  await until(async () => !(await unread("bob")), "bob is read while the answer for alma is still open");
  assert.equal(await unread("alma"), true);
  // The filter hides alma, and a newer message takes the place of the old one.
  await frame.locator('[data-filter="review"]').click();
  state.entries = [{ ...message("alma", 7), severity: "info" }, { ...message("bob", 6), read: true, title: "New message from bob, again" }];
  await tell({ type: "elastos:runtime-events", events: [{ kind: "inbox.changed", scope: "inbox" }] });
  await row("bob, again").waitFor();
  const late = answered();
  held.alma();
  await (await late).finished();
  await page.waitForTimeout(200);
  assert.deepEqual(asked.map(({ action_id: id, seen }) => [id.split(":").at(-1), seen]).sort(), [["alma", 5], ["bob", 6]]);
  // Nobody saw the newer message yet. Now it stands in the list, and is read as what it is.
  await frame.locator('[data-filter="all"]').click();
  await until(() => asked.at(-1).seen === 7, "the newer message is asked for");
  await until(async () => !(await unread("alma")), "the newer message is read");
  await row("alma").click();
  await frame.getByRole("button", { name: "Dismiss", exact: true }).first().click();
  await until(() => asked.some(({ action_id: id }) => id === "notification-dismiss:direct-message:alma"), "Dismiss is asked for");
  assert.equal(asked.find(({ action_id: id }) => id.startsWith("notification-dismiss:")).seen, 7);
});

test("a box of Home that closes says to the app behind it that it is seen again", async () => {
  // A box changes nothing but its own "open", and here no motion on the page ends beside it.
  const server = await serve([]);
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true });
  try {
    const page = await browser.newPage({ viewport: { width: 1100, height: 700 } });
    page.setDefaultTimeout(5000);
    await page.route("**/plain", (route) => route.fulfill({ contentType: "text/html", body: `<!doctype html><body style="margin:0">
      <section><iframe style="border:0;width:100vw;height:100vh" srcdoc="<script>window.heard = [];
        addEventListener('message', ({ data }) => window.heard.push(data.layout.visible));</script>"></iframe></section>
      <dialog><p></p></dialog>
      <script type="module">import { bindCapsuleLayout } from "/apps/home/gui/shell-capsule-layout.js"; bindCapsuleLayout();</script>` }));
    await page.goto(`http://127.0.0.1:${server.address().port}/plain`);
    const app = page.frames().find((frame) => frame !== page.mainFrame());
    const says = (visible) => app.waitForFunction((last) => window.heard.at(-1) === last, visible, { polling: 50 });
    await says(true);
    for (const words of ["Home asks", ""]) {
      await page.evaluate((words) => {
        if (words) document.querySelector("p").textContent = words;
        document.querySelector("dialog").showModal();
      }, words);
      await says(false);
      await page.evaluate(() => document.querySelector("dialog").close());
      await says(true);
    }
  } finally {
    await browser.close();
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
  }
});
