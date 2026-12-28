#!/usr/bin/env node
// The browser half of scripts/perf-large-home.py. It signs in to an installed
// Home and does what a person does there with large amounts of things.
// Protocol: one JSON command per line on stdin, one JSON answer per line on
// stdout. Every time is in milliseconds, and ends when the page has painted.
import assert from "node:assert/strict";
import { createInterface } from "node:readline";
import { openInstalledHomeKeys } from "./ci-installed-home-navigation.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const [slower = "1"] = process.argv.slice(2);  // how many times slower the page's processor is
let base = "";
const WAIT = Number(process.env.LARGE_WAIT_MS || 900_000);
const { chromium } = requireProductSmokePlaywright();
const browser = await chromium.launch(productSmokeLaunchOptions());
let credentials = [];
let home = null;

/** In every page: when its first thing was painted, and the longest pause between two pictures. */
function watchPage() {
  if (!/^\/apps\/(library|assistant|inbox)\//.test(location.pathname)) return;
  const what = { library: "#content .item", assistant: ".agent-msg", inbox: "#entry-rows > *" }[location.pathname.split("/")[2]];
  const seen = (window.__large = { first: 0, pause: 0 });
  let last = performance.now();
  const look = () => {
    const now = performance.now();
    seen.pause = Math.max(seen.pause, now - last);
    last = now;
    if (!seen.first && document.querySelector(what)) {
      const channel = new MessageChannel();
      channel.port1.onmessage = () => { seen.first ||= performance.timeOrigin + performance.now(); };
      channel.port2.postMessage(0);
    }
    requestAnimationFrame(look);
  };
  requestAnimationFrame(look);
}

async function signIn({ origin, keys }) {
  base = origin;
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  await context.addInitScript(watchPage);
  const page = await context.newPage();
  home = { context, page };
  page.on("response", async answer => {
    if (answer.status() >= 400) console.error(answer.status(), answer.url(), (await answer.text().catch(() => "")).slice(0, 300));
  });
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  for (const credential of credentials) await cdp.send("WebAuthn.addCredential", { authenticatorId, credential });
  const ensured = page.waitForResponse(r => r.url().endsWith("/api/apps/home/runtime/ensure"), { timeout: WAIT });
  ensured.catch(() => {});  // the step that did not come says more
  assert((await page.goto(`${base}/home/`, { timeout: WAIT })).ok(), "Home answers");
  if (credentials.length) {
    await page.locator("#home-unlock-person").click({ timeout: WAIT / 2 });
  } else {
    await page.locator("#home-unlock-name").fill("Large amounts", { timeout: WAIT });
    await page.locator("#home-unlock-primary").click();
  }
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready" && document.body.dataset.homeAuthority === "signed", null, { timeout: WAIT / 2 });
  if (keys) await openInstalledHomeKeys(page, keys, WAIT);
  const shell = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
  await shell.locator('body[data-home-status="ready"] #desktop').waitFor({ state: "visible", timeout: WAIT });
  if (await shell.locator("#setup-sheet").isVisible()) await shell.locator("#setup-sheet-close").click();
  await ensured;  // Home starts its app Runtime meanwhile, which would be timed as an app's own
  ({ credentials } = await cdp.send("WebAuthn.getCredentials", { authenticatorId }));
  if (Number(slower) > 1) await cdp.send("Emulation.setCPUThrottlingRate", { rate: Number(slower) });
  const homeToken = await page.locator("#active-shell-frame").evaluate(frame =>
    new URLSearchParams(new URL(frame.dataset.route || frame.src, location.href).hash.slice(1)).get("home_token"));
  const root = await page.evaluate(async () => {
    const { fetchJson } = await import("/apps/home/shell-core.js?v=home-wallpaper-20261030b");
    return (await fetchJson("/api/apps/home/summary")).browser_state.localhost_root;
  });
  home = { context, page, shell, homeToken, root, traffic: null };
  page.on("response", async answer => {
    const traffic = home?.traffic;
    if (!traffic || !answer.url().includes("/api/")) return;
    traffic.requests += 1;
    const sizes = await answer.request().sizes().catch(() => null);
    if (sizes) traffic.bytes += sizes.responseBodySize + sizes.requestBodySize;
  });
  return { root };
}

/** Opens an app's window as its icon does. Answers with its frame and the moment of the click. */
async function openApp(target, query = {}) {
  const { page, shell, homeToken } = home;
  const answer = page.waitForResponse(r => r.url().endsWith("/api/apps/home/launch") && r.request().postDataJSON().target === target, { timeout: WAIT });
  const old = new Set(target === "assistant" ? [] : page.frames());  // Home prepares Assistant's window beforehand
  const started = await shell.evaluate(message => {
    parent.postMessage(message, "*");
    return performance.timeOrigin + performance.now();
  }, { type: "home:open-target", target, query, homeToken });
  const reply = await (await answer).json();
  const token = new URLSearchParams(new URL(reply.route, base).hash.slice(1)).get("home_token");
  const until = Date.now() + WAIT;
  for (;;) {
    const frame = page.frames().find(item => !old.has(item) && item.url().includes(`/apps/${target}/`));
    if (frame) return { frame, started, token };
    assert(Date.now() < until, `${target} showed no window: ${page.frames().map(item => item.url().split("#")[0]).join(" ")}`);
    await new Promise(next => setTimeout(next, 10));
  }
}

const api = (token, path, options = {}) => home.context.request.fetch(`${base}${path}`, {
  ...options, timeout: WAIT,
  headers: { "x-elastos-home-token": token, origin: "null", referer: `${base}/apps/library/` },
});

const savesWorkspace = answer => new URL(answer.url()).pathname.endsWith("/workspace-v2") && answer.request().method() === "PUT";

/** Assistant may save by itself after it was opened. This waits until it has not done so for two seconds, and counts it. */
async function savesUntilQuiet() {
  const until = Date.now() + WAIT;
  for (let saves = 0; ; saves += 1) {
    assert(Date.now() < until, "Assistant goes on saving");
    const saved = await home.page.waitForResponse(savesWorkspace, { timeout: 2000 }).catch(() => null);
    if (!saved) return saves;
    await saved.finished();
  }
}

const steps = {
  signin: signIn,

  /** A call that no page makes now, for its time and size alone. */
  async call({ target, path, method = "POST", data }) {
    const { token } = home.tokens?.[target] ? { token: home.tokens[target] } : await openApp(target);
    (home.tokens ||= {})[target] = token;
    const started = performance.now();
    const answer = await api(token, path, { method, data });
    const body = await answer.body();
    const ms = performance.now() - started;
    assert.equal(answer.status(), 200, `${path}: ${body.toString().slice(0, 300)}`);
    return { ms, bytes: body.length };
  },

  async read({ target, path }) {
    const { token } = await openApp(target);
    (home.tokens ||= {})[target] = token;
    const answer = await api(token, path);
    assert.equal(answer.status(), 200, path);
    return { json: await answer.json() };
  },

  /** A folder in Library: its first rows, its last row, a search, and one renamed file. */
  async library({ uri, last, count, rename }) {
    home.traffic = { requests: 0, bytes: 0 };
    const { frame, started, token } = await openApp("library", { uri });
    (home.tokens ||= {}).library = token;
    await frame.waitForFunction(() => window.__large?.first, null, { timeout: WAIT, polling: 20 });
    const first = await frame.evaluate(() => window.__large.first) - started;
    // To the end of the folder, as with the End key, until its last file is there.
    const end = await frame.evaluate(({ last, wait }) => new Promise((done, refuse) => {
      const until = performance.now() + wait;
      const look = () => {
        const content = document.querySelector("#content");
        content.scrollTop = content.scrollHeight;
        const row = [...content.querySelectorAll(".item")].at(-1);
        const place = row?.getBoundingClientRect();
        if (row?.dataset.uri.endsWith(`/${last}`) && place.top < innerHeight && place.bottom > 0) {
          requestAnimationFrame(() => done(performance.timeOrigin + performance.now()));
        } else if (performance.now() > until) refuse(new Error(`${last} never came: ${row?.dataset.uri}`));
        else requestAnimationFrame(look);
      };
      look();
    }), { last, wait: WAIT }) - started;
    const openPause = await frame.evaluate(() => { const { pause } = window.__large; window.__large.pause = 0; return pause; });
    const traffic = home.traffic;
    home.traffic = null;
    const nodes = await frame.evaluate(() => document.querySelectorAll("*").length);
    const search = async (text, expected) => frame.evaluate(({ text, expected }) => new Promise(done => {
      const input = document.querySelector("#search");
      const drawn = window.__libraryPerf.contentRenderCount;
      const from = performance.now();
      input.value = text;
      input.dispatchEvent(new Event("input", { bubbles: true }));
      const look = () => {
        const shown = document.querySelector("#footer-left").textContent;
        if (window.__libraryPerf.contentRenderCount > drawn && shown.startsWith(`${expected} item`)) {
          const channel = new MessageChannel();
          channel.port1.onmessage = () => done(performance.now() - from);
          channel.port2.postMessage(0);
        } else requestAnimationFrame(look);
      };
      requestAnimationFrame(look);
    }), { text, expected });
    // A letter that every name has, one exact name, and the empty field again.
    const searchAll = await search("i", count);
    const searchOne = await search(last, 1);
    const searchClear = await search("", count);
    // Another window renames one file. This one shows it.
    const from = performance.now();
    const renamed = await api(token, "/api/provider/object/rename", { method: "POST", data: { uri: `${uri}/${rename.from}`, name: rename.to } });
    assert.equal(renamed.status(), 200, await renamed.text());
    const saved = performance.now() - from;
    await frame.evaluate(({ name, wait }) => new Promise((done, refuse) => {
      const until = performance.now() + wait;
      const look = () => {
        const content = document.querySelector("#content");
        content.scrollTop = 0;
        if ([...content.querySelectorAll(".item")].slice(0, 200).some(row => row.dataset.uri.endsWith(`/${name}`))) done();
        else if (performance.now() > until) refuse(new Error(`${name} never came`));
        else requestAnimationFrame(look);
      };
      look();
    }), { name: rename.to, wait: WAIT });
    const shown = performance.now() - from;
    // The next place, while the folder is still open.
    const place = await frame.evaluate(() => new Promise(done => {
      const from = performance.now();
      document.querySelector('.place[data-root-id="videos"]').click();
      const look = () => {
        if (document.querySelector(".crumb-current")?.textContent === "Videos" && document.querySelector("#content").dataset.empty === "true"
          && !document.querySelector(".empty")?.textContent.includes("Opening this folder")) done(performance.now() - from);
        else requestAnimationFrame(look);
      };
      look();
    }));
    return { first, end, open_pause: openPause, requests: traffic.requests, bytes: traffic.bytes, nodes,
      search_all: searchAll, search_one: searchOne, search_clear: searchClear, saved, shown, place };
  },

  /** A long conversation in Assistant, and one small change in it. */
  async assistant({ last }) {
    home.traffic = { requests: 0, bytes: 0 };
    const { frame, started } = await openApp("assistant");
    await frame.waitForFunction(last => {
      const row = [...document.querySelectorAll(".agent-msg")].at(-1);
      const place = row?.getBoundingClientRect();
      return row?.textContent.includes(last) && place.top < innerHeight && place.bottom > 0;
    }, last, { timeout: WAIT, polling: "raf" });
    const open = await frame.evaluate(() => performance.timeOrigin + performance.now()) - started;
    const pause = await frame.evaluate(() => window.__large.pause);
    const nodes = await frame.evaluate(() => document.querySelectorAll("*").length);
    const loaded = home.traffic.bytes;
    const openSaves = await savesUntilQuiet();
    // A few words in the message field are kept, like every draft.
    home.traffic = { requests: 0, bytes: 0 };
    const saving = home.page.waitForResponse(savesWorkspace, { timeout: WAIT });
    await frame.evaluate(() => { window.__large.pause = 0; });
    const field = frame.locator("#agent-composer-input");
    const from = performance.now();
    await field.fill(`A draft of ${Date.now()}`);  // another one each time: Home does not save the same twice
    const saved = await saving;
    await saved.finished();
    await frame.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
    const save = performance.now() - from;
    await new Promise(next => setTimeout(next, 300));
    return { open, pause, nodes, loaded, open_saves: openSaves, save, save_pause: await frame.evaluate(() => window.__large.pause), save_bytes: home.traffic.bytes };
  },

  async inbox({ count }) {
    home.traffic = { requests: 0, bytes: 0 };
    const { frame, started } = await openApp("inbox");
    await frame.waitForFunction(count => document.querySelectorAll("#entry-rows > *").length >= count, count, { timeout: WAIT, polling: "raf" });
    const open = await frame.evaluate(() => performance.timeOrigin + performance.now()) - started;
    return { open, pause: await frame.evaluate(() => window.__large.pause), bytes: home.traffic.bytes };
  },

  async signout() {
    await home?.context.close();
    home = null;
    return {};
  },
};

try {
  for await (const line of createInterface({ input: process.stdin })) {
    const { step, ...rest } = JSON.parse(line);
    console.log(JSON.stringify({ step, ...(await steps[step](rest)) }));
  }
} catch (error) {
  if (process.env.LARGE_PICTURE) await home?.page.screenshot({ path: process.env.LARGE_PICTURE }).catch(() => {});
  throw error;
} finally {
  await browser.close();
}
