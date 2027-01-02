import { withBrowserLaunchRecovery } from "./lib/browser-launch-recovery.mjs";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { readFileSync } from "node:fs";
import { readFile } from "node:fs/promises";
import http from "./lib/home-desk-server.mjs";
import { extname } from "node:path";
import test from "node:test";
import { questionField, openInstalledApp, openInstalledAssistant, reopenInstalledAssistant, resizeInstalledHome, returnInstalledHome } from "./ci-installed-home-navigation.mjs";
import { publicJourneyFailure } from "./ci-installed-home-failure.mjs";
import { pageFolder, appAndFile, appRoute, roomPage } from "./lib/app-page-folder.mjs";
import { contentOf, narrow } from "./lib/home-place.mjs";
import { savedDocument } from "./lib/assistant-workspace-save.mjs";

const require = createRequire(new URL("../elastos/tools/browser-playwright-engine/package.json", import.meta.url));
const { chromium } = withBrowserLaunchRecovery(require("playwright"));
const dockStyle = readFileSync(new URL("../capsules/home/browser/gui/style.css", import.meta.url));

test("installed recovery leaves the room of Assistant by its mark in the Dock", async t => {
  // The fixture isolates navigation from model execution. Hosted installed CI
  // owns acceptance of the real Runtime, model and complete Home journey.
  const server = http.createServer((request, response) => {
    const url = new URL(request.url, "http://localhost");
    response.setHeader("content-type", "text/html");
    if (url.pathname === "/dock.css") {
      response.setHeader("content-type", "text/css");
      response.end(dockStyle);
    } else if (url.pathname === "/shell") {
      response.end(`<!doctype html><link rel="stylesheet" href="/dock.css">
        <div id="desktop" hidden>Home desktop</div>
        <div id="assistant-space"><iframe src="/room" data-route="${appRoute("assistant")}"></iframe></div>
        <div class="taskbar"><div class="taskbar-primary">
          <button id="assistant-toggle">Assistant</button>
        </div></div>
        <script>
          document.querySelector("#assistant-toggle").addEventListener("click", () => {
            if (new URLSearchParams(location.search).get("failure") === "room_open") return;
            document.querySelector("#assistant-space").hidden = true;
            document.querySelector("#desktop").hidden = false;
          });
        </script>`);
    } else if (url.pathname === "/room") {
      response.end(roomPage);
    } else if (url.pathname === "/") {
      const failure = url.searchParams.get("failure") ?? "";
      response.end(`<!doctype html><body data-home-status="${failure === "home_unready" ? "loading" : "ready"}">
        <iframe id="active-shell-frame" src="/shell?failure=${failure}"></iframe>`);
    } else response.writeHead(404).end();
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  let browser;
  try {
    browser = await chromium.launch({ headless: true });
    for (const failure of ["", "room_open", "home_unready"]) {
      await t.test(failure || "visible Home returns to ready desktop", async () => {
        const page = await browser.newPage();
        try {
          await page.goto(`http://127.0.0.1:${server.address().port}/?failure=${failure}`);
          const shell = page.frameLocator("#active-shell-frame");
          await shell.locator("#assistant-space iframe").waitFor({ state: "visible" });
          let screenshot;
          const takeScreenshot = page.screenshot.bind(page);
          page.screenshot = async options => {
            screenshot = options;
            const png = await takeScreenshot({ fullPage: options.fullPage });
            assert.equal(png.subarray(1, 4).toString(), "PNG");
          };
          if (failure) {
            const results = { memory_refusal: "passed" };
            let error;
            try { await returnInstalledHome(page, "/isolated-evidence", 3000); }
            catch (caught) { error = caught; }
            assert(error, "failed recovery keeps item 7 open");
            assert.equal(screenshot, undefined);
            const receipt = publicJourneyFailure(error, "finite_home_recovery");
            results[receipt.failure_stage] = "failed";
            assert.equal(results.memory_refusal, "passed");
            assert.equal(results.finite_home_recovery, "failed");
            assert.equal(receipt.failure, failure === "room_open" ? "timeout" : "assertion_failed");
          } else {
            await returnInstalledHome(page, "/isolated-evidence", 3000);
            assert.deepEqual(screenshot, { path: "/isolated-evidence/finite-home-recovery.png", fullPage: true });
            assert.equal(await shell.locator("#assistant-space").isVisible(), false);
            assert.equal(await shell.locator("#desktop").isVisible(), true);
          }
        } finally { await page.close(); }
      });
    }
  } finally {
    await browser?.close();
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
  }
});

test("installed contender opens the room of Assistant through a signed, ready Home", async t => {
  // The room shows a stand-in for the screen that Home draws of the sealed app. The former page is the real one.
  const capsuleRoots = {
    assistant: new URL("../scripts/fixtures/former-pages/assistant/browser/", import.meta.url),
    home: new URL("../capsules/home/browser/", import.meta.url),
  };
  const schema = "elastos.assistant.workspace/v2";
  let workspace = { schema, revision: 0, document: {} };
  const errors = [];
  const server = http.createServer(async (request, response) => {
    const url = new URL(request.url, "http://fixture");
    const headers = { "access-control-allow-origin": "null", "access-control-allow-headers": "content-type,x-elastos-home-token",
      "access-control-allow-methods": "GET,POST,PUT,OPTIONS", "cache-control": "no-store" };
    const json = (value, status = 200) => { response.writeHead(status, { ...headers, "content-type": "application/json" }); response.end(JSON.stringify(value)); };
    try {
      if (request.method === "OPTIONS") { response.writeHead(204, headers).end(); return; }
      if (url.pathname === "/home/") {
        const mode = url.searchParams.get("mode") || "refreshed";
        response.writeHead(200, { "content-type": "text/html" });
        response.end(`<!doctype html><style>html,body,iframe{width:100%;height:100%;margin:0;border:0}</style>
          <body data-home-status="${mode === "unready" ? "loading" : "ready"}" data-home-authority="${["unsigned", "unlock"].includes(mode) ? "unsigned" : "signed"}">
          <div id="home-unlock" ${mode === "unlock" ? "" : "hidden"}><button id="home-unlock-primary">Sign in</button></div>
          <iframe id="active-shell-frame" src="/shell?mode=${mode}"></iframe>`);
        return;
      }
      if (url.pathname === "/shell") {
        response.writeHead(200, { "content-type": "text/html" });
        response.end(`<!doctype html><style>html,body,iframe{width:100%;height:100%;margin:0;border:0}</style>
          <body data-home-status="ready" data-home-authority="signed">
          <div id="desktop">Home desktop</div>
          <div id="setup-sheet"><button id="setup-sheet-close">Close setup</button></div>
          <button id="assistant-toggle">Assistant</button>
          <div id="assistant-space" hidden><iframe id="assistant-space-frame" class="window-frame" sandbox="allow-scripts allow-forms" hidden></iframe></div>
          <script>
            window.launches=0;
            const frame=document.querySelector('#assistant-space-frame');
            document.querySelector('#setup-sheet-close').addEventListener('click',()=>document.querySelector('#setup-sheet').hidden=true);
            document.querySelector('#assistant-toggle').addEventListener('click',()=>{
              window.launches++;document.querySelector('#desktop').hidden=true;
              document.querySelector('#assistant-space').hidden=false;frame.hidden=false;
              frame.dataset.route=new URLSearchParams(location.search).get('mode')==='former_page'?'/apps/assistant/'
                :'${appRoute("assistant", { home_origin: "http://fixture" })}';
              frame.src=frame.dataset.route+(new URLSearchParams(location.search).get('mode')==='room_unready'?'&room=unready':'')+'#home_token=fixture';
            });
          </script>`);
        return;
      }
      if (url.pathname.startsWith("/api/")) {
        assert.equal(request.headers["x-elastos-home-token"], "fixture");
        if (url.pathname === "/api/apps/assistant/workspace-v2") {
          if (request.method === "PUT") {
            let body = ""; for await (const chunk of request) body += chunk;
            const input = JSON.parse(body);
            assert.equal(input.schema, schema);
            if (input.if_revision !== workspace.revision) { json({ error: "workspace revision conflict" }, 409); return; }
            workspace = { schema, revision: workspace.revision + 1, document: savedDocument(input, workspace.document) };
          }
          json(workspace); return;
        }
        if (url.pathname === "/api/provider/model/offers_list") { json({ offers: [] }); return; }
        if (url.pathname === "/api/capsules/catalog") { json({ schema: "elastos.capsules.catalog/v1", model_catalog_state: "verified", capsules: [] }); return; }
        throw new Error("unexpected fixture operation");
      }
      if (url.pathname === "/favicon.ico") { response.writeHead(204).end(); return; }
      if (url.pathname === "/apps/home/gui/screen.html" && appAndFile(url)[0] === "assistant") {
        response.writeHead(200, { ...headers, "content-type": "text/html" });
        response.end(url.searchParams.has("room") ? roomPage.replace(' data-screen="shown"', "") : roomPage);
        return;
      }
      const path = /^\/apps\/(assistant|home)\/(.*)$/.exec(url.pathname);
      assert(path, "fixture serves only Assistant and its Home dependencies");
      const root = capsuleRoots[path[1]];
      const asset = new URL(path[2] || "index.html", root);
      assert(asset.href.startsWith(root.href));
      const bytes = await readFile(asset);
      response.writeHead(200, { ...headers, "content-type": ({ ".html": "text/html", ".js": "text/javascript", ".css": "text/css",
        ".mjs": "text/javascript", ".svg": "image/svg+xml", ".woff2": "font/woff2" })[extname(asset.pathname)] || "application/octet-stream" });
      response.end(bytes);
    } catch (error) { errors.push(error); json({ error: "fixture failure" }, 500); }
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  let browser;
  try {
    browser = await chromium.launch({ headless: true });
    const origin = `http://127.0.0.1:${server.address().port}`;
    await t.test("direct top-level capsule cannot raise its own room", async () => {
      const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
      try {
        await page.goto(`${origin}/apps/assistant/#home_token=fixture`);
        await page.waitForFunction(() => document.querySelector("#agent-harness-new-chat")?.dataset.boundNewChat === "1", null, { timeout: 5000 });
        await page.evaluate(() => window.postMessage({ type: "home-agent:open" }, "*"));
        await assert.rejects(page.locator("#agent-harness-new-chat").click({ timeout: 1000 }), error => error.name === "TimeoutError");
        assert.equal(await page.locator("#agent-harness").getAttribute("aria-hidden"), "true");
        assert.equal(await page.locator("#agent-harness").evaluate(room => getComputedStyle(room).pointerEvents), "none");
      } finally { await page.close(); }
    });
    for (const mode of ["refreshed", "unlock", "unsigned", "unready", "room_unready", "former_page"]) {
      await t.test(mode, async () => {
        const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
        const pageErrors = [];
        page.on("pageerror", error => pageErrors.push(error));
        try {
          const launch = () => openInstalledAssistant(page, `${origin}/home/?mode=${mode}`, mode === "refreshed" ? 5000 : 1000);
          if (mode !== "refreshed") {
            await assert.rejects(launch, error => error.name === (mode === "unlock" ? "AssertionError" : "TimeoutError"));
            assert.equal(await page.frameLocator("#active-shell-frame").locator("body").evaluate(() => window.launches), ["room_unready", "former_page"].includes(mode) ? 1 : 0);
          } else {
            const assistant = await launch();
            assert.notEqual(assistant, page.mainFrame());
            assert.equal(await page.frameLocator("#active-shell-frame").locator("#setup-sheet").isVisible(), false);
            await questionField(assistant).fill("Is anybody there?");
            assert.equal(await questionField(assistant).inputValue(), "Is anybody there?");
          }
          assert.deepEqual(pageErrors, []);
        } finally { await page.close(); }
      });
    }
    assert.deepEqual(errors, []);
  } finally {
    await browser?.close();
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
  }
});

test("a resize across the phone boundary waits until Home has left the Assistant's room, and reopens it", async () => {
  // The fixture plays the desktop: the form factor is there at once, and the
  // scene without the room comes later (shell-form-factor.js, paint.js).
  const server = http.createServer((request, response) => {
    const url = new URL(request.url, "http://localhost");
    response.setHeader("content-type", "text/html");
    if (url.pathname === "/shell") {
      response.end(`<!doctype html><body data-form-factor="desktop" data-space="room">
        <div id="assistant-space"><iframe id="assistant-space-frame" src="${appRoute("assistant")}" data-route="${appRoute("assistant")}"></iframe></div>
        <button id="assistant-toggle" hidden>Assistant</button>
        <script>
          const room = document.querySelector("#assistant-space");
          const show = open => { room.hidden = !open; document.body.dataset.space = open ? "room" : "desktop"; };
          document.querySelector("#assistant-toggle").addEventListener("click", () => show(true));
          addEventListener("resize", () => {
            const factor = innerWidth <= 640 ? "phone" : innerWidth <= 1100 ? "tablet" : "desktop";
            if ((factor === "phone") === (document.body.dataset.formFactor === "phone")) return;
            document.body.dataset.formFactor = factor;
            if (factor === "phone") setTimeout(() => show(false), 150);
          });
        </script>`);
    } else if (appAndFile(url)[0] === "assistant") {
      response.end(roomPage);
    } else if (url.pathname === "/") {
      response.end(`<!doctype html><body style="margin:0"><iframe id="active-shell-frame" src="/shell" style="border:0;width:100vw;height:100vh;display:block"></iframe>`);
    } else response.writeHead(404).end();
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  let browser;
  try {
    browser = await chromium.launch({ headless: true });
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    const shell = page.frameLocator("#active-shell-frame");
    const before = await (await shell.locator("#assistant-space-frame").elementHandle()).contentFrame();
    await resizeInstalledHome(page, { width: 390, height: 844 }, 3000);
    assert.equal(await shell.locator("body").getAttribute("data-form-factor"), "phone");
    assert.equal(await shell.locator("#assistant-space").isVisible(), false, "Home left the room");
    const after = await reopenInstalledAssistant(page, 3000);
    assert.equal(after, before, "the same Assistant frame and conversation");
    await resizeInstalledHome(page, { width: 1440, height: 900 }, 3000);
    assert.equal(await shell.locator("body").getAttribute("data-form-factor"), "desktop");
    assert.equal(await reopenInstalledAssistant(page, 3000), before);
    assert.equal(await shell.locator("#assistant-space").isVisible(), true);
  } finally {
    await browser?.close();
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
  }
});

test("an app that Home draws is asked for its phone's half only once it has a phone's width", async () => {
  // The fixture plays a screen with two halves (screen.css, mount.js): the page has its new size at once, and the screen
  // becomes narrow later. Then the list is gone and the button that leads to it is there.
  const style = readFileSync(new URL("../capsules/home/browser/gui/screen/screen.css", import.meta.url));
  const server = http.createServer((request, response) => {
    const { pathname } = new URL(request.url, "http://localhost");
    if (pathname === "/screen.css") response.setHeader("content-type", "text/css").end(style);
    else if (pathname === "/") {
      response.setHeader("content-type", "text/html").end(`<!doctype html>
        <section class="window" data-target="system"><div class="window-frame" data-frame="screen" data-route="/?app=system"><div></div></div></section>
        <script>
          const root = document.querySelector(".window-frame > div").attachShadow({ mode: "open" });
          root.innerHTML = '<link rel="stylesheet" href="/screen.css"><main class="s-screen"><div class="s-split s-main-shown">'
            + '<button class="s-back">Sections</button><div class="s-split-box"><div role="option" tabindex="0">Recovery</div>'
            + '<h1>Accounts</h1></div></div></main>';
          root.querySelector(".s-back").onclick = () => root.querySelector(".s-split").classList.remove("s-main-shown");
          root.querySelector("[role=option]").onclick = () => { root.querySelector("h1").textContent = "Recovery"; };
          addEventListener("resize", () => setTimeout(() => root.querySelector("main").classList.toggle("s-compact", innerWidth < 600), 400));
        </script>`);
    } else response.writeHead(404).end();
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  let browser;
  try {
    browser = await chromium.launch({ headless: true });
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    const app = await contentOf(page.locator(".window-frame"), { timeout: 3000 });
    const back = app.getByRole("button", { name: "Sections" });
    assert.equal(await back.isVisible(), false, "both halves stand side by side on a desktop");
    await page.setViewportSize({ width: 390, height: 844 });
    await narrow(app, { timeout: 3000 });
    assert.equal(await back.isVisible(), true, "a phone shows the section that was read");
    await back.click({ timeout: 3000 });
    await app.getByRole("option", { name: "Recovery" }).click({ timeout: 3000 });
    assert.equal(await app.locator("h1").textContent(), "Recovery");
    // A walk waits in an app that Home draws as in a page (inbox-requests.mjs).
    await app.waitForTimeout(1);
  } finally {
    await browser?.close();
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
  }
});
