import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { localControlLauncherForPlatform } from "./browser-vm-engine-supervisor.mjs";

function launcher(t, platform, env = {}) {
  for (const key of ["ELASTOS_BROWSER_VM_CONTROL_LAUNCHER", "ELASTOS_BROWSER_VM_VZ_SUPERVISOR"]) {
    const previous = process.env[key];
    t.after(() => previous === undefined ? delete process.env[key] : process.env[key] = previous);
    if (env[key] === undefined) delete process.env[key];
    else process.env[key] = env[key];
  }
  return localControlLauncherForPlatform({ dataDir: "/fixture/home", platform });
}

for (const platform of ["linux-arm64", "darwin-arm64"]) {
  test(`${platform} defaults to the shared native owner`, t => {
    assert.equal(launcher(t, platform), "/fixture/home/bin/browser-vz-engine-supervisor");
  });
}

for (const platform of ["linux-amd64", "darwin-amd64", "windows-arm64"]) {
  test(`${platform} has no implicit local owner`, t => {
    assert.equal(launcher(t, platform), "");
  });
}

test("an explicitly selected remote Engine keeps authority on a gateway", t => {
  assert.equal(launcher(t, "linux-amd64", {
    ELASTOS_BROWSER_VM_CONTROL_LAUNCHER: "/fixture/home/bin/browser-vm-remote-vz-launcher",
  }), "/fixture/home/bin/browser-vm-remote-vz-launcher");
});

test("Mac preserves its explicit native supervisor path", t => {
  assert.equal(launcher(t, "darwin-arm64", {
    ELASTOS_BROWSER_VM_VZ_SUPERVISOR: "/fixture/selected/browser-vz-engine-supervisor",
  }), "/fixture/selected/browser-vz-engine-supervisor");
});

test("the actual prewarm command explains an unsupported local host", t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "browser-owner-default-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("ELASTOS_")));
  const result = spawnSync(process.execPath, [fileURLToPath(new URL("./browser-vm-engine-supervisor.mjs", import.meta.url))], {
    encoding: "utf8", timeout: 3000, env: { ...env,
      ELASTOS_BROWSER_VM_PLATFORM: "linux-amd64", ELASTOS_BROWSER_VM_DATA_DIR: root,
      ELASTOS_BROWSER_VM_CONTROL_SOCKET: path.join(root, "control.sock"),
      ELASTOS_BROWSER_VM_PREWARM_CONTROL_SERVICE: "1",
    },
  });
  assert.equal(result.status, 1, result.stderr);
  const error = JSON.parse(result.stderr.trim());
  assert.equal(error.code, "host_unsupported");
  assert.match(error.message, /approved remote Browser Engine/);
  assert.equal(fs.existsSync(path.join(root, "control.sock.start.lock")), false);
});

// Prewarm on a host without a local Engine takes the start lock, then answers
// "host_unsupported"; with the lock held it answers "startup_busy" instead.
function lockedHome(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "browser-start-lock-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("ELASTOS_")));
  const prewarm = () => {
    const result = spawnSync(process.execPath, [fileURLToPath(new URL("./browser-vm-engine-supervisor.mjs", import.meta.url))], {
      encoding: "utf8", timeout: 15000, env: { ...env,
        ELASTOS_BROWSER_VM_PLATFORM: "linux-amd64", ELASTOS_BROWSER_VM_DATA_DIR: root,
        ELASTOS_BROWSER_VM_CONTROL_SOCKET: path.join(root, "control.sock"),
        ELASTOS_BROWSER_VM_PREWARM_CONTROL_SERVICE: "1",
      } });
    assert.equal(result.status, 1, result.stderr);
    return JSON.parse(result.stderr.trim()).code;
  };
  return { root, prewarm };
}

test("what an earlier start left in its lock file does not block the next start", t => {
  const { root, prewarm } = lockedHome(t);
  for (const name of ["control.sock.start.lock", "control.sock.start.flock"]) {
    // Empty, cut off, and with the number of a process that lives (also one of
    // another account: 1 is the system's first process).
    for (const left of ["", '{"schema":', ...[1, process.pid].map(pid => JSON.stringify({
      schema: "elastos.browser.vm-control-startup-lock/v1", pid, token: "a".repeat(32), created_at: new Date().toISOString(),
    }))]) {
      fs.writeFileSync(path.join(root, name), left);
      assert.equal(prewarm(), "host_unsupported", `${name}: ${left}`);
    }
  }
  assert.equal(fs.existsSync(path.join(root, "control.sock.start.lock")), false);
});

