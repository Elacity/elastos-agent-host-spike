// Home's questions about the clipboard and about a web link give the keyboard
// back to where it was. Home and its desktop are the real pages, and the app
// that asks has the keyboard in a field of its own.
import assert from "node:assert/strict";
import test, { after, before } from "node:test";
import { openAppPages, openHomeDesktop } from "./lib/app-page-fixture.mjs";

let pages;
before(async () => { pages = await openAppPages(); });
after(() => pages?.close());

const LINK = "https://example.com/page";
const APP = `<title>app</title><input id="before"><input id="field"><input id="after"><script type="module">
  import { createHomeClipboardClient } from "/apps/home/home-clipboard-client.js";
  const homeOrigin = new URL(import.meta.url).origin;
  const homeToken = new URLSearchParams(location.hash.slice(1)).get("home_token");
  // As Safari and Firefox send it: without a note that the person has pressed, so Home asks.
  const targetWindow = { postMessage: (message, to) => window.top.postMessage(message, to.targetOrigin ?? to) };
  const sourceWindow = { document, removeEventListener() {}, addEventListener: (type, heard) => addEventListener(type,
    ({ data, origin, source }) => heard({ data, origin, source: source === window.top ? targetWindow : source })) };
  const clipboard = createHomeClipboardClient({ targetId: "library", homeOrigin, homeToken, targetWindow, sourceWindow });
  clipboard.start();
  const asks = {
    clipboard: () => clipboard.writeText("fixture-id", { purpose: "resource.identifier" }).catch(() => {}),
    link: () => window.top.postMessage({ type: "home:open-external", url: "${LINK}", homeToken }, homeOrigin),
  };
  // F8 and F9 stand for the key or the button that makes an app ask.
  addEventListener("keydown", (event) => { ({ F8: asks.clipboard, F9: asks.link })[event.key]?.(); });
  document.body.dataset.answers = "";
</script>`;

async function openField() {
  const home = await openHomeDesktop(pages, {
    apps: { library: APP },
    answer: (path) => path === "/api/apps/home/external-link"
      && { schema: "elastos.home.external-link.result/v1", app_id: "library", app_title: "Library", url: LINK },
  });
  const app = await home.open("library");
  await app.locator("body[data-answers]").waitFor(); // its field stands before its script has run
  await app.locator("#field").click();
  await home.page.keyboard.type("a");
  assert.equal(await app.locator("#field").inputValue(), "a");
  return { ...home, app };
}

for (const [question, ask, sheet] of [["clipboard", "F8", "#home-clipboard-prompt"], ["link", "F9", "#home-link-prompt"]]) {
  for (const answer of ["Cancel", "Escape", "yes"]) {
    test(`after the ${question} question the keyboard is where it was: ${answer}`, async () => {
      const { app, context, page } = await openField();
      await page.keyboard.press(ask);
      const [cancel, yes] = [page.locator(`${sheet} button`).filter({ hasText: "Cancel" }), page.locator(`${sheet} button`).filter({ hasNotText: "Cancel" })];
      await cancel.waitFor();
      assert.equal(await cancel.evaluate((node) => node === document.activeElement), true, "the question has the keyboard");
      if (answer === "yes") {
        await yes.focus();
        // The link opens only once the question has stood for a moment.
        const shown = await page.evaluate(() => performance.now());
        await page.waitForFunction((since) => performance.now() - since > 600, shown);
        const tab = question === "link" ? context.waitForEvent("page") : null;
        await page.keyboard.press("Enter");
        await (await tab)?.close();
      } else {
        await page.keyboard.press(answer === "Cancel" ? "Enter" : "Escape");
      }
      await page.locator(sheet).waitFor({ state: "hidden" });
      await app.waitForFunction(() => document.hasFocus(), null, { timeout: 5000 });
      if (question === "clipboard") {
        await app.waitForFunction(() => document.activeElement.id === "field", null, { timeout: 5000 });
        await page.keyboard.type("b");
        assert.equal(await app.locator("#field").inputValue(), "ab");
      }
      await page.keyboard.press("Tab");
      assert.equal(await app.evaluate(() => document.activeElement.id), "after", "Tab goes on from there, not from the top of Home");
      await context.close();
    });
  }
}

test("Tab stays in the clipboard question, so what is typed never reaches the app below and Escape answers", async () => {
  const { app, context, page } = await openField();
  await page.keyboard.press("F8");
  const sheet = page.locator("#home-clipboard-prompt"), [yes, cancel] = await sheet.locator("button").all();
  await cancel.and(page.locator(":focus")).waitFor();
  for (const [key, button] of [["Tab", yes], ["Tab", cancel], ["Tab", yes], ["Shift+Tab", cancel], ["Shift+Tab", yes]]) {
    await page.keyboard.press(key);
    assert.equal(await button.evaluate((node) => node === document.activeElement), true, `${key} stays in the question`);
  }
  await page.keyboard.type("bcd");
  await page.keyboard.press("Escape");
  await sheet.waitFor({ state: "hidden" });
  assert.equal(await app.locator("#field").inputValue(), "a");
  await context.close();
});

test("a question that comes while the keyboard is on the desktop gives it back to the desktop", async () => {
  const { app, context, desktop, page } = await openField();
  const dock = desktop.locator('#taskbar-targets .taskbar-item[data-target="library"]');
  await dock.focus();
  await app.evaluate(() => dispatchEvent(new KeyboardEvent("keydown", { key: "F9" })));
  await page.locator("#home-link-prompt button").filter({ hasText: "Cancel" }).waitFor();
  await page.keyboard.press("Escape");
  await desktop.waitForFunction(() => document.hasFocus() && document.activeElement.dataset.target === "library", null, { timeout: 5000 });
  await context.close();
});
