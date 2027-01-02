// The People layout smoke: the app's own screens in Home's own page for the
// larger screen, in a real browser, with crash-retry, a wall-clock deadline and
// layout plus identity-leak assertions. The screens are tests/screens.json of
// the app, which its own tests keep equal to what it draws. A small Home of this
// file answers in place of the real one. scripts/people-screen-layout-smoke.mjs
// is the executable entry; the unit tests import runLayoutSmokeAttempt.
import { createServer } from "./stand-in.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright, armSmokeDeadline, parsePositiveMs, runWithBrowserCrashRetry, untilPageSays, watchBrowserDisconnect, SmokeAssertionError } from "../product-smoke-browser.mjs";
import { mkdir, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { rmSync } from "node:fs";
import { extname, join, normalize, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { SCREEN_PAGE, screenPageFile } from "./screen-page.mjs";

// Poll until the whole clipboard matches. A longer value can start with the invite.
export const copies = (page, text) => page.evaluate(async (wanted) => {
  for (let looks = 0; looks < 200; looks += 1) {
    if (await navigator.clipboard.readText() === wanted) return;
    await new Promise((again) => setTimeout(again, 50));
  }
  throw new Error("the clipboard never had what was copied");
}, text);

const repoRoot = resolve(fileURLToPath(new URL("../../", import.meta.url)));
// Loaded on first launch, not at import: importing this module (the unit
// tests do) must not require a Playwright installation.
function productSmokeChromium() {
  return requireProductSmokePlaywright().chromium;
}
const SHOTS_DIR = process.env.PEOPLE_SHOTS_DIR || "/tmp/people-pages-shots";
const SIZES = [
  { label: "phone", width: 390, height: 844, phone: true },
  { label: "phone-sideways", width: 844, height: 390, phone: true },
  { label: "desktop", width: 1280, height: 900, phone: false },
];
const PEOPLE_SCREENS = ["contacts", "contact", "remove", "block", "add-this-person", "public", "profile", "blocked", "first-run", "invite", "many"];
const SCREENS = "capsules/_next/people/tests/screens.json";
const PAGES = join(repoRoot, "capsules/home/browser");
const TYPES = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".woff2": "font/woff2" };
const PICTURE = "capsules/_next/people/tests/my-id.png";
const IN_THE_PICTURE = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";

function assert(condition, message, details = undefined) {
  if (!condition) {
    throw new SmokeAssertionError(`${message}${details ? `\n${JSON.stringify(details, null, 2)}` : ""}`);
  }
}

/** One run of the app that stands still: Home gives the kept screen once and notes what the person does. */
async function startServer() {
  const said = [];
  const trace = { screens: 0, pictures: 0, said };
  const bodyOf = async (request) => {
    const parts = [];
    for await (const part of request) parts.push(part);
    return Buffer.concat(parts).toString();
  };
  const server = createServer(async (request, response) => {
    const send = (status, body, type = "application/json") => {
      response.writeHead(status, { "content-type": type, "cache-control": "no-store" });
      response.end(Buffer.isBuffer(body) || typeof body === "string" ? body : JSON.stringify(body));
    };
    try {
      const url = new URL(request.url, "http://people.fixture");
      const part = url.pathname.match(/^\/api\/apps\/people\/screen\/([a-z]+)$/)?.[1];
      const alone = screenPageFile(url.pathname);
      if (alone) return send(200, await readFile(alone), TYPES[extname(alone)]);
      if (url.pathname.startsWith("/apps/home/")) {
        const name = normalize(url.pathname.slice("/apps/home/".length));
        if (name.startsWith("..")) return send(404, "");
        return send(200, await readFile(join(PAGES, name)), TYPES[extname(name)] || "application/octet-stream");
      }
      if (part === "say") {
        const says = JSON.parse(await bodyOf(request));
        said.push(...says.map((one) => one.did?.what).filter(Boolean));
        return send(200, says.map(() => ({ ok: {} })));
      }
      if (part === "picture") trace.pictures += 1;
      if (part === "picture") return send(200, await readFile(join(repoRoot, PICTURE)), "image/png");
      if (part !== "view") return send(404, "");
      if (Number(url.searchParams.get("after")) > 0) {
        // Nothing is new until the page is closed.
        await new Promise((done) => { const timer = setTimeout(done, 20_000); request.on("close", () => { clearTimeout(timer); done(); }); });
        return send(200, { revision: 1, windows: [{ id: 0, elements: [], rows: {}, texts: [] }], notices: [], pictures: [] });
      }
      const { elements, rows } = JSON.parse(await readFile(join(repoRoot, SCREENS), "utf8"))[url.searchParams.get("run")];
      return send(200, { revision: 1, notices: [], pictures: ["my-id"], windows: [{
        id: 0, title: "People", width: "wide", order: elements.map((it) => it.id), elements, rows, texts: [],
      }] });
    } catch (error) {
      return send(500, String(error));
    }
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  return { server, trace };
}

/** What a person meets in the window, measured in the page. */
function measure() {
  const window_ = document.querySelector("#screen");
  const seen = (element) => element.checkVisibility({ visibilityProperty: true }) && element.getBoundingClientRect().width > 0;
  const box = (element) => {
    const { left, top, right, bottom, width, height } = element.getBoundingClientRect();
    return { left, top, right, bottom, width, height };
  };
  const inside = [window_, document.querySelector("#screen-over")];
  const controls = inside.flatMap((root) => [...root.querySelectorAll("button, textarea, input, [role=switch], [role=tab]")]).filter(seen)
    // A radio button is pressed by its whole label.
    .map((element) => (["radio", "checkbox"].includes(element.type) ? element.closest("label") || element : element));
  const nameOf = (element) => element.getAttribute("aria-label") || element.textContent.trim() || element.title
    || element.labels?.[0]?.textContent.trim() || element.getAttribute("aria-labelledby") || "";
  return {
    text: document.body.innerText,
    page: document.documentElement.scrollWidth - document.documentElement.clientWidth,
    controls: controls.map((element) => [nameOf(element).slice(0, 60), box(element), element.outerHTML.slice(0, 200)]),
    fields: inside.flatMap((root) => [...root.querySelectorAll("input:not([type=radio], [type=checkbox]), textarea")]).filter(seen)
      .map((element) => parseFloat(getComputedStyle(element).fontSize)),
  };
}

async function openScreen(page, port, screen) {
  await page.goto("about:blank");
  await page.goto(`http://127.0.0.1:${port}${SCREEN_PAGE}?app=people&title=People&run=${screen}#home_token=t1`);
  await page.waitForFunction(() => document.querySelector("#screen")?.getAttribute("aria-busy") !== "true"
    && document.querySelector("#screen").childElementCount > 0);
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  // A sheet comes up from below. It is measured where it stays.
  await page.evaluate(() => Promise.all(document.getAnimations().map((one) => one.finished.catch(() => {}))));
  return page.evaluate(measure);
}

function assertFits(seen, { width, phone }, label) {
  assert(seen.page <= 0, `${label}: the page scrolls sideways by ${seen.page}`);
  assert(seen.controls.length > 0, `${label}: there is nothing to press`);
  for (const [name, { width: w, height: h, left, right }, html] of seen.controls) {
    assert(name !== "", `${label}: something to press has no name`, html);
    assert(left >= -1 && right <= width + 1, `${label}: ${name} leaves the screen`, { left, right });
    if (phone) assert(w >= 44 && h >= 44, `${label}: ${name} is ${w.toFixed(1)} by ${h.toFixed(1)}`);
  }
  if (phone) for (const size of seen.fields) assert(size >= 16, `${label}: a field has ${size}px text, so the phone zooms in`);
}

const LEAKS = [/\bdevice\b/i, /\bendpoint\b/i, /\bprovider\b/i, /\bdirect:/, /\bcontact:/, /\bundefined\b|\bnull\b|\[object/,
  /\bInternet\b/i, /\bnetwork\b/i, /\bCarrier\b/i, /\bDID\b/];

function assertNoIdentityLeak(screen, seen, label) {
  // Only the screens that are about an ID show one.
  const shown = screen === "add-this-person" ? seen.text.replace(/did:key:\w+/g, "") : seen.text;
  for (const leak of [...LEAKS, /did:key:/]) assert(!leak.test(shown), `${label} shows ${leak}`, seen.text);
}

async function assertAnswers(page, port, trace) {
  const { said } = trace;
  // That the window is seen is said when the page has come to it, also after the press.
  const answers = () => said.filter((what) => what !== "window_hidden" && !what.window_shown);
  const heard = async (count, of = answers) => {
    for (let tries = 0; tries < 100 && of().length < count; tries += 1) await page.waitForTimeout(20);
    return answers();
  };
  const again = async (screen) => {
    await openScreen(page, port, screen);
    await heard(1, () => said);
    said.length = 0;
  };
  // The question has the person's name. Its safe answer sends nothing but the way out.
  await again("remove");
  const dialog = page.getByRole("dialog");
  assert((await dialog.innerText()).includes("Remove Anna from People?"), "the question does not name the person");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  assert(JSON.stringify(await heard(1)) === JSON.stringify([{ left: "question" }]), "Cancel sent something else", said);
  await again("remove");
  await page.keyboard.press("Escape");
  assert(JSON.stringify(await heard(1)) === JSON.stringify([{ left: "question" }]), "Escape sent something else", said);
  await again("block");
  await dialog.getByRole("button", { name: "Block" }).click();
  assert(JSON.stringify(await heard(1)) === JSON.stringify([{ confirmed: "question" }]), "the yes sent something else", said);

  // The person's own ID is copied whole, by Home and not by the app.
  trace.pictures = 0;
  await again("profile");
  const saved = JSON.parse(await readFile(join(repoRoot, SCREENS), "utf8")).profile.elements
    .find(element => element.id === "me.id.copy").body.button.copies;
  assert(!((await page.locator("body").innerText()).includes(saved)), "Profile shows the ID before Copy ID");
  await page.getByRole("button", { name: "Copy ID", exact: true }).click();
  await copies(page, saved);
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  assert(copied === saved, "Copy ID copied something else");
  assert(await page.getByRole("img", { name: "Your ID as a square code that a friend can scan" }).isVisible(), "the ID has no picture");
  const drawn = await page.locator("#screen img").evaluate((image) => image.decode().then(() => [image.naturalWidth, image.naturalHeight]));
  assert(drawn[0] === 328 && drawn[1] === 328, "the browser cannot read the picture of the ID", drawn);
  assert(trace.pictures === 1, "a picture that is new with its screen is loaded once", trace.pictures);

  // The switch says what it is and sends what the person chose.
  await again("public");
  await page.getByRole("switch", { name: "Let people find me" }).click();
  assert(JSON.stringify(await heard(1)) === JSON.stringify([{ toggled: ["public.on", false] }]), "the switch sent something else", said);

  // The keyboard alone gets from the tabs into the list and opens somebody.
  await again("contacts");
  await page.getByRole("tab", { name: "People" }).focus();
  await page.keyboard.press("ArrowRight");
  assert((await heard(1)).some((what) => what.page_shown?.[1] === "page.public"), "an arrow does not change the tab", said);
}

// A phone sends the invite with its own sheet, and reads the square code of a
// friend with its camera. The app hears only what stands in its field then.
async function assertPhone(page, port, trace, finger) {
  const { said } = trace;
  const saved = JSON.parse(await readFile(join(repoRoot, SCREENS), "utf8")).invite.elements;
  const { copies: message } = saved.find((element) => element.id === "invite.copy").body.button;
  const scan = page.getByRole("button", { name: "Scan an invite" });
  await openScreen(page, port, "invite");
  await page.getByRole("button", { name: "Copy the invite" }).waitFor();
  await page.waitForTimeout(300);
  assert(await scan.count() === 0, "a computer has no camera to open");

  await page.setViewportSize(SIZES[0]);
  await finger.send("Emulation.setTouchEmulationEnabled", { enabled: true });
  await page.addInitScript(() => {
    window.shared = [];
    navigator.share = async (what) => {
      window.shared.push(what);
      if (window.refuses) throw Object.assign(new Error("no"), { name: window.refuses });
    };
  });
  await openScreen(page, port, "invite");
  const send = page.getByRole("button", { name: "Send invite" });
  await page.evaluate(() => navigator.clipboard.writeText("before"));
  const copy = page.getByRole("button", { name: "Copy the invite", exact: true });
  for (const refuses of ["", "AbortError", "NotAllowedError"]) {
    await page.evaluate((name) => { window.shared = []; window.refuses = name; }, refuses);
    await send.click();
    await page.waitForFunction(() => window.shared.length === 1);
    const shared = await page.evaluate(() => window.shared);
    assert(JSON.stringify(shared) === JSON.stringify([{ text: message }]), "another message was sent", shared);
    if (refuses === "NotAllowedError") await copy.waitFor();
    assert(await page.evaluate(() => navigator.clipboard.readText()) === "before", "sharing replaced the clipboard");
  }
  await copy.click();
  await untilPageSays("the clipboard has the invite", () => page.evaluate(async (text) => await navigator.clipboard.readText() === text, message));
  assert(await page.evaluate(() => window.shared.length) === 1, "Copy opened the share sheet again");

  const field = page.getByLabel("Their invite or their ID");
  const take = async (buffer) => {
    const camera = page.waitForEvent("filechooser");
    await scan.click();
    const chooser = await camera;
    assert(await chooser.element().getAttribute("capture") === "environment", "a phone opens its camera");
    await chooser.setFiles({ name: "photo.png", mimeType: "image/png", buffer });
  };
  await take(Buffer.from("no picture"));
  await page.getByText("Nothing could be read. Take the picture again with the whole square in it.").waitFor();
  assert(await field.inputValue() === "", "a picture without a code changed the field");
  said.length = 0;
  await take(await readFile(join(repoRoot, PICTURE)));
  await page.getByText("Scanned.", { exact: true }).waitFor();
  const read = await field.inputValue();
  assert(read === IN_THE_PICTURE, "the phone read something else", read);
  for (let tries = 0; tries < 100 && !said.some((what) => what.typed); tries += 1) await page.waitForTimeout(20);
  assert(said.some((what) => what.typed?.[1] === read), "the app did not hear what was scanned", said);
  assert(!said.some((what) => what.form_sent), "it was sent before the person said so", said);
  await page.locator("form button[type=submit]:focus").waitFor();
  await take(await readFile(join(repoRoot, PICTURE)));
  await page.getByText("Clear the invite field to scan again.").waitFor();
}

// The retry re-runs the whole journey, so per-attempt counters start from zero.
function resetTrace(trace) {
  trace.screens = 0;
  trace.said.length = 0;
}

function smokeDeadlineMs(env) {
  const named = env.PEOPLE_SMOKE_DEADLINE_MS;
  if (named === undefined || named.trim() === "") return null;
  return parsePositiveMs(named, "PEOPLE_SMOKE_DEADLINE_MS");
}

// One crash-retry attempt of the whole journey: create the profile, launch
// Chromium, run every page scenario and tear everything down. The launch
// sits inside the try, so a crash at launch — a case the retry logic exists
// for — cleans the profile up like any other failure instead of leaking one
// directory per attempt. `launchPersistentContext` is injectable so the unit
// tests can force a launch failure without a real Chromium.
export async function runLayoutSmokeAttempt({
  port,
  trace,
  markCrashed,
  active,
  launchPersistentContext = (profile, options) => productSmokeChromium().launchPersistentContext(profile, options),
}) {
  const profile = await mkdtemp(join(tmpdir(), "elastos-people-layout-"));
  active.profile = profile;
  let context;
  // Chromium fires 'disconnected' for the smoke's own teardown close too;
  // only an unplanned disconnect marks the attempt as crashed.
  let closing = false;
  let stopWatchingDisconnect = () => {};
  try {
    context = await launchPersistentContext(profile, {
      ...productSmokeLaunchOptions(),
      headless: true,
      viewport: { width: 1280, height: 900 },
    });
    active.context = context;
    stopWatchingDisconnect = watchBrowserDisconnect(context.browser(), markCrashed, () => closing);
    const page = context.pages()[0] || await context.newPage();
    page.on("crash", markCrashed);
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    const kept = Object.keys(JSON.parse(await readFile(join(repoRoot, SCREENS), "utf8")));
    assert(kept.length === PEOPLE_SCREENS.length && PEOPLE_SCREENS.every((name) => kept.includes(name)),
      "the app has other screens than this smoke knows", kept);
    await mkdir(SHOTS_DIR, { recursive: true });
    const finger = await context.newCDPSession(page);
    for (const size of SIZES) {
      await page.setViewportSize({ width: size.width, height: size.height });
      // A phone is held in a hand: Home's page makes room for a finger there.
      await finger.send("Emulation.setTouchEmulationEnabled", { enabled: size.phone });
      for (const screen of PEOPLE_SCREENS) {
        const label = `People ${screen} at ${size.label}`;
        const seen = await openScreen(page, port, screen);
        await page.screenshot({ path: join(SHOTS_DIR, `${size.label}-${screen}.png`) });
        assertFits(seen, size, label);
        assertNoIdentityLeak(screen, seen, label);
        trace.screens += 1;
      }
    }
    await context.grantPermissions(["clipboard-read", "clipboard-write"]);
    await assertAnswers(page, port, trace);
    await assertPhone(page, port, trace, finger);
    assert(errors.length === 0, "the page had errors", errors);
    assert(trace.screens === SIZES.length * PEOPLE_SCREENS.length, "People smoke skipped a screen", trace);
  } catch (error) {
    // A crashed or hung browser cannot close cleanly; the original
    // failure must reach the retry logic untouched.
    closing = true;
    stopWatchingDisconnect();
    await context?.close().catch(() => {});
    await rm(profile, { recursive: true, force: true }).catch(() => {});
    active.context = null;
    active.profile = null;
    throw error;
  }
  closing = true;
  stopWatchingDisconnect();
  await context.close();
  await rm(profile, { recursive: true, force: true });
  active.context = null;
  active.profile = null;
}

// Entry point for scripts/people-screen-layout-smoke.mjs. Resolves with the
// PASS message after every scenario has run; any failure propagates to the
// caller, so the executable can exit nonzero instead of printing PASS.
export async function main() {
  const deadlineMs = smokeDeadlineMs(process.env);
  const { server, trace } = await startServer();
  const port = server.address().port;
  // The deadline handler needs whatever browser and profile the current
  // attempt holds, so they are tracked here and cleared as teardown proceeds.
  const active = { context: null, profile: null };
  const deadlineTimer = deadlineMs === null ? null : armSmokeDeadline(deadlineMs, {
    killBrowser: () => active.context?.browser()?.process()?.kill("SIGKILL"),
    closeServer: () => {
      server.closeAllConnections?.();
      server.close();
    },
    removeProfile: () => {
      if (active.profile) rmSync(active.profile, { recursive: true, force: true });
    },
    log: (message) => console.error(`${message} People smoke deadline PEOPLE_SMOKE_DEADLINE_MS=${deadlineMs}.`),
  });
  try {
    await runWithBrowserCrashRetry(async (markCrashed) => {
      resetTrace(trace);
      await runLayoutSmokeAttempt({ port, trace, markCrashed, active });
    });
  } finally {
    clearTimeout(deadlineTimer);
    // The attempt teardown owns its cleanup; this sweep only catches anything
    // that escaped it, so no half-open browser or profile survives the smoke.
    if (active.context) await active.context.close().catch(() => {});
    if (active.profile) rmSync(active.profile, { recursive: true, force: true });
    active.context = null;
    active.profile = null;
    server.closeAllConnections?.();
    server.close();
  }
  return `PASS People in Home's panel: ${trace.screens} screens, the question before Remove, Copy, the Public switch, and a phone that sends and scans an invite; screenshots in ${SHOTS_DIR}`;
}
