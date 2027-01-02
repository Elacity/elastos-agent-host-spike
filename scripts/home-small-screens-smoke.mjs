// Apps with the small screen beside each other in Home's own page:
// capsules/home/browser/drawing/small.js. What a window may ask of Home is
// there in every place, and what a person writes belongs to one window.
//   APP_SCREEN_ENGINES=chromium  tries one engine; the default is both
//   APP_SCREEN_ONLY=<words>      tries the steps with these words in their name
//   APP_SCREEN_SHOTS=<folder>    keeps a picture of each size
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { serve, soon } from "./lib/app-screen-fixture.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M/wHwAEBgIApD5fRAAAAABJRU5ErkJggg==";
const PAGE = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Home</title>
<script src="/apps/home/elastos-theme.js"></script>
<link rel="stylesheet" href="/apps/home/elastos-ui.css"><link rel="stylesheet" href="/apps/home/style.css">
<link rel="stylesheet" href="/apps/home/gui/style.css"><link rel="stylesheet" href="/apps/home/gui/desk/desk.css">
<script>
  window.timers = new Set();
  const [every, stop] = [setInterval, clearInterval];
  window.setInterval = (...what) => { const timer = every(...what); timers.add(timer); return timer; };
  window.clearInterval = (timer) => { timers.delete(timer); stop(timer); };
</script>
<style>
  .place { position: absolute; inset: 40px auto 0 0; width: 700px; height: 700px; }
  #two { inset-inline-start: 710px; width: 320px; }
  #three { inset-inline-start: 1040px; width: 360px; }
  @media (max-width: 640px) { .place { inset: 40px 0 0 0 !important; width: auto !important; height: auto !important; } .place[data-behind] { display: none; } }
</style></head>
<body><button id="home-button">Home's own button</button><div class="place" id="one"></div><div class="place" id="two" data-behind></div><div class="place" id="three" data-behind></div>
<script type="module">
  import { mountSmallScreen } from "/apps/home/drawing/small.js";
  const text = (value) => [{ style: "plain", text: value }];
  /** An app and all that Home does for its window. */
  window.apps = {};
  window.screens = {};
  window.openSmall = (at, run, title = run) => {
    const app = window.apps[at] = { reads: 0, said: [], revision: 1, nodes: [], copied: [], drew: [], answers: [], question: null, ended: 0, drawn: 0, lost: false };
    const answer = (kind) => async (body) => { app.said.push([kind, body]); return { ok: true, status: 204, text: "" }; };
    app.show = (nodes) => { app.nodes = nodes; app.revision += 1; window.screens[at]?.update(); };
    app.show(window.kit(title));
    const copy = (value) => { app.copied.push(value); };
    const draw = () => { app.drew.push(1); };
    window.screens[at] = mountSmallScreen({ app: "notes", run }, { title, home: {
      read: async () => {
        app.reads += 1;
        if (app.lost) throw Object.assign(new Error("gone"), { status: 503 });
        return { revision: app.revision, nodes: app.nodes };
      },
      press: answer("press"), submit: answer("submit"), change: answer("change"),
      picker: async (body) => {
        app.said.push(["picker", body.choice]);
        if (body.choice.kind !== "browse") return {};
        return { entries: body.choice.directory ? [{ name: "a.txt", uri: "Notes/a.txt", directory: false }]
          : [{ name: "Notes", uri: "Notes", directory: true }], next: null, previous: null };
      },
      copyFrom: () => copy, drawFrom: () => draw,
      question: {
        read: async () => ({ question: app.question }),
        answer: async (body) => { app.answers.push(body); app.question = null; }, openInbox: () => {},
      },
      ended: () => { app.ended += 1; }, drawn: () => { app.drawn += 1; },
    } });
    window.screens[at].mount(document.getElementById(at));
  };
  window.kit = (name) => [
    { kind: "heading", level: 1, spans: text(name) },
    { kind: "button", action: "save", spans: text("Save"), disabled: false },
    { kind: "modal-confirm", action: "remove", spans: text("Remove"), prompt: text("Remove this note?"), disabled: false },
    { kind: "file-picker-intent", action: "file", spans: text("Choose a file"), disabled: false },
    { kind: "code", text: "did:key:" + name },
    { kind: "media-surface", alt: "A green square", mime: "image/png", bytes: "${PNG}", size: [1, 1] },
    ...Array.from({ length: 14 }, (_, at) => ({ kind: "paragraph", spans: text("A line of " + name + ", number " + at + ". It is long enough for a phone to wrap it.") })),
    { kind: "composer", action: "note", spans: text("Write a note"), disabled: false },
  ];
  window.front = (at) => {
    for (const place of document.querySelectorAll(".place")) place.toggleAttribute("data-behind", place.id !== at);
    for (const [name, screen] of Object.entries(window.screens)) {
      if (matchMedia("(max-width: 640px)").matches) screen.setVisible(name === at);
      else screen.setVisible(true);
      screen.setActive(name === at);
    }
    window.screens[at].focus();
  };
  window.tree = (at) => document.getElementById(at).firstElementChild.shadowRoot;
  window.ready = true;
