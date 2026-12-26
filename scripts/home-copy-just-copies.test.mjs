// The press on Copy is the yes. Home's own page, desktop and clipboard run in a
// real browser; each app is a small page with the product's own clipboard client.
import assert from "node:assert/strict";
import test from "node:test";
import { DOCUMENTS, libraryItem, pressSeen, startHomePages } from "./lib/home-pages-fixture.mjs";

const ADDRESS = "0x2222222222222222222222222222222222222222";
const SECRET = "words that nobody else may read";

// Buttons that copy; and a copy that nobody pressed for, when Home's page asks for one.
const app = (target, buttons, unasked) => `<!doctype html><title>${target}</title><h1>${target}</h1>
  ${buttons.map(([label, purpose, text]) => `<button data-purpose="${purpose}" data-text="${text}">${label}</button>`).join("")}
  <output></output><script type="module">
  import { createHomeClipboardClient } from "/apps/home/home-clipboard-client.js?v=home-20261111a";
  const client = createHomeClipboardClient({ targetId: "${target}", homeOrigin: new URL(location.href).searchParams.get("home_origin"),
    homeToken: new URLSearchParams(location.hash.slice(1)).get("home_token") });
  client.start();
  const output = document.querySelector("output");
  const say = (asked) => { output.textContent = "waiting"; asked.then((text) => { output.textContent = text === true ? "copied" : "got " + text; },
    (error) => { output.textContent = error.code; }); };
  for (const button of document.querySelectorAll("button")) button.addEventListener("click", () => say(button.dataset.purpose === "read"
    ? client.readText() : client.writeText(button.dataset.text, { purpose: button.dataset.purpose })));
  // A paste that an app would send with the browser's note of a press on it.
  let ready;
  addEventListener("message", ({ data }) => {
    if (data?.type === "home:clipboard-ready") ready = data;
    if (data?.requestId === "noted:1") output.textContent = data.ok ? "got " + data.text : data.error;
  });
  document.querySelector("h1").addEventListener("click", () => {
    output.textContent = "waiting";
    top.postMessage({ type: "home:clipboard-request", schema: "elastos.home.clipboard.request/v1", requestId: "noted:1", homeToken: ready.homeToken,
      parentOrigin: ready.parentOrigin, generation: ready.generation, operation: "read", purpose: "browser.text", mime_type: "text/plain" },
      { targetOrigin: ready.parentOrigin, includeUserActivation: true });
  });
  setInterval(() => { if (!navigator.userActivation.isActive) top.postMessage("nobody has pressed in ${target}", "*"); }, 100);
  addEventListener("message", (event) => { if (event.data === "copy without a press" && "${target}" === "chat-room") say(client.writeText(${JSON.stringify(unasked)}, { purpose: "${buttons[0][1]}" })); });
  output.dataset.answers = "";
</script>`;

async function open(t, prepare) {
  const home = await startHomePages(t);
  home.standIns = {
    wallet: app("wallet", [["Copy address", "wallet.address", ADDRESS], ["Copy recovery key", "wallet.recovery-key", SECRET]], "0x9999"),
    "chat-room": app("chat-room", [["Copy ID", "profile.id", "id-of-nora"]], "id-of-somebody-else"),
    browser: app("browser", [["Copy", "browser.text", "a line"], ["Paste", "read", ""]], "a line nobody chose"),
  };
  const visit = await home.visit({ permissions: ["clipboard-read", "clipboard-write"] });
  // The browser really copies. What it was given is kept here, because other
  // programs of the computer use the same clipboard while this runs.
  await visit.page.evaluate(() => {
    const write = Clipboard.prototype.writeText;
    window.copied = ["what lay there before"];
    Clipboard.prototype.writeText = async function (text) { await write.call(this, text); window.copied.push(text); };
    Clipboard.prototype.readText = async () => window.copied.at(-1);
  });
  if (prepare) await prepare(visit);
  const question = visit.page.locator("#home-clipboard-prompt");
  return {
    ...visit, home, question,
    // An app's buttons stand before its script has run. From then on they answer.
    async open(target) {
      const content = await visit.open(target);
      if (home.standIns[target]) await content.locator("output[data-answers]").waitFor({ state: "attached" });
      return content;
    },
    clipboard: () => visit.page.evaluate(() => navigator.clipboard.readText()),
    said: (frame, text) => frame.locator("output").filter({ hasText: new RegExp(`^${text}$`) }).waitFor(),
    press: (frame, name) => pressSeen(frame.getByRole("button", { name, exact: true })),
    cancel: () => pressSeen(visit.page.locator("#home-clipboard-cancel")),
    async allow(title) {
      await question.waitFor();
      assert.equal(await visit.page.locator("#home-clipboard-title").textContent(), title);
      await pressSeen(visit.page.locator("#home-clipboard-allow"));
      await question.waitFor({ state: "hidden" });
    },
  };
}

