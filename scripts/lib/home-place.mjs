// Where an installed Home draws its desktop, and what stands in its windows. Home draws both in its own page. A Home of
// before the update has a frame around each of them. The tests with real clicks find both forms with this file, so they
// say what a person does and not where it is drawn.
import assert from "node:assert/strict";

const WAIT = { timeout: 60000 };
/** What stands in a window, a panel or the room of the Assistant: the part that Home draws, or a frame. */
export const CONTENT = ".window-frame";

/** The desktop that this person sees: Home's own page, or the frame that an older Home has for it. */
export async function desktopOf(page, wait = WAIT) {
  await page.locator("#home-desktop, #active-shell-frame").first().waitFor({ state: "visible", ...wait });
  const frame = page.locator("#active-shell-frame");
  return await frame.count() ? (await frame.elementHandle(wait)).contentFrame() : page.mainFrame();
}

/** Whether this is the desktop whose view is a sealed app. Its buttons have names (`data-id`). */
export const isSealedDesktop = (desktop) => !desktop.parentFrame() || desktop.url().includes("/desk.html");

let marks = 0;

/** What Home draws in one window, held as the page of an app is: it finds and reads only what is in there. Like that
    page it is over when the window shows something else. */
class Drawn {
  /** `kind`: "screen" for an app, "settings" for Home's own page for System. `mark` is the same for the same window. */
  constructor(page, place, kind, mark, route) {
    Object.assign(this, { place, kind, mark, route, page: () => page });
    for (const by of ["getByRole", "getByText", "getByLabel", "getByTitle", "getByPlaceholder", "isVisible"]) {
      this[by] = (...asked) => place[by](...asked);
    }
  }

  waitForTimeout(ms) { return this.page().waitForTimeout(ms); }

  // What stands there is in a tree of its own, whose words a browser does not count to the place that holds it.
  innerText() {
    return this.place.evaluate((node) => [...node.firstElementChild?.shadowRoot?.children || [node]]
      .map((part) => (/^(STYLE|LINK|SCRIPT)$/.test(part.tagName) ? "" : part.innerText || "")).filter(Boolean).join("\n"));
  }

  locator(selector, options) {
    if (selector !== "body") return this.place.locator(selector, options);
    return Object.assign(Object.create(this.place), { innerText: () => this.innerText() });
  }

  /** Runs `act` as in a page of its own: its document is what stands in this window, its address the one of the launch,
      and what it notes on `window` stays until this window goes. */
  evaluate(act, given) {
    return this.page().evaluate(`(() => {
      const place = document.querySelector(${JSON.stringify(`${CONTENT}[data-seen="${this.mark}"]`)});
      const root = place?.firstElementChild?.shadowRoot;
      if (!root) throw new Error("nothing stands in this window any more");
      const page = document, real = window;
      const notes = place.notesOfTests ||= {};
      const seen = {
        querySelector: (what) => root.querySelector(what), querySelectorAll: (what) => root.querySelectorAll(what),
        getElementById: (id) => root.getElementById(id), createElement: (name) => page.createElement(name),
        body: root.querySelector("main, .s-screen") || place.firstElementChild, documentElement: page.documentElement,
        title: page.title, get activeElement() { return root.activeElement; }, get hidden() { return page.hidden; },
      };
      const view = new Proxy(notes, { get: (own, name) => {
        if (name in own) return own[name];
        const value = real[name];
        return typeof value === "function" && !/^[A-Z]/.test(value.name) ? value.bind(real) : value;
      } });
      return ((document, location, window) => (${act})(${given === undefined ? "" : JSON.stringify(given)}))(
        seen, new URL(place.dataset.route, real.location.href), view);
    })()`);
  }

  async waitForFunction(act, given, { timeout = WAIT.timeout } = {}) {
    for (const end = Date.now() + timeout; ;) {
      const value = await this.evaluate(act, given ?? undefined);
      if (value) return value;
      if (Date.now() > end) throw Object.assign(new Error(`not in ${timeout} ms: ${act}`), { name: "TimeoutError" });
      await new Promise((done) => setTimeout(done, 100));
    }
  }

  /** The address of the launch that this window was found with. */
  url() { return new URL(this.route, this.page().url()).href; }

  /** Whether something hangs over the side of its window. */
  fit() {
    return this.place.evaluate((node) => {
      const screen = node.firstElementChild?.shadowRoot?.querySelector(".s-screen") || node;
      return { scrollWidth: screen.scrollWidth, innerWidth: screen.clientWidth };
    });
  }
}