</script></body></html>`;

const HOME = new URL("../capsules/home/browser/", import.meta.url);
const TYPES = { css: "text/css", js: "text/javascript", woff2: "font/woff2" };

async function open(engine, origin, size) {
  const context = await engine.newContext(size);
  context.setDefaultTimeout(5_000);
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => { if (message.type() === "error" && !/status of 404/.test(message.text())) errors.push(message.text()); });
  await page.goto(origin);
  await page.waitForFunction(() => window.ready);
  await page.evaluate(() => {
    openSmall("one", "notes-1", "One");
    openSmall("two", "notes-2", "Two");
    front("one");
  });
  const [one, two] = ["one", "two"].map((id) => page.locator(`#${id}`));
  await one.getByRole("heading", { name: "One" }).waitFor();
  const said = (at, kind) => page.evaluate(([at, kind]) => apps[at].said.filter(([what]) => what === kind).map(([, body]) => body), [at, kind]);
  const front = (at) => page.evaluate((at) => window.front(at), at);
  const within = async (found, at) => {
    const [inner, outer] = [await found.boundingBox(), await page.locator(`#${at}`).boundingBox()];
    assert.ok(inner && inner.x >= outer.x - 0.5 && inner.y >= outer.y - 0.5 && inner.x + inner.width <= outer.x + outer.width + 0.5
      && inner.y + inner.height <= outer.y + outer.height + 0.5, `${JSON.stringify(inner)} is not in ${JSON.stringify(outer)}`);
  };
  return { context, page, errors, one, two, said, front, within, phone: size.viewport.width < 640 };
}

const field = (at) => at.getByRole("textbox", { name: "Write a note" });

