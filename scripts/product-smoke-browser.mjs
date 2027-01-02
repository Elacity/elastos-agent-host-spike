// Product smokes launch one browser.
// BRAVE_BIN, when set, is that executable.
// Otherwise the executable is full Playwright Chromium from the core pin
// that scripts/test-behaviour.sh inputs installs, when that file is on disk.
// The headless shell misses clicks in Home iframes, so it is not this binary.
// A missing file leaves the executable to the Playwright module.

import { createRequire } from "node:module";
import { existsSync } from "node:fs";
import { mkdir, rm } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { withBrowserLaunchRecovery } from "./lib/browser-launch-recovery.mjs";

export function behaviourInputsDir(env = process.env) {
  if (env.BEHAVIOUR_INPUTS) return env.BEHAVIOUR_INPUTS;
  const root = env.RUNNER_TEMP || join(env.HOME || homedir(), ".cache", "elastos-runtime");
  return join(root, "behaviour");
}

export function playwrightCoreDir(env = process.env) {
  if (env.BROWSER_OPERATOR_PLAYWRIGHT_CORE) return env.BROWSER_OPERATOR_PLAYWRIGHT_CORE;
  return join(behaviourInputsDir(env), "core", "node_modules", "playwright-core");
}

function specifierPath(spec) {
  return spec.startsWith("file:") ? fileURLToPath(spec) : spec;
}

function withChromium(loaded) {
  const module = loaded && loaded.chromium ? loaded : loaded?.default;
  if (!module?.chromium) throw new Error("Playwright module has no chromium export");
  return module;
}

function loadPlaywrightPackage(env) {
  if (env.ELASTOS_PLAYWRIGHT_MODULE) {
    const spec = specifierPath(env.ELASTOS_PLAYWRIGHT_MODULE);
    return createRequire(spec)(spec);
  }
  const behaviourDir = join(behaviourInputsDir(env), "browser", "node_modules", "playwright");
  if (existsSync(join(behaviourDir, "package.json"))) {
    return createRequire(join(behaviourDir, "package.json"))(behaviourDir);
  }
  return createRequire(new URL("../elastos/tools/browser-playwright-engine/package.json", import.meta.url))("playwright");
}

export function requireProductSmokePlaywright(env = process.env) {
  return withBrowserLaunchRecovery(withChromium(loadPlaywrightPackage(env)));
}

export async function importProductSmokePlaywright(env = process.env) {
  if (env.ELASTOS_PLAYWRIGHT_MODULE) {
    const spec = env.ELASTOS_PLAYWRIGHT_MODULE;
    const href = spec.startsWith("file:") ? spec : pathToFileURL(spec).href;
    return withBrowserLaunchRecovery(withChromium(await import(href)));
  }
  return requireProductSmokePlaywright(env);
}

function playwrightChromiumExecutable(env) {
  const core = playwrightCoreDir(env);
  const loaded = createRequire(join(core, "package.json"))(core);
  return withChromium(loaded).chromium.executablePath();
}

export function productSmokeLaunchOptions(env = process.env, resolveChromium = playwrightChromiumExecutable) {
  if (env.BRAVE_BIN) return { executablePath: env.BRAVE_BIN };
  let executablePath;
  try {
    executablePath = resolveChromium(env);
  } catch (error) {
    if (error?.code === "MODULE_NOT_FOUND") return {};
    throw error;
  }
  if (executablePath && existsSync(executablePath)) return { executablePath };
  return {};
}
// Retry only a failed launch. Keep the profile path so callers retain ownership
// of teardown. Recreate disposable profiles after a startup crash; callers
// with saved authentication state can reuse their profile untouched.
export async function launchPersistentContextWithRetry(chromium, profile, options, { recreateProfile = true } = {}) {
  try {
    return await chromium.launchPersistentContext(profile, options);
  } catch (error) {
    const reason = /signal=SIGSEGV|Target page, context or browser has been closed/.exec(String(error?.message ?? ""))?.[0];
    if (!reason) throw error;
    await new Promise((resolve) => setTimeout(resolve, 2000));
    if (recreateProfile) {
      await rm(profile, { recursive: true, force: true });
      await mkdir(profile, { recursive: true });
    }
    console.error(`Retrying Chromium persistent context launch once after: ${reason}`);
    return chromium.launchPersistentContext(profile, options);
  }
}

// A failure of the smoke's own assertions, never a browser fault.
// Crash classification must never mistake this text for a Chromium signal:
// assertion messages carry page text, DIDs and words like "DESIGN" or
// "closed", so they carry their own type.
export class SmokeAssertionError extends Error {
  constructor(message) {
    super(message);
    this.name = "SmokeAssertionError";
  }
}

// Two Chromium crashes in one smoke; the last recognised signal is named.
// The final error keeps the original crash as `cause` and repeats its stack
// in the message, so the smoke's failure output still shows the real crash
// site instead of only the retry summary.
export class BrowserCrashError extends Error {
  constructor(signal, cause) {
    const stack = cause?.stack ?? "";
    super(
      stack
        ? `Chromium crashed twice; last signal=${signal}\n${stack}`
        : `Chromium crashed twice; last signal=${signal}`,
      cause === undefined ? undefined : { cause },
    );
    this.name = "BrowserCrashError";
  }
}

