// Apps with the larger screen beside each other in ONE document, as in Home's
// own page: capsules/home/browser/gui/screen/mount.js. Both apps give their
// elements the same names on purpose. What a person does in one window belongs
// to that window alone, and a window that closes takes everything with it.
//   APP_SCREEN_ENGINES=chromium  tries one engine; the default is both
//   APP_SCREEN_ONLY=<words>      tries the steps with these words in their name
//   APP_SCREEN_SHOTS=<folder>    keeps a picture of each size
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import {
  button, commandKey, createHome, element, field, group, item, kit as everything, option, rowOf, rowsOf, serve, soon, words,
} from "./lib/app-screen-fixture.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { SCREEN_PAGE } from "./lib/screen-page.mjs";

// -- Home's page, with a place for each window ------------------------------------

const PAGE = `<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1"><title>Home</title>
<script src="/apps/home/elastos-theme.js"></script>
<link rel="stylesheet" href="/apps/home/elastos-ui.css">
<link rel="stylesheet" href="/apps/home/style.css">
<link rel="stylesheet" href="/apps/home/gui/style.css">
<link rel="stylesheet" href="/apps/home/gui/desk/desk.css">
<script>
  // What is still under way: listeners of the whole page, timers, reads and pictures.
  (() => {
    const kept = { listeners: new Set(), timers: new Set(), reads: new Set(), pictures: new Set() };
    window.underWay = () => Object.fromEntries(Object.entries(kept).map(([name, all]) => [name, all.size]));
    const page = (target) => target === window || target === document || target instanceof MediaQueryList || target === window.visualViewport;
    const names = new WeakMap(), nameOf = (type, act) => {
      if (!names.has(act)) names.set(act, names.size = (names.size || 0) + 1);
      return type + names.get(act);
    };
    const { addEventListener: add, removeEventListener: remove } = EventTarget.prototype;
    EventTarget.prototype.addEventListener = function (type, act, options) {
      if (act && page(this || window) && !options?.once && !options?.signal?.aborted) {
        const name = nameOf(type, act);
        kept.listeners.add(name);
        if (options?.signal) add.call(options.signal, "abort", () => kept.listeners.delete(name), { once: true });
      }
      return add.call(this || window, type, act, options);
    };
    EventTarget.prototype.removeEventListener = function (type, act, options) {
      if (act && page(this || window)) kept.listeners.delete(nameOf(type, act));
      return remove.call(this || window, type, act, options);
    };
    const { setInterval: every, clearInterval: stop, fetch: ask } = window;
    window.setInterval = (...what) => { const timer = every(...what); kept.timers.add(timer); return timer; };
    window.clearInterval = (timer) => { kept.timers.delete(timer); stop(timer); };
    // The lines that moving pictures keep, and the most there ever were at once.
    window.films = { now: new Set(), most: 0 };
    window.fetch = (...what) => {
      const read = {};
      const { signal } = what[1] || {};
      if (signal && String(what[0]).includes("/screen/media?")) {
        films.now.add(read);
        films.most = Math.max(films.most, films.now.size);
        signal.addEventListener("abort", () => films.now.delete(read), { once: true });
      }
      kept.reads.add(read);
      const over = () => kept.reads.delete(read);
      const answer = ask(...what);
      answer.then(over, over);
      return answer;
    };
    const { createObjectURL: make, revokeObjectURL: drop } = URL;
    // Each source of sound, and how many pieces of it were played.
    window.sounds = [];
    const Sound = window.AudioContext;
    window.AudioContext = class extends Sound {
      constructor() {
        super();
        this.pieces = 0;
        window.sounds.push(this);
      }
      createBufferSource() {
        this.pieces += 1;
        return super.createBufferSource();
      }
    };
    window.pictureKinds = [];
    URL.createObjectURL = (blob) => { window.pictureKinds.push(blob.type); const url = make.call(URL, blob); kept.pictures.add(url); return url; };
    URL.revokeObjectURL = (url) => { kept.pictures.delete(url); drop.call(URL, url); };
  })();
</script>
<style>
  .place { position: absolute; inset: 40px auto 0 0; width: 1100px; height: 820px; }
  #two { inset-inline-start: 1110px; width: 320px; }
  @media (max-width: 640px) { .place, #two { inset: 40px 0 0 0; width: auto; height: auto; } .place[data-behind] { display: none; } }
</style></head>
<body><button id="home-button">Home's own button</button><div class="place" id="one"></div><div class="place" id="two"></div>
<script type="module">
  import { mountScreen } from "/apps/home/gui/screen/mount.js";
  import { createMoving } from "/apps/home/gui/screen/moving.js";
  import { createRequests } from "/apps/home/drawing/requests.js";
  import { askForNews, createNews } from "/apps/home/gui/screen/news.js";
  const moving = createMoving();
  const news = createNews({ ask: askForNews({ token: () => "home" }) });
  // Home's own hands for all windows of the page.
  window.requests = createRequests({
    does: (identity, said) => window.heard.push(["home", said.kind, identity.window, said.ask]),
    passkey: async () => "proof", wallet: async () => {}, share: () => {}, openLink: (url) => window.heard.push(["home", "openLink", url]),
    renew: async (identity) => { window.heard.push(["home", "renew", identity.run]); return window.nextToken; },
  });
  window.openThrough = (at, identity, more = {}) => {
    window.screens[at] = requests.joins(mountScreen(identity, { token: "t1", title: "Kit", moving, news, home: requests.of(identity), ...more }));
    window.screens[at].mount(document.getElementById(at)).setVisible(true);
  };
  window.heard = [];
  window.screens = {};
  const say = (from) => (what) => (...more) => { window.heard.push([from, what, ...more]); };
  /** Opens a window of a running app in one of the places. */
  window.openScreen = (at, identity, { token = "t1", title = "Kit" } = {}) => {
    const heard = say(at);
    window.screens[at] = mountScreen(identity, { token, title, moving, news, home: {
      ask: heard("ask"), openLink: heard("openLink"), share: heard("share"), close: heard("close"),
      drawn: heard("drawn"), named: heard("named"), state: heard("state"),
      renew: async () => { heard("renew")(); return window.nextToken; },
      covered: () => Boolean(window.covered),
      passkey: async (operation, request, { signal } = {}) => {
        heard("passkey")(operation);
        if (!window.passkeyWaits) return "proof-" + at;
        return new Promise((_, no) => signal.addEventListener("abort", () => { heard("passkey over")(); no(new Error("over")); }));
      },
      wallet: async (number) => { heard("wallet")(number); },
    } });
    window.screens[at].mount(document.getElementById(at)).setVisible(true);
  };
  /** The window that the person works in. On a phone it is the only one to see. */
  window.front = (at) => {
    for (const place of ["one", "two"]) document.getElementById(place).toggleAttribute("data-behind", place !== at);
    for (const [name, screen] of Object.entries(window.screens)) {
      if (matchMedia("(max-width: 640px)").matches) screen.setVisible(name === at);
      screen.setActive(name === at);
    }
    window.screens[at].focus();
  };
  /** The tree of the window in this place, and what has the keyboard in all. */
  window.tree = (at) => document.getElementById(at).firstElementChild.shadowRoot;
  window.holds = () => document.activeElement.shadowRoot?.activeElement || document.activeElement;
  window.ready = true;
</script></body></html>`;

const HOME = new URL("../capsules/home/browser/", import.meta.url);
const TYPES = { css: "text/css", js: "text/javascript" };

// -- the apps -----------------------------------------------------------------------

/** The same screen for each app: only what it says of itself is another. */
const kit = (name) => [
  element("title", "text", { role: { heading: 1 }, spans: words(name) }),
  element("save", "button", button("Save")),
  element("more", "button", button("More", { menu: "menu" })),
  element("menu", "menu", { label: "More", items: [item("star", "Star"), item("move", "Move to…", { menu: "places" })] }),
  element("places", "menu", { label: "Move to…", items: [item("to-ann", "Ann")] }),
  element("name", "field", field("Name")),
  element("country", "choice", { label: "Country", look: "menu", many: false, enabled: true, problem: "",
    options: Array.from({ length: 30 }, (_, at) => option(`c${at}`, `Country ${at}`)), chosen: ["c3"] }),
];
const dialog = (id, title) => [
  element(id, "dialog", { title, confirm: "Rename", cancel: "Cancel", danger: false, enabled: true }),
  element(`${id}-name`, "field", field("New name"), { parent: id }),
];

/** All that begins something: a long list, a text, a picture, a moving one. */
const busy = (name) => [
  ...kit(name),
  element("files", "rows", rowsOf("Files", "list", 5_000)),
  element("draft", "editor", { label: "Draft", read_only: false, wraps: true, fixed_width: false }),
  element("photo", "image", { source: { own: "red" }, alt: "A red square", size: "small" }),
  element("game", "surface", { label: "Game", width: 4, height: 2, inputs: 15, sound: true }),
];

async function open(engine, { origin, current }, size) {
  const context = await engine.newContext(size);
  context.setDefaultTimeout(5_000);
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("dialog", (dialog) => { errors.push(`a dialog: ${dialog.message()}`); dialog.dismiss(); });
  page.on("console", (message) => { if (message.type() === "error" && !/status of (401|404|410|503)|ERR_INCOMPLETE_CHUNKED/.test(message.text())) errors.push(message.text()); });
  const homes = { r1: createHome(), r2: createHome() };
  current.runs = homes;
  homes.r1.present(kit("One"));
  homes.r2.present(kit("Two"));
  await page.goto(origin);
  await page.waitForFunction(() => window.ready);
  const phone = size.viewport.width < 640;
  const desk = {
    page, homes, errors, phone, one: page.locator("#one"), two: page.locator("#two"),
    heard: (at, what) => page.evaluate(([at, what]) => window.heard.filter(([from, kind]) => from === at && kind === what)
      .map(([, , ...more]) => more), [at, what]),
    /** Both windows as they were at the beginning. */
    async both() {
      await page.evaluate(() => {
        for (const screen of Object.values(window.screens)) screen.dispose();
        window.heard.length = 0;
        openScreen("one", { app: "kit", run: "r1", window: 0 });
        openScreen("two", { app: "kit", run: "r2", window: 0 }, { title: "Kit two" });
        front("one");
      });
      // On a phone the second one is there, and not to be seen.
      for (const [place, name] of [[desk.one, "One"], [desk.two, "Two"]]) {
        await place.locator("h1", { hasText: name }).waitFor({ state: "attached" });
      }
    },
    front: (at) => page.evaluate((at) => window.front(at), at),
    /** The names of the places that have the keyboard, and of what has it. */
    keys: () => page.evaluate(() => {
      const node = holds();
      return [document.activeElement.closest(".place")?.id || "", node.getAttribute("aria-label") || node.labels?.[0]?.textContent || node.textContent.trim()];
    }),
    /** Whether this lies in the place of its window, edges and all. */
    within: async (found, at) => {
      const [inner, outer] = [await found.boundingBox(), await page.locator(`#${at}`).boundingBox()];
      assert.ok(inner && inner.x >= outer.x - 0.5 && inner.y >= outer.y - 0.5 && inner.x + inner.width <= outer.x + outer.width + 0.5
        && inner.y + inner.height <= outer.y + outer.height + 0.5, `${JSON.stringify(inner)} is not in ${JSON.stringify(outer)}`);
    },
  };
  return { ...desk, context };
}

