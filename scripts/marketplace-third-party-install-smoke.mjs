#!/usr/bin/env node
// A person finds an app another person published, reads what it asks for,
// approves its publisher in Home, installs it, opens it and removes it. The
// page runs in a sealed frame as in Home. Home's answers are a fixture here;
// scripts/v3-acceptance/path-13 proves the same journey on two real Homes.
import assert from "node:assert/strict";
import { createServer } from "./lib/stand-in.mjs";
import { readFile } from "node:fs/promises";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));
const pages = join(root, "scripts/fixtures/former-pages/marketplace/browser");
const shots = process.env.SMOKE_SCREENSHOTS || "";
const types = { ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".png": "image/png", ".woff2": "font/woff2" };
const publisher = "did:key:z6MkPublisher";
const home = { looking: false, trusted: false, asked: false, installed: false, withdrawn: false, unread: false, undone: false, cid: "bafynotes", number: 3, calls: [] };
// What Home says of a maker whom nobody reaches (lasting_goods, off unless the owner turns it on).
const silent = "The maker of this app has not answered your Home since 3 March 2029, for more than a year, and may be gone. "
  + "The app goes on working as it is. Do not expect a new version or a repair. Keep a copy of it.";

const offer = () => ({
  bundle_cid: home.cid, name: "notes-demo", version: "0.1.0", description: shots ? "Keeps your notes on your own Home." : "Keeps <b>one</b> note.",
  publisher_did: publisher, publisher_fingerprint: "ab12-cd34-ef56-7890",
  trust_state: home.trusted ? "trusted" : home.asked ? "asked" : "untrusted", install_state: home.installed ? "installed" : "available",
  human_asks: "Read and write \"note.txt\" in its own folder.\nRead all of the acme-notes service.",
  announcement: { payload: { name: "notes-demo" }, signature: "s" },
});
const installedApp = {
  name: "notes-demo", title: "Notes demo", version: "0.1.0", role: "app", installed: true, launchable: true,
  launch_target: "notes-demo", active_cid: "bafynotes", cid: "bafynotes", publisher_did: publisher, requires: [],
  source: "installed-app", publisher_key: "ab12-cd34-ef56-7890", publisher_approved: true,
};

function answer(path, body) {
  home.calls.push({ path, body });
  const undone = home.undone ? { launchable: false, launch_target: null, publisher_approved: false }
    : home.withdrawn ? { launchable: false, launch_target: null, trust_state: "revoked", description: "Revoked by publisher: It has a fault" } : {};
  if (path === "/api/capsules/catalog" && home.away) return [503, {}];
  if (path === "/api/capsules/catalog" && home.lists) return [200, { lists: home.lists, ...home.partly ? { apps_unread: true } : {},
    capsules: home.installed && !home.partly ? [{ ...installedApp, ...undone, version: home.version, install_number: home.number }] : [] }];
  if (path === "/api/capsules/catalog") return [200, { capsules: home.installed ? [{ ...installedApp, ...undone, install_number: home.number, ...home.about }] : [] }];
  if (path === "/api/capsules/interfaces") return [200, { interfaces: [] }];
  // A version that only the publisher's list names. Home hands over the name of that news and no offer of a Home.
  if (path === "/api/apps/marketplace/capsules" && home.lists) return [200, { lists: home.lists, looking: false, capsules: home.newer
    ? [{ ...offer(), version: "0.2.0", trust_state: "trusted", install_state: "update", announcement: { update: "news-1" } }] : [] }];
  if (path === "/api/apps/marketplace/capsules") return home.unread ? [503, {}] : [200, home.looking ? { capsules: [], looking: true } : { capsules: [offer()], looking: false }];
  if (path === "/api/apps/marketplace/capsules/install" && home.lists) {
    Object.assign(home, { version: "0.2.0", newer: false, lists: "2" });
    return [200, { active_cid: "bafynotes2" }];
  }
  if (path === "/api/apps/marketplace/capsules/install") {
    if (!home.trusted) {
      home.asked = true;
      return [409, { code: "publisher_trust_required" }];
    }
    if (home.withdrawn) return [400, { code: "offer_ended", message: null }];
    home.installed = true;
    return [200, { active_cid: "bafynotes" }];
  }
  if (path === "/api/apps/marketplace/capsules/ask-publisher") return [200, { asked: "notes-demo" }];
  if (path === "/api/apps/marketplace/capsules/remove") {
    home.installed = false;
    return [200, { removed: "notes-demo", saved_data: "kept", message: "The app is removed. Your saved data stays on this computer." }];
  }
  return [404, {}];
}