test("one press copies, with the mouse and with a key, and Home asks nothing", { timeout: 90_000 }, async (t) => {
  const { home, open: openApp, question, clipboard, said, press } = await open(t);
  const wallet = await openApp("wallet");
  // The question may not show even for a moment.
  await question.evaluate((node) => {
    window.asked = 0;
    new MutationObserver(() => { if (!node.hidden) window.asked += 1; }).observe(node, { attributes: true });
  });
  await press(wallet, "Copy address");
  await said(wallet, "copied");
  assert.equal(await clipboard(), ADDRESS);
  const browser = await openApp("browser");
  await browser.getByRole("button", { name: "Copy", exact: true }).press("Enter");
  await said(browser, "copied");
  assert.equal(await clipboard(), "a line");
  assert.equal(await question.evaluate(() => window.asked), 0);
  assert.deepEqual(home.errors, []);
});

test("the wallet's recovery key and every paste still ask", { timeout: 90_000 }, async (t) => {
  const { open: openApp, question, clipboard, said, press, allow, cancel } = await open(t);
  const wallet = await openApp("wallet");
  await press(wallet, "Copy recovery key");
  await question.waitFor();
  assert.equal(await clipboard(), "what lay there before", "nothing is copied before the yes");
  await cancel();
  await said(wallet, "cancelled");
  assert.equal(await clipboard(), "what lay there before");
  await press(wallet, "Copy recovery key");
  await allow("Copy Wallet Recovery Key?");
  await said(wallet, "copied");
  assert.equal(await clipboard(), SECRET);
  const browser = await openApp("browser");
  await press(browser, "Paste");
  await question.waitFor();
  assert.equal(await browser.locator("output").textContent(), "waiting", "Browser gets nothing before the yes");
  await allow("Paste into Browser?");
  await said(browser, `got ${SECRET}`);
  await pressSeen(browser.locator("h1"));
  await question.waitFor();
  assert.equal(await browser.locator("output").textContent(), "waiting", "nor when the press is noted on the paste");
  await allow("Paste into Browser?");
  await said(browser, `got ${SECRET}`);
});

test("a press in one window is no yes for another one", { timeout: 90_000 }, async (t) => {
  const { open: openApp, page, windowOf, question, clipboard, said, cancel } = await open(t);
  const chat = await openApp("chat-room");
  const wallet = await openApp("wallet");
  // This test's own looks into Chat count as presses there for a few seconds.
  // Chat says when the browser no longer counts any.
  await page.evaluate(() => new Promise((quiet) => {
    addEventListener("message", (event) => { if (event.data === "nobody has pressed in chat-room") quiet(); });
  }));
  const spot = await wallet.getByRole("button", { name: "Copy address" }).boundingBox();
  await page.mouse.click(spot.x + spot.width / 2, spot.y + spot.height / 2);
  await page.waitForFunction((address) => window.copied.at(-1) === address, ADDRESS);
  const pressedSomewhere = await page.evaluate(() => {
    const desktop = document.querySelector("#active-shell-frame").contentWindow;
    for (let index = 0; index < desktop.length; index += 1) desktop[index].postMessage("copy without a press", "*");
    return navigator.userActivation.isActive;
  });
  assert.equal(pressedSomewhere, true, "the browser does count a press in Home at this moment");
  await question.waitFor();
  assert.equal(await page.locator("#home-clipboard-title").textContent(), "Copy this person's ID?", "it is Chat that has to ask");
  assert.equal(await clipboard(), ADDRESS, "nothing took the place of what was copied");
  await cancel();
  await said(chat, "cancelled");
  assert.equal(await clipboard(), ADDRESS);
  assert.ok(await windowOf("chat-room").count());
});

