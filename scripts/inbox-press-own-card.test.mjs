import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import * as http from "./lib/stand-in.mjs";
import { extname } from "node:path";
import test from "node:test";
import { requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

// A press on Approve decides the request that the person read. The Inbox page
// is the real one, and the mouse is a real mouse. The page's clock stands
// still, so "at once" and "a moment later" are exact on any machine.
const root = new URL("../scripts/fixtures/former-pages/inbox/browser/", import.meta.url);
const types = { ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".svg": "image/svg+xml" };
const A_MOMENT = 500;

const request = (name, created_at) => ({
  id: `capability-request:${name}`, kind: "capability_request", source_app: name, severity: "attention", read: true,
  title: `"${name}" asks to read your notes`, body: `"${name}" wants to read your notes.`, created_at,
  action_ref: { app: "inbox", action_id: `capability-approve-request:${name}` },
});

async function openInbox(t, view, entries) {
  const home = { entries, decided: [], refuse: "", looks: 0, held: null };
  const server = http.createServer(async (incoming, response) => {
    const headers = { "access-control-allow-origin": "null", "access-control-allow-headers": "content-type,x-elastos-home-token" };
    const send = (status, type, body) => response.writeHead(status, { ...headers, "content-type": type }).end(body);
    const { pathname } = new URL(incoming.url, "http://localhost");
    if (incoming.method === "OPTIONS") return response.writeHead(204, headers).end();
    if (pathname === "/") {
      const origin = encodeURIComponent(`http://127.0.0.1:${server.address().port}`);
      return send(200, "text/html", `<!doctype html><body style="margin:0"><iframe sandbox="allow-scripts allow-modals"
        style="border:0;width:100%;height:100vh" src="/apps/inbox/?presentation=${view}&home_origin=${origin}#home_token=t"></iframe>`);
    }
    if (pathname === "/api/apps/inbox/summary") {
      const answer = JSON.stringify({ wallet_session: false, notifications: { entries: home.entries } });
      home.looks += 1;
      await home.held;
      return send(200, "application/json", answer);
    }
    if (pathname === "/api/apps/inbox/actions") {
      let body = "";
      for await (const part of incoming) body += part;
      const { action_id } = JSON.parse(body);
      if (home.refuse) return send(403, "text/plain; charset=utf-8", home.refuse);
      home.decided.push(action_id);
      home.entries = home.entries.filter((entry) => entry.action_ref.action_id !== action_id);
      return send(200, "application/json", JSON.stringify({ message: "Saved." }));
    }
    try {
      const name = pathname.replace("/apps/inbox/", "") || "index.html";
      return send(200, types[extname(name)] || "application/octet-stream", await readFile(new URL(name, root)));
    } catch {
      return send(404, "text/plain", "");
    }
  });
  await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
  t.after(async () => { server.closeAllConnections(); await new Promise((done) => server.close(done)); });
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true });
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: view === "rail" ? 380 : 1100, height: 900 } });
  page.setDefaultTimeout(10000);
  await page.clock.install({ time: 1_000_000 });
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  const inbox = page.frameLocator("iframe");
  await inbox.locator(".entry-actions[data-entry-id]").first().waitFor();
  // Drawing puts new cards in the place of the old ones.
  const nextDrawing = async () => {
    const old = await inbox.locator("#entry-rows > *").first().elementHandle();
    return () => old.waitForElementState("hidden");
  };
  const tell = () => page.evaluate(() => document.querySelector("iframe").contentWindow.postMessage({
    type: "elastos:runtime-events", events: [{ kind: "inbox.changed", scope: "inbox" }] }, "*"));
  // So much time in one step makes the page look again, as it does every few
  // minutes. The test begins when that look has drawn its cards.
  const redrawn = await nextDrawing();
  await page.clock.pauseAt(2_000_000);
  await redrawn();
  return {
    home, page, inbox, tell,
    approve: (name) => inbox.locator(`[data-action-id="capability-approve-request:${name}"]`),
    shown: () => inbox.locator(".entry-actions[data-entry-id]").evaluateAll((nodes) => nodes.map((node) => node.dataset.entryId)),
    moment: () => page.clock.runFor(A_MOMENT),
    // Home tells its open apps that something changed. The cards are drawn new.
    async change(next) {
      home.entries = next;
      const redrawn = await nextDrawing();
      await tell();
      await redrawn();
    },
    async hover(button) {
      const box = await button.boundingBox();
      await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    },
    async press() { await page.mouse.down(); await page.mouse.up(); },
    // Everything that a press started has been answered.
    async settled() { await inbox.locator("#refresh:not([disabled])").waitFor({ state: "attached" }); await page.waitForLoadState("networkidle"); },
  };
}

test("side panel: a request that arrives under the pointer is not approved by that press", async (t) => {
  const notes = request("notes", 10);
  const { home, page, approve, change, hover, press, moment, settled, shown } = await openInbox(t, "rail", [notes]);
  await hover(approve("notes"));
  const box = await approve("notes").boundingBox();
  await change([request("stranger", 20), notes]);
  assert.deepEqual(await approve("stranger").boundingBox(), box, "the new request stands where the person points");
  await press();
  await settled();
  assert.deepEqual(home.decided, []);
  assert.deepEqual(await shown(), ["capability-request:stranger", "capability-request:notes"]);

  // Drawing the same cards again does not end the wait.
  await change(home.entries);
  await press();
  await settled();
  assert.deepEqual(home.decided, []);

  // Holding the button down does not turn the same press into an answer.
  await page.mouse.down();
  await moment();
  await page.mouse.up();
  await settled();
  assert.deepEqual(home.decided, []);

  // A moment later both cards answer again, each for itself.
  await hover(approve("notes"));
  await press();
  await settled();
  assert.deepEqual(home.decided, ["capability-approve-request:notes"]);
});

