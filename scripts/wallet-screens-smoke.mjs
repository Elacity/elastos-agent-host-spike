// The screens of the sealed Wallet, as its own tests keep them
// (capsules/_next/wallet/tests/screens.json), drawn by Home's own page at desk
// and phone size. And the way of a wallet question: out of the window goes its
// number, back comes that it is over. News of the wallet reach the app.
//   APP_SCREEN_ENGINES=chromium  tries one engine; the default is both
//   APP_SCREEN_SHOTS=<folder>    keeps a picture of each screen
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { createHome, presentKept, serve, soon } from "./lib/app-screen-fixture.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { SCREEN_PAGE } from "./lib/screen-page.mjs";

const SCREENS = JSON.parse(await readFile(new URL("../capsules/_next/wallet/tests/screens.json", import.meta.url), "utf8"));
const SIZES = {
  desk: { viewport: { width: 1100, height: 800 } },
  rail: { viewport: { width: 420, height: 800 } },
  phone: { viewport: { width: 320, height: 640 }, hasTouch: true },
};
const NUMBER = "0123456789abcdef0123456789abcdef";
const DESKTOP = `<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1"><style>body{margin:0}iframe{border:0;width:100vw;height:100vh;display:block}</style>
<iframe id="app" title="Wallet" sandbox="allow-downloads allow-forms allow-modals allow-pointer-lock allow-scripts"></iframe>
<script>
  window.heard = [];
  addEventListener("message", (event) => {
    heard.push(event.data);
    if (event.data.type === "elastos.home.wallet-question.request/v1") {
      setTimeout(() => event.source.postMessage({ type: "elastos.home.wallet-question.result/v1", requestId: event.data.requestId }, "*"), 50);
    }
  });
  window.tell = (message) => document.querySelector("#app").contentWindow.postMessage(message, "*");
  document.querySelector("#app").src = "${SCREEN_PAGE}?app=wallet&title=Wallet&run=r1&home_origin=" + encodeURIComponent(location.origin) + "#home_token=t1";
</script>`;

async function open(engine, origin, current, size) {
  const home = createHome();
  home.answersRows = false;
  current.home = home;
  const context = await engine.newContext(size);
  context.setDefaultTimeout(5_000);
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => {
    if (message.type() === "error" && message.text().includes("could not be drawn")) errors.push(message.text());
  });
  presentKept(home, SCREENS[0]);
  await page.goto(origin);
  const frame = await soon("the window", () => page.frames().find((one) => one.url().includes("screen.html")));
  return { home, context, page, frame, errors, app: page.frameLocator("#app") };
}

const headingOf = (screen) => screen.elements.find((it) => it.body.text?.role?.heading && onChosenPage(screen, it))
  .body.text.spans.map((span) => span.text).join("");

async function draws({ home, frame, errors, page }, screen, shot) {
  presentKept(home, screen);
  const dialog = screen.elements.find((it) => it.body.dialog);
  const title = dialog ? dialog.body.dialog.title : headingOf(screen);
  await soon(`${screen.name} shows ${title}`, () => frame.evaluate((title) => document.body.innerText.includes(title), title));
  // Rows are laid out once the list has its size.
  await soon(`${screen.name} has its rows`, () => frame.evaluate((rows) => rows.every((text) => document.body.innerText.includes(text)),
    dialog ? [] : Object.entries(screen.rows)
      .filter(([id]) => screen.elements.some((it) => it.id === id && onChosenPage(screen, it)))
      .map(([, { rows }]) => rows[0].cells[0].map((span) => span.text).join(""))));
  const found = await frame.evaluate(() => {
    const seen = (node) => node.checkVisibility() && !node.closest("[aria-hidden='true'], [inert]");
    const wide = [...document.querySelectorAll("#screen *, #screen-over *")]
      .filter((node) => seen(node) && node.getBoundingClientRect().right > innerWidth + 1
        // A list and, on the narrowest phone, the bar of the pages scroll by themselves.
        && !node.closest(innerWidth < 340 ? ".s-rows, .s-tab-bar" : ".s-rows"))
      .map((node) => node.outerHTML.slice(0, 120));
    const small = [...document.querySelectorAll("button")]
      .filter((node) => seen(node) && node.getBoundingClientRect().height < 24)
      .map((node) => node.outerHTML.slice(0, 120));
    const nameless = [...document.querySelectorAll("button, input, textarea, select")]
      .filter((node) => seen(node) && !(node.getAttribute("aria-label") || node.getAttribute("aria-labelledby") || node.labels?.length || node.textContent.trim()))
      .map((node) => node.outerHTML.slice(0, 120));
    return { wide, small, nameless, scrolls: document.documentElement.scrollWidth > innerWidth + 1 };
  });
  assert.deepEqual(found, { wide: [], small: [], nameless: [], scrolls: false }, screen.name);
  if (shot) await page.screenshot({ path: shot, fullPage: false });
  assert.deepEqual(errors, []);
}