/** What stands in `holder`, one of the places of CONTENT. */
export async function contentOf(holder, wait = WAIT) {
  const node = await holder.elementHandle(wait);
  const frame = await node.contentFrame();
  if (!frame) {
    const [kind, mark, route] = await node.evaluate((node, next) => [node.dataset.frame, node.dataset.seen ||= next, node.dataset.route],
      String(marks += 1));
    assert(kind, "neither Home nor a page of an app draws in this window");
    // Home's own page is loaded into its window: a moment after Home's page has loaded, the window stands there empty.
    if (kind === "settings") await holder.page().waitForFunction((node) => Boolean(node.firstElementChild?.shadowRoot), node, wait);
    return new Drawn(holder.page(), holder.page().locator(`${CONTENT}[data-seen="${mark}"]`), kind, mark, route);
  }
  await frame.waitForURL((url) => url.protocol !== "about:", wait);
  return frame;
}

/** The window of System that Home's menu brings in front: the app. Home's own page for System can be open too, and stands
 * in front until the app comes. Every release brings that app: when it does not start, a walk says so and does not go on
 * in Home's own page, though Home offers that page to the person. */
export async function systemInFront(desktop, wait = WAIT) {
  const front = `section.window.window-active[data-target="system"] ${CONTENT}`;
  // The old menu opens an iframe directly. Today's menu starts the app even when its settings page is still visible.
  const app = desktop.locator(`${front}:not([data-frame="settings"]):visible`);
  await app.waitFor({ state: "visible", timeout: Math.min(wait.timeout, 10_000) });
  return contentOf(app, wait);
}

/** Where a locator for `has` begins: it is looked for inside another one, so it may not name the window again. */
export const inside = (content) => (content instanceof Drawn ? content.page() : content);

/** The run of the app that Home draws there. */
export async function runOf(content) {
  const route = content instanceof Drawn ? await content.place.getAttribute("data-route") : content.url();
  return new URL(route, "http://home").searchParams.get("run");
}

/** Whether the window shows something else by now, or is gone. */
export const isGone = async (content) => (content instanceof Drawn ? await content.place.count() === 0 : content.isDetached());

/** Whether this app asked Home for that, and not another window or page. */
export async function askedBy(content, request) {
  if (!(content instanceof Drawn)) return request.frame() === content;
  const { pathname, searchParams } = new URL(request.url());
  return request.frame() === content.page().mainFrame() && pathname.includes("/screen/")
    && searchParams.get("run") === await runOf(content);
}

/** Whether Home draws the app itself, with or without a frame around that. */
export const isDrawn = (content) => (content instanceof Drawn ? content.kind === "screen"
  : new URL(content.url()).pathname === "/apps/home/gui/screen.html");
/** The app that stands there. */
export const appIn = async (content) => (content instanceof Drawn
  ? content.place.evaluate((node) => node.closest("[data-target]")?.dataset.target ?? node.closest("[data-rail]")?.dataset.rail)
  : new URL(content.url()).searchParams.get("app"));
/** Whether this is Home's own page for System. */
export const isSettings = (content) => (content instanceof Drawn ? content.kind === "settings"
  : new URL(content.url()).pathname.startsWith("/apps/system/"));

/** The app that Home draws there has given it something to show. */
export async function shown(content, wait = WAIT) {
  await content.locator(content instanceof Drawn ? ".s-screen:not([aria-busy])" : 'html[data-screen="shown"]')
    .first().waitFor({ state: "attached", ...wait });
  return content;
}

export const isShown = async (content) => await content
  .locator(content instanceof Drawn ? ".s-screen:not([aria-busy])" : 'html[data-screen="shown"]').count() > 0;

/** The app that Home draws there has a phone's width by now. It gets it a moment after the page has its new size: until
    then its two halves stand beside each other, and what is pressed in one of them can go away for good. */
export async function narrow(content, wait = WAIT) {
  await content.locator(".s-compact").first().waitFor({ state: "attached", ...wait });
  return content;
}

/** How much of it lies outside its window: [to the side, below]. */
export const outside = (content) => content.locator(content instanceof Drawn ? ".s-screen" : "html").first()
  .evaluate((node) => [node.scrollWidth - node.clientWidth, node.scrollHeight - node.clientHeight]);

const PANELS = { assistant: "room", inbox: "inbox", wallet: "wallet" };
/** The screens of an app that Home draws in windows, in the panel beside them or in the room of the Assistant. */
export const screensOf = (desktop, app) => desktop.locator([`section.window[data-target="${app}"]`,
  ...Object.hasOwn(PANELS, app) ? [`[data-rail="${PANELS[app]}"][data-shown="true"]`] : []].map((place) => `${place} ${CONTENT}`).join(", "));

