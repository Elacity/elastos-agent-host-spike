import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { EventEmitter } from "node:events";
import { createRequire } from "node:module";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, relative } from "node:path";
import test from "node:test";
import { runInNewContext } from "node:vm";
import { fileURLToPath, pathToFileURL } from "node:url";
import {
  armSmokeDeadline,
  behaviourInputsDir,
  classifyBrowserCrash,
  launchPersistentContextWithRetry,
  parsePositiveMs,
  playwrightCoreDir,
  productSmokeLaunchOptions,
  runWithBrowserCrashRetry,
  untilPageSays,
  watchBrowserDisconnect,
  SmokeAssertionError,
} from "./product-smoke-browser.mjs";
import { runLayoutSmokeAttempt } from "./lib/people-product-layout-smoke.mjs";

test("behaviour cache paths follow test-behaviour.sh", () => {
  assert.equal(
    behaviourInputsDir({ HOME: "/home/tester" }),
    "/home/tester/.cache/elastos-runtime/behaviour",
  );
  assert.equal(
    behaviourInputsDir({ HOME: "/home/tester", RUNNER_TEMP: "/runner" }),
    "/runner/behaviour",
  );
  assert.equal(
    behaviourInputsDir({ BEHAVIOUR_INPUTS: "/inputs", RUNNER_TEMP: "/runner", HOME: "/home/tester" }),
    "/inputs",
  );
  assert.equal(
    playwrightCoreDir({ BEHAVIOUR_INPUTS: "/inputs" }),
    "/inputs/core/node_modules/playwright-core",
  );
  assert.equal(
    playwrightCoreDir({ BROWSER_OPERATOR_PLAYWRIGHT_CORE: "/core", BEHAVIOUR_INPUTS: "/inputs" }),
    "/core",
  );
});

test("BRAVE_BIN is the product smoke executable", () => {
  let called = false;
  const options = productSmokeLaunchOptions({ BRAVE_BIN: "/opt/brave" }, () => {
    called = true;
    return "/chromium";
  });
  assert.deepEqual(options, { executablePath: "/opt/brave" });
  assert.equal(called, false);
});