const STEPS = {
  async "each window hears its own presses and keeps its own words"({ page, one, two, said, front }) {
    await field(one).fill("a note for one");
    await front("two");
    await two.getByRole("heading", { name: "Two" }).waitFor();
    await field(two).fill("half a");
    await two.getByRole("button", { name: "Save" }).click();
    await soon("the press", async () => (await said("two", "press")).length === 1);
    assert.deepEqual((await said("two", "press"))[0], { app: "notes-2", revision: 2, action: "save" });
    assert.deepEqual(await said("one", "press"), []);
    // Each app shows something new, and the person writes on.
    await field(two).focus();
    await page.evaluate(() => { for (const app of Object.values(apps)) app.show([...app.nodes, { kind: "rule" }]); });
    await soon("the new screens", () => page.evaluate(() => Boolean(tree("two").querySelector("hr"))));
    await page.keyboard.type(" word");
    assert.equal(await field(two).inputValue(), "half a word");
    await front("one");
    await soon("the first one too", () => page.evaluate(() => Boolean(tree("one").querySelector("hr"))));
    assert.equal(await field(one).inputValue(), "a note for one");
    await field(one).press("Enter");
    await soon("it is sent", async () => (await said("one", "submit")).length === 1);
    assert.equal((await said("one", "submit"))[0].text, "a note for one");
    assert.deepEqual(await said("two", "submit"), []);
  },

  async "a question and a choice of files stand over their own window"({ page, one, two, said, front, within, phone }) {
    await one.getByRole("button", { name: "Remove" }).click();
    const question = page.getByRole("dialog", { name: "Remove this note?" });
    await question.waitFor();
    await within(question, "one");
    assert.equal(await page.evaluate(() => document.querySelectorAll(":modal").length + tree("one").querySelectorAll(":modal").length), 0);
    await page.locator("#home-button").click({ trial: true });
    for (let at = 0; at < 4; at += 1) {
      await page.keyboard.press("Tab");
      assert.equal(await page.evaluate(() => Boolean(tree("one").activeElement?.closest("dialog"))), true, "Tab stays inside");
    }
    if (!phone) {
      await two.getByRole("button", { name: "Save" }).click();
      await soon("the other app goes on", async () => (await said("two", "press")).length === 1);
      assert.equal(await question.isVisible(), true);
      await front("one");
    }
    await page.keyboard.press("Escape");
    await question.waitFor({ state: "hidden" });
    assert.equal(await page.evaluate(() => tree("one").activeElement?.textContent), "Remove", "the keyboard is back");
    assert.deepEqual(await said("one", "press"), []);
    await page.keyboard.press("Enter");
    await question.getByRole("button", { name: "Confirm" }).click();
    await soon("the yes", async () => (await said("one", "press")).map((body) => body.action).join() === "remove");

    await one.getByRole("button", { name: "Choose a file" }).click();
    const files = page.getByRole("dialog", { name: "Choose one file" });
    await files.getByRole("button", { name: /Notes/ }).click();
    await within(files, "one");
    await files.getByRole("button", { name: "a.txt" }).click();
    await soon("the file", async () => (await said("one", "picker")).at(-1).uri === "Notes/a.txt");
    // A question that is open while the app shows something else is over.
    await page.evaluate(() => apps.one.show([...apps.one.nodes]));
    await one.getByRole("button", { name: "Remove" }).click();
    await question.waitFor();
    await page.evaluate(() => apps.one.show(kit("One again")));
    await one.getByRole("heading", { name: "One again" }).waitFor();
    assert.equal(await page.getByRole("dialog").count(), 0);
  },

  async "what an app waits for is asked over its own window"({ page, one, two, front, within, phone }) {
    const question = (id, app) => ({ id, app, maker: "ab12", title: ["Let ", { name: app }, " save in your ", { name: "Cooking" }, " folder?"],
      note: "It can change files there.", exactly: "write localhost://Cooking/*", answers: [{ answer: "once", label: "Only this time" }, { answer: "no", label: "No" }] });
    await field(one).fill("half a");
    await page.evaluate((all) => { [apps.one.question, apps.two.question] = all; }, [question("q-1", "One"), question("q-2", "Two")]);
    const first = one.getByRole("dialog", { name: /Let One save/ });
    await first.waitFor({ timeout: 8_000 });
    await within(first, "one");
    assert.equal(await two.getByRole("dialog").count(), 0, "one question at a time, where the person is");
    assert.equal(await first.getByRole("button", { name: "Only this time" }).isDisabled(), true, "not under a press for something else");
    await page.keyboard.press("Enter");
    await page.waitForTimeout(100);
    assert.deepEqual(await page.evaluate(() => apps.one.answers), [], "Enter answers nothing that nobody read");
    if (!phone) await two.getByRole("button", { name: "Save" }).click({ trial: true });
    await front("two");
    const second = two.getByRole("dialog", { name: /Let Two save/ });
    await second.waitFor({ timeout: 8_000 });
    await second.getByRole("button", { name: "Only this time" }).click();
    await soon("the answer of the second", () => page.evaluate(() => apps.two.answers.length === 1));
    assert.deepEqual(await page.evaluate(() => [apps.one.answers, apps.two.answers]), [[], [{ id: "q-2", answer: "once" }]]);
    // Escape is no answer: it waits in Inbox, and the keyboard is where it was.
    await front("one");
    await first.waitFor({ timeout: 8_000 });
    await page.keyboard.press("Escape");
    await first.waitFor({ state: "hidden" });
    assert.equal(await page.evaluate(() => tree("one").activeElement?.value), "half a");
    assert.deepEqual(await page.evaluate(() => apps.one.answers), []);
  },

  async "a window behind takes no keyboard"({ page, one, front, phone }) {
    if (phone) return;
    await front("two");
    await field(page.locator("#two")).focus();
    await page.keyboard.type("on");
    // The first app puts another screen there, with an open question of its own.
    await one.getByRole("button", { name: "Remove" }).evaluate((button) => button.click());
    await page.evaluate(() => apps.one.show(kit("One again")));
    await one.getByRole("heading", { name: "One again" }).waitFor();
    await page.keyboard.type("e word");
    assert.equal(await field(page.locator("#two")).inputValue(), "one word");
  },

  async "all that Home does for a window is there in each place"({ page, one }) {
    await one.getByRole("button", { name: /Copy/ }).click();
    await soon("a code is copied", () => page.evaluate(() => apps.one.copied.length === 1));
    assert.deepEqual(await page.evaluate(() => [apps.one.copied, apps.one.drew.length > 0, apps.one.drawn, apps.two.drawn <= 1]), [["did:key:One"], true, 1, true]);
    const picture = one.getByRole("img", { name: "A green square" });
    assert.equal(await picture.evaluate((image) => image.decode().then(() => image.naturalWidth)), 1);
    assert.equal(page.frames().length, 1);
  },

  async "it fits a narrow window, and Home stays as it is"({ page, phone }) {
    await page.evaluate(() => front("two"));
    await page.locator("#two").getByRole("heading", { name: "Two" }).waitFor();
    const fits = await page.evaluate(() => {
      const root = tree("two").querySelector(".v-screen");
      const edge = document.querySelector("#two").getBoundingClientRect();
      const all = [...root.querySelectorAll("button, textarea, img, pre, p")].filter((node) => node.checkVisibility());
      return {
        wide: root.scrollWidth - root.clientWidth,
        beside: all.filter((node) => node.getBoundingClientRect().right > edge.right + 0.5).map((node) => node.outerHTML.slice(0, 80)),
        small: [...root.querySelectorAll("button, textarea")].filter((node) => node.checkVisibility() && node.getBoundingClientRect().height < 44).length,
        letters: parseFloat(getComputedStyle(root.querySelector("textarea")).fontSize),
      };
    });
    assert.deepEqual(fits, { wide: 0, beside: [], small: 0, letters: 16 });
    assert.equal(await page.locator("#two").evaluate((node) => node.getBoundingClientRect().width), phone ? 390 : 320);
    assert.equal(await page.evaluate(() => document.querySelectorAll("[data-action], .v-window").length), 0, "Home finds no name of an app");
  },

  async "put away, moved and back it is as it was"({ page, one, front }) {
    await page.waitForFunction(() => tree("one").querySelector("img"));
    await field(one).fill("half a word");
    await page.evaluate(() => { tree("one").querySelector(".v-screen").scrollTop = 90; });
    const at = () => page.evaluate(() => tree("one").querySelector(".v-screen").scrollTop);
    const before = await at();
    await page.evaluate(() => { screens.one.setVisible(false); });
    await page.waitForFunction(() => !tree("one").querySelector("img"), null, { timeout: 900 });
    const reads = await page.evaluate(() => apps.one.reads);
    await page.waitForTimeout(2_300);
    assert.equal(await page.evaluate(() => apps.one.reads), reads, "nobody sees it, and nobody asks for it");
    await page.evaluate(() => { screens.one.setVisible(true); });
    await page.waitForFunction(() => tree("one").querySelector("img"));
    await field(one).focus();
    await page.evaluate(() => { document.querySelector("#three").append(document.createElement("div")); });
    await page.evaluate(() => {
      const place = document.querySelector("#three").firstElementChild;
      place.style.height = "100%";
      document.querySelector("#three").removeAttribute("data-behind");
      screens.one.mount(place);
    });
    assert.deepEqual(await page.evaluate(() => {
      const inside = document.querySelector("#three > div > div").shadowRoot;
      return [inside.activeElement?.value, inside.activeElement?.tagName];
    }), ["half a word", "TEXTAREA"]);
    assert.ok(before > 0);
    await front("two");
  },

  async "it goes with a word about what is not sent, and leaves nothing"({ page, one }) {
    await field(one).fill("not sent yet");
    const close = () => page.evaluate(() => screens.one.close());
    assert.equal(await close(), false);
    await one.getByText("What you wrote here is not sent yet.").waitFor();
    await field(one).fill("and more of it");
    assert.equal(await close(), false, "what came after a warning has one of its own");
    assert.equal(await close(), true);
    // The app is over: three empty answers.
    await page.evaluate(() => apps.two.show([]));
    await page.evaluate(() => { screens.two.setVisible(true); });
    await soon("Home hears that it is over", () => page.evaluate(() => apps.two.ended === 1), 12_000);
    await page.evaluate(() => { for (const screen of Object.values(screens)) screen.dispose(); });
    const reads = await page.evaluate(() => [apps.one.reads, apps.two.reads]);
    await page.waitForTimeout(2_300);
    assert.deepEqual(await page.evaluate(() => [apps.one.reads, apps.two.reads]), reads);
    assert.deepEqual(await page.evaluate(() => [document.querySelectorAll(".place > *").length, timers.size]), [0, 0]);
  },
};

