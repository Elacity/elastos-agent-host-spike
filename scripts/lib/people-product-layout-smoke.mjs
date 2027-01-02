// The People layout smoke: the app's own screens in Home's own panel, in a real
// browser, with crash-retry, a wall-clock deadline and layout plus identity-leak
// assertions. The screens are capsules/people/tests/screens.json, which the
// app's own tests keep equal to what it draws. The panel is Home's stylesheet
// and renderer. scripts/people-product-layout-smoke.mjs is the executable entry;
// the unit tests import runLayoutSmokeAttempt from this module.
import { createServer } from "node:http";
import { productSmokeLaunchOptions, requireProductSmokePlaywright, armSmokeDeadline, parsePositiveMs, runWithBrowserCrashRetry, watchBrowserDisconnect, SmokeAssertionError } from "../product-smoke-browser.mjs";
import { mkdir, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { rmSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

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
const PEOPLE_SCREENS = ["first-run", "invite", "contacts", "many", "contact", "add", "add-this-person", "profile", "public",
  "blocked", "blocked-person"];

function assert(condition, message, details = undefined) {
  if (!condition) {
    throw new SmokeAssertionError(`${message}${details ? `\n${JSON.stringify(details, null, 2)}` : ""}`);
  }
}

function pageHtml(screen, refuses) {
  return `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
    <link rel="stylesheet" href="/style.css"><body><div class="home-host-shell">
    <section id="home-v2-frame" role="region" data-app="people" data-title="People">
    <button type="button" data-frame-part="close">Close</button></section></div>
    <script type="module">
      import { paintFrame } from "/home-frame.js";
      import { drawInvite } from "/home-invite.js";
      const nodes = (await (await fetch("/screens.json")).json())[${JSON.stringify(screen)}];
      window.sent = []; window.copied = [];
      const note = (kind) => async (body) => { window.sent.push([kind, body]); return { handled: true }; };
      paintFrame(document.querySelector("#home-v2-frame"), { revision: 7, nodes }, null, note("press"), () => true,
        note("submit"), note("change"), undefined, async (text) => { window.copied.push(text); ${refuses ? 'throw new Error("no clipboard");' : ""} }, drawInvite);
      await Promise.all([...document.images].map((image) => image.decode()));
      window.ready = true;
    </script>`;
}

async function startServer() {
  const files = {
    "/style.css": ["capsules/home/browser/style.css", "text/css"],
    ...Object.fromEntries(["home-frame", "home-invite", "qr-picture", "qr-code"].map((name) =>
      [`/${name}.js`, [`capsules/home/browser/${name}.js`, "text/javascript"]])),
    "/words.js": ["capsules/home/browser/words.js", "text/javascript"],
    "/screens.json": ["capsules/people/tests/screens.json", "application/json"],
  };
  const server = createServer(async (request, response) => {
    try {
      const url = new URL(request.url, "http://people.fixture");
      const [path, type] = files[url.pathname] || [];
      const body = path ? await readFile(join(repoRoot, path))
        : url.pathname === "/" ? pageHtml(url.searchParams.get("screen"), url.searchParams.has("refuses")) : null;
      response.writeHead(body === null ? 404 : 200, { "content-type": type || "text/html; charset=utf-8" });
      response.end(body ?? "");
    } catch (error) {
      response.writeHead(500);
      response.end(String(error));
    }
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  return { server, trace: { screens: 0 } };
}

/** What a person meets in the panel, measured in the page. */
function measure() {
  const panel = document.querySelector("#home-v2-frame");
  const seen = (element) => element.checkVisibility() && element.getBoundingClientRect().width > 0;
  const box = (element) => {
    const { left, top, right, bottom, width, height } = element.getBoundingClientRect();
    return { left, top, right, bottom, width, height };
  };
  const controls = [...panel.querySelectorAll("button, textarea, input")].filter(seen)
    .map((element) => (element.type === "checkbox" ? element.closest("label") : element));
  return {
    title: panel.querySelector(":scope > h2").textContent,
    heading: panel.querySelector("h3")?.textContent || "",
    text: panel.innerText,
    page: document.documentElement.scrollWidth - document.documentElement.clientWidth,
    panel: { ...box(panel), scroll: panel.scrollWidth, client: panel.clientWidth },
    controls: controls.map((element) => [element.textContent.trim().slice(0, 60), box(element)]),
    codes: [...panel.querySelectorAll("pre")].filter(seen).map((element) => element.scrollWidth <= element.clientWidth),
    // An ID that goes on beside its box cannot be read whole.
    cut: [...panel.querySelectorAll("p, pre")].filter((element) => element.scrollWidth > element.clientWidth)
      .map((element) => element.textContent),
    fields: [...panel.querySelectorAll("textarea")].map((element) => parseFloat(getComputedStyle(element).fontSize)),
  };
}

async function openScreen(page, port, screen) {
  await page.goto(`http://127.0.0.1:${port}/?screen=${screen}`);
  await page.waitForFunction(() => window.ready);
  return page.evaluate(measure);
}

function assertFits(seen, { width, height, phone }, label) {
  assert(seen.title === "People", `${label}: the panel is not called People`, seen);
  assert(seen.page <= 0 && seen.panel.scroll <= seen.panel.client, `${label}: the panel is wider than its screen`, seen.panel);
  assert(seen.cut.length === 0, `${label}: text is wider than its box`, seen.cut);
  assert(seen.panel.left >= 0 && seen.panel.right <= width && seen.panel.bottom <= height, `${label}: the panel leaves the screen`, seen.panel);
  for (const [name, { width: w, height: h, left, right }] of seen.controls) {
    assert(left >= seen.panel.left && right <= seen.panel.right, `${label}: ${name} leaves the panel`);
    if (phone) assert(w >= 44 && h >= 44, `${label}: ${name} is ${w.toFixed(1)} by ${h.toFixed(1)}`);
  }
  assert(seen.codes.every(Boolean), `${label}: an ID is cut off`, seen.codes);
  if (phone) for (const size of seen.fields) assert(size >= 16, `${label}: a field has ${size}px text, so the phone zooms in`);
}

const LEAKS = [/\bdevice\b/i, /\bendpoint\b/i, /\bprovider\b/i, /\bdirect:/, /\bcontact:/, /\bundefined\b|\bnull\b|\[object/,
  /\bInternet\b/i, /\bnetwork\b/i, /\bCarrier\b/i, /\bDID\b/];

function assertNoIdentityLeak(screen, seen, label) {
  // Only the screen that is about an ID shows one.
  const shown = screen === "add-this-person" ? seen.text.replace(/did:key:\w+/, "") : seen.text;
  for (const leak of [...LEAKS, /did:key:/]) assert(!leak.test(shown), `${label} shows ${leak}`, seen.text);
}

async function assertAnswers(page, port) {
  // The question comes first, its safe answer has the focus, and Cancel sends nothing.
  await openScreen(page, port, "contact");
  await page.getByRole("button", { name: "Remove" }).click();
  const dialog = page.locator("#home-v2-frame dialog");
  assert((await dialog.innerText()).includes("Remove Anna from People?"), "the question does not name the person");
  assert(await dialog.getByRole("button", { name: "Cancel" }).evaluate((node) => node === document.activeElement), "Cancel has not the focus");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  assert((await page.evaluate(() => window.sent)).length === 0, "Cancel sent something");
  await page.getByRole("button", { name: "Remove" }).click();
  await dialog.getByRole("button", { name: "Confirm" }).click();
  const sent = await page.evaluate(() => window.sent);
  assert(sent.length === 1 && sent[0][1].action === "remove.aaaaaaaaaaaaaaaaaaaaaaaa", "Confirm sent something else", sent);

  // The person's own ID is copied whole, and the screen shows a button in its place.
  const own = await openScreen(page, port, "profile");
  assert(!own.text.includes("did:key:"), "the ID stands on the screen", own.text);
  await page.getByRole("button", { name: "Copy ID" }).click();
  await page.getByText("Copied.").waitFor();
  const [id, ...more] = await page.evaluate(() => window.copied);
  assert(more.length === 0 && /^did:key:\w{48}$/.test(id), "Copy ID copied something else", { id, more });

  // Where the browser cannot copy, the same ID stands there to be selected by
  // hand, also on the narrow screen where it takes two lines.
  const { width, height } = SIZES[0];
  await page.setViewportSize({ width, height });
  await openScreen(page, port, "profile&refuses");
  await page.getByRole("button", { name: "Copy ID" }).click();
  await page.locator("#home-v2-frame code").waitFor();
  const [selected, lines, whole] = await page.evaluate(() => {
    const code = document.querySelector("#home-v2-frame code");
    getSelection().selectAllChildren(code);
    return [getSelection().toString(), code.getClientRects().length, code.getBoundingClientRect().right <= innerWidth];
  });
  assert(selected === id && lines === 2 && whole, "the ID by hand is another one", { selected, id, lines, whole });

  // The switch says what it is and sends what the person chose.
  await openScreen(page, port, "public");
  await page.getByRole("checkbox", { name: "Let people find me" }).click();
  const changed = await page.evaluate(() => window.sent);
  assert(changed.length === 1 && changed[0][1].action === "public" && changed[0][1].value === false, "the switch sent something else", changed);
}

// The retry re-runs the whole journey, so per-attempt counters start from zero.
function resetTrace(trace) {
  trace.screens = 0;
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
    const kept = Object.keys(JSON.parse(await readFile(join(repoRoot, "capsules/people/tests/screens.json"), "utf8")));
    assert(kept.length === PEOPLE_SCREENS.length && PEOPLE_SCREENS.every((name) => kept.includes(name)),
      "the app has other screens than this smoke knows", kept);
    await mkdir(SHOTS_DIR, { recursive: true });
    for (const size of SIZES) {
      await page.setViewportSize({ width: size.width, height: size.height });
      for (const screen of PEOPLE_SCREENS) {
        const label = `People ${screen} at ${size.label}`;
        const seen = await openScreen(page, port, screen);
        await page.screenshot({ path: join(SHOTS_DIR, `${size.label}-${screen}.png`) });
        assert(seen.heading !== "", `${label} has no heading`);
        assertFits(seen, size, label);
        assertNoIdentityLeak(screen, seen, label);
        trace.screens += 1;
      }
    }
    await assertAnswers(page, port);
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

// Entry point for scripts/people-product-layout-smoke.mjs. Resolves with the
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
  return `PASS People in Home's panel: ${trace.screens} screens, the question before Remove, Copy and the Public switch; screenshots in ${SHOTS_DIR}`;
}
