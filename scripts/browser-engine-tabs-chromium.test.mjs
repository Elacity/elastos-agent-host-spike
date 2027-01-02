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
  SelkiesPage, browserDownloadInput, browserTabsInput, cachedBrowserPageState, ownerBrowserInput, refreshBrowserPageState,
} from "./browser-selkies-control-service.mjs";

// The engine's own code for tabs and downloads drives a real Chromium that is
// started as in the Browser machine: one app window, no tab strip. All pages
// are local.
const require = createRequire(new URL("../elastos/tools/browser-playwright-engine/package.json", import.meta.url));
const { chromium } = withBrowserLaunchRecovery(
  require(process.env.PLAYWRIGHT_MODULE || process.env.ELASTOS_PLAYWRIGHT_MODULE || "playwright"));

const owner = { principal_id: "person:test", session_id: "session:test", launch_id: "launch:test" };

async function until(read, label) {
  const deadline = Date.now() + 10_000;
  for (;;) {
    const value = await read();
    if (value) return value;
    if (Date.now() > deadline) throw new Error(`did not happen within 10 s: ${label}`);
    await sleep(25);
  }
}

async function startSites(t) {
  const sites = { pages: new Map(), files: new Map(), asked: [] };
  const server = http.createServer((request, response) => {
    const url = new URL(request.url, `http://${request.headers.host}`);
    sites.asked.push(`${url.hostname}${url.pathname}`);
    request.resume();
    if (url.hostname === "home.example") {
      response.writeHead(200, { "content-type": "application/json" });
      return response.end(JSON.stringify({ ...owner, default_chain_namespace: "eip155:20", default_account_id: null }));
    }
    const file = sites.files.get(url.pathname);
    if (file) {
      response.writeHead(200, {
        "content-type": "application/octet-stream",
        "content-disposition": `attachment; filename="${file.name}"`,
        ...(file.size === undefined ? {} : { "content-length": file.size }),
      });
      return file.send(response);
    }
    const page = sites.pages.get(`${url.hostname}${url.pathname}`);
    if (page === undefined) return response.writeHead(404).end();
    if (page === null) return request.socket.destroy();
    response.writeHead(200, { "content-type": "text/html", "cache-control": "no-store" });
    response.end(`<!doctype html>${page}`);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const cleanups = [() => { server.closeAllConnections(); server.close(); }];
  sites.cleanup = (step) => cleanups.unshift(step);
  t.after(async () => {
    const failures = [];
    for (const step of cleanups) await Promise.resolve().then(step).catch((error) => failures.push(error));
    assert.deepEqual(failures, []);
  });
  sites.port = server.address().port;
  sites.at = (name, pathname = "/") => `http://${name}.example:${sites.port}${pathname}`;
  sites.page = (name, pathname, html) => sites.pages.set(`${name}.example${pathname}`, html);
  return sites;
}

async function openBrowser(sites, url, { tabs = true } = {}) {
  const profile = fs.mkdtempSync(path.join(os.tmpdir(), "browser-engine-tabs-"));
  sites.cleanup(() => fs.rmSync(profile, { recursive: true, force: true, maxRetries: 5 }));
  const context = await chromium.launchPersistentContext(profile, {
    headless: true,
    args: ["--remote-debugging-port=0", "--site-per-process", "--app=about:blank",
      "--host-resolver-rules=MAP *.example 127.0.0.1"],
  });
  sites.cleanup(() => context.close());
  // Without a listener Playwright itself says no to a website's question at once.
  context.on("dialog", () => {});
  const portFile = path.join(profile, "DevToolsActivePort");
  const port = await until(() => fs.existsSync(portFile) && fs.readFileSync(portFile, "utf8").split("\n")[0], "Chromium's control port");
  const wallet = {
    ...owner, home_token: "test-only", accounts: [], default_chain_namespace: "eip155:20",
    bridge_url: "http://home.example/bridge", account_access_url: "http://home.example/accounts",
    approval_status_url: "http://home.example/approvals",
  };
  const config = {
    selkiesWsUrl: new URL("ws://127.0.0.1:1"), signalTimeoutMs: 15_000,
    runtimeFetchProxyUrl: new URL(`http://127.0.0.1:${sites.port}`),
    browserControl: { kind: "cdp_http", endpoint: new URL(`http://127.0.0.1:${port}`), timeoutMs: 15_000 },
    displaySurface: { stream: { width: 1280, height: 720 } }, iceServers: [],
  };
  const session = new SelkiesPage(config, { page_id: "page:test", stream_id: "stream:test", url, wallet });
  session.wallet = { ...wallet };
  session.adoptLaunchBrowserPage(await session.openLaunchBrowserPage(session.wallet), session.wallet);
  sites.cleanup(() => session.closeAndPersist());
  const command = (name, fields = {}) => browserTabsInput(session, { type: "tabs", command: name, ...fields });
  const browser = {
    session, context, command,
    download: (name, fields) => browserDownloadInput(session, { type: "download", command: name, ...fields }),
    state: () => session.tabs.state(),
    // The addresses of all tabs in their order, the one in front with a star.
    row: () => {
      const { front, tabs } = session.tabs.state();
      return tabs.map(({ id, url }) => `${id === front ? "*" : ""}${url.replace(`:${sites.port}`, "")}`);
    },
    logged: (label) => until(() => false, label).catch((error) => { throw new Error(`${error.message}: ${JSON.stringify(browser.state())}`); }),
    shows: (rows) => until(() => JSON.stringify(browser.row()) === JSON.stringify(rows), `the tabs ${rows}`)
      .catch((error) => { throw new Error(`${error.message}; there are ${JSON.stringify(browser.row())}`); }),
    run: (expression) => session.browserPage._cdp.request("Runtime.evaluate",
      { expression, awaitPromise: true, returnByValue: true, userGesture: true }),
    value: async (expression) => (await browser.run(expression)).result?.value,
    chooser: () => cachedBrowserPageState(session.browserPage).file_chooser,
    /** The page in front asks for a file, as with a press on its button. */
    asksForFile: async (field = "document.querySelector('#file')") => {
      const before = browser.chooser().request_id;
      await until(() => browser.value(`Boolean(${field})`), "the page's button for a file");
      await browser.run(`${field}.click()`);
      return until(() => browser.chooser().pending && browser.chooser().request_id !== before && browser.chooser(), "the website's wish");
    },
    give: (request, name = "plan.txt", more = {}) => ownerBrowserInput(config, session.browserPage, {
      type: "file_upload", request_id: request, file_name: name, mime_type: "text/plain", content_base64: "cGxhbg==", ...more,
    }),
    has: () => browser.value("[...document.querySelector('#file').files].map((file) => file.name).join()"),
  };
  if (tabs) {
    const answer = await command("on");
    assert.equal(answer.accepted, true, answer.reason);
  }
  return browser;
}

test("a session has its one page until Home asks for tabs", async (t) => {
  const sites = await startSites(t);
  sites.page("news", "/", "<title>News</title>");
  sites.page("news", "/more", "<title>More</title>");
  const browser = await openBrowser(sites, sites.at("news"), { tabs: false });

  assert.equal((await browser.command("new")).accepted, false);
  assert.equal((await browser.download("read", { id: "download:1", from: 0, max: 1 })).accepted, false);
  await browser.run(`window.open("/more", "_blank")`).catch(() => {});
  await until(() => cachedBrowserPageState(browser.session.browserPage).url === sites.at("news", "/more"), "the page in place");
  assert.equal(browser.session.tabs, undefined);
});

test("a person opens, reads and closes tabs, and the last one leaves an empty one", async (t) => {
  const sites = await startSites(t);
  for (const name of ["news", "shop", "bank"]) sites.page(name, "/", `<title>${name}</title>`);
  sites.page("shop", "/cart", "<title>cart</title>");
  const browser = await openBrowser(sites, sites.at("news"));
  await browser.shows(["*http://news.example/"]);
  assert.equal(browser.context.pages().length, 1, "the window with room for one page is gone");

  const shop = await browser.command("new", { url: sites.at("shop") });
  assert.equal(shop.accepted, true);
  await browser.command("new", { url: sites.at("bank") });
  await browser.shows(["http://news.example/", "http://shop.example/", "*http://bank.example/"]);
  await until(() => browser.state().tabs.every((tab) => !tab.loading), "every page");
  await until(() => browser.state().tabs.map((tab) => tab.title).join() === "news,shop,bank", "every title");

  const shown = await browser.command("show", { tab: shop.tab });
  assert.equal(shown.actual_url, sites.at("shop"));
  assert.equal(await browser.value("document.title"), "shop", "keys and the pointer go to the tab in front");
  await browser.command("navigate", { url: sites.at("shop", "/cart") });
  await browser.shows(["http://news.example/", "*http://shop.example/cart", "http://bank.example/"]);
  await until(() => browser.state().tabs[1].can_go_back, "a way back");
  await browser.command("back");
  await browser.shows(["http://news.example/", "*http://shop.example/", "http://bank.example/"]);
  await until(() => browser.state().tabs[1].can_go_forward, "a way forward");
  await browser.command("forward");
  await browser.shows(["http://news.example/", "*http://shop.example/cart", "http://bank.example/"]);

  await browser.command("close", { tab: shop.tab });
  await browser.shows(["http://news.example/", "*http://bank.example/"]);
  assert.equal((await browser.command("show", { tab: shop.tab })).code, "tab_gone");
  for (const { id } of browser.state().tabs) await browser.command("close", { tab: id });
  await browser.shows(["*"]);
  await browser.command("navigate", { url: sites.at("news") });
  await browser.shows(["*http://news.example/"]);
});

test("a sign-in window of a website is a tab that reports back and closes itself", async (t) => {
  const sites = await startSites(t);
  sites.page("shop", "/", `<title>Shop</title><script>
    window.addEventListener("message", (event) => { document.title = "Hello " + event.data; });
    const signIn = () => { window.signInWindow = window.open("${sites.at("accounts", "/sign-in")}", "signin", "width=400,height=500"); };
  </script>`);
  sites.page("accounts", "/sign-in", `<title>Sign in</title><script>
    const done = () => { window.opener.postMessage("Ada", "*"); window.close(); };
  </script>`);
  sites.page("news", "/", "<title>News</title>");
  const browser = await openBrowser(sites, sites.at("shop"));
  await browser.shows(["*http://shop.example/"]);
  await browser.command("new", { url: sites.at("news") });
  await browser.shows(["http://shop.example/", "*http://news.example/"]);
  await browser.command("show", { tab: browser.state().tabs[0].id });

  await browser.run("signIn()");
  await browser.shows(["http://shop.example/", "*http://accounts.example/sign-in", "http://news.example/"]);
  await until(() => browser.value("typeof done === 'function'"), "the sign-in page");
  await browser.run("done()").catch(() => {});
  await browser.shows(["*http://shop.example/", "http://news.example/"]);
  assert.equal(await until(async () => /^Hello/.test(await browser.value("document.title")) && browser.value("document.title"), "the answer"), "Hello Ada");
});

test("a sign-in window that closes itself as the only tab leaves an empty one", async (t) => {
  const sites = await startSites(t);
  sites.page("shop", "/", "<title>Shop</title>");
  sites.page("accounts", "/sign-in", "<title>Sign in</title>");
  sites.page("news", "/", "<title>News</title>");
  sites.files.set("/invoice", { name: "Invoice.pdf", size: 7, send: (response) => response.end("invoice") });
  const browser = await openBrowser(sites, sites.at("shop"));
  await browser.shows(["*http://shop.example/"]);
  await browser.command("navigate", { url: sites.at("shop", "/invoice") });
  const invoice = await until(() => browser.state().downloads.find((entry) => entry.state === "ready"), "the invoice");
  await browser.run(`void window.open("${sites.at("accounts", "/sign-in")}", "signin")`);
  await browser.shows(["http://shop.example/", "*http://accounts.example/sign-in"]);
  await until(() => browser.session.tabs.empty, "the page that stands ready");
  await until(() => browser.value("document.visibilityState === 'visible'"), "the sign-in is what the person sees");
  await browser.command("close", { tab: browser.state().tabs[0].id });
  await browser.shows(["*http://accounts.example/sign-in"]);

  await browser.run("window.close()").catch(() => {});
  await browser.shows(["*"]);
  const { download } = await browser.download("read", { id: invoice.id, from: 0, max: 100 });
  assert.equal(Buffer.from(download.part, "base64").toString(), "invoice");
  await browser.command("navigate", { url: sites.at("news") });
  await browser.shows(["*http://news.example/"]);
  assert.equal(await until(() => browser.value("document.title"), "the title"), "News");
});

test("links and forms for a new page open a tab that has what every page has", async (t) => {
  const sites = await startSites(t);
  sites.page("news", "/", `<title>News</title><a id="link" target="_blank" href="/story">Story</a>
    <form id="form" target="_blank" action="/search"><input name="q" value="x"></form>`);
  sites.page("news", "/story", `<title>Story</title><script>window.first = { online: navigator.onLine, wallet: window.ethereum?.isElastOS === true };</script>`);
  sites.page("news", "/search", "<title>Search</title>");
  const browser = await openBrowser(sites, sites.at("news"));
  await browser.shows(["*http://news.example/"]);
  const [news] = browser.state().tabs;
  await until(() => browser.value("Boolean(document.querySelector('#link'))"), "the page");
  await browser.run("document.querySelector('#link').click()");
  await browser.shows(["http://news.example/", "*http://news.example/story"]);
  await until(() => browser.value("Boolean(window.first)"), "the story");
  assert.deepEqual(await browser.value("window.first"), { online: true, wallet: true }, "before the page's own first script");
  await browser.command("show", { tab: news.id });
  await browser.run("document.querySelector('#form').submit()");
  await browser.shows(["http://news.example/", "*http://news.example/search?q=x", "http://news.example/story"]);
});

test("Browser holds a bounded number of tabs and says so", async (t) => {
  const sites = await startSites(t);
  sites.page("news", "/", "<title>News</title>");
  const browser = await openBrowser(sites, sites.at("news"));
  await browser.shows(["*http://news.example/"]);
  for (let count = 1; count < 20; count += 1) assert.equal((await browser.command("new")).accepted, true, `tab ${count + 1}`);
  const refused = await browser.command("new");
  assert.deepEqual([refused.accepted, refused.code], [false, "too_many_tabs"]);
  const [news] = browser.state().tabs;
  await browser.command("show", { tab: news.id });
  await browser.run(`void window.open("/", "_blank")`);
  await until(() => browser.state().notice === "too_many_tabs", "the word about a page that found no room");
  assert.equal(browser.state().tabs.length, 20);
  assert.equal(browser.state().front, news.id);
  await browser.command("seen");
  assert.equal(browser.state().notice, null);
});

test("an address that does not open says so, and the next try opens it", async (t) => {
  const sites = await startSites(t);
  sites.page("news", "/", "<title>News</title>");
  sites.page("late", "/", null);
  const browser = await openBrowser(sites, sites.at("news"));
  await browser.shows(["*http://news.example/"]);
  await browser.command("navigate", { url: sites.at("late") });
  const failed = await until(() => browser.state().tabs.find((tab) => tab.failed && !tab.loading), "the failure");
  assert.equal(failed.url, sites.at("late"));
  sites.page("late", "/", "<title>Late</title>");
  await browser.command("reload");
  await until(() => browser.state().tabs.some((tab) => tab.title === "Late" && !tab.failed), "the page");
});

test("a download is read in parts, and Home decides when it goes", async (t) => {
  const sites = await startSites(t);
  sites.page("shop", "/", `<title>Shop</title>`);
  const bytes = Buffer.alloc(700_000, 0).map((_, index) => index * 31 % 251);
  sites.files.set("/invoice", { name: "../Invoice 12.pdf", size: bytes.length, send: (response) => response.end(bytes) });
  sites.files.set("/huge", { name: "huge.iso", size: 200 * 1024 * 1024, send: (response) => {
    const more = setInterval(() => response.write(Buffer.alloc(64 * 1024)), 50);
    response.on("close", () => clearInterval(more));
  } });
  const browser = await openBrowser(sites, sites.at("shop"));
  await browser.shows(["*http://shop.example/"]);

  await browser.command("navigate", { url: sites.at("shop", "/invoice") });
  const invoice = await until(() => browser.state().downloads.find((entry) => entry.state === "ready"), "the invoice");
  assert.equal(invoice.name.includes("/"), false);
  assert.match(invoice.name, /Invoice 12\.pdf$/);
  assert.equal(invoice.size, bytes.length);
  await browser.shows(["*http://shop.example/"]);
  const read = [];
  for (let from = 0; from < invoice.size;) {
    const { download } = await browser.download("read", { id: invoice.id, from, max: 512 * 1024 });
    const part = Buffer.from(download.part, "base64");
    read.push(part);
    from += part.length;
  }
  assert.ok(Buffer.concat(read).equals(bytes));
  for (const wrong of [{ from: -1, max: 1 }, { from: 0, max: 0 }, { from: 0, max: 512 * 1024 + 1 }, { from: invoice.size + 1, max: 1 }, { from: 0.5, max: 1 }]) {
    assert.equal((await browser.download("read", { id: invoice.id, ...wrong })).code, "invalid");
  }
  assert.equal((await browser.download("read", { id: "../../etc/passwd", from: 0, max: 1 })).code, "download_gone");

  await browser.command("navigate", { url: sites.at("shop", "/huge") });
  const huge = await until(() => browser.state().downloads.find((entry) => entry.state === "failed"), "the refusal");
  assert.equal(huge.why, "too_large");
  assert.equal((await browser.download("read", { id: huge.id, from: 0, max: 1 })).code, "download_not_ready");

  const folder = browser.session.tabs.downloadDir;
  assert.equal((await browser.download("drop", { id: invoice.id })).accepted, true);
  assert.deepEqual(browser.state().downloads.map((entry) => entry.id), [huge.id]);
  assert.deepEqual(fs.readdirSync(folder).filter((name) => !name.endsWith(".crdownload")), []);
  await browser.session.closeAndPersist();
  assert.equal(fs.existsSync(folder), false, "nothing of a download stays behind");
});

test("a question belongs to its tab, and the answer about another one takes it away", async (t) => {
  const sites = await startSites(t);
  sites.page("shop", "/", "<title>Shop</title>");
  sites.page("news", "/", "<title>News</title>");
  const browser = await openBrowser(sites, sites.at("news"));
  await browser.shows(["*http://news.example/"]);
  const [{ id: news }] = browser.state().tabs;
  await browser.command("new", { url: sites.at("shop") });
  await browser.shows(["http://news.example/", "*http://shop.example/"]);
  void browser.run("confirm('Sure?')").catch(() => {});
  await until(() => cachedBrowserPageState(browser.session.browserPage).page_question, "the question");
  assert.equal((await browser.command("show", { tab: news })).page_question, null);
});

test("a website's wish for a file can be turned down", async (t) => {
  const sites = await startSites(t);
  sites.page("shop", "/", `<title>Shop</title><input type="file" id="file">`);
  const browser = await openBrowser(sites, sites.at("shop"));
  await browser.shows(["*http://shop.example/"]);
  await until(() => browser.value("Boolean(document.querySelector('#file'))"), "the page");
  await browser.run("document.querySelector('#file').click()");
  const asked = await until(() => {
    const { file_chooser: chooser } = cachedBrowserPageState(browser.session.browserPage);
    return chooser.pending && chooser;
  }, "the website's wish");
  assert.equal((await browser.command("refuse_file", { request_id: "file-chooser:99" })).code, "file_request_gone");
  assert.equal((await browser.command("refuse_file", { request_id: asked.request_id })).accepted, true);
  assert.equal(cachedBrowserPageState(browser.session.browserPage).file_chooser.pending, false);
});

test("a file and a no reach only the tab that asked, when two ask at once", async (t) => {
  const sites = await startSites(t);
  for (const name of ["shop", "bank"]) sites.page(name, "/", `<title>${name}</title><input type="file" id="file">`);
  const browser = await openBrowser(sites, sites.at("shop"));
  await browser.shows(["*http://shop.example/"]);
  const [{ id: shop }] = browser.state().tabs;
  const first = await browser.asksForFile();
  const { tab: bank } = await browser.command("new", { url: sites.at("bank") });
  await browser.shows(["http://shop.example/", "*http://bank.example/"]);
  assert.equal(browser.chooser().pending, false, "the new tab asks for nothing");
  const second = await browser.asksForFile();

  // What a person said to the first website comes when the second is in front.
  const late = await browser.give(first.request_id).then(() => "taken", (error) => error.message);
  assert.equal(await browser.has(), "", "a file for the first website is at the second");
  assert.match(late, /file picker request/);
  assert.equal((await browser.command("refuse_file", { request_id: first.request_id })).code, "file_request_gone");
  assert.deepEqual(browser.chooser(), second);
  assert.notEqual(second.request_id, first.request_id);
  assert.deepEqual([first.address, second.address], [sites.at("shop"), sites.at("bank")]);

  const back = await browser.command("show", { tab: shop });
  assert.deepEqual(back.file_chooser, first);
  await assert.rejects(browser.give(second.request_id), /file picker request/);
  assert.equal((await browser.give(first.request_id)).accepted, true);
  assert.equal(await browser.has(), "plan.txt");
  assert.deepEqual((await browser.command("show", { tab: bank })).file_chooser, second);
  assert.equal(await browser.has(), "");
});

test("a wish for a file keeps the address it came from, and ends with its page", async (t) => {
  const sites = await startSites(t);
  sites.page("shop", "/", `<title>Shop</title><input type="file" id="file"><iframe id="ad" src="/ad"></iframe><iframe id="form" src="/form"></iframe>`);
  for (const pathname of ["/ad", "/next"]) sites.page("shop", pathname, "<title>Next</title>");
  sites.page("shop", "/form", `<input type="file" id="file">`);
  sites.page("news", "/", "<title>News</title>");
  const browser = await openBrowser(sites, sites.at("shop"));
  await browser.shows(["*http://shop.example/"]);
  const [{ id: shop }] = browser.state().tabs;
  const gone = (label) => until(() => browser.chooser().pending === false, label);
  const asked = await browser.asksForFile();

  await browser.run("history.pushState(null, '', '/photos')");
  await browser.shows(["*http://shop.example/photos"]);
  // A part of the page that did not ask changes nothing.
  await browser.run("new Promise((done) => { ad.onload = done; ad.src = '/next'; })");
  await browser.run("ad.remove()");
  assert.deepEqual(browser.chooser(), asked);
  assert.equal(asked.address, sites.at("shop"));

  // The page goes on, behind another tab too. Nobody is asked for it later.
  const { tab: news } = await browser.command("new", { url: sites.at("news") });
  await browser.shows(["http://shop.example/photos", "*http://news.example/"]);
  await browser.command("show", { tab: shop });
  assert.deepEqual(browser.chooser(), asked);
  await browser.command("navigate", { url: sites.at("shop", "/next") });
  await browser.command("show", { tab: news });
  await browser.shows(["http://shop.example/next", "*http://news.example/"]);
  assert.equal((await browser.command("show", { tab: shop })).file_chooser.pending, false);
  assert.equal(browser.chooser().address, null);
  await assert.rejects(browser.give(asked.request_id), /file picker request/);

  // The part of a page that asked, too.
  const inForm = "document.querySelector('#form')?.contentDocument?.querySelector('#file')";
  await browser.command("back");
  await browser.shows(["*http://shop.example/photos", "http://news.example/"]);
  await browser.command("navigate", { url: sites.at("shop") });
  await browser.shows(["*http://shop.example/", "http://news.example/"]);
  await browser.asksForFile(inForm);
  await browser.run("document.querySelector('#form').src = '/next'");
  await gone("the end of the wish with its part of the page");
  await browser.command("reload");
  await until(() => browser.value(`Boolean(${inForm})`), "the page again");
  await browser.asksForFile(inForm);
  await browser.run("document.querySelector('#form').remove()");
  await gone("the end of the wish with its part of the page");
});

test("a wish for a file names the part of the page that gets it", async (t) => {
  const sites = await startSites(t);
  const field = `<input type="file" id="file">`;
  const part = (name, attributes) => `<iframe name="${name}" ${attributes}></iframe>`;
  sites.page("ads.shop", "/", field);
  sites.page("shop", "/part", field);
  sites.page("shop", "/", `<title>Shop</title>${part("other", `src="${sites.at("ads.shop")}"`)}${part("own", `src="/part"`)}
    ${part("written", `srcdoc='${field}'`)}${part("closed", `sandbox="allow-scripts allow-popups" srcdoc='${field}'`)}${part("data", `src='data:text/html,${field}'`)}`);
  const browser = await openBrowser(sites, sites.at("shop"));
  await browser.shows(["*http://shop.example/"]);
  const page = await until(() => browser.context.pages().find((one) => one.url() === sites.at("shop")), "the page");
  const press = (name) => page.frameLocator(`iframe[name=${name}]`).locator("#file").evaluate((node) => node.click());
  for (const [name, address] of [["own", sites.at("shop", "/part")], ["other", sites.at("ads.shop")], ["written", sites.at("shop")]]) {
    const before = browser.chooser().request_id;
    await press(name);
    const asked = await until(() => browser.chooser().pending && browser.chooser().request_id !== before && browser.chooser(), `the wish of ${name}`);
    assert.equal(asked.address, address, name);
  }
  // Nobody can say who gets a file here: the wish has no address, and no file goes there.
  const namesNobody = async (label) => {
    const wish = await until(() => browser.chooser().pending && browser.chooser().address === null && browser.chooser(), label);
    await assert.rejects(browser.give(wish.request_id), /file picker request/);
  };
  await press("data");
  await namesNobody("the wish of a part with only data");

  // The Engine's line to the page breaks and comes back. The parts were there before.
  await browser.session.browserPage._cdp.close();
  await refreshBrowserPageState(browser.session.browserPage, 15_000);
  const before = browser.chooser().request_id;
  await press("other");
  const again = await until(() => browser.chooser().pending && browser.chooser().request_id !== before && browser.chooser(), "the wish after the break");
  assert.equal(again.address, sites.at("ads.shop"));

  // An empty new page that this website writes into belongs to this website.
  const write = `{ const page = window.open(""); page.document.write(${JSON.stringify(field)}); }`;
  const inFront = (place) => until(() => browser.state().front === browser.state().tabs[place]?.id, `tab ${place} in front`);
  await browser.run(write);
  await inFront(1);
  assert.equal(new URL((await browser.asksForFile()).address).origin, new URL(sites.at("shop")).origin);

  // One that a closed part of the page makes out of its own data belongs to nobody.
  await browser.command("show", { tab: browser.state().tabs[0].id });
  await page.frameLocator("iframe[name=closed]").locator("#file")
    .evaluate((_, html) => { window.open(URL.createObjectURL(new Blob([html], { type: "text/html" }))); }, field);
  await inFront(1);
  await until(() => browser.value("Boolean(document.querySelector('#file'))"), "its button for a file");
  await browser.run("document.querySelector('#file').click()");
  await namesNobody("the wish of a page that a closed part made");
});

test("a website that goes on at once with a file has it", async (t) => {
  const sites = await startSites(t);
  sites.page("shop", "/", `<title>Shop</title><form action="/thanks"><input type="file" id="file" onchange="form.submit()"></form>`);
  sites.page("shop", "/thanks", "<title>Thanks</title>");
  sites.page("shop", "/clears", `<title>Clears</title><input type="file" id="file" onchange="document.title = files[0].name; value = ''">`);
  const browser = await openBrowser(sites, sites.at("shop"));
  await browser.shows(["*http://shop.example/"]);
  for (let round = 1; round <= 5; round += 1) {
    const sent = await browser.give((await browser.asksForFile()).request_id);
    assert.deepEqual([sent.accepted, sent.file_upload.file_name], [true, "plan.txt"]);
    await until(() => browser.row()[0].startsWith("*http://shop.example/thanks"), "the next page");
    assert.equal(browser.chooser().pending, false);
    await browser.command("navigate", { url: sites.at("shop") });
    await browser.shows(["*http://shop.example/"]);
  }
  await browser.command("navigate", { url: sites.at("shop", "/clears") });
  await browser.shows(["*http://shop.example/clears"]);
  const sent = await browser.give((await browser.asksForFile()).request_id);
  assert.equal(sent.accepted, true);
  assert.equal(await browser.value("document.title"), "plan.txt");
  assert.equal(browser.chooser().pending, false);
});

test("after a file that a website did not take, the person can choose again", async (t) => {
  const sites = await startSites(t);
  sites.page("shop", "/", `<title>Shop</title><input type="file" id="file">`);
  const browser = await openBrowser(sites, sites.at("shop"));
  await browser.shows(["*http://shop.example/"]);
  const asked = await browser.asksForFile();
  await browser.run("document.querySelector('#file').type = 'text'");
  await assert.rejects(browser.give(asked.request_id));
  assert.deepEqual(browser.chooser(), asked);
  await browser.run("document.querySelector('#file').type = 'file'");
  assert.equal((await browser.give(asked.request_id)).accepted, true);
  assert.equal(await browser.has(), "plan.txt");
});

test("a photo that comes in parts is one file for the website", async (t) => {
  const sites = await startSites(t);
  sites.page("shop", "/", `<title>Shop</title><input type="file" id="file">`);
  const browser = await openBrowser(sites, sites.at("shop"));
  await browser.shows(["*http://shop.example/"]);
  const { request_id: request } = await browser.asksForFile();
  const photo = Buffer.alloc(500 * 1024, 7), step = 128 * 1024;
  for (let from = 0; from < photo.length; from += step) {
    assert.equal(await browser.has(), "", "nothing before the last part");
    const sent = await browser.give(request, "photo.jpg", {
      type: "file_part", from, size: photo.length, content_base64: photo.subarray(from, from + step).toString("base64"),
    });
    assert.equal(sent.accepted, true);
  }
  assert.equal(await browser.has(), "photo.jpg");
  assert.equal(await browser.value("document.querySelector('#file').files[0].size"), photo.length);
  assert.equal(browser.chooser().pending, false);
});

test("a word that is no command changes nothing", async (t) => {
  const sites = await startSites(t);
  sites.page("news", "/", "<title>News</title>");
  const browser = await openBrowser(sites, sites.at("news"));
  await browser.shows(["*http://news.example/"]);
  for (const event of [{ command: "constructor" }, { command: "toString" }, {}, { command: 1 }]) {
    assert.equal((await browserTabsInput(browser.session, { type: "tabs", ...event })).code, "invalid");
    assert.equal((await browserDownloadInput(browser.session, { type: "download", ...event })).code, "invalid");
  }
  await assert.rejects(browser.command("navigate", { url: "file:///etc/passwd" }), /http and https/);
  assert.deepEqual(browser.row(), ["*http://news.example/"]);
});