test("side panel: a card that is drawn again in its place takes the press at once", async (t) => {
  const notes = request("notes", 10);
  const { home, approve, change, hover, press, settled, moment } = await openInbox(t, "rail", [notes]);
  await moment();
  await hover(approve("notes"));
  await change([notes, request("older", 5)]);
  await press();
  await settled();
  assert.deepEqual(home.decided, ["capability-approve-request:notes"]);
});

test("side panel: a newer message in the same card takes neither the press nor the focus of the one before", async (t) => {
  const notes = request("notes", 10);
  const { home, page, inbox, approve, change, hover, press, settled, moment } = await openInbox(t, "rail", [notes]);
  await moment();
  await hover(approve("notes"));
  await approve("notes").focus();
  await change([{ ...notes, created_at: 11 }]);
  await press();
  await page.keyboard.press("Enter");
  await settled();
  assert.deepEqual(home.decided, []);
  assert.equal(await inbox.locator(".entry-action:focus").count(), 0);
  await moment();
  await press();
  await settled();
  assert.deepEqual(home.decided, ["capability-approve-request:notes"]);
});

test("window: the second press of a double click does not approve the next request", async (t) => {
  const { home, inbox, approve, hover, press, moment, settled, shown } =
    await openInbox(t, "window", [request("notes", 20), request("stranger", 10)]);
  await moment();
  await hover(approve("notes"));
  await press();
  await approve("notes").waitFor({ state: "detached" });
  await settled();
  await press();
  await settled();
  assert.deepEqual(home.decided, ["capability-approve-request:notes"]);

  // The next request waits in the list until the person opens it, however
  // long that takes and whatever else arrives.
  await moment();
  assert.deepEqual(await shown(), []);
  assert.equal(await inbox.locator("#entry-detail").innerText(), "Select a request");
  await inbox.locator(".entry-row").first().click();
  assert.deepEqual(await shown(), ["capability-request:stranger"]);
  await hover(approve("stranger"));
  await press();
  await settled();
  assert.deepEqual(home.decided, ["capability-approve-request:notes"], "not before it could be read");
  await moment();
  await press();
  await settled();
  assert.deepEqual(home.decided, ["capability-approve-request:notes", "capability-approve-request:stranger"]);
});

test("window: when the open request ends elsewhere, no other request takes its place", async (t) => {
  const stranger = request("stranger", 10);
  const { home, approve, change, hover, press, moment, settled, shown } =
    await openInbox(t, "window", [request("notes", 20), stranger]);
  await moment();
  await hover(approve("notes"));
  await change([stranger]);
  await press();
  await settled();
  assert.deepEqual(home.decided, []);
  await change([request("newest", 30), stranger]);
  await moment();
  await press();
  await settled();
  assert.deepEqual(home.decided, []);
  assert.deepEqual(await shown(), []);
});

test("window: a list that the person asks for opens its first request", async (t) => {
  const quiet = { ...request("notes", 20), severity: "info" };
  const { inbox, shown } = await openInbox(t, "window", [quiet, request("stranger", 10)]);
  assert.deepEqual(await shown(), ["capability-request:notes"]);
  await inbox.getByRole("button", { name: "Needs Review" }).click();
  assert.deepEqual(await shown(), ["capability-request:stranger"]);
});

test("a request about one folder can be answered for longer, and both answers weigh the same", async (t) => {
  const answers = ["always", "once", "deny"].map((answer, index) => ({
    action_id: `capability-${answer}-request:notes`,
    label: ["Always, for this folder", "Only this time", "No"][index],
  }));
  for (const view of ["rail", "window"]) {
    const { home, inbox, moment, settled } = await openInbox(t, view, [{ ...request("notes", 10), answers }]);
    const actions = inbox.locator(".entry-actions[data-entry-id]");
    const button = (name) => actions.getByRole("button", { name, exact: true });
    await moment();
    assert.equal(await button("Allow").count(), 0);
    const look = (name) => button(name).evaluate((node) => [node.className, getComputedStyle(node).backgroundColor]);
    assert.deepEqual(await look("Always, for this folder"), await look("Only this time"));
    await button("Always, for this folder").click();
    await settled();
    assert.deepEqual(home.decided, ["capability-always-request:notes"], view);
  }
  // Anything but Home's own three answers leaves the card with its two buttons.
  const odd = [...answers, { action_id: "app-update-approve:bafy", label: "Always" }];
  const { inbox } = await openInbox(t, "rail", [{ ...request("notes", 10), answers: odd }]);
  assert.equal(await inbox.getByRole("button", { name: "Allow", exact: true }).count(), 1);
  assert.equal(await inbox.getByRole("button", { name: "Always", exact: true }).count(), 0);
});

test("a request that arrives while Inbox still reads its list is shown right after", async (t) => {
  const notes = request("notes", 10);
  const { home, inbox, approve, tell, shown } = await openInbox(t, "rail", [notes]);
  await inbox.locator("body").evaluate((body) => {
    body.dataset.told = "";
    addEventListener("message", () => { body.dataset.told += "x"; });
  });
  let answer;
  home.held = new Promise((now) => { answer = now; });
  const looks = home.looks;
  await tell();
  for (let wait = 0; home.looks === looks; wait += 1) {
    assert(wait < 500, "Inbox did not look again");
    await new Promise((next) => setTimeout(next, 20));
  }
  // The list without the new request is on its way when the request arrives.
  home.entries = [request("stranger", 20), notes];
  await tell();
  await inbox.locator('body[data-told="xx"]').waitFor();
  answer();
  await approve("stranger").waitFor();
  assert.deepEqual(await shown(), ["capability-request:stranger", "capability-request:notes"]);
});