const SMOKE_CRASH_ATTEMPTS = 2;
const SMOKE_DEADLINE_MAX_MS = 3_600_000;

// Chromium's own crash signals only: a POSIX signal name, or the exact
// phrases Playwright reports when the target dies. Assertion text never
// matches because SmokeAssertionError is rejected before the message is read.
const CHROMIUM_SIGNAL = /\bSIG(?:SEGV|ABRT|BUS|ILL|FPE|KILL|TERM|TRAP|SYS)\b/;
const CHROMIUM_CRASH_PHRASES = [
  /Target crashed/,
  /Target page, context or browser has been closed/,
  /Browser has been closed/,
  /browser has disconnected/,
];

// Returns the crash signal a failure carries, or null when the failure is
// not a Chromium crash and must not be retried.
export function classifyBrowserCrash(error, crashed = false) {
  if (error?.name === "SmokeAssertionError") return null;
  const message = String(error?.message ?? "");
  const signal = CHROMIUM_SIGNAL.exec(message);
  if (signal) return signal[0];
  for (const phrase of CHROMIUM_CRASH_PHRASES) {
    const match = phrase.exec(message);
    if (match) return match[0];
  }
  if (crashed) return "page crash event";
  return null;
}

// One retry, and only for a recognised Chromium crash. Layout and identity
// assertions, timeouts and every other failure propagate unchanged.
export async function runWithBrowserCrashRetry(runOnce, log = (message) => console.error(message)) {
  for (let attempt = 1; attempt <= SMOKE_CRASH_ATTEMPTS; attempt += 1) {
    let crashed = false;
    try {
      return await runOnce(() => {
        crashed = true;
      }, attempt);
    } catch (error) {
      const signal = classifyBrowserCrash(error, crashed);
      if (signal === null) throw error;
      if (attempt === SMOKE_CRASH_ATTEMPTS) throw new BrowserCrashError(signal, error);
      log(`attempt ${attempt + 1}/${SMOKE_CRASH_ATTEMPTS} after Chromium crash: ${signal}`);
    }
  }
  throw new BrowserCrashError("unknown");
}

// A browser-level disconnect is a crash signal too, but only when the smoke
// did not close the browser itself: the teardown close fires 'disconnected'
// as well. Returns a function that removes the listener.
export function watchBrowserDisconnect(browser, markCrashed, isClosing) {
  if (!browser) return () => {};
  const onDisconnected = () => {
    if (!isClosing()) markCrashed();
  };
  browser.on("disconnected", onDisconnected);
  return () => browser.off("disconnected", onDisconnected);
}

// A per-smoke deadline in milliseconds: a positive whole number within sane
// bounds, failing closed on anything else.
export function parsePositiveMs(value, name) {
  const raw = value === undefined || value === null ? "" : String(value).trim();
  const parsed = Number(raw);
  if (!/^\d+$/.test(raw) || !Number.isInteger(parsed) || parsed <= 0 || parsed > SMOKE_DEADLINE_MAX_MS) {
    throw new Error(
      `${name} must be a positive whole number of milliseconds between 1 and ${SMOKE_DEADLINE_MAX_MS}. Got ${JSON.stringify(value)}`,
    );
  }
  return parsed;
}

// Arms the smoke's wall-clock deadline. When it fires the browser is killed
// before the process exits, so no Chromium or profile survives the run.
// Every hook is injected so unit tests can observe the kill without a browser.
export function armSmokeDeadline(deadlineMs, { killBrowser, closeServer, removeProfile, exit = (code) => process.exit(code), log = (message) => console.error(message) }) {
  const timer = setTimeout(() => {
    log(`Product smoke exceeded its ${deadlineMs} ms deadline; killing the browser before exit.`);
    try {
      killBrowser();
    } catch {
      // A browser that already exited needs no kill.
    }
    try {
      closeServer();
    } catch {
      // The server may already be closed.
    }
    try {
      removeProfile();
    } catch {
      // Best effort; the process is exiting regardless.
    }
    exit(1);
  }, deadlineMs);
  timer.unref?.();
  return timer;
}

/** Asks `look` until it says yes, and gives back what it said. For a question that the page answers with a promise, such
as what the clipboard holds: page.waitForFunction asks that once and takes a "no" for the end. */
export async function untilPageSays(what, look, ms = 10_000) {
  const end = Date.now() + ms;
  const failure = new SmokeAssertionError(`the page never said yes: ${what}`);
  let timer, pause;
  const deadline = new Promise((_, reject) => { timer = setTimeout(() => reject(failure), ms); });
  try {
    while (Date.now() < end) {
      const said = await Promise.race([look(), deadline]);
      if (Date.now() >= end) break;
      if (said) return said;
      await Promise.race([new Promise(done => { pause = setTimeout(done, 50); }), deadline]);
    }
    throw failure;
  } finally {
    clearTimeout(timer);
    clearTimeout(pause);
  }
}
