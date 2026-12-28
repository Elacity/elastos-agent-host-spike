#!/usr/bin/env node
// The browser half of scripts/idle-measure.py.
//   idle-measure-home.mjs <Home URL> <saved passkeys as JSON>        sign in, leave the desktop open, count its requests
//   idle-measure-home.mjs <Home URL> <saved passkeys as JSON> unlock the same with a Home that was started again
//   idle-measure-home.mjs <Home URL> <saved passkeys as JSON> week   use Home as one person does in seven days, then end
// Protocol: one JSON line per answer. "count" answers with the requests since the last count, "hidden" puts the page out of
// sight, "apps" shows it again and opens some apps on the desktop, "close" ends.
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { createInterface } from "node:readline";
import { openInstalledHomeKeys } from "./ci-installed-home-navigation.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const [base, saved = "[]", mode = "open"] = process.argv.slice(2);
assert(base, "usage: idle-measure-home.mjs <Home URL> <saved passkeys> [unlock|week]");
const say = value => console.log(JSON.stringify(value));
const DAYS = 7, SITTINGS = 3, DOCUMENTS = 2;
// Community keeps at most 64 posts that nobody has received yet. Each measured week has the same number.
const POSTS = 2;
const APPS = ["system", "inbox", "library", "documents", "people", "wallet", "chat-room", "assistant"];
const { chromium } = requireProductSmokePlaywright();
const browser = await chromium.launch(productSmokeLaunchOptions());

let signIns = 1;

async function openHome(credentials, keys) {
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();
  const refusals = [];
  page.on("response", async answer => {
    if (answer.status() >= 400 && answer.url().includes("/api/auth/")) refusals.push(`${answer.status()} ${new URL(answer.url()).pathname} ${(await answer.text().catch(() => "")).slice(0, 120)}`);
  });
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  for (const credential of credentials) await cdp.send("WebAuthn.addCredential", { authenticatorId, credential });
  // Read as it comes: the page is loaded anew after a passphrase, and what it got before is gone then.
  const ensure = () => {
    const answer = page.waitForResponse(r => r.url().endsWith("/api/apps/home/runtime/ensure"), { timeout: 300000 }).then(r => r.json());
    answer.catch(() => {}); // a step before it says what went wrong
    return answer;
  };
  let ensured = ensure();
  assert((await page.goto(`${base}/home/`)).ok(), "Home answers");
  if (credentials.length) {
    await page.locator("#home-unlock-person").click({ timeout: 120000 });
  } else {
    await page.locator("#home-unlock-name").fill("Idle", { timeout: 120000 });
    await page.locator("#home-unlock-primary").click();
  }
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready" && document.body.dataset.homeAuthority === "signed", null, { timeout: 120000 })
    .catch(async error => { throw new Error(`sign-in ${signIns} did not end: ${refusals.slice(0, 6).join("; ") || (await page.locator("body").innerText()).slice(0, 400)}`, { cause: error }); });
  signIns += 1;
  if (keys) {
    await ensured.catch(() => {});
    ensured = ensure();
    await openInstalledHomeKeys(page, keys, 120000);
  }
  const shell = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
  await shell.locator('body[data-home-status="ready"] #desktop').waitFor({ state: "visible" });
  if (await shell.locator("#setup-sheet").isVisible()) await shell.locator("#setup-sheet-close").click();
  assert((await ensured).running, "Home's app Runtime runs");
  return { context, page, shell, credentials: async () => (await cdp.send("WebAuthn.getCredentials", { authenticatorId })).credentials };
}