// -- what a person does and meets ------------------------------------------------

/** Each element of a window, where it stands in it and how it looks. */
const looksOf = () => {
  const window_ = document.querySelector(".s-window") || tree("one").querySelector(".s-window");
  window_.getRootNode().activeElement?.blur();
  // One browser counts the name of a group twice until it lays it out again.
  for (const group of window_.querySelectorAll("fieldset")) {
    group.style.gap = "6px";
    group.getBoundingClientRect();
    group.style.gap = "";
  }
  const from = window_.getBoundingClientRect();
  // What Home's page chooses for all letters, and what only names the place.
  const own = /^(-webkit-font-smoothing|text-rendering|container|--)/;
  return [...window_.querySelectorAll("*")].filter((node) => !node.closest("template") || node.localName === "template").map((node) => {
    const { x, y, width, height } = node.getBoundingClientRect();
    const style = getComputedStyle(node);
    return [`${node.localName === "main" ? "div" : node.localName}.${(node.getAttribute("class") || "").replace("s-screen", "").trim()}`,
      // Letters are measured a little otherwise in another place of the display.
      width + height > 0 ? [x - from.x, y - from.y, width, height].map(Math.round) : "not shown",
      Object.fromEntries([...style].filter((name) => !own.test(name)).map((name) => [name, style.getPropertyValue(name)]))];
  });
};

const text = (id, label = "Draft") => element(id, "editor", { label, read_only: false, wraps: true, fixed_width: false });

/** 200,000 messages of many heights that come late, and as many rows. */
const long = [
  element("title", "text", { role: { heading: 1 }, spans: words("Long") }),
  element("name", "field", field("Name")),
  element("chat", "rows", rowsOf("Messages", "messages", 200_000, { choose: "none", opens: false })),
  element("list", "rows", rowsOf("List", "list", 200_000)),
  ...Array.from({ length: 12 }, (_, at) => element(`more-${at}`, "text", { role: "paragraph", spans: words(`More ${at}`) })),
];
function answersLate(home) {
  const { hear } = home;
  home.answersRows = false;
  home.hear = (said) => {
    const [id, version, first, count] = said.did?.what?.rows_wanted || [];
    if (id) {
      setTimeout(() => home.rows[id].version === version && home.put(id, Array.from({ length: count }, (_, at) => first + at)
        .map((at) => [at, rowOf(`k${at}`, [`${at}. ${"One more word. ".repeat(at * 7 % 40)}`, "Ann", "12:00"])])), 120);
    }
    return hear(said);
  };
}
/** The row at the top of a list, once nothing of it waits any more. */
async function topRow(page, at, label) {
  let last;
  return soon(`a quiet list ${label}`, async () => {
    const now = await page.evaluate(([at, label]) => {
      const view = tree(at).querySelector(`.s-rows-view[aria-label="${label}"]`);
      const edge = view.getBoundingClientRect();
      const all = [...view.querySelectorAll(".s-row")].filter((row) => {
        const box = row.getBoundingClientRect();
        return box.height > 0 && box.bottom > edge.top + 1 && box.top < edge.bottom - 1;
      });
      if (all.length === 0 || all.some((row) => !row.dataset.key || row.ariaBusy === "true")) return "";
      // No hole and nothing over another: each row begins where the last one ends.
      const boxes = all.map((row) => row.getBoundingClientRect()).sort((a, b) => a.top - b.top);
      if (boxes[0].top > edge.top + 1 || boxes.some((box, place) => place > 0 && Math.abs(box.top - boxes[place - 1].bottom) > 1)) return "";
      return all.reduce((a, b) => a.getBoundingClientRect().top < b.getBoundingClientRect().top ? a : b).dataset.key;
    }, [at, label]);
    const quiet = now !== "" && now === last;
    last = now;
    return quiet && now;
  });
}

/** Whether a dialog, or the end of the app, holds what stands in this place. */
const stopped = (at) => at.locator("[data-id=save]").evaluate((node) => Boolean(node.closest("[inert]")));