test("an empty BRAVE_BIN is not an explicit browser", () => {
  const dir = mkdtempSync(join(tmpdir(), "product-smoke-browser-"));
  const executablePath = join(dir, "chromium");
  writeFileSync(executablePath, "");
  try {
    assert.deepEqual(
      productSmokeLaunchOptions({ BRAVE_BIN: "" }, () => executablePath),
      { executablePath },
    );
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("a missing Playwright Chromium leaves the executable unset", () => {
  assert.deepEqual(
    productSmokeLaunchOptions({}, () => join(tmpdir(), "missing-chromium-560")),
    {},
  );
});

test("a missing behaviour cache leaves the executable unset", () => {
  const error = new Error("Cannot find module");
  error.code = "MODULE_NOT_FOUND";
  assert.deepEqual(productSmokeLaunchOptions({}, () => { throw error; }), {});
});

test("a Playwright lookup failure other than a missing module is reported", () => {
  assert.throws(
    () => productSmokeLaunchOptions({}, () => { throw new Error("broken registry"); }),
    /broken registry/,
  );
});

function browserInstallDir(executablePath) {
  let dir = dirname(executablePath);
  while (!/^chromium(?:_headless_shell)?-\d+$/.test(basename(dir))) {
    const parent = dirname(dir);
    assert.notEqual(parent, dir, executablePath);
    dir = parent;
  }
  return dir;
}

function chooseFromInstallDir(browserDir, executable) {
  const scratch = mkdtempSync(join(tmpdir(), "behaviour-browsers-"));
  try {
    symlinkSync(browserDir, join(scratch, basename(browserDir)));
    assert.deepEqual(readdirSync(scratch), [basename(browserDir)]);
    const expected = join(scratch, basename(browserDir), relative(browserDir, executable));
    assert.equal(existsSync(expected), true, expected);
    const helper = pathToFileURL(fileURLToPath(new URL("./product-smoke-browser.mjs", import.meta.url))).href;
    const env = { ...process.env, PLAYWRIGHT_BROWSERS_PATH: scratch };
    delete env.BRAVE_BIN;
    const result = spawnSync(process.execPath, [
      "--input-type=module",
      "-e",
      `import { productSmokeLaunchOptions } from ${JSON.stringify(helper)};
       process.stdout.write(JSON.stringify(productSmokeLaunchOptions()));`,
    ], { env, encoding: "utf8", timeout: 15_000 });
    assert.equal(result.status, 0, result.stderr);
    return { options: JSON.parse(result.stdout), expected };
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}

test("unset BRAVE_BIN uses the installed behaviour-cache Chromium", () => {
  const env = {};
  for (const key of ["HOME", "RUNNER_TEMP", "BEHAVIOUR_INPUTS", "BROWSER_OPERATOR_PLAYWRIGHT_CORE", "PLAYWRIGHT_BROWSERS_PATH"]) {
    if (process.env[key]) env[key] = process.env[key];
  }
  const core = playwrightCoreDir(env);
  const packageJson = join(core, "package.json");
  const options = productSmokeLaunchOptions(env);
  if (!existsSync(packageJson)) {
    assert.deepEqual(options, {});
    return;
  }
  const requireFromCore = createRequire(packageJson);
  const executablePath = requireFromCore(core).chromium.executablePath();
  const shell = requireFromCore(join(core, "lib/server/registry/index.js")).registry
    .findExecutable("chromium-headless-shell").executablePath();
  if (existsSync(executablePath)) {
    assert.deepEqual(options, { executablePath });
    assert.notEqual(executablePath, shell);
  } else {
    assert.deepEqual(options, {});
  }
});

function registryExecutable(kind, browsersPath) {
  const core = playwrightCoreDir(process.env);
  const packageJson = join(core, "package.json");
  assert.equal(existsSync(packageJson), true, "behaviour inputs are not installed");
  const env = { ...process.env };
  delete env.BRAVE_BIN;
  if (browsersPath === undefined) delete env.PLAYWRIGHT_BROWSERS_PATH;
  else env.PLAYWRIGHT_BROWSERS_PATH = browsersPath;
  const executableExpression = kind === "shell"
    ? `req(join(core, "lib/server/registry/index.js")).registry.findExecutable("chromium-headless-shell").executablePath()`
    : `req(core).chromium.executablePath()`;
  const result = spawnSync(process.execPath, [
    "--input-type=module",
    "-e",
    `import { createRequire } from "node:module";
     import { join } from "node:path";
     const core = ${JSON.stringify(core)};
     const req = createRequire(join(core, "package.json"));
     process.stdout.write(${executableExpression});`,
  ], { env, encoding: "utf8", timeout: 15_000 });
  assert.equal(result.status, 0, result.stderr);
  return result.stdout;
}

function installedExecutable(kind) {
  if (process.env.PLAYWRIGHT_BROWSERS_PATH) {
    const current = registryExecutable(kind, process.env.PLAYWRIGHT_BROWSERS_PATH);
    if (existsSync(current)) return current;
  }
  const fallback = registryExecutable(kind, undefined);
  assert.equal(existsSync(fallback), true, fallback);
  return fallback;
}

test("a cache with only the installed full Chromium is the product smoke browser", () => {
  const full = installedExecutable("chromium");
  const chosen = chooseFromInstallDir(browserInstallDir(full), full);
  assert.deepEqual(chosen.options, { executablePath: chosen.expected });
});

// The headless shell is not the product smoke browser. The cache here holds only
// a chromium_headless_shell-* directory, placed at the exact path Playwright's
// registry gives the shell, so the row does not depend on which browsers the
// host installed; when a real shell is installed, its own directory is tried too.
test("a cache with only the headless shell is not the product smoke browser", () => {
  const scratch = mkdtempSync(join(tmpdir(), "behaviour-shell-only-"));
  try {
    const shell = registryExecutable("shell", scratch);
    const full = registryExecutable("chromium", scratch);
    assert.match(relative(scratch, shell), /^chromium_headless_shell-\d+[\\/]/);
    mkdirSync(dirname(shell), { recursive: true });
    writeFileSync(shell, "#!/bin/sh\nexit 1\n", { mode: 0o755 });
    assert.deepEqual(readdirSync(scratch), [basename(browserInstallDir(shell))]);
    assert.equal(existsSync(full), false, full);
    const helper = pathToFileURL(fileURLToPath(new URL("./product-smoke-browser.mjs", import.meta.url))).href;
    const env = { ...process.env, PLAYWRIGHT_BROWSERS_PATH: scratch };
    delete env.BRAVE_BIN;
    const result = spawnSync(process.execPath, [
      "--input-type=module",
      "-e",
      `import { productSmokeLaunchOptions } from ${JSON.stringify(helper)};
       process.stdout.write(JSON.stringify(productSmokeLaunchOptions()));`,
    ], { env, encoding: "utf8", timeout: 15_000 });
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(JSON.parse(result.stdout), {});
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
  let installedShell = null;
  try {
    installedShell = installedExecutable("shell");
  } catch {
    // No real headless shell on this host: the placed cache above is the row.
  }
  if (installedShell) {
    assert.deepEqual(chooseFromInstallDir(browserInstallDir(installedShell), installedShell).options, {});
  }
});

test("an assertion failure is never classified as a Chromium crash", () => {
  const design = new SmokeAssertionError("DESIGN layout drifted\n{\"page\":\"closed\"}");
  assert.equal(classifyBrowserCrash(design), null);
  assert.equal(classifyBrowserCrash(design, true), null);
  const leak = new SmokeAssertionError("identity leak in did:plc:SIG1");
  assert.equal(classifyBrowserCrash(leak), null);
  const hostile = new SmokeAssertionError('leaked page text: "Target crashed" after SIGSEGV');
  assert.equal(classifyBrowserCrash(hostile), null);
  assert.equal(classifyBrowserCrash(hostile, true), null);
});

test("an assertion failure quoting a crash signal does not retry", async () => {
  let calls = 0;
  const failure = new SmokeAssertionError("assertion captured renderer output: SIGSEGV, Target crashed");
  await assert.rejects(
    runWithBrowserCrashRetry(async () => {
      calls += 1;
      throw failure;
    }, () => {}),
    (error) => error === failure,
  );
  assert.equal(calls, 1);
});

test("Chromium's own signals classify as crashes", () => {
  assert.equal(classifyBrowserCrash(new Error("Renderer SIGSEGV in SwiftShader")), "SIGSEGV");
  assert.equal(classifyBrowserCrash(new Error("Target crashed")), "Target crashed");
  assert.equal(classifyBrowserCrash(new Error("Target page, context or browser has been closed")), "Target page, context or browser has been closed");
  assert.equal(classifyBrowserCrash(new Error("Browser has been closed")), "Browser has been closed");
  assert.equal(classifyBrowserCrash(new Error("espresso has been closed")), null);
  assert.equal(classifyBrowserCrash(new Error("Timeout 5000ms exceeded")), null);
});

test("a crash signal retries once and the second attempt passes", async () => {
  const logs = [];
  let calls = 0;
  const result = await runWithBrowserCrashRetry(async (markCrashed, attempt) => {
    calls += 1;
    if (attempt === 1) {
      markCrashed();
      throw new Error("Target crashed");
    }
    return `ok-${attempt}`;
  }, (message) => logs.push(message));
  assert.equal(result, "ok-2");
  assert.equal(calls, 2);
  assert.deepEqual(logs, ["attempt 2/2 after Chromium crash: Target crashed"]);
});

test("a SIGSEGV on both attempts throws BrowserCrashError naming the signal", async () => {
  let calls = 0;
  await assert.rejects(
    runWithBrowserCrashRetry(async () => {
      calls += 1;
      throw new Error("Renderer crashed with SIGSEGV");
    }, () => {}),
    (error) => {
      assert.equal(error.name, "BrowserCrashError");
      assert.ok(error.message.startsWith("Chromium crashed twice; last signal=SIGSEGV"));
      assert.ok(error.message.includes("Renderer crashed with SIGSEGV"));
      return true;
    },
  );
  assert.equal(calls, 2);
});

test("a page crash event alone retries and fails closed after two crashes", async () => {
  let calls = 0;
  await assert.rejects(
    runWithBrowserCrashRetry(async (markCrashed) => {
      calls += 1;
      markCrashed();
      throw new Error("the frame went away");
    }, () => {}),
    (error) => {
      assert.equal(error.name, "BrowserCrashError");
      assert.ok(error.message.startsWith("Chromium crashed twice; last signal=page crash event"));
      assert.ok(error.message.includes("the frame went away"));
      return true;
    },
  );
  assert.equal(calls, 2);
});

test("a layout assertion failure does not retry even when it quotes a crash phrase", async () => {
  let calls = 0;
  const failure = new SmokeAssertionError(
    "page closed before the layout settled: Target page, context or browser has been closed",
  );
  await assert.rejects(
    runWithBrowserCrashRetry(async (markCrashed) => {
      calls += 1;
      markCrashed();
      throw failure;
    }, () => {}),
    (error) => error === failure,
  );
  assert.equal(calls, 1);
});

test("BrowserCrashError keeps the original crash as its cause", async () => {
  const original = new Error("Renderer crashed with SIGSEGV");
  await assert.rejects(
    runWithBrowserCrashRetry(async () => {
      throw original;
    }, () => {}),
    (error) => {
      assert.equal(error.name, "BrowserCrashError");
      assert.equal(error.cause, original);
      assert.ok(error.message.includes(original.stack));
      return true;
    },
  );
});

test("an unplanned browser disconnect marks the attempt crashed", () => {
  const browser = new EventEmitter();
  let crashes = 0;
  let closing = false;
  const stop = watchBrowserDisconnect(browser, () => { crashes += 1; }, () => closing);
  browser.emit("disconnected");
  assert.equal(crashes, 1);
  // The listener can be removed once the smoke is done with the browser.
  stop();
  browser.emit("disconnected");
  assert.equal(crashes, 1);
});

test("the smoke's own teardown close is not a crash signal", () => {
  const browser = new EventEmitter();
  let crashes = 0;
  let closing = false;
  watchBrowserDisconnect(browser, () => { crashes += 1; }, () => closing);
  closing = true;
  browser.emit("disconnected");
  assert.equal(crashes, 0);
});

test("a smoke without a browser object gets a no-op disconnect watcher", () => {
  const stop = watchBrowserDisconnect(null, () => {
    throw new Error("must not be called");
  }, () => false);
  stop();
});

test("a launch failure removes the profile directory", async () => {
  const active = { context: null, profile: null };
  const launched = [];
  await assert.rejects(
    runLayoutSmokeAttempt({
      port: 0,
      trace: { removalTargets: [] },
      markCrashed: () => {},
      active,
      launchPersistentContext: async (profile) => {
        launched.push(profile);
        throw new Error("Target crashed");
      },
    }),
    (error) => error.message === "Target crashed",
  );
  assert.equal(active.context, null);
  assert.equal(active.profile, null);
  assert.equal(existsSync(launched[0]), false);
});

test("a TimeoutError does not retry", async () => {
  let calls = 0;
  await assert.rejects(
    runWithBrowserCrashRetry(async () => {
      calls += 1;
      throw new Error("TimeoutError: Timeout 5000ms exceeded");
    }, () => {}),
    (error) => /Timeout 5000ms exceeded/.test(error.message),
  );
  assert.equal(calls, 1);
});

test("a page crash reported during a timeout still retries", async () => {
  let calls = 0;
  const result = await runWithBrowserCrashRetry(async (markCrashed, attempt) => {
    calls += 1;
    markCrashed();
    if (attempt === 1) throw new Error("TimeoutError: Timeout 5000ms exceeded");
    return "recovered";
  }, () => {});
  assert.equal(result, "recovered");
  assert.equal(calls, 2);
});

test("parsePositiveMs accepts only positive whole milliseconds within bounds", () => {
  assert.equal(parsePositiveMs("60000", "TEST_MS"), 60000);
  assert.equal(parsePositiveMs(" 250 ", "TEST_MS"), 250);
  for (const bad of ["bad", "", " ", "-1", "0", "1.5", "3600001", "1e3"]) {
    assert.throws(() => parsePositiveMs(bad, "TEST_MS"), (error) => error.message.includes("TEST_MS"));
  }
});

test("a smoke deadline kills the browser before the process exits", async () => {
  const seen = [];
  const exit = (code) => seen.push(["exit", code]);
  const timer = armSmokeDeadline(20, {
    killBrowser: () => seen.push("kill"),
    closeServer: () => seen.push("server"),
    removeProfile: () => seen.push("profile"),
    exit,
    log: () => {},
  });
  await new Promise((resolve) => setTimeout(resolve, 150));
  assert.deepEqual(seen, ["kill", "server", "profile", ["exit", 1]]);
  clearTimeout(timer);
});

test("the people layout smoke entry runs main unconditionally, with no main-guard", () => {
  const entryPath = join(dirname(fileURLToPath(import.meta.url)), "people-product-layout-smoke.mjs");
  const entry = readFileSync(entryPath, "utf8");
  // A guard comparing import.meta.url with process.argv[1] silently skips
  // every assertion when the script runs through a symlinked path.
  assert.ok(!entry.includes("import.meta.url"), "the entry must not compare import.meta.url");
  assert.ok(entry.includes("await main()"), "the entry must call main() unconditionally");
});

test("the smoke runs through a symlinked path instead of exiting 0 silently", async () => {
  const scriptsDir = dirname(fileURLToPath(import.meta.url));
  const scratch = mkdtempSync(join(tmpdir(), "people-smoke-symlink-"));
  const symlink = join(scratch, "people-product-layout-smoke.mjs");
  symlinkSync(join(scriptsDir, "people-product-layout-smoke.mjs"), symlink);
  try {
    // An invalid deadline fails closed inside main() before any browser or
    // server exists, so a nonzero exit proves main() ran through the symlink.
    // Under the old main-guard this exact spawn exited 0 with no output.
    const result = spawnSync(process.execPath, [symlink], {
      env: { ...process.env, PEOPLE_SMOKE_DEADLINE_MS: "not-a-number" },
      encoding: "utf8",
    });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /PEOPLE_SMOKE_DEADLINE_MS/);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

for (const reason of ["process exit signal=SIGSEGV", "Target page, context or browser has been closed"]) {
  test(`persistent launch retries once after ${reason}`, async (t) => {
    const profile = mkdtempSync(join(tmpdir(), "persistent-launch-retry-"));
    t.after(() => rmSync(profile, { recursive: true, force: true }));
    const logs = [];
    t.mock.method(console, "error", (message) => logs.push(message));
    const context = {};
    const options = { headless: true };
    let calls = 0;
    // Started before the pause itself and just as long, so it ends first. No clock is asked:
    // a clock can be put back.
    let paused = false;
    const chromium = {
      async launchPersistentContext(actualProfile, actualOptions) {
        calls += 1;
        assert.equal(actualProfile, profile);
        assert.equal(actualOptions, options);
        if (calls === 1) {
          writeFileSync(join(profile, "crashed-profile"), "stale");
          setTimeout(() => { paused = true; }, 2000);
          throw new Error(reason);
        }
        assert.ok(paused, "the second start waits two seconds");
        assert.deepEqual(readdirSync(profile), []);
        return context;
      },
    };
    assert.equal(await launchPersistentContextWithRetry(chromium, profile, options), context);
    assert.equal(calls, 2);
    assert.equal(logs.length, 1);
    assert.match(logs[0], /Retrying/);
    assert.ok(logs[0].includes(reason.includes("SIGSEGV") ? "signal=SIGSEGV" : reason));
  });
}

test("persistent launch throws the second crash unchanged", async (t) => {
  const profile = mkdtempSync(join(tmpdir(), "persistent-launch-retry-"));
  t.after(() => rmSync(profile, { recursive: true, force: true }));
  const logs = [];
  t.mock.method(console, "error", (message) => logs.push(message));
  const errors = [new Error("signal=SIGSEGV"), new Error("signal=SIGSEGV")];
  let calls = 0;
  const chromium = { async launchPersistentContext() { throw errors[calls++]; } };
  await assert.rejects(launchPersistentContextWithRetry(chromium, profile, {}), (error) => error === errors[1]);
  assert.equal(calls, 2);
  assert.equal(logs.length, 1);
});

test("persistent launch throws other errors unchanged without retry", async (t) => {
  const profile = mkdtempSync(join(tmpdir(), "persistent-launch-retry-"));
  t.after(() => rmSync(profile, { recursive: true, force: true }));
  const logs = [];
  t.mock.method(console, "error", (message) => logs.push(message));
  const original = new Error("Timeout 30000ms exceeded");
  let calls = 0;
  const chromium = { async launchPersistentContext() { calls += 1; throw original; } };
  await assert.rejects(launchPersistentContextWithRetry(chromium, profile, {}), (error) => error === original);
  assert.equal(calls, 1);
  assert.deepEqual(logs, []);
});

// Exercise the passkey script's launch call and sign-in decision in isolation:
// the full executable also needs an installed Home and a real authenticator.
const passkeySource = readFileSync(new URL("./home-passkey-virtual-auth-smoke.mjs", import.meta.url), "utf8");
const passkeyLaunch = passkeySource.match(/const contextPromise = (launchPersistentContextWithRetry\([\s\S]*?);\n  const context =/)[1];
const passkeySignIn = passkeySource.slice(
  passkeySource.indexOf("async function ensureSignedWithVirtualPasskey("),
  passkeySource.indexOf("async function currentPasskey("),
);

for (const reason of ["signal=SIGSEGV", "Target page, context or browser has been closed"]) {
  test(`passkey retry preserves caller credentials and session after ${reason}`, async (t) => {
    const profile = mkdtempSync(join(tmpdir(), "passkey-launch-retry-"));
    t.after(() => rmSync(profile, { recursive: true, force: true }));
    t.mock.method(console, "error", () => {});
    const saved = {
      "elastos-virtual-authenticator-credentials.json": '{"credentials":[{"privateKey":"fixture-only"}]}',
      "recovery.json": '{"fixture":"recovery"}',
      "Cookies": "fixture-session",
    };
    for (const [name, data] of Object.entries(saved)) writeFileSync(join(profile, name), data);
    let calls = 0;
    const context = {};
    const chromium = {
      async launchPersistentContext(actualProfile) {
        assert.equal(actualProfile, profile);
        if (++calls === 1) throw new Error(reason);
        return context;
      },
    };
    assert.equal(await runInNewContext(passkeyLaunch, {
      launchPersistentContextWithRetry, chromium, PROFILE_DIR: profile,
      HEADLESS: true, executablePath: undefined,
      process: { env: { HOME_VIRTUAL_AUTH_PROFILE: profile } },
    }), context);
    assert.equal(calls, 2);
    for (const [name, data] of Object.entries(saved)) assert.equal(readFileSync(join(profile, name), "utf8"), data);

    // On a closed-registration Home, lost credentials used to take the
    // error.skip path, which main() treats as an exit-0 skip.
    const result = await runInNewContext(`${passkeySignIn} ensureSignedWithVirtualPasskey({})`, {
      assert,
      waitForHomeEntry: async () => {},
      homeState: async () => ({ authority: "locked" }),
      statusFromServer: async () => ({ ok: true, body: { registered: true, guest_registration_enabled: false } }),
      hasVirtualAuthenticatorCredentialStore: () => existsSync(join(profile, "elastos-virtual-authenticator-credentials.json")),
      signBackIn: async () => {
        assert.equal(readFileSync(join(profile, "Cookies"), "utf8"), saved.Cookies);
        return "fixture-home-token";
      },
    });
    assert.equal(result.mode, "existing-passkey");
    assert.equal(result.homeToken, "fixture-home-token");
  });
}

test("preserved-profile retry propagates a second launch failure", async (t) => {
  const profile = mkdtempSync(join(tmpdir(), "passkey-launch-retry-"));
  t.after(() => rmSync(profile, { recursive: true, force: true }));
  t.mock.method(console, "error", () => {});
  const file = join(profile, "session");
  writeFileSync(file, "saved-session");
  const failure = new Error("signal=SIGSEGV");
  let calls = 0;
  await assert.rejects(launchPersistentContextWithRetry({
    async launchPersistentContext() { calls += 1; throw failure; },
  }, profile, {}, { recreateProfile: false }), (error) => error === failure && !error.skip);
  assert.equal(calls, 2);
  assert.equal(readFileSync(file, "utf8"), "saved-session");
});

for (const reason of ["signal=SIGSEGV", "Target page, context or browser has been closed"]) {
  test(`People default launcher makes exactly two launches after ${reason}`, (t) => {
    const scratch = mkdtempSync(join(tmpdir(), "people-launch-retry-"));
    t.after(() => rmSync(scratch, { recursive: true, force: true }));
    const launches = join(scratch, "launches.jsonl");
    const module = join(scratch, "playwright.cjs");
    writeFileSync(module, `const { appendFileSync } = require("node:fs");
      exports.chromium = { async launchPersistentContext(profile) {
        appendFileSync(${JSON.stringify(launches)}, JSON.stringify(profile) + "\\n");
        throw new Error(${JSON.stringify(reason)});
      } };`);
    const result = spawnSync(process.execPath, ["--input-type=module", "-e", `
      import { runLayoutSmokeAttempt } from ${JSON.stringify(new URL("./lib/people-product-layout-smoke.mjs", import.meta.url).href)};
      import { runWithBrowserCrashRetry } from ${JSON.stringify(new URL("./product-smoke-browser.mjs", import.meta.url).href)};
      try {
        await runWithBrowserCrashRetry((markCrashed) => runLayoutSmokeAttempt({
          port: 0, trace: { removalTargets: [] }, markCrashed,
          active: { context: null, profile: null },
        }));
      } catch (error) { console.error(error); process.exitCode = 1; }
    `], {
      env: { ...process.env, ELASTOS_PLAYWRIGHT_MODULE: module, PEOPLE_SMOKE_DEADLINE_MS: "15000" },
      encoding: "utf8", timeout: 20000,
    });
    assert.equal(result.status, 1, result.stderr);
    assert.match(result.stderr, /Chromium crashed twice/);
    const profiles = readFileSync(launches, "utf8").trim().split("\n").map((line) => JSON.parse(line));
    assert.equal(profiles.length, 2);
    assert.equal(new Set(profiles).size, 2);
    for (const profile of profiles) assert.equal(existsSync(profile), false);
  });
}

test("a question that a page answers with a promise is asked until the page says yes", async () => {
  const answers = [false, "", "blob:one"];
  assert.equal(await untilPageSays("a picture", async () => answers.shift()), "blob:one");
  assert.deepEqual(answers, []);
  await assert.rejects(untilPageSays("a picture", async () => false, 0), /the page never said yes: a picture/);
  // page.waitForFunction takes the promise itself for a yes, looks once and goes on.
  const folder = fileURLToPath(new URL("./", import.meta.url));
  const sources = readdirSync(folder, { recursive: true }).filter((name) => /\.m?js$/.test(name) && !name.includes("node_modules"));
  assert.ok(sources.length > 300, "the scripts are looked at");
  const once = sources.filter((name) => /waitForFunction\(\s*async\b/.test(readFileSync(join(folder, name), "utf8")));
  assert.deepEqual(once, [], "these conditions are looked at only once");
});

test("the page deadline rejects a late yes even if the timer has yet to run", async (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"] });
  await assert.rejects(untilPageSays("late", () => {
    t.mock.timers.setTime(11);
    return true;
  }, 10), SmokeAssertionError);
});

test("the page deadline covers a pending look and the pause between looks", async (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"] });
  const pending = new Promise(() => {});
  for (const answers of [[pending], [false], [false, pending]]) {
    let calls = 0;
    const result = untilPageSays("waiting", () => answers[calls++], answers.length === 2 ? 60 : 10);
    if (answers.length === 2) {
      await new Promise(setImmediate);
      t.mock.timers.tick(50);
    }
    await new Promise(setImmediate);
    t.mock.timers.tick(10);
    await assert.rejects(Promise.race([result, new Promise(setImmediate)]), SmokeAssertionError);
    assert.equal(calls, answers.length);
  }
});

// Run only the page callback. The entry point would start a real browser.
test("Reader releases the observer when the book returns or stays hidden for five seconds", async () => {
  const source = readFileSync(new URL("./elacity-reader-smoke.mjs", import.meta.url), "utf8");
  const restore = source.match(/await a\.page\.evaluate\((async \(\) => \{[\s\S]*?\n      \})\);/)[1];
  for (const hidden of [true, false]) {
    let changed, disconnected = false, alarm, scrolled = false;
    const frame = { scrollTop: 42, dispatchEvent() { scrolled = true; } };
    const result = runInNewContext(`(${restore})()`, {
      document: { body: { hidden }, querySelector: () => frame },
      window: { dispatchEvent: () => changed() }, PageTransitionEvent: Event, Event,
      requestAnimationFrame: (done) => done(),
      MutationObserver: class {
        constructor(callback) { changed = callback; }
        observe() {}
        disconnect() { disconnected = true; }
      },
      setTimeout(callback, ms) { assert.equal(ms, 5000); alarm = callback; return 1; },
      clearTimeout(id) { assert.equal(id, 1); alarm = null; },
    });
    await new Promise(setImmediate);
    if (hidden) {
      assert.equal(typeof alarm, "function");
      alarm();
      await assert.rejects(result, /hidden/);
    } else {
      assert.equal(await result, true);
      assert.equal(frame.scrollTop, 0);
    }
    assert.equal(scrolled, !hidden);
    assert.equal(disconnected, true);
    assert.equal(alarm, null);
  }
});

test("Assistant accepts only a stopped retry or a new completed answer", async () => {
  const source = readFileSync(new URL("./sealed-assistant-installed-home-browser.mjs", import.meta.url), "utf8");
  const retry = source.split('step = "ask again";')[1].split('step = "copy an answer";')[0];
  function attempt(status, visible, key = "m2", previous = "m2") {
    // Stop can show the notice while the last article is still aria-busy.
    let asked = false, busy = true;
    const again = { click() { asked = true; }, isVisible: () => visible };
    const turn = {
      count: () => Number(Boolean(status)),
      getByText: (text, options) => ({ waitFor() { assert.equal(options.exact, true); assert.equal(status, text); } }),
    };
    const last = {
      and: () => last,
      waitFor({ state }) { assert.equal(state, "visible"); busy = false; },
      evaluateAll: read => read(!asked && busy ? [] : [{ dataset: { key: asked ? key : previous } }]),
      getByText: (name) => ({ waitFor() { assert.equal(name, "Assistant"); } }),
    };
    return runInNewContext(`(async () => {${retry}})()`, {
      assert, wait: {}, again, window: { locator: selector => selector === '[data-id="turn"]' ? turn : {} },
      button: (_, name) => name === "Ask again" ? again : { waitFor() {} },
      messages: () => ({ getByRole: () => ({ last: () => last }) }),
      idle() {}, pressWhileThere() {}, says() {}, // Old messages still contain "Stopped."
    });
  }
  await attempt("Stopped.", true);
  await attempt("", false, "m3");
  await assert.rejects(attempt("Stopped.", true, "m3", "m?"), /missing message serial/);
  await assert.rejects(attempt("This model needs your yes first.", false), assert.AssertionError);
  await assert.rejects(attempt("The model could not answer.", false, "m3"), assert.AssertionError);
  await assert.rejects(attempt("Not Stopped.", true), assert.AssertionError);
  await assert.rejects(attempt("", false), assert.AssertionError);
  await assert.rejects(attempt("", false, "m1"), assert.AssertionError);
});