const server = createServer(async (request, response) => {
  const url = new URL(request.url, `http://${request.headers.host}`);
  const send = (status, type, body) => {
    response.writeHead(status, { "content-type": type, "access-control-allow-origin": "null",
      "access-control-allow-headers": "content-type,x-elastos-home-token" });
    response.end(body);
  };
  if (request.method === "OPTIONS") return send(204, "text/plain", "");
  if (url.pathname === "/") {
    const app = `/apps/marketplace/?home_origin=${encodeURIComponent(url.origin)}#home_token=t`;
    return send(200, "text/html", `<!doctype html><body style="margin:0"><iframe id="app" sandbox="allow-scripts allow-forms"
      style="border:0;width:100%;height:100vh" src="${app}"></iframe>
      <script>window.asked = []; addEventListener("message", (event) => window.asked.push(event.data));</script>`);
  }
  if (url.pathname.startsWith("/api/")) {
    let body = "";
    for await (const part of request) body += part;
    const [status, value] = answer(url.pathname, body);
    return send(status, "application/json", JSON.stringify(value));
  }
  const file = /^\/apps\/home\/(?:home-navigation-client|words-client)\.js$/.test(url.pathname)
    ? join(root, "capsules/home/browser", url.pathname.split("/").pop())
    : join(pages, normalize(url.pathname.replace("/apps/marketplace/", "/")).replace(/\/$/, "/index.html"));
  try {
    return send(200, types[extname(file)] || "application/octet-stream", await readFile(file));
  } catch {
    return send(404, "text/plain", "");
  }
});
await new Promise((ready) => server.listen(0, "127.0.0.1", ready));