const STEPS = {
  async "a window shows the app, the run and the window that it was given"({ page, homes, one, two, both, front, heard }) {
    await both();
    await one.getByRole("textbox", { name: "Name" }).fill("Ann");
    await one.getByRole("button", { name: "Save" }).click();
    await soon("the first app hears of it", () => homes.r1.of("pressed").includes("save"));
    assert.deepEqual([homes.r2.of("pressed"), homes.r2.of("typed")], [[], []], "the other one does not");
    await front("two");
    assert.equal(await two.getByRole("textbox", { name: "Name" }).inputValue(), "");
    // A further window of the first app, with the same names once more.
    homes.r1.openWindow(1, "Second", kit("One, second"));
    await soon("the desktop is asked for a place", async () => (await heard("one", "ask")).some(([kind, what]) =>
      kind === "window" && what.window === 1));
    await page.evaluate(() => {
      screens.two.dispose();
      openScreen("two", { app: "kit", run: "r1", window: 1 });
      front("two");
    });
    await two.getByRole("heading", { name: "One, second" }).waitFor();
    await two.getByRole("button", { name: "Save" }).click();
    await soon("the app knows which window it was", () => homes.r1.heard.some(([window, what]) => window === 1 && what.pressed === "save"));
    assert.equal(page.url().split("/").at(-1), "", "nothing of it stands in an address");
    assert.deepEqual(await page.evaluate(() => [frames.length, document.title]), [0, "Home"], "one document, and Home's");
  },

  // A sender hears "shown" only of what the person had in front of them.
  async "Home hears which window is in front, and not only which can be seen"({ page, both, front, phone }) {
    await both();
    const says = () => (served.current.newsOf || []).map((it) => [it.run, it.looks, it.in_front]).sort().join(" ");
    const behind = !phone;
    await soon("the first is in front", () => says() === `r1,true,true r2,${behind},false`);
    await front("two");
    await soon("the second is in front", () => says() === `r1,${behind},false r2,true,true`);
    await page.evaluate(() => { screens.two.setVisible(false); });
    await soon("nobody sees what is put away", () => says() === `r1,${behind},false r2,false,false`);
  },

  async "it looks the same in Home's page as in a page of its own"({ page, context, homes, one, front, phone }) {
    homes.r1.present(everything());
    await page.evaluate(() => { openScreen("one", { app: "kit", run: "r1", window: 0 }); });
    await front("one");
    await one.getByRole("row", { name: /File 1/ }).first().waitFor();
    const { width, height } = await one.boundingBox();
    const other = await context.newPage();
    await other.setViewportSize({ width, height });
    await other.goto(`${new URL(page.url()).origin}${SCREEN_PAGE}?app=kit&title=Kit&run=r1#home_token=t1`);
    await other.getByRole("row", { name: /File 1/ }).first().waitFor();
    assert.equal(await one.locator(".s-compact").count(), phone ? 1 : 0);
    for (const at of [page, other]) await at.evaluate(() => document.fonts.ready.then(() => {}));
    const same = (what) => soon(what, async () => {
      const [here, there] = [await page.evaluate(looksOf), await other.evaluate(looksOf)];
      assert.deepEqual(here.map(([name]) => name), there.map(([name]) => name));
      const near = (one, two) => one === two || (Array.isArray(one) && Array.isArray(two) && one.every((size, at) => Math.abs(size - two[at]) <= 1));
      const differs = here.flatMap(([name, box, style], at) => [
        ...(near(box, there[at][1]) ? [] : [`${at} ${name}: ${box} and not ${there[at][1]}`]),
        ...Object.keys(style).filter((of) => style[of] !== there[at][2][of]).map((of) => `${at} ${name} ${of}: ${style[of]} and not ${there[at][2][of]}`),
      ]);
      assert.deepEqual(differs.slice(0, 12), [], `${differs.length} differences`);
      return true;
    });
    await same("every size, colour and letter");
    // The desktop measures its own buttons, and says so on the page.
    await page.evaluate(() => { document.body.dataset.homeGui = "mounted"; });
    await same("the same on the desktop");
    homes.r1.present([...everything(), ...dialog("ask", "Rename the file")]);
    for (const at of [one, other]) await at.locator("dialog").waitFor();
    await same("a dialog");
    await other.close();
  },

  async "a narrow window beside a wide one has its own size"({ page, homes, one, two, front, phone, within }) {
    homes.r1.present(everything());
    homes.r2.present(everything());
    await page.evaluate(() => {
      openScreen("one", { app: "kit", run: "r1", window: 0 });
      openScreen("two", { app: "kit", run: "r2", window: 0 });
    });
    await front("two");
    await two.getByRole("row", { name: /File 1/ }).first().waitFor();
    const fits = (at) => at.evaluate((place) => {
      const inside = place.firstElementChild.shadowRoot;
      const screen = inside.querySelector(".s-screen");
      const edge = place.getBoundingClientRect();
      const list = inside.querySelector(".s-rows-view").getBoundingClientRect().height;
      return [screen.scrollWidth - screen.clientWidth, list <= edge.height / 2 + 1,
        [...inside.querySelectorAll(".s-screen > *, .s-screen .s-button")].filter((node) => node.checkVisibility()).every((node) => {
          const box = node.getBoundingClientRect();
          return box.left >= edge.left - 0.5 && box.right <= edge.right + 0.5;
        })];
    });
    const text = async (at) => [await at.getByText("Phone only").isVisible(), await at.getByText("Wide only").isVisible(),
      await at.getByRole("columnheader", { name: "Size" }).count()];
    assert.deepEqual(await fits(two), [0, true, true]);
    assert.deepEqual(await text(two), [true, false, 0]);
    await soon("the app knows how wide it is", () => homes.r2.of("window_shown").at(-1) === "compact");
    // A menu comes from the lower edge of a narrow window, and not of the display.
    await two.getByRole("button", { name: "More", exact: true }).click();
    const menu = two.getByRole("menu", { name: "More" });
    await within(menu, "two");
    const [box, place] = [await menu.boundingBox(), await two.boundingBox()];
    assert.deepEqual([Math.round(box.width), Math.round(box.y + box.height)], [Math.round(place.width), Math.round(place.y + place.height)]);
    await page.keyboard.press("Escape");
    if (phone) return;
    assert.deepEqual(await fits(one), [0, true, true]);
    assert.deepEqual(await text(one), [false, true, 1]);
    // A person pulls at the edge of the window, over both borders and back.
    for (const [width, name] of [[1007, "medium"], [640, "medium"], [639, "compact"], [640, "medium"], [1008, "wide"]]) {
      await one.evaluate((node, width) => { node.style.width = `${width}px`; }, width);
      await soon(`${width} is ${name}`, async () => await one.locator(".s-screen").evaluate((node) => node.classList.contains("s-compact")) === (name === "compact")
        && homes.r1.of("window_shown").at(-1) === name);
      assert.deepEqual(await fits(one), [0, true, true], String(width));
    }
    assert.equal(homes.r2.of("window_shown").length, 1, "the other window has the size that it had");
  },

  async "a window has names and styles of its own, and Home has none of them"({ page, homes, one, front }) {
    const home = () => page.evaluate(() => {
      const box = document.querySelector("#own") || Object.assign(document.createElement("div"), { id: "own" });
      box.innerHTML = `<dialog open><h2 tabindex="-1">Title</h2><p>Text</p></dialog><code>code</code><button disabled>Off</button><a href="#">Link</a>
        <input type="range"><input type="checkbox"><progress></progress><div aria-disabled="true">Off</div><textarea></textarea>`;
      document.body.append(box);
      return [document.documentElement, document.body, ...box.querySelectorAll("*")].map((node) => {
        const style = getComputedStyle(node);
        return [...style].map((name) => `${node.localName} ${name}: ${style.getPropertyValue(name)}`).join("\n");
      });
    });
    const before = await home();
    // Names that Home, its sheets and this page's own parts have for themselves.
    const names = ["close.browser", "home-title-1", "home-title", "in-1", "option-0", "files-0", "desktop", "one", "own"];
    const app = (name) => [...everything(), ...names.map((id) => element(id, "editor", { label: `${name} says ${id}`, read_only: false, wraps: true, fixed_width: false })),
      element("close.window", "button", button("Close the browser")), ...dialog("ask", "Rename the file")];
    homes.r1.present(app("One"));
    homes.r2.present(app("Two"));
    await page.evaluate(() => {
      openScreen("one", { app: "kit", run: "r1", window: 0 });
      openScreen("two", { app: "kit", run: "r2", window: 0 });
      window.pressed = [];
      document.addEventListener("click", (event) => window.pressed.push(event.target.closest("[data-id]")?.dataset.id || event.target.closest(".place")?.id || ""));
    });
    await front("one");
    homes.r1.question({ number: 1, title: "Delete it?", text: "For good.", yes: "Delete", danger: true, passkey: null });
    await one.getByRole("dialog", { name: "Delete it?", exact: true }).waitFor();
    await page.keyboard.press("Escape");
    homes.r1.present(app("One").slice(0, -2));
    await soon("no dialog", async () => await one.locator("dialog").count() === 0);
    const wrong = await page.evaluate(() => ["one", "two"].flatMap((at) => {
      const inside = tree(at);
      const all = [...inside.querySelectorAll("[id]")].map((node) => node.id);
      const twice = all.filter((id, place) => all.indexOf(id) !== place);
      const lost = [...inside.querySelectorAll("*")].flatMap((node) => ["for", "aria-labelledby", "aria-describedby", "aria-controls", "aria-activedescendant"]
        .flatMap((name) => (node.getAttribute(name) || "").split(" ").filter(Boolean).filter((id) => all.filter((each) => each === id).length !== 1)
          .map((id) => `${at} ${node.className} ${name} ${id}`)));
      return [...twice, ...lost, ...all.filter((id) => document.getElementById(id))];
    }));
    assert.deepEqual(wrong, [], "each name is there once, in its own window");
    assert.deepEqual(await page.evaluate(() => [...document.querySelectorAll("[data-id], .s-button, dialog:not(#own dialog)")].length), 0);
    for (const at of ["one", "two"]) {
      const said = at === "one" ? "One" : "Two";
      if (at === "two") {
        homes.r2.present(app("Two").slice(0, -2));
        await front("two");
      }
      for (const id of names) {
        assert.equal(await page.locator(`#${at}`).getByRole("textbox", { name: `${said} says ${id}`, exact: true }).count(), 1, id);
      }
      await page.locator(`#${at}`).getByRole("button", { name: "Close the browser" }).click();
    }
    assert.deepEqual(await page.evaluate(() => window.pressed), ["one", "two"], "Home takes no press for one of its own");
    assert.deepEqual(await home(), before, "Home looks as it did");
  },

  async "a long list stays at its row when its window is put away, moved or pulled"({ page, homes, one, front, phone }) {
    answersLate(homes.r1);
    homes.r1.present(long);
    await page.evaluate(() => { openScreen("one", { app: "kit", run: "r1", window: 0 }); });
    await front("one");
    const top = () => topRow(page, "one", "Messages");
    await topRow(page, "one", "Messages");
    await one.getByRole("textbox", { name: "Name" }).fill("half a na");
    await page.evaluate(() => {
      const view = tree("one").querySelector(".s-rows-view");
      view.scrollTop = view.scrollHeight / 2 + 37;
      tree("one").querySelector(".s-screen").scrollTop = 20;
    });
    const row = await top();
    assert.ok(Math.abs(Number(row.slice(1)) - 100_000) < 5_000, row);
    const scrolled = () => page.evaluate(() => tree("one").querySelector(".s-screen").scrollTop);
    const before = await scrolled();
    const same = async (what) => assert.deepEqual([await top(), await scrolled()], [row, before], what);
    for (const turn of [1, 2]) {
      await one.evaluate((node) => { node.style.display = "none"; });
      await page.waitForTimeout(turn * 60);
      await one.evaluate((node) => { node.style.display = ""; });
      await same("put away and back");
    }
    // Into another place and back, with what the person writes.
    await one.getByRole("textbox", { name: "Name" }).focus();
    await page.evaluate(() => {
      const place = Object.assign(document.createElement("div"), { id: "third" });
      document.querySelector("#one").append(place);
      place.style.cssText = "width: 100%; height: 100%";
      screens.one.mount(place);
    });
    const moved = await page.evaluate(() => { window.tree = () => document.querySelector("#third").firstElementChild.shadowRoot; return holds().value; });
    assert.equal(moved, "half a na", "the keyboard comes along");
    await same("in another place");
    await page.keyboard.type("me");
    assert.equal(await one.getByRole("textbox", { name: "Name" }).inputValue(), "half a name");
    for (const width of phone ? [320, 390] : [600, 320, 1100]) {
      await one.evaluate((node, width) => { node.style.width = `${width}px`; }, width);
      assert.equal(await top(), row, `${width} wide`);
    }
    // What a person points at is what they get.
    const list = one.getByRole("listbox", { name: "List" });
    await list.focus();
    await page.keyboard.press("End");
    await soon("the last one", () => homes.r1.of("rows_chosen").at(-1)?.[1][0] === "k199999");
    await one.evaluate((node, width) => { node.style.width = width; }, phone ? "360px" : "700px");
    const last = await topRow(page, "one", "List");
    await one.locator(`.s-rows-view[aria-label=List] .s-row[data-key="${last}"]`).click({ position: { x: 20, y: 20 } });
    await soon("the row under the mouse", () => homes.r1.of(phone ? "row_opened" : "rows_chosen").at(-1)?.[1].toString() === last);
    await page.keyboard.press("ArrowUp");
    await soon("the one above it", () => homes.r1.of("rows_chosen").at(-1)?.[1][0] === `k${Number(last.slice(1)) - 1}`);
  },

  async "two texts at once keep each letter, each place and each language"({ page, homes, one, two, front }) {
    for (const [run, name] of [["r1", "One"], ["r2", "Two"]]) homes[run].present([...kit(name), text("draft")]);
    await page.evaluate(() => {
      openScreen("one", { app: "kit", run: "r1", window: 0 });
      openScreen("two", { app: "kit", run: "r2", window: 0 });
    });
    const [first, second] = [one, two].map((at) => at.locator("textarea.s-editor-area"));
    const at = (home) => homes[home].texts.get("draft").text;
    const place = (found) => found.evaluate((node) => [node.selectionStart, node.selectionEnd]);
    await front("one");
    await soon("the text", async () => await first.inputValue() === "Hello world");
    await first.focus();
    await first.evaluate((node) => node.setSelectionRange(5, 5));
    // The answer to the first letters stays away for a while.
    const held = homes.r1.hold("answer");
    try {
      await page.keyboard.insertText(" 你好");
      await soon("on its way", () => held.here);
      await page.keyboard.insertText(" שלום");
      await front("two");
      await second.focus();
      await second.evaluate((node) => node.setSelectionRange(0, 0));
      await page.keyboard.insertText("🙂 ");
      // The app writes in the window that nobody works in.
      homes.r1.write("draft", `App: ${at("r1")}`);
    } finally {
      held.go();
    }
    await soon("each text at home", () => {
      assert.deepEqual([at("r1"), at("r2")], ["App: Hello 你好 שלום world", "🙂 Hello world"]);
      return true;
    });
    await soon("and in its window", async () => await first.inputValue() === at("r1") && await second.inputValue() === at("r2"));
    assert.equal(await page.evaluate(() => document.activeElement.closest(".place").id), "two", "writing goes on where it was");
    await page.keyboard.insertText("!");
    await front("one");
    assert.equal(await first.evaluate((node) => node === node.getRootNode().activeElement), true);
    assert.deepEqual(await place(first), [18, 18], "behind the last word that was written there");
    await page.keyboard.insertText("?");
    await soon("both once more", () => {
      assert.deepEqual([at("r1"), at("r2")], ["App: Hello 你好 שלום? world", "🙂 !Hello world"]);
      return true;
    });
  },

  async "a word in the making stays as it is until it is done"({ page, homes, one, both, front }) {
    homes.r1.present([...kit("One"), text("draft")]);
    await both();
    const draft = one.locator("textarea.s-editor-area");
    await soon("the text", async () => await draft.inputValue() === "Hello world");
    await draft.focus();
    const at = () => homes.r1.texts.get("draft").text;
    // What a writing aid does: it opens a word, changes it key by key, and ends it.
    const aid = (type, value) => draft.evaluate((node, [type, value]) => {
      if (value !== null) node.value = value;
      node.dispatchEvent(new CompositionEvent(type, { bubbles: true, composed: true }));
      if (value !== null) node.dispatchEvent(new InputEvent("input", { bubbles: true, isComposing: type !== "compositionend" }));
    }, [type, value]);
    await aid("compositionstart", null);
    await aid("compositionupdate", "Hello worldn");
    homes.r1.write("draft", "App: Hello world");
    await aid("compositionupdate", "Hello worldni");
    await page.waitForTimeout(300);
    assert.deepEqual([await draft.inputValue(), at()], ["Hello worldni", "App: Hello world"], "nobody changes it meanwhile");
    assert.equal(homes.r1.said.filter((said) => said.wrote).length, 0, "half a word is none of the app's business");
    await aid("compositionend", "Hello world你");
    await soon("both words", async () => at() === "App: Hello world你" && await draft.inputValue() === at());
    // Another window in the middle of a word: the word is done, and stays.
    await aid("compositionstart", null);
    await aid("compositionupdate", "App: Hello world你x");
    await front("two");
    await soon("the word is at home", () => at() === "App: Hello world你x");
  },

  async "a window goes only with all that was written in it"({ page, homes, one, both, front }) {
    homes.r1.present([...kit("One"), text("draft")]);
    await both();
    const draft = one.locator("textarea.s-editor-area");
    const name = one.getByRole("textbox", { name: "Name" });
    const at = () => homes.r1.texts.get("draft").text;
    const typed = (value) => homes.r1.of("typed").some(([id, now]) => id === "name" && now === value);
    const close = () => page.evaluate(() => { window.went = null; screens.one.close().then((goes) => { window.went = goes; }); });
    const went = () => page.evaluate(() => window.went);
    await soon("the text", async () => await draft.inputValue() === "Hello world");
    const held = homes.r1.hold("question");
    await draft.fill("Hello there");
    await soon("on its way", () => held.here);
    await name.fill("Ann");
    await close();
    await page.waitForTimeout(200);
    assert.equal(await went(), null, "it waits for the last words");
    held.go();
    await soon("it may go", async () => await went() === true);
    assert.deepEqual([at(), typed("Ann")], ["Hello there", true]);
    // Home cannot be reached: the window stays and says why, and the text is there.
    broken.run = "r1";
    await draft.fill("Hello there, Ann");
    await close();
    await soon("it stays", async () => await went() === false);
    await soon("it says which text", async () => /What you wrote in .Draft. is not saved/.test(await one.locator(".s-window > [role=status]").textContent()));
    assert.equal(await draft.inputValue(), "Hello there, Ann");
    broken.run = "";
    homes.r1.newer();
    await soon("it goes by itself when Home is there again", () => at() === "Hello there, Ann");
    broken.run = "r1";
    await draft.fill("nobody wants this");
    await close();
    await soon("what came after a warning has a warning of its own", async () => await went() === false);
    await close();
    await soon("a person who closes it twice means it", async () => await went() === true);
    // Home locks: what stands there goes to Home, also when the first try fails.
    await draft.fill("the last words");
    await page.evaluate(() => screens.one.dispose());
    await page.waitForTimeout(300);
    broken.run = "";
    await soon("the last words are at home", () => at() === "the last words");
    await front("two");
  },

  async "what a person takes in one window lands nowhere else"({ page, context, homes, one, two, front, heard, phone }) {
    const bins = (name) => [
      element("text", "text", { role: "paragraph", spans: [...words("Read more", { link: "https://example.org/a" }), ...words("Trap", { link: "javascript:alert(1)" })] }),
      element("files", "rows", rowsOf(`${name} files`, "list", 3, { choose: "many", drags: true, opens: false })),
      element("bin", "group", group("card", `${name} bin`, { accepts: 3 })),
      element("bin-text", "text", { role: "caption", spans: words("Drop here") }, { parent: "bin" }),
      element("name", "field", field("Name")),
    ];
    homes.r1.present(bins("One"));
    homes.r2.present(bins("Two"));
    await page.evaluate(() => {
      openScreen("one", { app: "kit", run: "r1", window: 0 });
      openScreen("two", { app: "kit", run: "r2", window: 0 });
    });
    const bin = { one: one.locator("[data-id=bin]"), two: two.locator("[data-id=bin]") };
    const row = (at, key) => at.locator(`.s-row[data-key=${key}]`);
    const dropped = (run) => homes[run].of("dropped_on");
    const hands = () => page.evaluate(() => ["one", "two"].map((at) => tree(at).querySelectorAll(".s-over, .s-in-hand, .s-taking").length));
    await front("one");
    await row(one, "f1").waitFor();
    await row(two, "f1").waitFor({ state: "attached" });
    // Taken with the keyboard in one app; put down in another one, there is nothing.
    await one.getByRole("listbox", { name: "One files" }).focus();
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press(`${await commandKey(page)}+x`);
    await soon("it is in the hand", async () => (await hands())[0] > 0);
    await front("two");
    await bin.two.click();
    await two.getByRole("listbox", { name: "Two files" }).focus();
    await page.keyboard.press(`${await commandKey(page)}+v`);
    await page.waitForTimeout(150);
    assert.deepEqual([dropped("r1"), dropped("r2"), (await hands())[1]], [[], [], 0], "the other app has no part in it");
    // Back in the first one it is still in the hand, and Escape lets it go.
    await front("one");
    await one.getByRole("listbox", { name: "One files" }).focus();
    await page.keyboard.press("Escape");
    await soon("it says so", async () => /Nothing was moved/.test(await one.locator(".s-window > [role=status]").textContent()));
    assert.deepEqual(await hands(), [0, 0]);
    await page.keyboard.press(`${await commandKey(page)}+x`);
    await bin.one.focus();
    await page.keyboard.press("Enter");
    await soon("a row in its own bin", () => dropped("r1").length === 1);
    assert.deepEqual(dropped("r1")[0], ["bin", null, { rows: ["files", ["f1"]] }]);
    if (phone) {
      // A finger takes with the menu of the row.
      await row(one, "f2").evaluate((node) => {
        const { x, y } = node.getBoundingClientRect();
        node.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: x + 20, clientY: y + 10 }));
      });
      await page.getByRole("menuitem", { name: "Move" }).tap();
      await bin.one.tap();
      await soon("moved with a finger", () => dropped("r1").length === 2);
    } else {
      // With the mouse, over the border between two windows, and in its own.
      const middle = async (found) => {
        const { x, y, width, height } = await found.boundingBox();
        return [x + width / 2, y + height / 2];
      };
      const pull = async (from, to, end = () => page.mouse.up()) => {
        await page.mouse.move(...await middle(from));
        await page.mouse.down();
        await page.mouse.move(...await middle(to), { steps: 8 });
        await end();
      };
      await pull(row(one, "f0"), bin.two);
      await page.waitForTimeout(150);
      assert.deepEqual([dropped("r1").length, dropped("r2")], [1, []], "a row does not go over to another app");
      assert.deepEqual(await hands(), [0, 0]);
      await pull(row(one, "f0"), bin.one);
      await soon("in its own window", () => dropped("r1").length === 2);
      assert.deepEqual(dropped("r1")[1], ["bin", null, { rows: ["files", ["f0"]] }]);
      assert.deepEqual(await hands(), [0, 0]);
    }
    // Files from the desk of the person go where they are let go.
    await front("two");
    await bin.two.evaluate((node) => {
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(new File(["hello"], "a.txt", { type: "text/plain" }));
      for (const type of ["dragenter", "dragover", "drop"]) {
        node.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, composed: true, dataTransfer }));
      }
    });
    await soon("the file", () => homes.r2.given.length === 1);
    assert.deepEqual([homes.r2.given[0].id, homes.r1.given], ["bin", []]);
    // A link has one way out: Home's own question.
    await front("one");
    const link = one.getByRole("link", { name: "Read more" });
    const pages = context.pages().length;
    if (!phone) await link.click({ button: "middle" });
    await link.click();
    await soon("Home is asked", async () => (await heard("one", "openLink")).length === 1);
    assert.deepEqual([await heard("one", "openLink"), context.pages().length, new URL(page.url()).pathname], [[["https://example.org/a"]], pages, "/"]);
    assert.equal(await one.getByText("Trap").count(), 1);
    assert.equal(await one.getByRole("link", { name: "Trap" }).count(), 0, "a program is no link");
  },

  async "a new picture takes the place of the old one, and none stays behind"({ page, homes, one, front }) {
    const photo = (id, more = {}) => element(id, "image", { source: { own: "photo" }, alt: "A photo", size: "small", ...more });
    homes.r1.present([...kit("One"), photo("photo"),
      element("list", "rows", rowsOf("People", "list", 1)),
      element("wrong", "image", { source: { own: "page" }, alt: "Not a picture", size: "small" })]);
    homes.r1.answersRows = false;
    homes.r1.put("list", [[0, rowOf("ann", ["Ann"], { picture: { own: "photo" }, picture_alt: "Ann" })]]);
    // The first photo comes after the second one.
    const [red, green] = [picturesOf("r1", "photo", "red"), picturesOf("r1", "photo", "green")];
    picturesOf("r1", "page", "page").go();
    const colours = () => page.evaluate(() => [...tree("one").querySelectorAll("[data-picture]")].map((place) => {
      const image = place.querySelector("img");
      if (!image) return "";
      const canvas = document.createElement("canvas");
      const pen = canvas.getContext("2d");
      pen.drawImage(image, 0, 0, 1, 1);
      const [r, g] = pen.getImageData(0, 0, 1, 1).data;
      return r > g ? "red" : "green";
    }));
    await page.evaluate(() => { openScreen("one", { app: "kit", run: "r1", window: 0 }); });
    await front("one");
    await soon("the first one is asked for", () => red.asked);
    homes.r1.repaint("photo");
    await soon("the second one too", () => green.asked);
    green.go();
    await soon("the new photo, at both places", async () => {
      assert.deepEqual(await colours(), ["green", "green", ""]);
      return true;
    });
    red.go();
    await page.waitForTimeout(250);
    assert.deepEqual(await colours(), ["green", "green", ""], "the old one does not come back");
    assert.equal(await one.getByRole("img", { name: "Not a picture" }).count(), 1, "what is no picture has its name");
    // Another name for the same picture is said, and nothing is asked again.
    homes.r1.change("photo", { alt: "Ann at the sea" });
    await one.getByRole("img", { name: "Ann at the sea" }).waitFor();
    // In a dialog a picture is as new as beside it. The line breaks meanwhile.
    homes.r1.present([...homes.r1.elements, ...dialog("ask", "Which one?"), { ...photo("inside"), parent: "ask" }]);
    await one.locator("dialog img").waitFor();
    const blue = picturesOf("r1", "photo", "red");
    blue.breaks = true;
    homes.r1.repaint("photo");
    await soon("it is asked for", () => blue.asked);
    blue.go();
    await soon("no old photo", async () => (await colours()).join("") === "");
    picturesOf("r1", "photo", "red").go();
    picturesOf("r1", "page", "page").go();
    broken.looks = "r1";
    await page.evaluate(() => front("one"));
    homes.r1.newer();
    await page.waitForTimeout(400);
    broken.looks = "";
    await soon("it comes when Home is there again", async () => (await colours()).filter((one) => one === "red").length === 3);
    // A file of an app never becomes a page of Home.
    homes.r1.saves.set(5, { bytes: Buffer.from("<script>alert(1)</script>"), lose: 0 });
    const saved = page.waitForEvent("download");
    homes.r1.notice({ download: { save: 5, name: "page.html", media_type: "text/html", size: 25 } });
    assert.equal((await saved).suggestedFilename(), "page.html");
    const kinds = await page.evaluate(() => window.pictureKinds);
    assert.deepEqual([...new Set(kinds)].sort(), ["application/octet-stream", "image/png"]);
    await page.evaluate(() => screens.one.dispose());
    // The file stays a minute for the browser that saves it.
    await soon("all are let go", async () => (await page.evaluate(() => underWay())).pictures <= 1);
  },

  async "games beside each other have their own keys, sound and line to Home"({ page, homes, errors, one, two, front, phone }) {
    const game = element("game", "surface", { label: "Game", width: 4, height: 2, inputs: 13, sound: true });
    films.on = true;
    homes.r1.present([game]);
    homes.r2.present([game]);
    await page.evaluate(() => {
      window.pads = [];
      Object.defineProperty(navigator, "getGamepads", { value: () => window.pads });
      openScreen("one", { app: "kit", run: "r1", window: 0 });
      openScreen("two", { app: "kit", run: "r2", window: 0 });
    });
    const canvas = { one: one.locator("canvas"), two: two.locator("canvas") };
    const colour = (at) => canvas[at].evaluate((node) => [...node.getContext("2d").getImageData(1, 1, 1, 1).data].slice(0, 3).join());
    const keys = (run) => homes[run].of("key").map(([, key]) => `${key.code} ${key.down ? "down" : "up"}`);
    const heard = () => page.evaluate(() => window.sounds.map((sound) => [sound.state, sound.pieces]));
    await front("one");
    await soon("the first picture moves", async () => films.lines("r1") === 1 && await colour("one") === "0,255,0");
    // A phone shows one window, and the other one keeps no line.
    await soon("only what is seen has a line", () => films.lines("r2") === (phone ? 0 : 1));
    assert.deepEqual(await heard(), [], "no sound before somebody pressed something");
    await canvas.one.click({ position: { x: 5, y: 5 } });
    await soon("it is heard", async () => { const [first] = await heard(); return first?.[0] === "running" && first[1] > 0; });
    // With its own buttons beside it, a game listens to a pad without the keyboard too.
    if (!phone) await one.getByRole("button", { name: "Show the buttons" }).click();
    // A key that is down when the person goes away does not stay down there.
    await page.keyboard.down("w");
    await soon("W is down", () => keys("r1").join() === "KeyW down");
    await front("two");
    await canvas.two.click({ position: { x: 5, y: 5 } });
    await soon("W is let go in the first one", () => keys("r1").join() === "KeyW down,KeyW up");
    await page.keyboard.up("w");
    await page.keyboard.press("a");
    await soon("A is for the second one", () => keys("r2").length === 2);
    assert.deepEqual([keys("r1"), keys("r2")], [["KeyW down", "KeyW up"], ["KeyA down", "KeyA up"]]);
    // One game pad on the table, and two games.
    await page.evaluate(() => { window.pads = [{ buttons: [{ pressed: true }], axes: [0, 0, 0, 0] }]; });
    await soon("the pad plays the game in front", () => homes.r2.of("pad").at(-1)?.[1].buttons === 1);
    assert.deepEqual(homes.r1.of("pad").filter(([, pad]) => pad.buttons === 1), []);
    await page.evaluate(() => { window.pads = []; });
    // The line breaks, and what is new comes with the next one.
    films.colour = "blue";
    films.break("r2");
    await soon("the picture goes on", async () => await colour("two") === "0,0,255");
    // WebKit on Linux writes this one line down, as Chromium does with ERR_INCOMPLETE_CHUNKED.
    const cut = errors.indexOf("Failed to load resource: Connection terminated unexpectedly");
    if (cut >= 0) errors.splice(cut, 1);
    // Put away: a sound that somebody hears goes on, and a silent picture keeps no line.
    await page.evaluate(() => { screens.one.setVisible(false); });
    await page.waitForTimeout(300);
    assert.equal(films.lines("r1"), 1, "music goes on in a window that is put away");
    const pieces = (await heard())[0][1];
    await soon("and is heard", async () => (await heard())[0][1] > pieces);
    await page.evaluate(() => { tree("one").querySelector(".s-mute").click(); });
    await soon("a silent one that nobody sees", () => films.lines("r1") === 0);
    await front("one");
    await page.evaluate(() => { screens.one.setVisible(true); });
    await soon("it is there again, with the newest picture", async () => films.lines("r1") === 1 && await colour("one") === "0,0,255");
    // Another size of the picture.
    homes.r1.change("game", { width: 2, height: 2 });
    await soon("the new shape", async () => {
      const box = await canvas.one.boundingBox();
      return Math.abs(box.width / box.height - 1) < 0.02;
    });
    await page.evaluate(() => { for (const screen of Object.values(screens)) screen.dispose(); });
    await soon("no line and no sound is left", async () => films.lines("r1") + films.lines("r2") === 0
      && (await heard()).every(([state]) => state === "closed"));
  },

  async "a picture that is late does not come over a newer one"({ page, homes, one, front }) {
    films.on = true;
    films.once = "png";
    homes.r1.present([element("game", "surface", { label: "Game", width: 4, height: 2, inputs: 0, sound: false })]);
    await page.evaluate(() => {
      const make = window.createImageBitmap;
      window.createImageBitmap = (...what) => new Promise((resolve) => {
        window.comes = async () => { const picture = await make(...what); resolve(picture); };
      });
      openScreen("one", { app: "kit", run: "r1", window: 0 });
    });
    await front("one");
    await soon("the old one is read", () => page.evaluate(() => Boolean(window.comes)));
    films.once = "green";
    await page.evaluate(() => { screens.one.setActive(false); screens.one.setVisible(false); });
    await soon("no line", () => films.lines("r1") === 0);
    await front("one");
    await page.evaluate(() => screens.one.setVisible(true));
    const colour = () => one.locator("canvas").evaluate((node) => node.getContext("2d").getImageData(0, 0, 1, 1).data.slice(0, 3).join());
    await soon("the new one", async () => await colour() === "0,255,0");
    await page.evaluate(() => window.comes());
    await page.waitForTimeout(200);
    assert.equal(await colour(), "0,255,0");
  },

  async "what did not reach Home is not shown as if it had"({ page, homes, one, front, phone }) {
    const three = ["a", "b", "c"].map((key) => option(key, `Way ${key}`));
    const choice = (label, look, many = false) => ({ label, look, many, enabled: true, problem: "", options: three, chosen: ["a"] });
    homes.r1.present([
      element("title", "text", { role: { heading: 1 }, spans: words("Choices") }),
      element("web", "toggle", { label: "Internet", on: false, enabled: true }),
      element("one-of", "choice", choice("One of", "radio")),
      element("some-of", "choice", choice("Some of", "radio", true)),
      element("menu", "choice", choice("Menu", "menu")),
      element("loud", "slider", { label: "Volume", value: 40, least: 0, most: 100, step: 10, enabled: true }),
      element("rooms", "rows", rowsOf("Rooms", "list", 3, { chosen: ["r0"], opens: false })),
      element("tabs", "tabs", { label: "Views", chosen: "page-a" }),
      element("page-a", "page", { label: "First", icon: null, badge: null }, { parent: "tabs" }),
      element("page-b", "page", { label: "Second", icon: null, badge: null }, { parent: "tabs" }),
    ]);
    await page.evaluate(() => { openScreen("one", { app: "kit", run: "r1", window: 0 }); });
    await front("one");
    await one.getByText("Room 2").waitFor();
    const press = (found) => (phone ? found.tap() : found.click());
    const now = () => page.evaluate(() => {
      const root = tree("one").querySelector(".s-screen");
      const checked = (name) => [...[...root.querySelectorAll("fieldset")].find((node) => node.querySelector("legend").textContent === name).querySelectorAll("input:checked")].map((node) => node.value).join("");
      const menu = root.querySelector(".s-select");
      return [root.querySelector("[role=switch]").getAttribute("aria-checked"), checked("One of"), checked("Some of"),
        menu.textContent, menu.getAttribute("aria-label"), root.querySelector("input[type=range]").value, root.querySelector(".s-slider-value").textContent,
        [...root.querySelectorAll(".s-row[aria-selected=true]")].map((node) => node.dataset.key).join(),
        root.querySelector("[role=tab][aria-selected=true]").textContent, root.querySelector(".s-page:not([hidden])").getAttribute("aria-labelledby") === root.querySelector("[role=tab][aria-selected=true]").id];
    });
    const act = async () => {
      await press(one.getByRole("switch", { name: "Internet" }));
      await press(one.getByRole("group", { name: "One of" }).getByText("Way b"));
      await press(one.getByRole("group", { name: "Some of" }).getByText("Way c"));
      await press(one.getByRole("combobox"));
      await press(one.getByRole("option", { name: "Way b" }));
      await one.getByRole("slider", { name: "Volume" }).press("ArrowRight");
      await press(one.getByText("Room 2"));
      await press(one.getByRole("tab", { name: "Second" }));
    };
    const before = ["false", "a", "a", "Way a", "Menu: Way a", "40", "40", "r0", "First", true];
    const after = ["true", "b", "ac", "Way b", "Menu: Way b", "50", "50", "r2", "Second", true];
    assert.deepEqual(await now(), before);
    broken.run = "r1";
    await act();
    let last;
    await soon("all is as Home has it", async () => {
      last = await now();
      return JSON.stringify(last) === JSON.stringify(before);
    }, 3_000).catch(() => assert.deepEqual(last, before));
    broken.run = "";
    await act();
    await soon("Home hears all of it", () => homes.r1.of("page_shown").length === 1 && homes.r1.of("slid").length > 0 && homes.r1.of("chosen").length === 3);
    assert.deepEqual(await now(), after, "what Home has stays");
    // A later no leaves what Home took before.
    broken.run = "r1";
    await press(one.getByRole("switch", { name: "Internet" }));
    await press(one.getByRole("tab", { name: "First" }));
    await page.waitForTimeout(400);
    assert.deepEqual(await now(), after);
    broken.run = "";
  },

  async "three pictures move at a time, and the one in front is one of them"({ page, homes, one, front, phone }) {
    const game = element("game", "surface", { label: "Game", width: 4, height: 2, inputs: 4, sound: false });
    films.on = true;
    homes.r1.present([game]);
    for (const window of [1, 2, 3, 4]) homes.r1.openWindow(window, `Game ${window}`, [game]);
    await page.evaluate(() => {
      const wall = Object.assign(document.createElement("div"), { id: "wall" });
      document.querySelector("#two").append(wall);
      for (let window = 1; window < 5; window += 1) {
        const place = Object.assign(document.createElement("div"), { id: `game-${window}`, className: "tile" });
        place.style.cssText = "width: 300px; height: 170px";
        wall.append(place);
      }
      openScreen("one", { app: "kit", run: "r1", window: 0 });
      for (let window = 1; window < 5; window += 1) openScreen(`game-${window}`, { app: "kit", run: "r1", window });
    });
    const still = () => page.evaluate(() => Object.keys(screens).filter((at) => !tree(at).querySelector(".s-still")?.hidden));
    await soon("three of five move", async () => films.lines("r1") === 3 && (await still()).length === 2);
    // Whatever moves, a word to Home comes through at once.
    const quick = await page.evaluate(async () => {
      const from = performance.now();
      await fetch("/apps/home/style.css", { cache: "no-store" });
      return performance.now() - from;
    });
    assert.ok(quick < 1_500, `Home answered after ${Math.round(quick)} ms`);
    const [resting] = await still();
    await page.evaluate((at) => {
      for (const [name, screen] of Object.entries(screens)) screen.setActive(name === at);
    }, resting);
    await soon("the one that the person takes moves", async () => !(await still()).includes(resting) && films.lines("r1") === 3);
    assert.equal(await page.evaluate(() => window.films.most), 3, "never a fourth line");
    await page.evaluate(() => { for (const [at, screen] of Object.entries(screens)) if (at !== "one") screen.dispose(); });
    await front("one");
    await soon("one is left", async () => films.lines("r1") === 1 && !await one.locator(".s-still").isVisible());
  },

  async "two questions at once each belong to one window"({ page, homes, one, two, both, front, heard, keys, phone }) {
    await both();
    const name = two.getByRole("textbox", { name: "Name" });
    await front("two");
    await name.fill("half a");
    await front("one");
    await one.getByRole("textbox", { name: "Name" }).focus();
    const card = { title: "Ann wants to add you", body: "Accepting adds them.", outside: ["Ann"], facts: [], yes: "Accept", no: "Not now", danger: false,
      passkey: { operation: "contact.accept", request: { id: "x" } } };
    homes.r1.question({ number: 1, title: "Delete it?", text: "For good.", yes: "Delete", danger: true, passkey: null });
    homes.r2.question({ number: 2, title: card.title, text: card.body, yes: card.yes, danger: false, passkey: null, request: card });
    const first = one.getByRole("dialog", { name: "Delete it?" });
    const second = two.locator("dialog", { hasText: "Ann wants to add you" });
    await first.waitFor();
    assert.equal(await first.getByRole("button", { name: "Delete" }).isDisabled(), true, "the yes does not come under a press");
    await second.waitFor({ state: "attached" });
    // Enter is for the question in front, and the keyboard stands at its no.
    assert.deepEqual(await keys(), ["one", "Cancel"]);
    await page.waitForTimeout(700);
    if (!phone) {
      await second.getByRole("button", { name: "Accept" }).click();
      await page.waitForTimeout(150);
      assert.deepEqual(await heard("two", "passkey"), [], "nobody says yes in a window that is behind");
      await front("one");
    }
    await page.keyboard.press("Enter");
    await soon("the no of the first one", () => homes.r1.answers.length === 1);
    assert.deepEqual([homes.r1.answers, homes.r2.answers], [[{ question: { number: 1 } }], []]);
    assert.deepEqual(await keys(), ["one", "Name"], "the keyboard is back at its field");
    await front("two");
    assert.deepEqual(await keys(), ["two", "Not now"]);
    await second.getByRole("button", { name: "Accept" }).click();
    await page.waitForTimeout(100);
    assert.deepEqual(await heard("two", "passkey"), [], "not before the person had time to read");
    await page.waitForTimeout(600);
    await second.getByRole("button", { name: "Accept" }).click();
    await soon("the yes with its passkey", () => homes.r2.answers.length === 1);
    assert.deepEqual(homes.r2.answers, [{ question: { number: 2, consent: { yes: true, step_up_token: "proof-two" } } }]);
    assert.deepEqual([await keys(), await name.inputValue(), homes.r1.answers.length], [["two", "Name"], "half a", 1]);
  },

  async "a question goes with its window, and Home's own one comes first"({ page, homes, one, two, both, front, heard, keys }) {
    await both();
    await page.evaluate(() => { window.passkeyWaits = true; });
    for (const run of ["r1", "r2"]) {
      homes[run].question({ number: 4, title: "Delete it?", text: "For good.", yes: "Delete", danger: true, passkey: { operation: "inbox.approve", request: { id: run } } });
    }
    const [first, second] = [one, two].map((at) => at.locator("dialog", { hasText: "Delete it?" }));
    await first.getByRole("button", { name: "Delete with passkey" }).click();
    await soon("the passkey is asked for", async () => (await heard("one", "passkey")).length === 1);
    await page.evaluate(() => { screens.one.dispose(); });
    await soon("nobody asks for it any more", async () => (await heard("one", "passkey over")).length === 1);
    assert.deepEqual(homes.r1.answers, [], "a window that is gone answers nothing");
    await front("two");
    await second.waitFor();
    // Home asks something over all windows. Escape is for Home then.
    await page.evaluate(() => {
      window.covered = true;
      const before = document.activeElement;
      const sheet = Object.assign(document.createElement("dialog"), { id: "home-sheet", textContent: "Home asks" });
      document.body.append(sheet);
      sheet.showModal();
      sheet.addEventListener("close", () => { window.covered = false; sheet.remove(); before.focus({ preventScroll: true }); });
    });
    await page.keyboard.press("Escape");
    await soon("Home's own question", async () => await page.locator("#home-sheet").count() === 0);
    assert.equal(await second.isVisible(), true, "the one below still stands");
    assert.deepEqual(await keys(), ["two", "Cancel"], "Home gives the keyboard back to the very button");
    // The same with a sheet of Home that is no dialog of the browser, and with a press beside it.
    await page.evaluate(() => {
      window.covered = true;
      const before = document.activeElement;
      const prompt = Object.assign(document.createElement("div"), { id: "home-prompt", innerHTML: "<button>OK</button>" });
      document.body.append(prompt);
      prompt.firstChild.focus();
      prompt.firstChild.blur();
      prompt.addEventListener("click", () => { window.covered = false; prompt.remove(); before.focus({ preventScroll: true }); });
    });
    await page.keyboard.press("Escape");
    await page.waitForTimeout(100);
    assert.deepEqual(homes.r2.answers, [], "a key without a place is not for the window below");
    await page.evaluate(() => document.querySelector("#home-prompt").click());
    assert.deepEqual(await keys(), ["two", "Cancel"]);
    await page.keyboard.press("Escape");
    await soon("now this one", () => homes.r2.answers.length === 1);
    assert.deepEqual(homes.r2.answers, [{ question: { number: 4 } }]);
  },

  async "a file goes where the person said, and replaces no other one"({ page, errors, homes, one, both, front, keys }) {
    await both();
    const file = { save: 3, name: "note.txt", media_type: "text/plain", size: 1200 };
    const taken = "There is a file with this name.";
    const box = one.getByRole("dialog", { name: "Save to your Library" });
    const name = box.getByRole("textbox", { name: "Name" });
    const go = (label) => box.getByRole("button", { name: label, exact: true });
    const has = async () => (await box.textContent()).includes(taken);
    const answers = homes.r1.answers;
    // The list of files comes late. What the person writes meanwhile stays.
    let free;
    broken.browse = new Promise((resolve) => { free = resolve; });
    homes.r1.notice({ place: file });
    await soon("the name has the keyboard", async () => (await keys())[1] === "Name");
    await page.keyboard.type("mine");
    broken.browse = null;
    free();
    await page.waitForTimeout(200);
    await page.keyboard.type("2");
    assert.equal(await name.inputValue(), "mine2.txt");
    // The keyboard is in the list at once when its button is gone.
    await go("Library").click();
    assert.equal((await keys())[1], "Files");
    await go("Save").click();
    await soon("the first place", () => answers.length === 1);
    assert.deepEqual(answers[0], { place: { save: 3, place: { folder: "", name: "mine2.txt", replace: false } } });
    // A file of this name lies in that very folder, and only there.
    homes.r1.notice({ place: { ...file, problem: taken } });
    await go("Replace").waitFor();
    assert.deepEqual([await name.inputValue(), await has(), await go("Library").getAttribute("aria-current")], ["mine2.txt", true, "location"]);
    await name.fill("mine3.txt");
    assert.deepEqual([await go("Save").count(), await has()], [1, false], "another name replaces nothing");
    await name.fill("mine2.txt");
    assert.deepEqual([await go("Replace").count(), await has()], [1, true]);
    await box.locator(".s-browse-entry", { hasText: "Documents" }).click();
    assert.deepEqual([await go("Save").count(), await has()], [1, false], "and so does another folder");
    await go("Library").click();
    await go("Replace").click();
    await soon("the second place", () => answers.length === 2);
    assert.deepEqual(answers[1], { place: { save: 3, place: { folder: "", name: "mine2.txt", replace: true } } });
    // What Home refuses is asked again, as the person wrote it.
    broken.answers = ["refused"];
    homes.r1.notice({ place: { ...file, save: 4 } });
    await name.fill("kept.txt");
    await go("Save").click();
    await soon("why it did not work", async () => /this folder is not there/.test(await box.textContent()));
    assert.deepEqual([await name.inputValue(), await go("Save").count()], ["kept.txt", 1]);
    await go("Save").click();
    await soon("the third place", () => answers.length === 3);
    assert.deepEqual(answers[2], { place: { save: 4, place: { folder: "Documents", name: "kept.txt", replace: false } } });
    // A page that began again knows no place. It does not offer to replace one.
    homes.r1.notice({ place: { ...file, save: 5, problem: taken } });
    await soon("the problem", has);
    assert.equal(await go("Replace").count(), 0);
    await go("Cancel").click();
    await soon("the no", () => answers.length === 4);
    // The folder has one name in the Library, whatever language Home speaks.
    await page.evaluate(() => elastosWords.set("de"));
    homes.r1.notice({ place: { ...file, save: 6 } });
    await one.locator(".s-browse-path [aria-current]", { hasText: "Documents" }).waitFor();
    await page.keyboard.press("Escape");
    await soon("the last no", () => answers.length === 5);
    // The browser writes down the one that Home refused here.
    assert.ok(errors.length === 1 && /status of 400/.test(errors[0]), errors.join("\n"));
    errors.length = 0;
    await page.evaluate(() => elastosWords.set("en"));
    await front("one");
  },

  async "an answer reaches Home once, also when the line breaks"({ page, errors, homes, one, two, both, front }) {
    await both();
    const ask = (number) => homes.r1.question({ number, title: "Delete it?", text: "For good.", yes: "Delete", danger: true, passkey: null });
    const box = one.getByRole("dialog", { name: "Delete it?" });
    const said = () => one.locator(".s-window > [role=status]").textContent();
    // The first breaks before Home has the answer, the second behind it.
    for (const [at, breaks] of ["before", "behind"].entries()) {
      broken.answers = [breaks];
      ask(at + 1);
      await box.getByRole("button", { name: "Delete" }).click();
      await soon(`the answer that broke ${breaks} it`, () => broken.answers.length === 0 && homes.r1.answers.length === at + 1);
      assert.deepEqual(homes.r1.answers[at], { question: { number: at + 1, consent: { yes: true } } });
      await soon("no second try is on its way", () => broken.known.size === 0);
      await page.waitForTimeout(300);
      assert.equal(await said(), "", "nothing went wrong for the person");
    }
    // One browser writes down each line that broke here.
    assert.ok(errors.length <= 2 && errors.every((error) => /connection was lost|Connection terminated unexpectedly|ERR_EMPTY_RESPONSE/.test(error)), errors.join("\n"));
    errors.length = 0;
    await front("two");
    await two.getByRole("heading", { name: "Two" }).waitFor();
  },

  async "what a window asks of Home is answered once, in that window"({ page, homes, one, two, front, heard }) {
    const own = (name) => [...kit(name), element("copy", "button", button("Copy the id", { copies: "id-1" })), text("draft")];
    homes.r1.present(own("One"));
    homes.r1.openWindow(1, "Second", kit("One, second"));
    await page.evaluate(() => {
      window.copied = [];
      const copy = document.execCommand.bind(document);
      document.execCommand = (...what) => { const field = holds(); window.copied.push(field.value.slice(field.selectionStart, field.selectionEnd)); return copy(...what); };
      openThrough("one", { app: "kit", run: "r1", window: 0 });
      openThrough("two", { app: "kit", run: "r1", window: 1 });
    });
    await front("one");
    await one.getByRole("button", { name: "Copy the id" }).click();
    await soon("it is copied", async () => /Copied/.test(await one.locator(".s-window > [role=status]").textContent()));
    assert.deepEqual(await page.evaluate(() => window.copied), ["id-1"]);
    // A file for the second window comes from the second window, and once.
    const files = [];
    page.on("download", (file) => files.push(file.suggestedFilename()));
    homes.r1.saves.set(5, { bytes: Buffer.from("hello"), lose: 0 });
    homes.r1.notice({ download: { save: 5, name: "a.txt", media_type: "text/plain", size: 5 } }, 1);
    await soon("the file", () => files.length === 1);
    await soon("the app hears that it is there", () => !homes.r1.saves.has(5));
    // A place for a save: one window asks, one answer goes back.
    homes.r1.notice({ place: { save: 6, name: "note.txt", media_type: "text/plain", size: 9, problem: "" } }, 0);
    const place = one.getByRole("dialog", { name: "Save to your Library" });
    await place.waitFor();
    assert.equal(await two.locator("dialog").count(), 0);
    await place.getByRole("button", { name: "Cancel" }).click();
    await soon("the no", () => homes.r1.answers.length === 1);
    assert.deepEqual(homes.r1.answers, [{ place: { save: 6 } }]);
    // The launch ends for both windows. Home makes one new one, and all goes on.
    const draft = one.locator("textarea.s-editor-area");
    await draft.fill("half a");
    await page.evaluate(() => { window.nextToken = "t2"; });
    homes.r1.tokens = new Set(["t2"]);
    homes.r1.newer();
    await soon("a new launch", async () => (await heard("home", "renew")).length === 1);
    homes.r1.change("title", { spans: words("One goes on") });
    homes.r1.openWindow(1, "Second", kit("Second goes on"));
    await one.getByRole("heading", { name: "One goes on" }).waitFor();
    await two.locator("h1", { hasText: "Second goes on" }).waitFor({ state: "attached" });
    await draft.press("End");
    await page.keyboard.type(" word");
    await soon("the words arrive with it", () => homes.r1.texts.get("draft").text === "half a word");
    assert.equal((await heard("home", "renew")).length, 1);
    assert.deepEqual([files, await page.evaluate(() => frames.length)], [["a.txt"], 0]);
    // The app asks for more: Home hears what is on its list, once.
    homes.r1.notice({ open_app: { app: "notes", start: null } }, 1);
    await soon("another app", async () => (await heard("home", "open_app")).length === 1);
    assert.deepEqual((await heard("home", "open_app"))[0], [1, { app: "notes", query: {} }]);
  },

  async "a menu and a long choice stand over their own window"({ page, homes, one, two, both, front, keys, within }) {
    await both();
    await front("two");
    const more = two.getByRole("button", { name: "More" });
    await more.click();
    const menu = page.getByRole("menu", { name: "More" });
    await menu.waitFor();
    assert.equal(await two.getByRole("menu").count(), 1);
    await within(menu, "two");
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("ArrowRight");
    await page.getByRole("menuitem", { name: "Ann" }).waitFor();
    await within(page.getByRole("menu", { name: "Move to…" }), "two");
    await page.keyboard.press("Enter");
    await soon("the app of this window", () => homes.r2.of("pressed").includes("to-ann"));
    assert.deepEqual(await keys(), ["two", "More"], "the keyboard is back");
    assert.deepEqual(homes.r1.of("pressed"), []);
    // One in each window: opening the second one closes nothing but itself.
    await more.press("Enter");
    await menu.waitFor();
    await page.evaluate(() => tree("one").querySelector("[data-id=more]").focus());
    await front("one");
    await one.getByRole("button", { name: "Save" }).click();
    assert.equal(await page.getByRole("menu", { includeHidden: true }).count(), 0, "a press beside a menu closes it");
    await one.getByRole("combobox", { name: /Country/ }).click();
    const list = one.getByRole("listbox", { name: "Country" });
    await list.waitFor();
    await within(one.locator("dialog"), "one");
    await page.keyboard.type("7");
    await page.keyboard.press("Enter");
    await soon("the choice", () => homes.r1.of("chosen").some(([id, [key]]) => id === "country" && key === "c7"));
    assert.deepEqual(homes.r2.of("chosen"), []);
  },

  async "a dialog of one app stops neither the other one nor Home"({ page, homes, one, two, both, front, keys, phone, within }) {
    await both();
    const second = two.getByRole("textbox", { name: "Name" });
    await front("two");
    await second.click();
    await page.keyboard.type("half ");
    homes.r1.present([...kit("One"), ...dialog("ask", "Rename the file")]);
    const box = one.locator("dialog", { hasText: "Rename the file" });
    await box.waitFor({ state: "attached" });
    await page.keyboard.type("a word");
    assert.equal(await second.inputValue(), "half a word", "nobody takes the keyboard away");
    await two.getByRole("button", { name: "Save" }).click();
    await soon("the other app goes on", () => homes.r2.of("pressed").includes("save"));
    await page.locator("#home-button").click({ trial: true });
    assert.equal(await page.evaluate(() => document.querySelectorAll(":modal").length), 0, "nothing stands over Home");
    await front("one");
    assert.deepEqual(await keys(), ["one", "New name"], "its keyboard waited for the person");
    await within(box, "one");
    assert.equal(await stopped(one), true, "behind it nothing can be reached");
    assert.equal(await stopped(two), false);
    for (let at = 0; at < 7; at += 1) {
      await page.keyboard.press("Tab");
      assert.equal(await page.evaluate(() => document.activeElement.closest("#one") !== null && Boolean(holds().closest("dialog"))), true, "Tab stays inside");
    }
    // Home asks, and the app opens one more dialog after that.
    homes.r1.question({ number: 7, title: "Delete it?", text: "For good.", yes: "Delete", danger: true, passkey: null });
    const question = one.getByRole("dialog", { name: "Delete it?" });
    await question.waitFor();
    homes.r1.present([...kit("One"), ...dialog("ask", "Rename the file"), ...dialog("over", "Over Home")]);
    await one.locator("dialog", { hasText: "Over Home" }).waitFor({ state: "attached" });
    assert.equal(await question.evaluate((node) => {
      const { left, top, width, height } = node.getBoundingClientRect();
      return [[0.5, 0.1], [0.5, 0.5], [0.5, 0.9]].every(([x, y]) => node.contains(node.getRootNode().elementFromPoint(left + width * x, top + height * y)));
    }), true, "an app draws nothing over a question of Home");
    assert.equal(await page.evaluate(() => holds().closest("dialog").textContent.includes("Delete it?")), true);
    await page.keyboard.press("Escape");
    await soon("the no", () => homes.r1.answers.length === 1);
    assert.deepEqual(homes.r1.answers, [{ question: { number: 7 } }]);
    assert.deepEqual(homes.r1.of("left"), [], "Escape was for the question alone");
    await page.keyboard.press("Escape");
    await soon("the app's own dialog", () => homes.r1.of("left").join() === "over");
    homes.r1.present(kit("One"));
    await box.waitFor({ state: "detached" });
    assert.equal(await stopped(one), false);
    assert.deepEqual(homes.r2.of("left"), []);
    if (phone) assert.equal(await second.isVisible(), false);
    // An app behind that copies something asks for a press, in its own window.
    await front("two");
    await second.focus();
    homes.r1.notice({ copy: "id-9" });
    await one.locator("dialog", { hasText: "id-9" }).waitFor({ state: "attached" });
    assert.deepEqual(await keys(), ["two", "Name"], "the keyboard stays where the person writes");
    await front("one");
    await one.getByRole("dialog", { name: "Copy this" }).getByRole("button", { name: "Cancel" }).click();
    await front("two");
    assert.deepEqual([await second.inputValue(), await keys()], ["half a word", ["two", "Name"]]);
  },

  async "short words stand in the window they are about"({ homes, one, two, both, front, within }) {
    await both();
    homes.r1.refuse = (what) => what.pressed === "save" ? { why: "unavailable", said: "The app is busy. Try again." } : null;
    await front("one");
    await one.getByRole("button", { name: "Save" }).click();
    const said = one.locator(".s-window > [role=status]");
    await soon("the reason", async () => /busy/.test(await said.textContent()));
    await within(said, "one");
    assert.equal(await two.locator(".s-window > [role=status]").textContent(), "");
    // The first app is over. The second one does not notice.
    homes.r1.stopped = true;
    homes.r1.newer();
    const again = one.getByRole("button", { name: "Open again" });
    await again.waitFor();
    await within(again, "one");
    assert.deepEqual([await stopped(one), await stopped(two)], [true, false]);
    await front("two");
    await two.getByRole("button", { name: "Save" }).click();
    await soon("the other one", () => homes.r2.of("pressed").includes("save"));
    assert.equal(await two.getByText("This app has stopped.").count(), 0);
  },

  async "a full desktop asks one question, and answers a press at once"({ page, homes, one, front }) {
    const runs = Array.from({ length: 72 }, (_, at) => `f${at}`);
    for (const run of runs) {
      homes[run] = createHome();
      homes[run].present(kit(run));
    }
    await page.evaluate((runs) => {
      for (const [at, run] of runs.entries()) {
        const place = Object.assign(document.createElement("div"), { id: run, className: "place", hidden: at > 0 });
        document.body.append(place);
        openScreen(run, { app: "kit", run, window: 0 });
      }
      for (const run of runs) screens[run].setActive(run === "f0");
    }, runs);
    const heading = (run) => page.evaluate((run) => tree(run).querySelector("h1")?.textContent, run);
    await soon("all are drawn", async () => (await Promise.all(runs.map(heading))).every((name, at) => name === runs[at]), 30_000);
    await page.waitForTimeout(1_500);
    const asked = served.current.asksForNews;
    await page.waitForTimeout(3_000);
    const quiet = served.current.asksForNews - asked;
    assert.ok(asked > 0 && quiet <= 3, `${quiet} questions in three seconds in which nothing happens`);
    for (const run of runs) homes[run].present(kit(`${run} anew`));
    const pressed = Date.now();
    await page.evaluate(() => tree("f0").querySelector("[data-id=save]").click());
    await soon("the press", () => homes.f0.of("pressed").includes("save"));
    assert.ok(Date.now() - pressed < 1_000, `the press took ${Date.now() - pressed} ms`);
    await soon("each has its news", async () => (await Promise.all(runs.map(heading))).every((name, at) => name === `${runs[at]} anew`), 20_000);
    await page.evaluate((runs) => { for (const run of runs) screens[run].dispose(); }, runs);
    await soon("nothing is left", () => runs.every((run) => homes[run].waiting.size === 0));
    await page.evaluate(() => openScreen("one", { app: "kit", run: "r1", window: 0 }));
    await front("one");
    await one.getByRole("heading", { name: "One" }).waitFor();
  },

  async "a window that closes leaves nothing behind, fifty times"({ page, homes, one, two }) {
    for (const [run, name] of [["r1", "One"], ["r2", "Two"]]) homes[run].present(busy(name));
    await page.evaluate(() => {
      openScreen("two", { app: "kit", run: "r2", window: 0 });
      front("two");
    });
    await two.locator(".s-image img").waitFor();
    await two.getByRole("textbox", { name: "Name" }).fill("stays");
    await soon("it has what it needs", async () => (await page.evaluate(() => underWay())).reads <= 2);
    const before = await page.evaluate(() => underWay());
    late.run = "r1";
    const after = await page.evaluate(async () => {
      const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
      for (let turn = 0; turn < 50; turn += 1) {
        openScreen("one", { app: "kit", run: "r1", window: 0 });
        // At once, while the first look waits, and with everything on the screen.
        await wait([0, 30, 180][turn % 3]);
        if (turn % 3 === 2) front("one");
        screens.one.dispose();
      }
      return document.querySelector("#one").childElementCount;
    });
    assert.equal(after, 0);
    const counted = ({ listeners, timers, pictures }) => ({ listeners, timers, pictures });
    await soon("nothing is under way that was not before", async () => {
      const now = await page.evaluate(() => underWay());
      assert.deepEqual([counted(now), now.reads <= 2], [counted(before), true]);
      return true;
    });
    // A look goes on for five seconds when nobody ends it.
    await page.evaluate(() => { openScreen("one", { app: "kit", run: "r1", window: 0 }); front("one"); });
    await one.getByRole("option", { name: /File 1,/ }).waitFor();
    await page.waitForTimeout(400);
    await soon("a look waits at Home", () => homes.r1.waiting.size === 1);
    await page.evaluate(() => { screens.one.dispose(); });
    await soon("no look of it waits at Home", () => homes.r1.waiting.size === 0, 2_000);
    // The first answer that a new window gets is the one that it asked for.
    const slow = page.evaluate(() => { openScreen("one", { app: "kit", run: "r1", window: 0 }); screens.one.dispose(); });
    homes.r1.present(kit("One, later"));
    await slow;
    late.run = "";
    await page.evaluate(() => { openScreen("one", { app: "kit", run: "r1", window: 0 }); front("one"); });
    await one.getByRole("heading", { name: "One, later" }).waitFor();
    assert.equal(await one.locator("h1").count(), 1);
    await page.evaluate(() => front("two"));
    assert.equal(await two.getByRole("textbox", { name: "Name" }).inputValue(), "stays");
  },
};