const home = (page, path, body) => page.evaluate(async ([path, body]) => {
  const { fetchJson } = await import("/apps/home/shell-core.js?v=home-wallpaper-20261030b");
  return fetchJson(path, body && { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
}, [path, body]);

// As the icon does it: the desktop asks Home for a window with the app.
async function openApp({ page, shell }, target, query = {}) {
  const homeToken = await page.locator("#active-shell-frame").evaluate(frame =>
    new URLSearchParams(new URL(frame.dataset.route || frame.src, location.href).hash.slice(1)).get("home_token"));
  const answer = page.waitForResponse(r => r.url().endsWith("/api/apps/home/launch") && r.request().postDataJSON().target === target, { timeout: 120000 });
  await shell.evaluate(message => parent.postMessage(message, "*"),
    { type: "home:launch-target", requestId: `idle-${target}`, target, query, homeToken });
  const reply = await answer;
  assert.equal(reply.status(), 200, `${target} opens`);
  return reply.json();
}

const appToken = reply => new URLSearchParams(new URL(reply.route, base).hash.slice(1)).get("home_token");
const saveDocument = (context, token, uri, text) => context.request.post(`${base}/api/provider/object/write`, {
  headers: { "x-elastos-home-token": token, origin: "null", referer: `${base}/apps/library/` },
  data: { uri, data: Buffer.from(text).toString("base64") } });

// Library, Inbox, and Documents with one document: the last one is a component app and has a helper of its own.
async function leaveAppsOpen(opened) {
  const uri = `${(await home(opened.page, "/api/apps/home/summary")).browser_state.localhost_root}/Documents/idle.md`;
  const library = await openApp(opened, "library");
  assert.equal((await saveDocument(opened.context, appToken(library), uri, "# Idle\n\nNobody reads this.\n")).status(), 200);
  await openApp(opened, "inbox");
  const documents = await openApp(opened, "documents", { uri });
  assert.equal(documents.attach_kind, "component", "Documents has a helper of its own");
  await opened.page.waitForFunction(() => [...document.querySelectorAll('#home-v2-frame[data-app="documents"] button')]
    .some(item => item.textContent.trim() === "Outline"), null, { timeout: 120000 });
}

// A headless browser has no page in front of another one, so each document is told what a browser tells it then.
async function show(page, visible) {
  for (const frame of page.frames()) await frame.evaluate(visible => {
    Object.defineProperty(document, "hidden", { configurable: true, get: () => !visible });
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => visible ? "visible" : "hidden" });
    document.dispatchEvent(new Event("visibilitychange", { bubbles: true }));
  }, visible);
}

async function week(credentials) {
  const done = { step: "week", sign_ins: 0, openings: 0, documents: 0, posts: 0, refused: {} };
  for (let day = 0; day < DAYS; day += 1) for (let sitting = 0; sitting < SITTINGS; sitting += 1) {
    const { context, page, credentials: used } = await openHome(credentials, !done.sign_ins && "Set passphrase");
    credentials = done.credentials = await used(); // a passkey counts its uses
    done.sign_ins += 1;
    const root = (await home(page, "/api/apps/home/summary")).browser_state.localhost_root;
    for (const target of APPS) {
      const reply = await home(page, "/api/apps/home/launch", { target }).catch(error => ({ error: String(error.message || error) }));
      if (reply.error) { done.refused[target] = reply.error.slice(0, 120); continue; }
      done.openings += 1;
      const asApp = (path, data) => context.request.post(`${base}${path}`, {
        headers: { "x-elastos-home-token": appToken(reply), origin: "null", referer: `${base}/apps/${target}/` }, data });
      for (let number = 0; target === "library" && number < DOCUMENTS; number += 1) {
        const written = await saveDocument(context, appToken(reply), `${root}/Documents/day-${day}-${sitting}-${number}.md`,
          `# Day ${day}\n\n${"A line of a note.\n".repeat(60)}`);
        assert.equal(written.status(), 200, "the document is saved");
        done.documents += 1;
      }
      // Community takes posts of a person with a Profile only.
      if (target === "people" && !done.profile) done.profile = (await asApp("/api/apps/people/profile", { display_name: "Idle" })).status();
      if (target === "chat-room") await asApp("/api/apps/chat-room/session/start", {});
      for (let number = 0; target === "chat-room" && number < POSTS; number += 1) {
        const request = { request_id: `chat-message:${randomBytes(16).toString("hex")}`, body: `Post ${number} of sitting ${sitting} on day ${day}` };
        for (;;) {
          const sent = await asApp("/api/apps/chat-room/objects/send", request);
          if (sent.status() === 200) break;
          const words = await sent.text(), seconds = /another message in (\d+) second/.exec(words);
          assert(seconds, `the post is not taken: ${words.slice(0, 160)}`);
          await new Promise(resolve => setTimeout(resolve, 1000 * seconds[1])); // Community says how long
        }
        done.posts += 1;
      }
    }
    await context.close();
  }
  return done;
}

try {
  if (mode === "week") {
    say(await week(JSON.parse(saved)));
  } else {
    const opened = await openHome(JSON.parse(saved), mode === "unlock" && "Unlock Home");
    const { context, page, credentials } = opened;
    let requests = {};
    context.on("request", request => {
      const url = new URL(request.url());
      const name = `${request.method()} ${url.pathname}`;
      requests[name] = (requests[name] || 0) + 1;
    });
    say({ step: "open", credentials: await credentials() });
    assert.equal(await page.evaluate(() => document.visibilityState), "visible");
    for await (const line of createInterface({ input: process.stdin })) {
      if (line.trim() === "count") { say({ step: "count", requests }); requests = {}; }
      if (line.trim() === "hidden") { await show(page, false); say({ step: "hidden" }); }
      if (line.trim() === "apps") {
        if (await page.evaluate(() => document.hidden)) await show(page, true);
        await leaveAppsOpen(opened);
        say({ step: "apps" });
      }
      if (line.trim() === "close") break;
    }
    await context.close();
  }
} finally {
  process.stdin.destroy();
  await browser.close();
}
