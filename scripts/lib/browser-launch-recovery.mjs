import { AsyncLocalStorage } from "node:async_hooks";
import { tracingChannel } from "node:diagnostics_channel";
import { appendFileSync, mkdtempSync, readFileSync, rmdirSync, symlinkSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { webkitMacOSLaunchOptions } from "./webkit-macos-sandbox.mjs";

const currentTest = new AsyncLocalStorage();
tracingChannel("node.test").start.bindStore(currentTest, ({ name, file }) => ({ name, file }));
const wrapped = new WeakMap();
let localRelaunches = 0;
let standalone = false;

function summary(count) {
  console.log(`Browser launch summary: ${count} relaunch(es); limit 3; ${count > 3 ? "FAIL" : "PASS"}`);
  return count > 3;
}

// The outer test-worker leader owns one ledger across file processes, smoke
// children and nested supervisors. Isolated fixtures clear the inherited path.
export function createBrowserLaunchRun({ reportRelaunches = false } = {}) {
  if (process.env.ELASTOS_BROWSER_LAUNCH_LEDGER) {
    return { ledger: process.env.ELASTOS_BROWSER_LAUNCH_LEDGER, finish: code => code };
  }
  const directory = mkdtempSync(join(tmpdir(), "browser-launch-run-"));
  const ledger = join(directory, "relaunches");
  writeFileSync(ledger, "", { mode: 0o600 });
  return { ledger, finish(code) {
    try {
      const events = readFileSync(ledger, "utf8").split("\n").filter(Boolean);
      // Rust's command.output() captures some successful smoke output. Its
      // outer caller replays the ledger so every relaunch remains visible.
      if (reportRelaunches) for (const event of events) console.log(event);
      return summary(events.length) ? 1 : code;
    } finally {
      unlinkSync(ledger);
      rmdirSync(directory);
    }
  } };
}

function trackStandalone() {
  if (process.env.ELASTOS_BROWSER_LAUNCH_LEDGER || standalone) return;
  standalone = true;
  process.on("exit", () => {
    if (summary(localRelaunches)) process.exitCode = 1;
  });
}

export function startupCrashSignal(error) {
  const message = String(error?.message ?? error);
  if (["TimeoutError", "AssertionError"].includes(error?.name) || /Timeout \d+ms exceeded/.test(message)) return null;
  const signal = message.match(/<process did exit: exitCode=(?:null|-?\d+), signal=(SIG[A-Z0-9]+)>/)?.[1];
  if (signal) return signal;
  const received = message.match(/<launched> pid=\d+[\s\S]*Received signal (\d+)/)?.[1];
  if (received) return `signal ${received}`;
  return /^browserType\.launch: (?:Target page, context or browser has been closed|Browser (?:has been )?closed)[.!]?(?:\n|$)/.test(message)
    ? "unreported (browser closed)" : null;
}

// The full Chromium opens a socket in its temporary folder, at
// <TMPDIR>/org.chromium.Chromium.XXXXXX/SingletonSocket. Linux has room for 107
// bytes in the name of a socket. With a longer one Chromium ends with SIGTRAP
// before it says anything, at every start. Such a browser gets a short name for
// the same folder, so its files are still where the caller looks for them.
const SOCKET_IN_TMPDIR = "/org.chromium.Chromium.XXXXXX/SingletonSocket".length;
const shortNames = new Map();
function shortNameFor(folder) {
  if (!shortNames.has(folder)) {
    const directory = mkdtempSync("/tmp/browser-tmp-");
    const name = join(directory, "t");
    symlinkSync(folder, name);
    shortNames.set(folder, name);
    process.on("exit", () => {
      unlinkSync(name);
      rmdirSync(directory);
    });
  }
  return shortNames.get(folder);
}

export function shortTemporaryFolder(browserType, options, platform) {
  const env = options?.env ?? process.env;
  if (platform !== "linux" || browserType.name?.() !== "chromium" || !env.TMPDIR
    || Buffer.byteLength(env.TMPDIR) + SOCKET_IN_TMPDIR <= 107) return options;
  return { ...options, env: { ...env, TMPDIR: shortNameFor(resolve(env.TMPDIR)) } };
}

// A browser does not close while one of its helper processes, or the disk, stands still. Playwright gives it 30 s and then kills it.
// After a step's own 30 s that is more than most tests have, and the test ends without the step's error. A close takes some hundredths
// of a second, so a test waits 5 s for it. Playwright goes on, and this process stays until the browser is gone.
export const CLOSE_WAIT_MS = 5_000;

export function closeWithoutStandstill(browser, label, { wait = CLOSE_WAIT_MS, say = console.error } = {}) {
  if (typeof browser?.close !== "function") return browser;
  const close = browser.close;
  browser.close = async function (...args) {
    const closing = close.apply(this, args);
    let timer;
    const late = new Promise(resolve => { timer = setTimeout(resolve, wait, true); });
    try {
      if (await Promise.race([closing, late]) !== true) return;
    } finally { clearTimeout(timer); }
    closing.catch(() => {});
    say(`Browser standstill: ${label}: the browser has not closed for ${wait / 1000} s; the test goes on, Playwright kills the browser after 30 s`);
  };
  return browser;
}

async function launch(browserType, options, site) {
  trackStandalone();
  const { name, file } = currentTest.getStore() ?? {};
  const label = String(name ? `${file}: ${name}` : site).replace(/\s+/g, " ").slice(0, 600);
  try {
    // Only this promise is retried. All context, page and product work belongs
    // to the caller, after the returned browser has escaped this boundary.
    return closeWithoutStandstill(await browserType.launch(options), label);
  } catch (first) {
    const signal = startupCrashSignal(first);
    if (!signal) throw first;
    const event = `Browser launch relaunch: ${label}; engine=${browserType.name()}; signal=${signal}; attempt=2/2`;
    console.log(event);
    const ledger = process.env.ELASTOS_BROWSER_LAUNCH_LEDGER;
    if (ledger) appendFileSync(ledger, event + "\n"); // One O_APPEND write per event across processes.
    else localRelaunches++;
    try { return closeWithoutStandstill(await browserType.launch(options), label); }
    catch (second) {
      throw new AggregateError([first, second], `Browser launch failed twice for ${label} (${browserType.name()}).\nAttempt 1:\n${first.stack ?? first}\nAttempt 2:\n${second.stack ?? second}`);
    }
  }
}

export function withBrowserLaunchRecovery(playwright, { platform = process.platform, cacheRoot } = {}) {
  if (wrapped.has(playwright)) return wrapped.get(playwright);
  const types = new Map();
  const result = new Proxy(playwright, { get(target, key) {
    if (!["chromium", "firefox", "webkit"].includes(key)) return Reflect.get(target, key);
    if (!types.has(key)) {
      const type = Reflect.get(target, key);
      if (!type) return type;
      types.set(key, new Proxy(type, { get(browserType, method) {
        if (method === "launch") return async options => launch(browserType,
          shortTemporaryFolder(browserType, webkitMacOSLaunchOptions(browserType, options, { platform, cacheRoot }), platform),
          new Error().stack?.split("\n").find(line => line.includes(".mjs:") && !line.includes("browser-launch-recovery.mjs:")) ?? process.argv[1]);
        // Persistent launch creates its first context/page internally. Its
        // rejected promise cannot prove that they never existed: preserve it.
        if (method === "launchPersistentContext") return async (userDataDir, options) => browserType.launchPersistentContext(userDataDir,
          shortTemporaryFolder(browserType, webkitMacOSLaunchOptions(browserType, options, { platform, cacheRoot }), platform));
        const value = Reflect.get(browserType, method);
        return typeof value === "function" ? value.bind(browserType) : value;
      } }));
    }
    return types.get(key);
  } });
  wrapped.set(playwright, result);
  wrapped.set(result, result);
  return result;
}