test("a start keeps its lock while it lives, and a killed one gives it back", async t => {
  const { root, prewarm } = lockedHome(t);
  const source = fs.readFileSync(new URL("./browser-vm-engine-supervisor.mjs", import.meta.url), "utf8");
  const lock = source.slice(source.indexOf("const STARTUP_LOCK_TOOL"), source.indexOf("// Returns how the service was obtained"));
  const owner = spawn(process.execPath, ["--input-type=module", "-e", `
    import fs from "node:fs"; import path from "node:path"; import { spawn } from "node:child_process";
    ${lock}
    if (await tryAcquireStartupLock(${JSON.stringify(path.join(root, "control.sock.start.flock"))})) console.log("mine");
    setInterval(() => {}, 1000);`], { stdio: ["ignore", "pipe", "inherit"] });
  t.after(() => owner.kill("SIGKILL"));
  await new Promise(resolve => owner.stdout.once("data", resolve));
  assert.equal(prewarm(), "control_service_startup_busy");
  owner.kill("SIGKILL");
  await new Promise(resolve => owner.once("exit", resolve));
  assert.equal(prewarm(), "host_unsupported");
});

test("a start ends at once when its lock ends, and says why when the lock cannot be taken", async t => {
  const { root, prewarm } = lockedHome(t);
  // An older service that says it stops, and stays, keeps this start inside its lock.
  const service = http.createServer((request, response) => {
    request.resume();
    response.setHeader("content-type", "application/json");
    response.end(JSON.stringify(request.url === "/status"
      ? { schema: "elastos.browser.vm-control-service.status/v1", ok: true, config_fingerprint: "other" }
      : { schema: "elastos.browser.vm-control-service.shutdown-accepted/v1", accepted: true }));
  });
  await new Promise(resolve => service.listen(path.join(root, "control.sock"), resolve));
  fs.mkdirSync(path.join(root, "bin"));
  for (const name of ["service", "launcher"]) fs.writeFileSync(path.join(root, "bin", name), "#!/bin/sh\nexec sleep 20\n", { mode: 0o755 });
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("ELASTOS_")));
  const start = spawn(process.execPath, [fileURLToPath(new URL("./browser-vm-engine-supervisor.mjs", import.meta.url))], {
    stdio: ["ignore", "ignore", "pipe"], env: { ...env,
      ELASTOS_BROWSER_VM_PLATFORM: "darwin-arm64", ELASTOS_BROWSER_VM_DATA_DIR: root,
      ELASTOS_BROWSER_VM_CONTROL_SOCKET: path.join(root, "control.sock"), ELASTOS_BROWSER_VM_PREWARM_CONTROL_SERVICE: "1",
      ELASTOS_BROWSER_VM_CONTROL_SERVICE: path.join(root, "bin/service"), ELASTOS_BROWSER_VM_CONTROL_LAUNCHER: path.join(root, "bin/launcher"),
      ELASTOS_BROWSER_VM_CONTROL_LOG: path.join(root, "control.log"),
    } });
  t.after(() => { start.kill("SIGKILL"); service.closeAllConnections(); service.close(); });
  let stderr = "";
  start.stderr.on("data", chunk => { stderr += chunk; });
  const ended = new Promise(resolve => start.once("exit", resolve));
  const lockFile = path.join(root, "control.sock.start.flock");
  const helper = () => spawnSync("pgrep", ["-f", `^/usr/bin/(lockf|flock) .*${lockFile}`], { encoding: "utf8" }).stdout.trim().split("\n").filter(Boolean)[0];
  for (let i = 0; i < 100 && !helper(); i += 1) await new Promise(resolve => setTimeout(resolve, 20));
  await new Promise(resolve => setTimeout(resolve, 300));
  const pid = helper();
  assert.ok(pid, `the start holds its lock: ${stderr}`);
  assert.equal(start.exitCode, null);
  const killed = Date.now();
  process.kill(Number(pid), "SIGKILL");
  await ended;
  assert.ok(Date.now() - killed < 3000, "the start went on without its lock");
  assert.equal(JSON.parse(stderr.trim().split("\n").at(-1)).code, "control_service_startup_lock_lost");
  service.closeAllConnections();
  await new Promise(resolve => service.close(resolve));
  assert.equal(prewarm(), "host_unsupported");
  // A lock that cannot be opened is no other start, and no lost one.
  fs.chmodSync(lockFile, 0o000);
  assert.equal(prewarm(), "control_service_startup_unavailable");
});
