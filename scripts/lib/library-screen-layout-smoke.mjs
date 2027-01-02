// The Library layout smoke: the app's own screens in Home's own page for the larger screen, in a real browser, on a
// phone and on a desk, and what the page tells the app when a person uses them. The screens are screens.json of the
// app's tests, which hold them to what the app shows. A small Home of this file answers in place of the real one.
// scripts/library-screen-layout-smoke.mjs is the executable entry.
import { createServer } from "./stand-in.mjs";
import { mkdir, readFile } from "node:fs/promises";
import { extname, join, normalize, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
  productSmokeLaunchOptions, requireProductSmokePlaywright, runWithBrowserCrashRetry, SmokeAssertionError, watchBrowserDisconnect,
} from "../product-smoke-browser.mjs";
import { SCREEN_PAGE, screenPageFile } from "./screen-page.mjs";

const ROOT = resolve(fileURLToPath(new URL("../../", import.meta.url)));
const PAGES = join(ROOT, "capsules/home/browser");
const SCREENS = join(ROOT, "capsules/library/sealed/src/tests/screens.json");
const SHOTS = process.env.LIBRARY_SHOTS_DIR || "/tmp/library-screens";
const SIZES = [
  { label: "phone", width: 390, height: 844, phone: true },
  { label: "phone-sideways", width: 844, height: 390, phone: true },
  { label: "desk", width: 1280, height: 900, phone: false },
];
const TYPES = {
  ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".woff2": "font/woff2", ".svg": "image/svg+xml",
};
const PICTURE = join(ROOT, "capsules/library/sealed/icons/icon-128.png");
// Words that a person never meets in Library.
const HIDDEN = [/\bInternet\b/i, /\bnetwork\b/i, /\bCarrier\b/i, /\bDID\b/, /\bprovider\b/i, /\bruntime\b/i, /localhost:\/\//,
  /\bundefined\b|\bnull\b|\[object/];

function assert(condition, message, details) {
  if (!condition) throw new SmokeAssertionError(`${message}${details === undefined ? "" : `\n${JSON.stringify(details, null, 2)}`}`);
}

/** Runs of the app that stand still: each shows one kept screen, brings rows when the page asks, and notes the rest. */
async function startHome() {
  const screens = JSON.parse(await readFile(SCREENS, "utf8"));
  const said = [];
  const more = new Map();
  const server = createServer(async (request, response) => {
    const send = (status, body, type = "application/json") => {
      response.writeHead(status, { "content-type": type, "cache-control": "no-store" });
      response.end(Buffer.isBuffer(body) || typeof body === "string" ? body : JSON.stringify(body));
    };
    try {
      const url = new URL(request.url, "http://library.fixture");
      const alone = screenPageFile(url.pathname);
      if (alone) return send(200, await readFile(alone), TYPES[extname(alone)]);
      if (url.pathname.startsWith("/apps/home/")) {
        const name = normalize(url.pathname.slice("/apps/home/".length));
        if (name.startsWith("..")) return send(404, "");
        return send(200, await readFile(join(PAGES, name)), TYPES[extname(name)] || "application/octet-stream");
      }
      const part = url.pathname.match(/^\/api\/apps\/library\/screen\/([a-z]+)$/)?.[1];
      const run = url.searchParams.get("run");
      const kept = screens[run];
      if (!part || !kept) return send(404, {});
      if (part === "say") {
        const parts = [];
        for await (const one of request) parts.push(one);
        const says = JSON.parse(Buffer.concat(parts).toString());
        for (const { did } of says) {
          if (!did) continue;
          said.push(did.what);
          const [list, version, first, count] = did.what.rows_wanted || [];
          if (list) {
            const rows = Array.from({ length: count }, (_, at) => [first + at, rowAt(kept, list, first + at)]);
            more.get(run)?.push({ list, version, rows });
          }
        }
        return send(200, says.map(() => ({ ok: {} })));
      }
      if (part === "picture") return send(200, await readFile(PICTURE), "image/png");
      if (part === "browse") return send(200, { entries: [] });
      if (part !== "view") return send(404, {});
      const after = Number(url.searchParams.get("after"));
      if (after === 0) {
        more.set(run, []);
        return send(200, { revision: 1, notices: [], pictures: [], windows: [{
          id: 0, title: kept.title, width: "wide", order: kept.elements.map((it) => it.id), elements: kept.elements, rows: kept.rows, texts: textsOf(kept),
        }] });
      }
      // Something is new only when the page asked for rows.
      for (let tries = 0; tries < 400 && !more.get(run)?.length && !request.destroyed; tries += 1) {
        await new Promise((done) => { setTimeout(done, 50); });
      }
      const rows = {};
      for (const { list, version, rows: fresh } of more.get(run)?.splice(0) || []) {
        rows[list] ??= { version, rows: [] };
        rows[list].rows.push(...fresh);
      }
      return send(200, { revision: after + 1, notices: [], pictures: [], windows: [{ id: 0, elements: [], rows, texts: [] }] });
    } catch (error) {
      return send(500, String(error));
    }
  });
  await new Promise((done) => { server.listen(0, "127.0.0.1", done); });
  return { server, said, screens };
}

const textsOf = (kept) => kept.elements.filter((it) => it.body.editor)
  .map((it) => ({ id: it.id, revision: 1, text: "# Notes\nFirst line", marks: [] }));

/** A row like the first one, with its own number. */
function rowAt(kept, list, place) {
  const known = kept.rows[list].rows.find(([at]) => at === place);
  if (known) return known[1];
  const like = structuredClone(kept.rows[list].rows[0][1]);
  like.key = `more-${place}`;
  like.cells[0][0].text = `photo ${String(place).padStart(4, "0")}.png`;
  return like;
}

function measure() {
  const seen = (element) => element.checkVisibility({ visibilityProperty: true }) && element.getBoundingClientRect().width > 0;
  const inside = [document.querySelector("#screen"), document.querySelector("#screen-over")];
  const controls = inside.flatMap((root) => [...root.querySelectorAll("button, textarea, input, [role=switch], [role=tab]")]).filter(seen)
    .map((element) => (["radio", "checkbox"].includes(element.type) ? element.closest("label") || element : element));
  const nameOf = (element) => element.getAttribute("aria-label") || element.textContent.trim() || element.title
    || element.labels?.[0]?.textContent.trim() || element.getAttribute("aria-labelledby") || "";
  return {
    text: document.body.innerText,
    page: document.documentElement.scrollWidth - document.documentElement.clientWidth,
    controls: controls.map((element) => {
      const { left, right, width, height } = element.getBoundingClientRect();
      // What scrolls inside its own box may stand outside of it.
      const scrolls = Boolean(element.closest("[role=grid], [role=listbox], [role=toolbar], [role=list]"));
      return { name: nameOf(element).slice(0, 60), left, right, width, height, scrolls };
    }),
    fields: inside.flatMap((root) => [...root.querySelectorAll("input:not([type=radio], [type=checkbox]), textarea")]).filter(seen)
      .map((element) => parseFloat(getComputedStyle(element).fontSize)),
  };
}

async function open(page, port, screen) {
  await page.goto("about:blank");
  await page.goto(`http://127.0.0.1:${port}${SCREEN_PAGE}?app=library&title=Library&run=${screen}#home_token=t1`);
  await page.waitForFunction(() => document.querySelector("#screen")?.getAttribute("aria-busy") !== "true"
    && document.querySelector("#screen").childElementCount > 0);
  await page.evaluate(() => new Promise((done) => { requestAnimationFrame(() => requestAnimationFrame(done)); }));
  await page.evaluate(() => Promise.all(document.getAnimations().map((one) => one.finished.catch(() => {}))));
}

function assertFits(seen, { width, phone }, label) {
  assert(seen.page <= 0, `${label}: the page scrolls sideways by ${seen.page}`);
  assert(seen.controls.length > 0, `${label}: there is nothing to press`);
  for (const control of seen.controls) {
    assert(control.name !== "", `${label}: something to press has no name`, control);
    if (!control.scrolls) assert(control.left >= -1 && control.right <= width + 1, `${label}: ${control.name} leaves the screen`, control);
    if (phone) assert(control.width >= 40 && control.height >= 40, `${label}: ${control.name} is too small for a finger`, control);
  }
  if (phone) for (const size of seen.fields) assert(size >= 16, `${label}: a field has ${size}px text, so a phone zooms in`);
  for (const word of HIDDEN) assert(!word.test(seen.text), `${label} shows ${word}`, seen.text.slice(0, 2_000));
}

/** What a person does on a desk, and what the app hears of it. */
async function assertAnswers(page, port, said, screens) {
  const heard = async (wanted, label) => {
    for (let tries = 0; tries < 250; tries += 1) {
      const found = said.find((what) => wanted(what));
      if (found) return found;
      await page.waitForTimeout(20);
    }
    throw new SmokeAssertionError(`${label}: the app never heard it\n${JSON.stringify(said)}`);
  };
  const again = async (screen) => {
    await open(page, port, screen);
    said.length = 0;
  };
  const keyOf = (screen, list, name) => screens[screen].rows[list].rows.find(([, row]) => row.cells[0][0].text === name)[1].key;
  const row = (name) => page.getByRole("row", { name: new RegExp(`^${name}`) }).or(page.getByRole("option", { name: new RegExp(`^${name}`) })).first();

  await again("folder");
  await row("Letters").dblclick();
  const letters = keyOf("folder", "files", "Letters");
  await heard((what) => what.row_opened?.[1] === letters, "a double click");

  await again("folder");
  await row("Pictures").click();
  await heard((what) => (what.rows_chosen || what.row_opened)?.[0] === "places", "a click on a place");

  // The menu of a row, and one item of it.
  await again("chosen");
  await row("notes.md").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Delete" }).click();
  await heard((what) => what.row_pressed?.[2] === "i-trash", "Delete in the menu of a row");

  // The menu of a button, and the one below it.
  await again("folder");
  await page.getByRole("button", { name: "More" }).click();
  await page.getByRole("menuitem", { name: "Sort by" }).click();
  await page.getByRole("menuitem", { name: "Size" }).or(page.getByRole("menuitemcheckbox", { name: "Size" }))
    .or(page.getByRole("menuitemradio", { name: "Size" })).first().click();
  await heard((what) => what.pressed === "s-size", "Sort by, Size");

  // A file dragged onto a folder.
  await again("folder");
  await row("notes.md").dragTo(row("Album"));
  const album = keyOf("folder", "files", "Album");
  const dropped = await heard((what) => what.dropped_on, "a dropped row");
  assert(dropped.dropped_on[0] === "files" && dropped.dropped_on[1] === album, "it fell somewhere else", dropped);

  // The keyboard alone: into the list, down, and Enter.
  await again("folder");
  await page.getByRole("grid", { name: "Files" }).or(page.getByRole("grid")).first().focus();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await heard((what) => what.row_opened?.[0] === "files", "Enter on a row");

  // A new name, sent with Enter.
  await again("new-folder");
  const field = page.getByRole("textbox", { name: "Name" });
  assert((await page.getByRole("dialog").innerText()).includes("Something with this name is there already."), "the problem is not shown");
  await field.fill("Plans");
  await page.keyboard.press("Enter");
  const sent = await heard((what) => what.form_sent, "a sent name");
  assert(sent.form_sent[1][0].value.text === "Plans", "another name was sent", sent);

  await again("same-name");
  await page.getByRole("button", { name: "Keep both" }).click();
  await heard((what) => what.pressed === "d-both", "Keep both");
  await again("same-name");
  await page.keyboard.press("Escape");
  await heard((what) => what.left === "dialog", "Escape in a dialog");

  // Thousands of rows: the page asks for those that come into view.
  await again("many");
  const list = page.getByRole("grid").first();
  await list.hover();
  for (let turn = 0; turn < 40; turn += 1) await page.mouse.wheel(0, 2_000);
  const wanted = await heard((what) => what.rows_wanted?.[0] === "files" && what.rows_wanted[2] >= 400, "the rows further down");
  assert(wanted.rows_wanted[3] <= 200, "too many rows at once", wanted);
}

async function attempt({ port, said, screens, markCrashed }) {
  const browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
  let closing = false;
  const stopWatching = watchBrowserDisconnect(browser, markCrashed, () => closing);
  let drawn = 0;
  try {
    const page = await (await browser.newContext({ viewport: SIZES[2] })).newPage();
    page.on("crash", markCrashed);
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    const finger = await page.context().newCDPSession(page);
    await mkdir(SHOTS, { recursive: true });
    for (const size of SIZES) {
      await page.setViewportSize({ width: size.width, height: size.height });
      await finger.send("Emulation.setTouchEmulationEnabled", { enabled: size.phone });
      for (const screen of Object.keys(screens)) {
        await open(page, port, screen);
        await page.screenshot({ path: join(SHOTS, `${size.label}-${screen}.png`) });
        assertFits(await page.evaluate(measure), size, `Library ${screen} at ${size.label}`);
        drawn += 1;
      }
    }
    await finger.send("Emulation.setTouchEmulationEnabled", { enabled: false });
    await assertAnswers(page, port, said, screens);
    assert(errors.length === 0, "the page had errors", errors);
    return drawn;
  } finally {
    closing = true;
    stopWatching();
    await browser.close().catch(() => {});
  }
}

export async function main() {
  const { server, said, screens } = await startHome();
  assert(Object.keys(screens).length >= 15, "the kept screens are not there", Object.keys(screens));
  let drawn = 0;
  try {
    await runWithBrowserCrashRetry(async (markCrashed) => {
      said.length = 0;
      drawn = await attempt({ port: server.address().port, said, screens, markCrashed });
    });
  } finally {
    server.closeAllConnections?.();
    server.close();
  }
  return `PASS Library in Home's own page: ${drawn} screens on phone and desk, menus, dragging, keys, names and 5,000 rows; screenshots in ${SHOTS}`;
}
