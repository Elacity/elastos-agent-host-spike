#!/usr/bin/env node
// Exercise default installation through the signed Home, Wallet and Marketplace APIs.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { access, chmod, mkdir, open, readFile, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { dirname, join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { readyDesktop } from "./lib/home-place.mjs";

const [binary, dataArgument, homeArgument] = process.argv.slice(2);
assert(binary && dataArgument && homeArgument, "runtime, isolated data and Home required");
const data = resolve(dataArgument), home = resolve(homeArgument);
const capsule = join(data, "capsules/wallet-walletconnect");
for (const file of ["capsule.json", "wallet-walletconnect.component.wasm"]) {
  await access(join(capsule, file));
}
assert.equal(JSON.parse(await readFile(join(capsule, "capsule.json"), "utf8")).execution, "component");
for (const file of ["browser", "vendor/adapter.json", "vendor/reown-appkit.js"]) {
  await assert.rejects(access(join(capsule, file)), { code: "ENOENT" }, `the sealed WalletConnect has no ${file}`);
}
const config = join(data, "ElastOS/SystemServices/WalletConnect/config.json");
await assert.rejects(access(config), { code: "ENOENT" }, "default Home has no operator project");
await assert.rejects(access(join(capsule, "vendor/connector.json")), { code: "ENOENT" });
const listener = createServer();
await new Promise(resolve => listener.listen(0, "127.0.0.1", resolve));
const port = listener.address().port;
await new Promise(resolve => listener.close(resolve));
const base = `http://localhost:${port}`;
const env = { ...process.env, HOME: home, XDG_DATA_HOME: dirname(data), ELASTOS_DATA_DIR: data,
  ELASTOS_COLLABORATION_STARTUP_MODE: "isolated",
  ELASTOS_COMPONENTS_MANIFEST: join(data, "components.json") };
delete env.ELASTOS_WALLETCONNECT_PROJECT_FILE;
delete env.ELASTOS_WALLETCONNECT_PROJECT_ID;
const log = await open(join(home, "walletconnect-installed-policy.log"), "w", 0o600);
const runtime = spawn(binary, ["gateway", "--addr", `127.0.0.1:${port}`], { env, stdio: ["ignore", log.fd, log.fd] });
const stopped = new Promise(resolve => runtime.once("exit", resolve));
let browser;
const project = join(home, "walletconnect-test-project");
try {
  const deadline = Date.now() + 60000;
  for (;;) {
    assert(runtime.exitCode === null, "owned Runtime remains running");
    // The Home gateway exposes /healthz; /api/health belongs to serve.
    try { if ((await fetch(`${base}/healthz`, { signal: AbortSignal.timeout(1000) })).ok) break; } catch {}
    assert(Date.now() < deadline, "owned Runtime reaches health readiness");
    await delay(100);
  }
  const { chromium } = await importProductSmokePlaywright();
  browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  const context = await browser.newContext();
  const page = await context.newPage();
  let homeToken;
  page.on("request", request => {
    if (request.frame() === page.mainFrame() && new URL(request.url()).pathname === "/api/apps/home/launch") {
      homeToken = request.headers()["x-elastos-home-token"];
    }
  });
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  assert((await page.goto(`${base}/home/`)).ok());
  await page.locator("#home-unlock-name").fill("Connector install fixture");
  const registered = page.waitForResponse(response => response.url().endsWith("/api/auth/passkey/register/complete"));
  await page.locator("#home-unlock-primary").click();
  assert((await registered).ok(), "isolated owner registers through Home");
  await readyDesktop(page);
  assert(homeToken, "Home carries its signed launch authority");
  async function api(path, token, body) {
    return page.evaluate(async ({ path, token, body }) => {
      const response = await fetch(path, {
        method: body ? "POST" : "GET",
        headers: { "content-type": "application/json", "x-elastos-home-token": token },
        body: body ? JSON.stringify(body) : undefined, signal: AbortSignal.timeout(30000),
      });
      return { status: response.status, body: await response.json() };
    }, { path, token, body });
  }
  async function launch(target) {
    return api("/api/apps/home/launch", homeToken, { target, query: { home_origin: base } });
  }
  // Home draws both apps itself, so they have no page. What one of them asks has no address behind it.
  async function appAsks(target, path) {
    const { status, body } = await launch(target);
    assert.equal(status, 200, `${target} launches`);
    assert.equal(body.attach_kind, "screen", `Home draws ${target}`);
    assert(body.app_token, `${target} has capsule authority`);
    const response = await context.request.get(base + path, { headers: { "x-elastos-home-token": body.app_token, origin: "null" } });
    return { status: response.status(), body: await response.json() };
  }
  async function policy(configured) {
    const summary = await appAsks("wallet", "/api/apps/wallet/wallet/summary");
    assert.equal(summary.status, 200, "Wallet summary responds");
    assert.equal(summary.body.approval_methods.walletconnect.available, configured, "Wallet offers only configured connector");
    const catalog = await appAsks("marketplace", "/api/capsules/catalog");
    assert.equal(catalog.status, 200, "Marketplace catalog responds");
    const row = catalog.body.capsules.find(row => row.name === "wallet-walletconnect");
    assert.equal(Boolean(row?.launchable), configured, "Marketplace offers only configured connector");
    if (!configured) assert.equal(row, undefined, "unconfigured connector stays hidden");
    const launched = await launch("wallet-walletconnect");
    assert.equal(launched.status === 200, configured, "Home launches only configured connector");
    if (!configured) assert(launched.status >= 400 && launched.status < 500, `Home refuses unconfigured launch: status ${launched.status}, body ${JSON.stringify(launched.body)}`);
    if (configured) {
      assert.equal(launched.body.attach_kind, "screen", "Home draws WalletConnect");
      assert.equal(launched.body.app, "wallet-walletconnect");
    }
  }
  await policy(false);
  // A disposable project file exercises operator configuration without relay access.
  await writeFile(project, "installed-policy-fixture", { flag: "wx", mode: 0o600 });
  const vendor = new URL("../capsules/wallet-walletconnect/vendor/", import.meta.url);
  const adapter = JSON.parse(await readFile(new URL("adapter.json", vendor), "utf8"));
  assert.equal(adapter.sdk_sha256, createHash("sha256").update(await readFile(new URL("reown-appkit.js", vendor))).digest("hex"));
  await mkdir(dirname(config), { recursive: true, mode: 0o700 });
  await chmod(dirname(config), 0o700);
  await writeFile(config, JSON.stringify({ schema: "elastos.walletconnect.connector/v1",
    project_id: (await readFile(project, "utf8")).trim(), sdk_package: adapter.sdk_package,
    sdk_version: adapter.sdk_version, sdk_sha256: adapter.sdk_sha256 }), { flag: "wx", mode: 0o600 });
  await policy(true);
  console.log("WalletConnect installed policy PASS: installed; unconfigured hidden and refused; configured offered and launchable");
} finally {
  await browser?.close();
  runtime.kill("SIGTERM");
  const timeout = setTimeout(() => runtime.kill("SIGKILL"), 10000);
  await stopped; clearTimeout(timeout); await log.close();
  await rm(project, { force: true });
  await rm(config, { force: true });
}