/** The first desktop asks what the person would like to do. Somebody who wants to look around first puts that away. */
export async function welcomeAway(desktop, wait = WAIT) {
  // The question comes with the first picture of the desktop, and the view that draws it can take many seconds to start.
  await desktop.locator('[data-id="bar.home"], #toolbar-home').first().waitFor({ state: "attached", ...wait }).catch(() => {});
  const later = desktop.locator('[data-id="wish.around"], #setup-sheet-close');
  await later.waitFor({ state: "visible", timeout: 5000 }).catch(() => {});
  if (!await later.isVisible()) return;
  await later.click(wait);
  await later.waitFor({ state: "hidden", ...wait });
}

/** The desktop once this person can use it, without its welcome. */
export async function readyDesktop(page, wait = WAIT) {
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed", null, wait);
  const desktop = await desktopOf(page, wait);
  await desktop.locator('body[data-home-status="ready"] #desktop').waitFor({ state: "visible", ...wait });
  await welcomeAway(desktop, wait);
  return desktop;
}

/** Presses the icon of an app: in the Dock when it is there, else on a phone's screen or among a desktop's apps. */
export async function pressIcon(desktop, target, wait = WAIT) {
  const named = (id) => desktop.locator(`[data-id="${id}"]`);
  // An open app fills a phone, and the Dock is tucked away behind its handle.
  if (await named("dock.handle").isVisible()) await named("dock.handle").click(wait);
  // The desktop stands a moment before it has heard which apps there are.
  await desktop.locator('[data-id="dock.assistant"], [data-id^="dock.app."], [data-id^="tile."]').first().waitFor({ state: "attached", ...wait });
  const pinned = named(target === "assistant" ? "dock.assistant" : `dock.app.${target}`);
  if (await pinned.count()) return pinned.click(wait);
  const tile = named(`tile.${target}`);
  if (await tile.count()) {
    const slot = tile.locator("..");
    if (await slot.evaluate((node) => node.inert)) await named(`page.${await slot.getAttribute("data-page")}`).click(wait);
    return tile.click(wait);
  }
  await named("dock.apps").click(wait);
  return named(`app.${target}`).click(wait);
}

/** The newest window of an app that Home draws, once it shows something. `press`: with its icon, unless it is there. */
export async function openScreen(desktop, app, { press = true, wait = WAIT } = {}) {
  const holder = screensOf(desktop, app).last();
  if (press && !await holder.isVisible()) await pressIcon(desktop, app, wait);
  await holder.waitFor({ state: "visible", ...wait });
  const content = await contentOf(holder, wait);
  assert(isDrawn(content), `Home does not draw ${app} itself`);
  return shown(content, wait);
}

/** The screen of a small app, which Home draws in a window of the desktop. */
export const smallScreen = (desktop, app) => desktop.locator(`section.window[data-target="${app}"] .desk-screen`).last();

/** Opens an app as another part of Home does, and gives Home's answer to its launch. */
export async function openTarget(page, target, query = {}, wait = WAIT) {
  const [answer] = await Promise.all([
    page.waitForResponse((one) => new URL(one.url()).pathname === "/api/apps/home/launch"
      && one.request().postDataJSON()?.target === target, wait),
    page.evaluate(([target, query]) => window.postMessage({ type: "home:open-target", target, query }, location.origin), [target, query]),
  ]);
  assert.equal(answer.status(), 200, `${target} opens`);
  return answer.json();
}

/** Closes each window of the desktop. */
export async function closeWindows(desktop, wait = WAIT) {
  const windows = desktop.locator("section.window").filter({ visible: true });
  for (const end = Date.now() + wait.timeout; await windows.count() > 0;) {
    assert(Date.now() < end, "a window of the desktop does not close");
    // Home takes no press on this button in the first moment of a window.
    await windows.last().locator('[data-action="close"]').click({ timeout: 2000 }).catch(() => {});
  }
}

/** The files that Library shows of one folder of this person, in a window that opens for it. */
export async function openFolder(page, desktop, folder, wait = WAIT) {
  const root = (await page.evaluate(async () => {
    const { fetchJson } = await import("/apps/home/shell-core.js?v=home-wallpaper-20261030b");
    return fetchJson("/api/apps/home/summary");
  })).browser_state.localhost_root;
  assert(root, "Home says where this person's files are");
  await page.evaluate((uri) => window.postMessage({ type: "home:open-target", target: "library", query: { uri } }, location.origin),
    `${root}/${folder}`);
  const files = desktop.locator('section.window[data-target="library"]')
    .getByRole("grid", { name: `Items in ${folder}`, exact: true }).filter({ visible: true }).last();
  await files.waitFor({ state: "visible", ...wait });
  return files;
}
export const fileIn = (files, name) => files.getByRole("gridcell", { name, exact: true });

/** The right that Home gave the app with this answer to its launch. */
export const launchToken = (launched) => launched.app_token
  || new URLSearchParams(new URL(launched.route, "http://home").hash.slice(1)).get("home_token");