const { chromium } = requireProductSmokePlaywright();
const browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
try {
  for (const [name, viewport, about] of [["desktop", { width: 1280, height: 900 }, {}], ["phone", { width: 390, height: 844 }, { maker_note: silent }]]) {
    Object.assign(home, { looking: true, trusted: false, asked: false, installed: false, withdrawn: false, cid: "bafynotes", number: 3, calls: [], about });
    const page = await browser.newPage({ viewport });
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    const app = page.frameLocator("#app");
    const shot = async (step) => {
      if (!shots) return;
      await page.waitForTimeout(600); // panels fade in
      await page.screenshot({ path: join(shots, `marketplace-${name}-${step}.png`) });
    };

    // Home has just started and knows no offer yet. It says so, also in a search.
    const looking = app.getByText("Looking for apps. This can take 15 minutes.", { exact: true });
    await looking.waitFor();
    await app.locator("#search-input").fill("notes");
    await looking.waitFor();
    assert.equal(await app.getByText("No results").count(), 0);
    await app.locator("#search-input").fill("");
    await shot("0-looking");
    const again = () => app.locator("body").evaluate(() => window.dispatchEvent(new MessageEvent("message",
      { origin: "null", source: window.parent, data: { type: "elastos:menu-command", cmd: "refresh" } })));
    home.looking = false;
    await again();

    // Find it, and read who published it and what it asks for.
    const row = app.locator("#found-apps .store-row");
    await row.waitFor();
    assert.equal(await looking.count(), 0);
    assert.equal(await row.locator(".store-pill").innerText(), "Install");
    await shot("1-found");
    await row.locator(".store-row-title").click();
    const detail = app.locator("#detail-content");
    const text = await detail.innerText();
    for (const words of ["ab12-cd34-ef56-7890", "New publisher", "Read and write \"note.txt\" in its own folder.",
      "Read all of the acme-notes service.", offer().description,
      "Home asks you to approve this publisher"]) {
      assert.ok(text.includes(words), `${name}: the details do not show "${words}": ${text}`);
    }
    assert.doesNotMatch(text, /did:key|Internet|network|Carrier/);
    assert.equal(await detail.locator(".permissions-list svg").count(), 0, "a request looks as if it was allowed");
    const box = await detail.boundingBox();
    assert.ok(box.x >= 0 && box.x + box.width <= viewport.width, `${name}: the details do not fit`);
    await shot("2-details");

    // Install waits for the owner's answer in Home, then goes on by itself.
    await detail.getByRole("button", { name: "Install" }).click();
    await app.getByText("Home asks if you trust this publisher.").waitFor();
    assert.equal(await row.locator(".store-pill").innerText(), "Installing…");
    assert.equal(await row.locator(".store-pill").isDisabled(), true);
    await shot("3-waiting");
    // The owner says no. The button is free again at once, and a second try asks again.
    home.asked = false;
    await app.getByText("The publisher was not approved. The app was not installed.").waitFor({ timeout: 10000 });
    assert.equal(await row.locator(".store-pill").innerText(), "Install");
    await row.locator(".store-pill").click();
    await app.getByText("Home asks if you trust this publisher.").waitFor();
    home.trusted = true;
    await app.getByText("notes-demo is installed.").waitFor();
    const sent = home.calls.filter((call) => call.path.endsWith("/install"));
    assert.equal(sent.length, 3);
    assert.deepEqual(JSON.parse(sent[2].body), offer().announcement);
    await app.locator("#found-apps").waitFor({ state: "detached" });
    await shot("4-installed");

    // Open it from here, through Home.
    const mine = app.locator(".store-row[data-app^='installed:']").first();
    assert.equal(await mine.locator(".store-row-sub").innerText(), "Publisher you approved · ab12-cd34-ef56-7890");
    await mine.getByRole("button", { name: "Open" }).click();
    await page.waitForFunction(() => window.asked.some((m) => m?.type === "home:open-target" && m.target === "notes-demo"));

    // A maker who does not answer is named in the details, and only then.
    await mine.locator(".store-row-title").click();
    const maker = detail.locator(".modal-section", { hasText: "Its maker" });
    assert.equal(await maker.count(), about.maker_note ? 1 : 0);
    if (about.maker_note) {
      assert.ok((await maker.innerText()).includes(silent));
      assert.equal(await maker.locator("svg").count(), 0, "a silent maker looks like something in order");
      const shown = await maker.boundingBox();
      assert.ok(shown.x >= 0 && shown.x + shown.width <= viewport.width, "the words do not fit");
      await shot("4b-maker");
    }

    // A double-click is one press: it asks, and does not answer the question.
    const removals = () => home.calls.filter((call) => call.path === "/api/apps/marketplace/capsules/remove").length;
    await detail.getByRole("button", { name: "Remove" }).dblclick();
    const question = detail.getByRole("button", { name: "Remove this app?" });
    await question.waitFor();
    // Somebody removes it elsewhere and installs it again, and the page reads
    // the list again while the question is still open.
    home.number = 5;
    const read = home.calls.length;
    await again();
    while (!home.calls.slice(read).some((call) => call.path === "/api/capsules/catalog")) await page.waitForResponse(/capsules\/catalog$/);
    await page.waitForTimeout(500); // the time in which a second press does not count
    assert.equal(removals(), 0, `${name}: a double-click already removed the app`);
    await question.click();
    await app.getByText("The app is removed. Your saved data stays on this computer.").waitFor();
    // The page named the installation it showed.
    const removed = home.calls.find((call) => call.path === "/api/apps/marketplace/capsules/remove");
    assert.deepEqual(JSON.parse(removed.body), { publisher_did: publisher, app_name: "notes-demo", install_number: 3 });
    await row.waitFor();

    // The publisher withdraws it while this page still shows it.
    home.withdrawn = true;
    await row.locator(".store-pill").click();
    await app.getByText("This app is no longer offered.", { exact: true }).waitFor({ timeout: 10000 });
    assert.equal(home.installed, false);
    assert.equal(await row.locator(".store-pill").innerText(), "Install");
    await shot("5-withdrawn");

    // The offer ends, or a look at it fails, while its details stand open. The
    // page looks again by itself; here it is asked to.
    Object.assign(home, { withdrawn: false, unread: true });
    await row.locator(".store-row-title").click();
    const looked = page.waitForResponse((response) => response.url().endsWith("/api/apps/marketplace/capsules") && response.status() === 503, { timeout: 10000 });
    await again();
    await (await looked).finished();
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
    assert.equal(await row.count(), 1, `${name}: a look that failed took the offer away`);
    assert.equal(await detail.getByRole("button", { name: "Install" }).count(), 1);
    Object.assign(home, { unread: false, cid: "bafynotes1" });
    await detail.getByRole("button", { name: "Install" }).focus();
    await again();
    await detail.getByText("This offer changed or ended. Close it and look again.", { exact: true }).waitFor();
    assert.equal(await detail.getByRole("button", { name: "Install" }).count(), 0, `${name}: a button that does nothing`);
    assert.equal(await detail.locator(".modal-footer [data-action='close-detail']").evaluate((button) => button === document.activeElement), true);
    await shot("5-ended");
    await detail.locator(".modal-footer [data-action='close-detail']").click();
    assert.equal(await row.locator(".store-pill").innerText(), "Install");

    // The publisher offers a new version while Home's question is open. A list
    // that cannot be read says nothing about the offer, so the page goes on
    // waiting then. An offer that is gone ends the waiting at once.
    Object.assign(home, { withdrawn: false, trusted: false });
    await row.locator(".store-pill").click();
    await app.getByText("Home asks if you trust this publisher.").waitFor();
    home.unread = true;
    const unread = home.calls.length;
    while (home.calls.slice(unread).filter((call) => call.path === "/api/apps/marketplace/capsules").length < 2) await page.waitForResponse(/marketplace\/capsules$/);
    assert.equal(await row.locator(".store-pill").innerText(), "Installing…");
    Object.assign(home, { unread: false, cid: "bafynotes2" });
    await app.getByText("This offer changed or ended. The app was not installed.").waitFor({ timeout: 10000 });
    assert.equal(home.installed, false);
    assert.equal(await row.locator(".store-pill").innerText(), "Install");
    assert.equal(await row.locator(".store-pill").isEnabled(), true);

    // The owner took back the approval of an installed app's publisher. The
    // app's page asks Home for it again, and then the app can be opened.
    Object.assign(home, { installed: true, undone: true });
    await app.locator("body").evaluate(() => window.dispatchEvent(new MessageEvent("message",
      { origin: "null", source: window.parent, data: { type: "elastos:menu-command", cmd: "refresh" } })));
    await mine.waitFor();
    assert.equal(await mine.getByRole("button", { name: "Open" }).count(), 0);
    await mine.locator(".store-row-title").click();
    await shot("6-approval-taken-back");
    await detail.getByRole("button", { name: "Approve publisher" }).click();
    await app.getByText("Home asks if you trust this publisher. The app opens again when you agree.").waitFor();
    const asked = home.calls.find((call) => call.path.endsWith("/ask-publisher"));
    assert.deepEqual(JSON.parse(asked.body), { publisher_did: publisher, app_name: "notes-demo" });
    home.undone = false;
    await mine.getByRole("button", { name: "Open" }).waitFor({ timeout: 15000 });
    await mine.locator(".store-row-title").click();
    await detail.getByRole("button", { name: "Open", exact: true }).waitFor();
    assert.equal(await detail.getByRole("button", { name: "Approve publisher" }).count(), 0);
    // An app that cannot open any more while its details stand open loses its
    // button there too. A press that was already on its way says why nothing opens.
    const mineOpens = mine.getByRole("button", { name: "Open" });
    const opensHere = detail.getByRole("button", { name: "Open", exact: true });
    const late = await opensHere.elementHandle();
    home.undone = true;
    await again();
    await mineOpens.waitFor({ state: "detached" });
    await opensHere.waitFor({ state: "detached" });
    await late.evaluate((button) => button.click());
    await app.getByText("This app cannot open now.", { exact: true }).waitFor();
    home.undone = false;
    await again();
    await mineOpens.waitFor();
    await mine.locator(".store-row-title").click();
    await detail.locator(".modal-btn", { hasText: "Close" }).click();

    // The publisher withdrew the installed version. Its page says why, and how
    // the person gets another one. Nothing here has to be approved.
    home.withdrawn = true;
    await app.locator("body").evaluate(() => window.dispatchEvent(new MessageEvent("message",
      { origin: "null", source: window.parent, data: { type: "elastos:menu-command", cmd: "refresh" } })));
    await mine.getByRole("button", { name: "Open" }).waitFor({ state: "detached" });
    await mine.locator(".store-row-title").click();
    const withdrawn = await detail.innerText();
    for (const words of ["Revoked by publisher: It has a fault", "If its publisher offers another version, remove this one and install that one. Saved data stays"]) {
      assert.ok(withdrawn.includes(words), `${name}: the withdrawn app does not say "${words}": ${withdrawn}`);
    }
    assert.equal(await detail.getByRole("button", { name: "Approve publisher" }).count(), 0);
    assert.equal(await detail.getByRole("button", { name: "Remove" }).count(), 1);
    await detail.locator(".modal-footer [data-action='close-detail']").click();

    // From here on nobody refreshes this window. The publisher's list names a
    // new version, and the details of the app offer it.
    Object.assign(home, { withdrawn: false, version: "0.1.0", newer: true, lists: "1" });
    await again();
    await app.locator("#found-apps .store-pill", { hasText: "Update" }).waitFor();
    await mine.locator(".store-row-title").click();
    await detail.getByText("Version 0.2.0 is available", { exact: true }).waitFor();
    await shot("7-update");
    await detail.getByRole("button", { name: "Update" }).click();
    await app.getByText("notes-demo is installed.").waitFor();
    assert.deepEqual(JSON.parse(home.calls.findLast((call) => call.path.endsWith("/install")).body), { update: "news-1" });
    await app.locator("#found-apps").waitFor({ state: "detached" });
    // The next one comes by a yes in Inbox, while the details stand open. They
    // show it, and the person stays where they are.
    await mine.locator(".store-row-title").click();
    const shows = (version) => detail.locator(".modal-version", { hasText: `Version ${version}` }).waitFor();
    await shows("0.2.0");
    await detail.locator(".technical-details summary").click();
    await detail.getByRole("button", { name: "Remove" }).focus();
    const inboxAnswered = () => page.evaluate(() => document.querySelector("#app").contentWindow.postMessage({
      type: "elastos:runtime-events", schema: "elastos.home.runtime-events/v1", events: [{ kind: "inbox.changed", scope: "inbox" }] }, "*"));
    Object.assign(home, { version: "0.3.0", lists: "3" });
    await inboxAnswered();
    await shows("0.3.0");
    assert.equal(await detail.locator(".technical-details").evaluate((node) => node.open), true);
    assert.equal(await detail.getByRole("button", { name: "Remove" }).evaluate((button) => button === document.activeElement), true);
    // Home does not answer, or cannot read the list of these apps. That is no
    // empty list, and the next look asks again.
    for (const failing of [{ away: true }, { partly: true }]) {
      Object.assign(home, failing, { lists: "4" });
      const asked = page.waitForResponse(/capsules\/catalog$/);
      await inboxAnswered();
      await (await asked).finished();
      await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
      assert.equal(await mine.count(), 1, `${name}: a look that failed took the app away: ${JSON.stringify(failing)}`);
      await shows("0.3.0");
      // Something else on the page changes, so all of it is drawn again. The list of installed apps still stands.
      home.newer = true;
      await inboxAnswered();
      await app.locator("#found-apps .store-pill", { hasText: "Update" }).waitFor();
      assert.equal(await mine.count(), 1, `${name}: a look that failed took the app away: ${JSON.stringify(failing)}`);
      home.newer = false;
      await inboxAnswered();
      await app.locator("#found-apps").waitFor({ state: "detached" });
      Object.assign(home, { away: false, partly: false });
    }
    // The person asks for the list themselves while Home cannot read it. The next look brings the app back.
    home.partly = true;
    await again();
    await mine.waitFor({ state: "detached" });
    await shows("0.3.0");
    home.partly = false;
    await inboxAnswered();
    await mine.waitFor();
    // The publisher withdraws it. No event comes: this window looks by itself.
    Object.assign(home, { withdrawn: true, lists: "5" });
    await detail.getByText("Revoked by publisher: It has a fault", { exact: true }).waitFor({ timeout: 25_000 });
    assert.equal(await opensHere.count(), 0, `${name}: a withdrawn app has an Open button`);
    assert.equal(await mineOpens.count(), 0);
    await shot("8-withdrawn-meanwhile");
    // The question about removing stays, and Open goes there too.
    Object.assign(home, { withdrawn: false, lists: "6" });
    await inboxAnswered();
    await opensHere.waitFor();
    await detail.getByRole("button", { name: "Remove" }).click();
    Object.assign(home, { withdrawn: true, lists: "7" });
    await inboxAnswered();
    await opensHere.waitFor({ state: "detached" });
    assert.equal(await question.count(), 1, `${name}: the question went away`);
    // Somebody removed it in another window.
    Object.assign(home, { installed: false, lists: "8" });
    await inboxAnswered();
    await app.getByText("Notes demo is no longer on this Home.", { exact: true }).waitFor();
    assert.equal(await app.locator("#detail-modal.active").count(), 0);
    assert.equal(await mine.count(), 0);
    Object.assign(home, { withdrawn: false, lists: "" });
    assert.deepEqual(errors, []);
    await page.close();
  }
  console.log("marketplace-third-party-install-smoke: OK (desktop and phone)");
} finally {
  await browser.close();
  server.close();
}