const playwright = await importProductSmokePlaywright();
const { server, origin } = await serve(async ({ url, send }) => {
  if (url.pathname === "/") {
    send(200, PAGE, "text/html; charset=utf-8");
    return true;
  }
  if (!url.pathname.startsWith("/apps/home/")) return false;
  const body = await readFile(new URL(url.pathname.slice("/apps/home/".length), HOME)).catch(() => null);
  send(body ? 200 : 404, body || "", TYPES[url.pathname.split(".").at(-1)] || "application/octet-stream");
  return true;
});
let failed = 0;
try {
  for (const name of (process.env.APP_SCREEN_ENGINES || "chromium,webkit").split(",")) {
    const engine = await playwright[name].launch(name === "chromium" ? productSmokeLaunchOptions() : { headless: true });
    try {
      for (const [size, about] of Object.entries({
        desk: { viewport: { width: 1440, height: 900 } },
        phone: { viewport: { width: 390, height: 844 }, hasTouch: true, ...(name === "chromium" ? { isMobile: true } : {}) },
      })) {
        for (const [what, run] of Object.entries(STEPS)) {
          if (process.env.APP_SCREEN_ONLY && !what.includes(process.env.APP_SCREEN_ONLY)) continue;
          const desk = await open(engine, origin, about);
          try {
            await run(desk);
            assert.deepEqual(desk.errors, [], "no error on the page");
            console.log(`ok ${name}, ${size}: ${what}`);
          } catch (error) {
            failed += 1;
            console.log(`not ok ${name}, ${size}: ${what}\n${error.stack}\n${desk.errors.join("\n")}`);
          }
          if (process.env.APP_SCREEN_SHOTS) await desk.page.screenshot({ path: join(process.env.APP_SCREEN_SHOTS, `small-${name}-${size}-${what.replace(/\W+/g, "-").slice(0, 40)}.png`) });
          await desk.context.close();
        }
      }
    } finally {
      await engine.close();
    }
  }
} finally {
  server.closeAllConnections();
  server.close();
}
console.log(failed === 0 ? "home-small-screens-smoke: PASS" : `home-small-screens-smoke: ${failed} FAILED`);
process.exitCode = failed === 0 ? 0 : 1;
