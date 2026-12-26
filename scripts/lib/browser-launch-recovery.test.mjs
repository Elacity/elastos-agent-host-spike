import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { startupCrashSignal, withBrowserLaunchRecovery } from "./browser-launch-recovery.mjs";

test("startup classification requires the launch closure or the browser process signal", () => {
  assert.equal(startupCrashSignal(new Error("browserType.launch: Target page, context or browser has been closed\nBrowser logs:")), "unreported (browser closed)");
  assert.equal(startupCrashSignal(new Error("browserType.launch: Browser closed.")), "unreported (browser closed)");
  assert.equal(startupCrashSignal(new Error("<process did exit: exitCode=null, signal=SIGSEGV>")), "SIGSEGV");
  assert.equal(startupCrashSignal(new Error("<launched> pid=123\nReceived signal 11 SI_KERNEL")), "signal 11");
  for (const message of ["Target page, context or browser has been closed", "page.goto: Target page, context or browser has been closed", "signal=SIGSEGV", "browserType.launch: Executable doesn't exist", "browserType.launch: proxy authentication failed"]) {
    assert.equal(startupCrashSignal(new Error(message)), null, message);
  }
  for (const name of ["TimeoutError", "AssertionError"]) {
    const error = new Error("browserType.launch: Target page, context or browser has been closed\n<process did exit: exitCode=null, signal=SIGSEGV>");
    error.name = name;
    assert.equal(startupCrashSignal(error), null);
  }
});

test("the shared wrapper preserves engine options, receivers, identities and existing contexts", async () => {
  for (const name of ["chromium", "firefox", "webkit"]) {
    const options = { headless: true, args: ["--fixture"] };
    const browser = { contexts: () => [] };
    let persistentAttempts = 0;
    const type = {
      name: () => name,
      executablePath() { assert.equal(this, type); return "/fixture/browser"; },
      async launch(actual) { assert.equal(this, type); assert.equal(actual, options); return browser; },
      async launchPersistentContext() { persistentAttempts++; throw new Error("browserType.launchPersistentContext: Target page, context or browser has been closed AFTER_CONTEXT"); },
    };
    const raw = { [name]: type, request: {} };
    const wrapped = withBrowserLaunchRecovery(raw);
    assert.equal(withBrowserLaunchRecovery(raw), wrapped);
    assert.equal(withBrowserLaunchRecovery(wrapped), wrapped);
    assert.equal(wrapped[name], wrapped[name]);
    assert.equal(wrapped.request, raw.request);
    assert.equal(wrapped[name].executablePath(), "/fixture/browser");
    assert.equal(await wrapped[name].launch(options), browser);
    await assert.rejects(wrapped[name].launchPersistentContext(), /AFTER_CONTEXT/);
    assert.equal(persistentAttempts, 1);
  }
});

test("a Linux Chromium gets a short name for a temporary folder that leaves no room for its socket", async t => {
  const root = mkdtempSync(join(realpathSync(tmpdir()), "long-tmp-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  // 62 bytes and Chromium's own 45 are the 107 that Linux allows; a root that is already longer is taken as it is.
  const folder = bytes => {
    const path = join(root, "a".repeat(Math.max(1, bytes - root.length - 1)));
    mkdirSync(path, { recursive: true });
    return path;
  };
  const started = [];
  const engine = name => ({ name: () => name,
    async launch(options) { started.push(options); return {}; },
    async launchPersistentContext(_profile, options) { started.push(options); return {}; } });
  const start = async (name, platform, options, method = "launch") => {
    const type = withBrowserLaunchRecovery({ [name]: engine(name) }, { platform })[name];
    await (method === "launch" ? type.launch(options) : type.launchPersistentContext("/profile", options));
    return started.pop();
  };
  const long = { headless: true, env: { TMPDIR: folder(root.length + 70), KEPT: "yes" } };
  for (const method of ["launch", "launchPersistentContext"]) {
    const { env, ...rest } = await start("chromium", "linux", long, method);
    assert.deepEqual(rest, { headless: true });
    assert.equal(env.KEPT, "yes");
    assert(Buffer.byteLength(env.TMPDIR) <= 62, env.TMPDIR);
    assert.equal(realpathSync(env.TMPDIR), long.env.TMPDIR, "the files stay in the caller's folder");
  }
  assert.equal(await start("chromium", "darwin", long), long);
  assert.equal(await start("firefox", "linux", long), long);
  for (const [bytes, same] of [[62, true], [63, false]]) {
    const options = { env: { TMPDIR: `/${"a".repeat(bytes - 1)}` } };
    assert.equal(await start("chromium", "linux", options) === options, same, `${bytes} bytes`);
  }
});

test("the short name of a temporary folder ends with the process that made it", t => {
  const root = mkdtempSync(join(tmpdir(), "long-tmp-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const folder = join(root, "a".repeat(70));
  mkdirSync(folder);
  const done = spawnSync(process.execPath, ["--input-type=module", "-e", `
    import { existsSync } from "node:fs";
    import { withBrowserLaunchRecovery } from ${JSON.stringify(new URL("./browser-launch-recovery.mjs", import.meta.url).href)};
    const launch = async options => { console.log(existsSync(options.env.TMPDIR), options.env.TMPDIR); return {}; };
    const { chromium } = withBrowserLaunchRecovery({ chromium: { name: () => "chromium", launch } }, { platform: "linux" });
    await chromium.launch({});
    process.exit(3);`], { env: { ...process.env, TMPDIR: folder }, encoding: "utf8", timeout: 30_000 });
  assert.equal(done.status, 3, done.stderr);
  const [there, name] = done.stdout.split("\n")[0].split(" ");
  assert.equal(there, "true");
  assert.equal(existsSync(dirname(name)), false, `${name} is left behind`);
  assert.equal(existsSync(folder), true, "the caller's folder stays");
});
