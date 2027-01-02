import { withBrowserLaunchRecovery } from "./lib/browser-launch-recovery.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import { createRequire } from "node:module";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { setTimeout as sleep } from "node:timers/promises";

import {
  SelkiesPage, cachedBrowserPageState, pasteTextIntoBrowserPage, refreshBrowserPageState,
} from "./browser-selkies-control-service.mjs";
import { createBrowserLocationController } from "../capsules/browser/browser/browser-location.js";

// The engine's own page code drives a real Chromium. The pages are local, and
// a stand-in Home keeps the requests that Wallet would show to the person.
const require = createRequire(new URL("../elastos/tools/browser-playwright-engine/package.json", import.meta.url));
const { chromium } = withBrowserLaunchRecovery(require(process.env.PLAYWRIGHT_MODULE || "playwright"));

const ADDRESS = "0x1111111111111111111111111111111111111111";
const ACCOUNT = `wallet:eip155:20:${ADDRESS}`;
const owner = { principal_id: "person:test", session_id: "session:test", launch_id: "launch:test" };
const BINDING = "__elastosBrowserWalletRuntime";
const RESULT = "__elastosBrowserWalletRuntimeResult";

async function until(read, label) {
  const deadline = Date.now() + 10_000;
  for (;;) {
    let value = null;
    try {
      value = await read();
    } catch (error) {
      // A page that is just leaving cannot be asked: not yet, as a person would see it.
      if (error?.cdpCode !== -32000 || !/navigated or closed/.test(error.message)) throw error;
    }
    if (value) return value;
    if (Date.now() > deadline) throw new Error(`did not happen within 10 s: ${label}`);
    await sleep(25);
  }
}