/** A page that stands still ends its step, and says what was under way. */
async function inTime(run, { page, homes }) {
  let timer;
  const late = new Promise((_, reject) => {
    timer = setTimeout(async () => {
      const answers = await Promise.race([page.evaluate(() => JSON.stringify(underWay())).catch(String),
        new Promise((resolve) => setTimeout(resolve, 2_000, "the page does not answer"))]);
      reject(new Error(`it stands still: ${answers}, ${homes.r1.waiting.size} and ${homes.r2.waiting.size} looks wait`));
    }, 90_000);
  });
  await Promise.race([run, late]).finally(() => clearTimeout(timer));
}

const playwright = await importProductSmokePlaywright();
const engines = (process.env.APP_SCREEN_ENGINES || "chromium,webkit").split(",");
// What this run asks for takes its time.
const late = { run: "" };
// What a person does in this run does not reach Home.
const broken = { run: "", looks: "", browse: null, answers: [], known: new Set() };
// The answers to a picture, one after the other. Each waits for its `go`.
const pictures = [];
function picturesOf(run, name, what) {
  const picture = { run, name, what, asked: false, breaks: false };
  picture.gone = new Promise((resolve) => { picture.go = resolve; });
  pictures.push(picture);
  return picture;
}
/** Moving pictures with sound: a new line begins with the whole picture. */
const films = {
  on: false, colour: "green", once: "", open: new Set(),
  lines: (run) => [...films.open].filter((line) => line.run === run).length,
  break: (run) => { for (const line of films.open) if (line.run === run) line.response.destroy(); },
  play(run, response) {
    const line = { run, response };
    films.open.add(line);
    response.writeHead(200, { "content-type": "application/octet-stream", "cache-control": "no-store" });
    const send = (message) => {
      const length = Buffer.alloc(4);
      length.writeUInt32BE(message.length);
      response.write(Buffer.concat([length, message]));
    };
    const picture = () => {
      const all = Buffer.alloc(10 + 16);
      all.set([1, 1, 0, 0, 0, 0, 0, 4, 0, 2]);
      for (let at = 0; at < 8; at += 1) all.writeUInt16LE({ green: 0x07e0, blue: 0x001f }[films.colour], 10 + at * 2);
      return all;
    };
    // Sound for 30 ms: one channel, 8,000 samples a second.
    const sound = Buffer.alloc(6 + 480);
    sound.set([2, 1]);
    sound.writeUInt32BE(8_000, 2);
    // One of these alone, or one after the other with their sound.
    if (films.once === "png") send(Buffer.concat([Buffer.from([1, 4, 0, 0, 0, 0, 0, 1, 0, 1]), Buffer.from(COLOURS.red, "base64")]));
    else send(picture());
    const timer = films.once ? 0 : setInterval(() => { send(picture()); send(sound); }, 30);
    response.on("close", () => { clearInterval(timer); films.open.delete(line); });
  },
};
const COLOURS = {
  red: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==",
  green: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M/wHwAEBgIApD5fRAAAAABJRU5ErkJggg==",
};
const served = await serve(async ({ url, send, request, response, bodyOf }) => {
  if (url.pathname.endsWith("/browse")) await broken.browse;
  // Home takes an answer once, and knows nothing of that question afterwards.
  if (url.pathname.endsWith("/answer") && (broken.answers.length > 0 || broken.known.size > 0)) {
    const said = await bodyOf(request);
    const breaks = broken.answers.shift();
    const home = served.current.runs[url.searchParams.get("run")];
    if (breaks === "refused") {
      send(400, { why: "invalid", said: "this folder is not there" });
    } else if (broken.known.delete(String(said))) {
      if (home.answers.some((answer) => JSON.stringify(answer) === String(said))) send(404, { why: "not_found", said: "this question has ended" });
      else {
        home.answers.push(JSON.parse(said));
        send(200, {});
      }
    } else {
      if (breaks === "behind") home.answers.push(JSON.parse(said));
      broken.known.add(String(said));
      response.destroy();
    }
    return true;
  }
  if (films.on && url.pathname.endsWith("/media")) {
    films.play(url.searchParams.get("run"), response);
    return true;
  }
  if (broken.run && url.pathname.endsWith("/say") && url.searchParams.get("run") === broken.run) {
    send(503, { why: "unavailable" });
    return true;
  }
  if (broken.looks && url.pathname.endsWith("/view") && url.searchParams.get("run") === broken.looks) {
    send(503, { why: "unavailable" });
    return true;
  }
  const at = pictures.findIndex((one) => url.pathname.endsWith("/picture") && one.run === url.searchParams.get("run") && one.name === url.searchParams.get("own"));
  if (at >= 0) {
    const [picture] = pictures.splice(at, 1);
    picture.asked = true;
    await picture.gone;
    if (picture.breaks) send(503, { why: "unavailable" });
    else if (picture.what === "page") send(200, "<script>alert(1)</script>", "text/html");
    else send(200, Buffer.from(COLOURS[picture.what], "base64"), "image/png");
    return true;
  }
  if (late.run && url.searchParams.get("run") === late.run) await new Promise((resolve) => setTimeout(resolve, 60));
  if (url.pathname === "/") {
    send(200, PAGE, "text/html; charset=utf-8");
    return true;
  }
  // The letters of Home come when they are quick enough. Here they always do, or
  // two pages would be measured with two kinds of letters.
  if (url.pathname === "/apps/home/elastos-ui.css") {
    const style = await readFile(new URL("elastos-ui.css", HOME), "utf8");
    send(200, style.replace("font-display: optional", "font-display: block"), TYPES.css);
    return true;
  }
  if (!url.pathname.startsWith("/apps/home/")) return false;
  const body = await readFile(new URL(url.pathname.slice("/apps/home/".length), HOME)).catch(() => null);
  send(body ? 200 : 404, body || "", TYPES[url.pathname.split(".").at(-1)] || "application/octet-stream");
  return true;
});
const shots = process.env.APP_SCREEN_SHOTS;
const only = process.env.APP_SCREEN_ONLY;
let failed = 0;
try {
  for (const name of engines) {
    const engine = await playwright[name].launch(name === "chromium" ? productSmokeLaunchOptions() : { headless: true })
      .catch((error) => { console.log(`not ok ${name}: it does not start here: ${error.message.split("\n")[0]}`); });
    if (!engine) {
      failed += 1;
      continue;
    }
    try {
      for (const [size, about] of Object.entries({
        desk: { viewport: { width: 1440, height: 900 } },
        phone: { viewport: { width: 390, height: 844 }, hasTouch: true, ...(name === "chromium" ? { isMobile: true } : {}) },
      })) {
        for (const [what, run] of Object.entries(STEPS)) {
          if (only && !what.includes(only)) continue;
          Object.assign(films, { on: false, colour: "green", once: "" });
          Object.assign(broken, { run: "", looks: "", browse: null, answers: [], known: new Set() });
          const desk = await open(engine, served, about);
          try {
            await inTime(run(desk), desk);
            assert.deepEqual(desk.errors, [], "no error on the page");
            console.log(`ok ${name}, ${size}: ${what}`);
          } catch (error) {
            failed += 1;
            console.log(`not ok ${name}, ${size}: ${what}\n${error.stack}\n${desk.errors.join("\n")}`);
          }
          if (shots) await desk.page.screenshot({ path: join(shots, `two-${name}-${size}-${what.replace(/\W+/g, "-").slice(0, 40)}.png`) });
          await desk.context.close();
        }
      }
    } finally {
      await engine.close();
    }
  }
} finally {
  served.server.closeAllConnections();
  served.server.close();
}
console.log(failed === 0 ? "home-two-screens-smoke: PASS" : `home-two-screens-smoke: ${failed} FAILED`);
process.exitCode = failed === 0 ? 0 : 1;