test("a browser that does not tell which window was pressed keeps the question", { timeout: 90_000 }, async (t) => {
  const { open: openApp, page, question, clipboard, said, press, allow } = await open(t, async ({ page: top }) => {
    await top.evaluate(() => { delete MessageEvent.prototype.userActivation; });
  });
  const wallet = await openApp("wallet");
  await press(wallet, "Copy address");
  await question.waitFor();
  assert.equal(await clipboard(), "what lay there before");
  await allow("Copy Wallet address?");
  await said(wallet, "copied");
  assert.equal(await clipboard(), ADDRESS);
});

test("when the browser wants the press on Home itself, Home asks and then copies", { timeout: 90_000 }, async (t) => {
  const { open: openApp, clipboard, said, press, allow } = await open(t, async ({ page: top }) => {
    await top.evaluate(() => {
      const write = Clipboard.prototype.writeText;
      Clipboard.prototype.writeText = function (text) {
        Clipboard.prototype.writeText = write;
        return Promise.reject(new DOMException("a press on this page is needed", "NotAllowedError"));
      };
    });
  });
  const wallet = await openApp("wallet");
  await press(wallet, "Copy address");
  await allow("Copy Wallet address?");
  await said(wallet, "copied");
  assert.equal(await clipboard(), ADDRESS);
});

test("while Home has a question of its own on the screen, nothing is copied", { timeout: 90_000 }, async (t) => {
  const { open: openApp, page, clipboard, said } = await open(t);
  const wallet = await openApp("wallet");
  await page.evaluate(() => { document.querySelector("#home-link-prompt").hidden = false; });
  await wallet.getByRole("button", { name: "Copy address" }).press("Enter");
  await said(wallet, "busy");
  assert.equal(await clipboard(), "what lay there before");
});

test("Library's own page copies at one press and says so", { timeout: 90_000 }, async (t) => {
  const { home, open: openApp, question, clipboard } = await open(t);
  home.items = [libraryItem("Contract.pdf", "application/pdf")];
  const library = await openApp("library");
  await library.locator(".item .item-name").click({ button: "right" });
  await library.locator("#context-menu .menu-item").filter({ hasText: "Properties" }).click();
  await library.locator(".item-props-details > summary").click();
  await library.locator("[data-prop-copy]").click();
  await library.locator("#status-text").filter({ hasText: /^Copied\.$/ }).waitFor();
  assert.equal(await clipboard(), `${DOCUMENTS}/Contract.pdf`);
  assert.equal(await question.isVisible(), false);
  assert.deepEqual(home.errors, []);
});

test("a press finds a button that is drawn anew, and ends when the pointer never reaches it", { timeout: 90_000 }, async (t) => {
  const home = await startHomePages(t);
  const { context } = await home.visit();
  const page = await context.newPage();
  await page.setContent(`<button onclick="document.title = 'pressed'">Go</button><script>
    addEventListener("pointerover", (event) => { event.target.replaceWith(event.target.cloneNode(true)); }, { once: true });
  </script>`);
  await pressSeen(page.getByRole("button"));
  assert.equal(await page.title(), "pressed");
  await page.setContent(`<button>Go</button><script>
    addEventListener("pointermove", (event) => event.stopPropagation(), true);
  </script>`);
  await assert.rejects(pressSeen(page.getByRole("button"), { timeout: 1000 }), /the pointer never reached/);
});