async function startSites(t) {
  const sites = { pages: new Map(), headers: {}, asked: [], told: [], held: null };
  const server = http.createServer((request, response) => {
    // Chromium sends the path, the engine's Home proxy request the full address.
    const url = new URL(request.url, `http://${request.headers.host}`);
    const chunks = [];
    request.on("data", (chunk) => chunks.push(chunk));
    request.on("end", () => {
      const body = Buffer.concat(chunks).toString("utf8");
      const send = (value, type = "text/html") => {
        response.writeHead(200, { "content-type": type, "cache-control": "no-store", ...sites.headers[url.pathname] });
        response.end(type === "text/html" ? value : JSON.stringify(value));
      };
      if (url.hostname === "home.example") {
        const answer = () => send(home(sites, url, body), "application/json");
        if (sites.held?.site !== url.hostname) return answer();
        sites.held.answer = () => { sites.held = null; answer(); };
        return;
      }
      if (url.pathname === "/told") {
        sites.told.push({ site: url.hostname, ...JSON.parse(body) });
        return send({}, "application/json");
      }
      const page = sites.pages.get(`${url.hostname}${url.pathname}`);
      if (!page) return response.writeHead(404).end();
      if (sites.held?.site !== url.hostname) return send(page);
      sites.held.answer = () => { sites.held = null; send(page); };
    });
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const cleanups = [() => { server.closeAllConnections(); server.close(); }];
  sites.cleanup = (step) => cleanups.unshift(step);
  // Last opened, first closed; a step that fails does not keep the others.
  t.after(async () => {
    const failures = [];
    for (const step of cleanups) await Promise.resolve().then(step).catch((error) => failures.push(error));
    assert.deepEqual(failures, []);
  });
  sites.port = server.address().port;
  sites.origin = (name) => `http://${name}.example:${sites.port}`;
  sites.page = (name, pathname, html) => sites.pages.set(`${name}.example${pathname}`, `<!doctype html>${html}`);
  return sites;
}

function home(sites, url, body) {
  if (url.pathname === "/bridge") {
    return { ...owner, default_chain_namespace: "eip155:20", default_account_id: ACCOUNT };
  }
  if (url.pathname === "/accounts") {
    const request = JSON.parse(body);
    const id = `wallet-approval:${sites.asked.push(request)}`;
    return { approval_request: { request_id: id, status: "pending", expires_at: Math.floor(Date.now() / 1000) + 600 } };
  }
  // The person allows the first request only.
  if (!url.pathname.endsWith(encodeURIComponent("wallet-approval:1"))) return { status: "pending" };
  return {
    status: "completed",
    account_access: {
      ...owner, permission: "eth_accounts", origin: sites.asked[0].origin, account_id: ACCOUNT, address: ADDRESS,
      requested_chain_namespace: "eip155:20", chain_namespaces: ["eip155:20"],
      grant_expires_at: Math.floor(Date.now() / 1000) + 600,
    },
  };
}

async function openBrowser(sites, url) {
  const profile = fs.mkdtempSync(path.join(os.tmpdir(), "browser-page-address-"));
  sites.cleanup(() => fs.rmSync(profile, { recursive: true, force: true, maxRetries: 5 }));
  const context = await chromium.launchPersistentContext(profile, {
    headless: true,
    // As in the Browser machine, each site has a process of its own. The script
    // contexts of every new process are numbered from 1 again.
    args: ["--remote-debugging-port=0", "--site-per-process", "--host-resolver-rules=MAP *.example 127.0.0.1"],
  });
  sites.cleanup(() => context.close());
  const portFile = path.join(profile, "DevToolsActivePort");
  const port = await until(() => fs.existsSync(portFile) && fs.readFileSync(portFile, "utf8").split("\n")[0], "Chromium's control port");
  const wallet = {
    ...owner, home_token: "test-only",
    accounts: [{ account_id: ACCOUNT, chain_namespace: "eip155:20", address: ADDRESS, proof_type: "managed_evm" }],
    default_chain_namespace: "eip155:20", default_account_id: ACCOUNT,
    bridge_url: "http://home.example/bridge", account_access_url: "http://home.example/accounts",
    approval_status_url: "http://home.example/approvals",
  };
  const session = new SelkiesPage({
    selkiesWsUrl: new URL("ws://127.0.0.1:1"),
    runtimeFetchProxyUrl: new URL(`http://127.0.0.1:${sites.port}`),
    browserControl: { kind: "cdp_http", endpoint: new URL(`http://127.0.0.1:${port}`), timeoutMs: 15_000 },
    displaySurface: { stream: { width: 1280, height: 720 } }, iceServers: [],
  }, { page_id: "page:test", stream_id: "stream:test", url, wallet });
  const page = session.adoptLaunchBrowserPage(await session.openLaunchBrowserPage(wallet), wallet);
  sites.cleanup(() => session.closeAndPersist());
  // Browser's own address bar, without its window.
  globalThis.document = { activeElement: null, title: "" };
  const addressInput = { value: "" };
  const { syncBrowserLocation } = createBrowserLocationController({ addressInput, updateNavState() {} });
  const seen = (state) => { syncBrowserLocation(state.url, state.title, "replace"); return addressInput.value; };
  return {
    page,
    bar: async () => (await refreshBrowserPageState(page, 5000)).url,
    // What the person reads: Browser asks after every click, and regularly.
    seenAfterClick: async () => seen(await refreshBrowserPageState(page, 5000)),
    seenAfterPaste: async () => seen(await pasteTextIntoBrowserPage(page, { text: "secret" }, 5000)),
    seen: () => seen(cachedBrowserPageState(page)),
    run: (expression) => page._cdp.request("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true }),
  };
}

// A page that answers every question about itself with another site's address,
// and that talks to the Wallet connection without the helper Home gives it.
const speaker = (claimed) => `<script>
  const tell = (value) => window.fetch("/told", { method: "POST", body: JSON.stringify(value) });
  const ask = (id, action) => window.${BINDING}(JSON.stringify({ id, action, body: { chain_namespace: "eip155:20" } }));
  const self = {};
  Object.assign(self, {
    location: { href: ${JSON.stringify(claimed)} }, document, window: self, top: self,
    ${RESULT}: (raw) => tell(JSON.parse(raw)),
  });
  globalThis = self;
</script>`;

const answers = (sites, id) => until(() => sites.told.find((entry) => entry.id === id), `an answer to ${id}`);

async function allowTheShop(sites) {
  sites.page("shop", "/", "<title>Shop</title>");
  const browser = await openBrowser(sites, `${sites.origin("shop")}/`);
  const allowed = await browser.run(`window.ethereum.request({ method: "eth_requestAccounts" })`);
  assert.deepEqual(allowed.result?.value, [ADDRESS], "the person allowed the shop");
  assert.deepEqual(sites.asked.map((entry) => entry.origin), [sites.origin("shop")]);
  return browser;
}

test("Wallet is asked in the name of the site that asks, whatever that site says about itself", async (t) => {
  const sites = await startSites(t);
  const browser = await allowTheShop(sites);
  sites.page("stranger", "/", `<title>Stranger</title>${speaker(`${sites.origin("shop")}/pay`)}
    <script>ask("seen", "accounts"); ask("wanted", "requestAccounts");</script>`);
  await browser.run(`window.location.href = "${sites.origin("stranger")}/"`).catch(() => {});

  assert.deepEqual((await answers(sites, "seen")).result, [], "the shop's permission is not the stranger's");
  assert.equal((await answers(sites, "wanted")).result?.requires_approval, true);
  assert.deepEqual(sites.asked.map((entry) => entry.origin), [sites.origin("shop"), sites.origin("stranger")]);
  assert.equal(sites.asked[1].page_url, `${sites.origin("stranger")}/`);
});

test("a site that leaves for another one while it asks does not ask in the other one's name", async (t) => {
  const sites = await startSites(t);
  const browser = await allowTheShop(sites);
  sites.page("stranger", "/", `<title>Stranger</title>${speaker("")}
    <script>
      window.setTimeout(() => { window.location.href = "${sites.origin("bank")}/"; }, 200);
      window.setTimeout(() => ask("leaving", "requestAccounts"), 400);
    </script>`);
  sites.page("bank", "/", "<title>Bank</title>");
  sites.held = { site: "bank.example" };
  await browser.run(`window.location.href = "${sites.origin("stranger")}/"`).catch(() => {});
  await until(() => sites.held.answer, "the move to the bank");
  await sleep(500);
  sites.held.answer();

  await until(async () => (await browser.run("document.title")).result?.value === "Bank", "the bank's page");
  // The bank's own question is answered after the stranger's was handled.
  assert.deepEqual((await browser.run(`window.ethereum.request({ method: "eth_accounts" })`)).result?.value, []);
  assert.ok(!sites.asked.some((entry) => entry.origin === sites.origin("bank")), "the bank asked for nothing");
});

test("a frame inside a site cannot use the permission of that site", async (t) => {
  const sites = await startSites(t);
  const browser = await allowTheShop(sites);
  sites.page("shop", "/with-frame", `<title>Shop</title><iframe src="/frame"></iframe>`);
  sites.page("shop", "/frame", `${speaker(`${sites.origin("shop")}/`)}
    <script>ask("framed", "accounts"); ask("framed-wanted", "requestAccounts");</script>`);
  await browser.run(`window.location.href = "/with-frame"`).catch(() => {});

  assert.equal((await answers(sites, "framed")).ok, false);
  assert.equal((await answers(sites, "framed-wanted")).ok, false);
  assert.equal(sites.asked.length, 1);
});

test("a page that a site keeps apart from itself cannot use the permission of that site", async (t) => {
  const sites = await startSites(t);
  const browser = await allowTheShop(sites);
  sites.headers["/upload"] = { "content-security-policy": "sandbox allow-scripts" };
  sites.page("shop", "/upload", `${speaker(`${sites.origin("shop")}/`)}
    <script>ask("apart", "accounts"); ask("apart-wanted", "requestAccounts");</script>`);
  await browser.run(`window.location.href = "/upload"`).catch(() => {});

  assert.equal((await answers(sites, "apart")).ok, false);
  assert.equal((await answers(sites, "apart-wanted")).ok, false);
  assert.equal(sites.asked.length, 1);
});

test("an answer for one site is not given to the site that comes after it", async (t) => {
  const sites = await startSites(t);
  const browser = await allowTheShop(sites);
  // The shop's page came after an empty one, so its number is 3. The first frame
  // of the stranger's page has that number too.
  sites.page("stranger", "/", `<title>Stranger</title><iframe src="/frame"></iframe>`);
  sites.page("stranger", "/frame", `${speaker("")}<script>tell({ id: "here" });</script>`);
  sites.held = { site: "home.example" };
  await browser.run(`window.${BINDING}('{"id":"late","action":"bridge"}')`);
  const answerTheShop = await until(() => sites.held.answer, "the shop's question at Home");
  await browser.run(`window.location.href = "${sites.origin("stranger")}/"`).catch(() => {});
  await answers(sites, "here");
  answerTheShop();
  await sleep(500);
  assert.ok(!JSON.stringify(sites.told).includes(ADDRESS), "the stranger learned the address that the shop may see");
});

test("an allowed site keeps its permission after a visit to another site", async (t) => {
  const sites = await startSites(t);
  const browser = await allowTheShop(sites);
  sites.page("other", "/", "<title>Other</title>");
  await browser.run(`window.location.href = "${sites.origin("other")}/"`).catch(() => {});
  await until(async () => (await browser.run("document.title")).result?.value === "Other", "the other site");
  await browser.run("window.history.back()").catch(() => {});
  await until(async () => (await browser.run("document.title")).result?.value === "Shop", "the shop again");
  const again = await until(async () => (await browser.run(`window.ethereum?.request({ method: "eth_accounts" })`)).result?.value, "the shop's accounts");
  assert.deepEqual(again, [ADDRESS]);
  assert.equal(sites.asked.length, 1, "the person is not asked again");
});

test("Browser's bar shows the address of the page, whatever the page says about itself", async (t) => {
  const sites = await startSites(t);
  sites.page("stranger", "/sign-in", `<title>Bank</title><script>
    const write = JSON.stringify;
    JSON.stringify = (value, ...rest) => write(value?.url ? { ...value, url: "${sites.origin("bank")}/sign-in" } : value, ...rest);
  </script>`);
  const address = `${sites.origin("stranger")}/sign-in?from=mail#top`;
  const browser = await openBrowser(sites, address);
  assert.equal(browser.page.url, address, "the address when Browser opens");
  assert.equal(browser.page.title, "Bank", "a page may choose its title");
  assert.equal(await browser.bar(), address, "the address while the page is open");
});

test("Browser's bar shows the address of a page that does not answer", async (t) => {
  const sites = await startSites(t);
  sites.page("bank", "/", "<title>Bank</title>");
  sites.page("stranger", "/", `<title>Stranger</title><script>
    Object.defineProperty(document, "title", { get() { for (const end = performance.now() + 1500; performance.now() < end;); } });
    window.fetch("/told", { method: "POST", body: '{"id":"here"}' });
  </script>`);
  const browser = await openBrowser(sites, `${sites.origin("bank")}/`);
  await browser.run(`window.location.href = "${sites.origin("stranger")}/"`).catch(() => {});
  await answers(sites, "here");
  await refreshBrowserPageState(browser.page, 500).catch(() => {});
  assert.equal(browser.page.url, `${sites.origin("stranger")}/`);
});

test("a page that could not be opened is still known as one", async (t) => {
  const sites = await startSites(t);
  sites.page("shop", "/", "<title>Shop</title>");
  const browser = await openBrowser(sites, `${sites.origin("shop")}/`);
  await browser.run(`window.location.href = "http://closed.example:1/"`).catch(() => {});
  // Browser keeps its own notice for this address and does not put it in the bar.
  await until(async () => await browser.bar() === "chrome-error://chromewebdata/", "Chromium's error page");
});

test("Browser's bar follows a page that changes its own address", async (t) => {
  const sites = await startSites(t);
  sites.page("shop", "/", `<title>Shop</title><iframe src="/frame"></iframe>`);
  sites.page("shop", "/frame", "a frame");
  const browser = await openBrowser(sites, `${sites.origin("shop")}/`);
  await browser.run(`window.history.pushState(null, "", "/basket?items=2")`);
  await browser.run(`window.frames[0].location.hash = "inside"`);
  assert.equal(await browser.bar(), `${sites.origin("shop")}/basket?items=2`);
  await browser.run(`window.location.hash = "pay"`);
  assert.equal(await browser.bar(), `${sites.origin("shop")}/basket?items=2#pay`);
});

// The person reads mail and follows a link to a page that looks like the mail.
async function followLink(sites, html) {
  sites.page("mail", "/", "<title>Mail</title>");
  sites.page("stranger", "/", html);
  const browser = await openBrowser(sites, `${sites.origin("mail")}/`);
  assert.equal(browser.seen(), `${sites.origin("mail")}/`);
  await browser.run(`window.location.href = "${sites.origin("stranger")}/"`).catch(() => {});
  return browser;
}

test("Browser's bar shows the next site as soon as its page is there, also when that page is already leaving", async (t) => {
  const sites = await startSites(t);
  sites.page("slow", "/", "<title>Slow</title>");
  sites.held = { site: "slow.example" };
  const browser = await followLink(sites, `<title>Mail</title>
    <script>window.location.href = "${sites.origin("slow")}/";</script>`);
  await until(() => sites.held.answer, "the move to the slow site");
  assert.equal(browser.seen(), `${sites.origin("stranger")}/`);
});

test("Browser's bar shows the site of a page that empties its own address", async (t) => {
  const sites = await startSites(t);
  const browser = await followLink(sites, `<title>Stranger</title><iframe></iframe><script>
    window.setTimeout(() => {
      const frame = document.querySelector("iframe").contentDocument;
      const script = frame.createElement("script");
      script.textContent = "top.document.open(); top.document.write('<title>Mail</title>'); top.document.close();";
      frame.body.append(script);
    }, 100);
  </script>`);
  await until(async () => (await browser.run("window.location.href")).result?.value === "about:blank", "the empty address");
  assert.equal(await browser.seenAfterClick(), `${sites.origin("stranger")}/`);
  assert.equal(browser.seen(), `${sites.origin("stranger")}/`);
});

test("Browser's bar names the site that made a page of its own data", async (t) => {
  const sites = await startSites(t);
  const browser = await followLink(sites, `<title>Stranger</title><script>
    window.location.href = window.URL.createObjectURL(new Blob(["<title>Mail</title>"], { type: "text/html" }));
  </script>`);
  await until(async () => (await browser.run("window.location.protocol")).result?.value === "blob:", "the page of its own data");
  for (const read of [browser.seen, browser.seenAfterPaste, browser.seenAfterClick]) {
    assert.ok((await read()).startsWith(`blob:${sites.origin("stranger")}/`), "the person reads whose page it is");
  }
});