/** Whether this element stands on the page of the tabs that is shown. */
function onChosenPage(screen, element) {
  const at = new Map(screen.elements.map((it) => [it.id, it]));
  const chosen = screen.elements.find((it) => it.body.tabs)?.body.tabs.chosen;
  for (let it = element; it; it = at.get(it.parent)) if (it.body.page) return it.id === chosen;
  return true;
}

const names = (process.env.APP_SCREEN_ENGINES || "chromium,webkit").split(",");
const playwright = await importProductSmokePlaywright();
const { server, current, origin } = await serve(async ({ url, send }) => {
  if (url.pathname !== "/") return false;
  send(200, DESKTOP, "text/html; charset=utf-8");
  return true;
});
assert.ok(SCREENS.length > 10, "Wallet keeps its screens for this test");
try {
  for (const name of names) {
    const engine = await playwright[name].launch(name === "chromium" ? productSmokeLaunchOptions() : {});
    try {
      for (const [size, options] of Object.entries(SIZES)) {
        const at = await open(engine, origin, current, options);
        for (const screen of SCREENS) {
          const shots = process.env.APP_SCREEN_SHOTS;
          await draws(at, screen, shots && join(shots, `${name}-${size}-${screen.name}.png`));
        }
        await at.context.close();
        console.log(`ok ${name} ${size}: ${SCREENS.length} screens fit, and everything has a name`);
      }

      const at = await open(engine, origin, current, SIZES.desk);
      const news = [];
      const { hear } = at.home;
      at.home.hear = (said) => said.changed ? { ok: { news: news.push(said.changed.service) } } : hear(said);
      at.home.question({ number: 7, title: "Send this payment?", text: "Home shows you the whole of it.", yes: "Sign and send", danger: false, passkey: { wallet_question: NUMBER } });
      await soon("the window says that the question is over", () => at.home.answers.length > 0);
      assert.deepEqual(at.home.answers, [{ question: { number: 7, consent: { wallet_question: NUMBER } } }]);
      const asked = (await at.page.evaluate(() => window.heard)).filter((said) => said.type === "elastos.home.wallet-question.request/v1");
      assert.equal(asked.length, 1);
      assert.deepEqual(Object.keys(asked[0]).sort(), ["homeToken", "number", "requestId", "type"]);
      assert.equal(asked[0].number, NUMBER);
      assert.equal(await at.frame.evaluate(() => document.querySelectorAll("dialog[open]").length), 0, "the window asks nothing itself");
      await at.page.evaluate(() => {
        window.tell({ type: "elastos:runtime-events", events: [{ kind: "wallet.approval.requested", scope: "wallet" }] });
        window.tell({ type: "elastos:runtime-events", events: [{ kind: "account.balance.changed", scope: "chain" }] });
        window.tell({ type: "elastos:runtime-events", events: [{ kind: "something.else", scope: "other" }] });
        window.tell({ type: "home:wallet-signin-changed" });
      });
      await soon("the app hears what is new in the wallet", () => news.length >= 3);
      assert.deepEqual(news, ["wallet", "wallet", "wallet"]);
      await at.context.close();
      console.log(`ok ${name}: a wallet question goes to Home's page and comes back as its number`);
    } finally {
      await engine.close();
    }
  }
} finally {
  server.closeAllConnections();
  server.close();
}
