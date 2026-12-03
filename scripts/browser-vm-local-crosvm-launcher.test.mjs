import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import { spawn, spawnSync } from "node:child_process";
import vm from "node:vm";
import test from "node:test";
import { browserVmVcpus, prepareProfileDisk, requireLinuxNetwork, linuxTmpfileFlag } from "./browser-vm-local-crosvm-launcher.mjs";

const source = fs.readFileSync(new URL("./browser-vm-local-crosvm-launcher.mjs", import.meta.url), "utf8");

test("Linux vCPUs reserve host capacity", () => {
  assert.deepEqual([1, 2, 4, 6, 8, 16].map(cpus => browserVmVcpus("linux", cpus)),
    ["1", "2", "2", "4", "4", "4"]);
});

test("Mac vCPUs stay at two", () => {
  for (const cpus of [1, 2, 4, 6, 8, 16]) {
    assert.equal(browserVmVcpus("darwin", cpus), "2", `Mac CPUs: ${cpus}`);
  }
});

test("explicit vCPUs win and invalid values are rejected", () => {
  for (const platform of ["linux", "darwin"]) {
    for (const cpus of [1, 2, 4, 6, 8, 16]) {
      assert.equal(browserVmVcpus(platform, cpus, "5"), "5");
    }
  }
  for (const value of ["", "0", "-1", "1.5", "two", "256", "258", "4294967295"]) {
    assert.throws(() => browserVmVcpus("linux", 6, value), /integer in 1\.\.255/);
  }
});

test("the launcher entry point also runs through a symlink", t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "browser-vcpu-entry-"));
  const link = path.join(root, "launcher.mjs");
  t.after(() => { fs.unlinkSync(link); fs.rmdirSync(root); });
  fs.symlinkSync(new URL("./browser-vm-local-crosvm-launcher.mjs", import.meta.url), link);
  const result = spawnSync(process.execPath, [link], { input: "{", encoding: "utf8", timeout: 5000 });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /request is invalid JSON/);
});

test("Linux launcher uses ordinary commands for launch and cleanup", () => {
  assert.doesNotMatch(source, /sudo/i);
  assert.doesNotMatch(source, /prepareTap|prepareFirewall|assertFirewallToolAvailable/);
});

test("Runtime Browser helpers and adapter contain no escalation command", () => {
  for (const file of ["browser-vm-linux-network.py", "browser-vm-control-service.mjs", "browser-vm-engine-supervisor.mjs",
    "browser-vm-artifact-preflight.sh", "browser-vm-engine-preflight.sh", "browser-runtime-turn.mjs",
    "../capsules/browser-engine-adapter/src/main.rs", "../capsules/browser-engine-adapter/src/supervisor.rs",
    "../elastos/crates/elastos-server/src/api/gateway_browser_engine.rs"]) {
    assert.equal(/sudo/i.test(fs.readFileSync(new URL(file, import.meta.url), "utf8")), false, file);
  }
});

function networkApi(t, result) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "browser-network-command-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  fs.mkdirSync(path.join(root, "bin"));
  const script = path.join(root, "bin/browser-vm-local-crosvm-launcher.mjs");
  const calls = [];
  return { root, calls, run: () => requireLinuxNetwork(script, (command, args) => {
    calls.push([command, args]); return result;
  }) };
}

test("missing Linux setup refuses launch with one root command", t => {
  const api = networkApi(t, { status: 1, stderr: "Browser network setup is required.\nAs root, run:\n/usr/bin/python3 -I /usr/local/lib/elastos/browser-vm-linux-network.py setup --user elastos-agent\n" });
  assert.throws(api.run, /As root, run:/);
  assert.equal(api.calls.length, 1);
  assert.deepEqual(api.calls[0], ["python3", ["-I", "-B", "-X", "pycache_prefix=/dev/null/elastos-python", path.join(api.root, "scripts/browser-vm-linux-network.py"), "check"]]);
});

test("a failed helper command names the root-owned repair copy", t => {
  const api = networkApi(t, { status: 1, stderr: "" });
  assert.throws(api.run, /As root, run:\n\/usr\/bin\/python3 -I \/usr\/local\/lib\/elastos\/browser-vm-linux-network\.py setup --user/);
});

test("existing Browser CI step runs the Linux network tests", () => {
  const ci = fs.readFileSync(new URL("../.github/workflows/ci.yml", import.meta.url), "utf8");
  const sourceGate = fs.readFileSync(new URL("./test-source-gate.sh", import.meta.url), "utf8");
  assert.match(ci, /run: \.\/scripts\/test-source-gate\.sh release/);
  assert.match(sourceGate, /python3 scripts\/browser-vm-linux-network\.test\.py/);
  assert.doesNotMatch(ci, /python3 scripts\/browser-vm-linux-network\.test\.py/);
  assert.match(ci, /run: \.\/scripts\/test-behaviour\.sh/);
});

test("crosvm command consumes the prepared TAP and addresses", () => {
  const calls = [];
  const child = { once() {} };
  const context = vm.createContext({ path, os: { arch: () => "arm64" }, process: { env: {} },
    fs: { openSync: () => 10, mkdirSync() {} }, hasTurnServer: () => true, iceBootConfigHex: () => "",
    profileKey: () => "profile",
    spawnTracked(command, args, options) { calls.push([command, args, options]); return child; },
    spawnWithCheckedRootfs(command, args, options) { calls.push([command, args, options]); return child; },
  });
  const start = source.indexOf("function startCrosvm(");
  const end = source.indexOf("\nfunction tailFile(", start);
  const startCrosvm = vm.runInContext(`${source.slice(start, end)}\nstartCrosvm`, context);
  startCrosvm({ crosvm: "/fixture/crosvm", vcpus: browserVmVcpus("linux", 6), kernel: "/fixture/kernel", initrd: "/fixture/initrd",
    rootfs: "/fixture/rootfs", sessionDir: "/fixture/session", profile: { profileKey: "profile", diskPath: "/fixture/profile.ext4", initialize: true, lockFd: 42 }, iceConfig: {},
    launch: { display_mode: "webrtc_remote_display" },
    network: { tapName: "ebv3e9s0", hostIp: "192.168.200.1", guestIp: "192.168.200.2", prefix: 30, mac: "02:eb:00:03:e9:00" } });
  assert.equal(calls.length, 1);
  assert.deepEqual(JSON.parse(JSON.stringify(calls[0][2].stdio)), ["ignore", 10, 10, 42]);
  assert.equal(calls[0][0], "/fixture/crosvm");
  const args = calls[0][1];
  assert.equal(args[args.indexOf("--cpus") + 1], "4");
  assert.equal(args[args.indexOf("--net") + 1], "tap-name=ebv3e9s0,mac=02:eb:00:03:e9:00");
  assert.deepEqual(Array.from(args.entries()).filter(([, v]) => v === "--block").map(([i]) => args[i + 1]), ["path=/fixture/rootfs,root=true", "path=/fixture/profile.ext4"]);
  assert.match(args[args.indexOf("-p") + 1], /elastos.browser_profile_disk=required/);
  assert.match(args[args.indexOf("-p") + 1], /elastos.browser_profile_initialize=new/);
  assert.match(args[args.indexOf("-p") + 1], /elastos.browser_host_ip=192\.168\.200\.1/);
  assert.match(args[args.indexOf("-p") + 1], /elastos.browser_guest_ip=192\.168\.200\.2/);
});

test("session TURN relays only to its own relay address on the leased slot", async () => {
  const calls = [];
  const child = { once() {} };
  const context = vm.createContext({ path, fs: { openSync: () => 10, closeSync() {} }, logPhase() {},
    turnserverBin: () => "/fixture/turnserver", waitForTcpListener: async () => {},
    spawnTracked(command, args) { calls.push(args); return child; } });
  const start = source.indexOf("async function startSessionTurnServer(");
  const end = source.indexOf("\nfunction spawnTracked(", start);
  const startSessionTurnServer = vm.runInContext(`${source.slice(start, end)}\nstartSessionTurnServer`, context);
  await startSessionTurnServer({ network: { hostIp: "192.168.200.1" }, sessionDir: "/fixture/session",
    turn: { port: 41000, relay: { min: 49152, max: 49215 }, username: "u", credential: "c" } });
  const args = Array.from(calls[0]);
  // coturn admits an allowed peer before its denied ranges; loopback stays denied.
  assert.deepEqual(args.filter((arg) => /peer/.test(arg)), [
    "--no-multicast-peers",
    "--allowed-peer-ip=192.168.200.1",
    "--denied-peer-ip=0.0.0.0-255.255.255.255",
    "--denied-peer-ip=::-ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
  ]);
  assert.ok(args.includes("--no-tcp-relay"), "RFC 6062 TCP relays must stay off");
  assert.equal(args[args.indexOf("--relay-ip") + 1], "192.168.200.1");
});

test("real launcher stops before VM commands when setup is absent", async t => {
  const root = fs.mkdtempSync("/tmp/ebv165-");
  const socket = path.join(root, "relay.sock");
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  // Only the request socket type is a fixture; this sandbox blocks listeners.
  const preload = path.join(root, "socket-fixture.mjs");
  fs.writeFileSync(preload, `import fs from "node:fs"; const original = fs.statSync;
    fs.statSync = (file, ...args) => file === ${JSON.stringify(socket)} ? { isSocket: () => true } : original(file, ...args);`);
  fs.mkdirSync(path.join(root, "bin"));
  fs.mkdirSync(path.join(root, "scripts"));
  const installed = path.join(root, "bin/browser-vm-local-crosvm-launcher.mjs");
  fs.writeFileSync(installed, source);
  const helper = fs.readFileSync(new URL("./browser-vm-linux-network.py", import.meta.url), "utf8");
  fs.copyFileSync(new URL("./browser-python.mjs", import.meta.url), path.join(root, "scripts/browser-python.mjs"));
  fs.writeFileSync(path.join(root, "scripts/browser-vm-linux-network.py"),
    helper.replace("RUN = Path('/run/elastos-browser')", `RUN = Path(${JSON.stringify(path.join(root, "absent-setup"))})`));
  for (const file of ["kernel", "rootfs", "initrd", "crosvm"]) fs.writeFileSync(path.join(root, file), "fixture");
  const requestFile = path.join(root, "request.json");
  fs.writeFileSync(requestFile, JSON.stringify({ schema: "elastos.browser.vm-engine.open/v1", launch_request: {
    schema: "elastos.browser.engine.launch-request/v1", adapter: "fixture", stream_id: "fixture",
    engine: "chromium_microvm", display_mode: "webrtc_remote_display", network_mode: "runtime_net_only",
    direct_network: false, wallet_injection: false, relay_ipc: { kind: "unix_socket", path: socket },
  } }));
  // A regular stdin file avoids a nonblocking pipe read race in the fixture.
  const requestFd = fs.openSync(requestFile, "r");
  t.after(() => fs.closeSync(requestFd));
  const result = spawnSync(process.execPath, ["--import", preload, installed], {
    env: { ...process.env, ELASTOS_BROWSER_VM_DATA_DIR: root, ELASTOS_BROWSER_VM_ROOT: path.join(root, "sessions"),
      ELASTOS_BROWSER_VM_KERNEL: path.join(root, "kernel"), ELASTOS_BROWSER_VM_ROOTFS: path.join(root, "rootfs"),
      ELASTOS_BROWSER_VM_INITRD: path.join(root, "initrd"), ELASTOS_BROWSER_VM_CROSVM_BIN: path.join(root, "crosvm") },
    stdio: [requestFd, "pipe", "pipe"], encoding: "utf8", timeout: 5000,
  });
  assert.equal(result.status, 1, result.stderr);
  // A root-run CI uses the explicit ordinary-user refusal instead.
  if (process.getuid() === 0) {
    assert.match(result.stderr, /Run Browser as its ordinary Home user/);
  } else {
    assert.ok(result.stderr.includes(`As root, run:\n/usr/bin/python3 -I /usr/local/lib/elastos/browser-vm-linux-network.py setup --user ${os.userInfo().username}`), result.stderr);
  }
  assert.equal(result.stdout, "");
  assert.deepEqual(fs.readdirSync(path.join(root, "sessions")), []);
});

function profileFixture(t) {
  const root = fs.mkdtempSync("/tmp/ebv-profile-");
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  fs.mkdirSync(path.join(root, "bin"));
  fs.symlinkSync("/usr/bin/python3", path.join(root, "bin/python3"));
  const profile = { schema: "elastos.browser.profile/v1", scope: "active_principal",
    storage: "principal_owned_profile_disk", profile_key: `profile-${"a".repeat(64)}`,
    disk_path: path.join(root, "principal/BrowserProfiles/default/profile.ext4") };
  const env = { ELASTOS_BROWSER_VM_PROFILE_DISK_MIB: "128" };
  return { root, profile, env, prepare: () => prepareProfileDisk(profile, root, env) };
}

test("profile disk is sparse, private and created once; unfinished initialization stays preserved", t => {
  const f = profileFixture(t), prepared = f.prepare();
  try {
    const stat = fs.statSync(f.profile.disk_path);
    assert.equal(stat.size, 128 * 1024 * 1024);
    assert.equal(stat.mode & 0o777, 0o600);
    assert.ok(stat.blocks * 512 < stat.size);
    assert.equal(prepared.initialize, true);
    assert.throws(f.prepare, /resources_in_use/);
  } finally { fs.closeSync(prepared.lockFd); }
  assert.throws(f.prepare, /profile_recovery_required/);
  assert.equal(fs.statSync(f.profile.disk_path).size, 128 * 1024 * 1024);
});

test("existing profile bytes survive reopening and disk aliases are refused", t => {
  const f = profileFixture(t);
  fs.mkdirSync(path.dirname(f.profile.disk_path), { recursive: true });
  const bytes = Buffer.from("committed ext4 fixture");
  fs.writeFileSync(f.profile.disk_path, bytes);
  const prepared = f.prepare();
  assert.equal(prepared.initialize, false);
  fs.closeSync(prepared.lockFd);
  assert.deepEqual(fs.readFileSync(f.profile.disk_path), bytes);
  const alias = path.join(f.root, "alias");
  fs.linkSync(f.profile.disk_path, alias);
  assert.throws(f.prepare, /one regular-file identity/);
  fs.unlinkSync(alias);
  fs.renameSync(f.profile.disk_path, alias);
  fs.symlinkSync(alias, f.profile.disk_path);
  assert.throws(f.prepare);
  assert.deepEqual(fs.readFileSync(alias), bytes);
});

test("invalid profile sizing stops before disk creation", t => {
  const f = profileFixture(t);
  f.env.ELASTOS_BROWSER_VM_PROFILE_DISK_MIB = "garbage";
  assert.throws(f.prepare, /128..65536/);
  assert.equal(fs.existsSync(f.profile.disk_path), false);
});

test("kernel profile lock follows an inherited writer descriptor after launcher ownership ends", async t => {
  const f = profileFixture(t);
  fs.mkdirSync(path.dirname(f.profile.disk_path), { recursive: true });
  fs.writeFileSync(f.profile.disk_path, "committed ext4 fixture");
  const prepared = f.prepare();
  const writer = spawn(process.execPath, ["-e", "process.stdout.write('ready'); setInterval(() => {}, 1000)"],
    { stdio: ["ignore", "pipe", "pipe", prepared.lockFd] });
  t.after(() => writer.kill("SIGKILL"));
  await new Promise((resolve, reject) => { writer.once("error", reject); writer.stdout.once("data", resolve); });
  fs.closeSync(prepared.lockFd);
  assert.throws(f.prepare, /resources_in_use/);
  const exited = new Promise(resolve => writer.once("exit", resolve));
  writer.kill("SIGKILL");
  await exited;
  const reopened = f.prepare();
  assert.equal(reopened.initialize, false);
  fs.closeSync(reopened.lockFd);
});

test("prepared rootfs pool boots only copies of the admitted image across update and Undo", t => {
  const root = fs.mkdtempSync("/tmp/ebv-pool-");
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const rootfs = path.join(root, "browser-vm/rootfs.ext4");
  const poolDir = path.join(root, "browser-vm/rootfs-pool");
  const bin = path.join(root, "fixture-bin");
  fs.mkdirSync(poolDir, { recursive: true });
  fs.mkdirSync(bin);
  // The refill's GNU cp options are outside this test; the copy is real.
  fs.writeFileSync(path.join(bin, "cp"), "#!/bin/sh\nexec /bin/cp \"$3\" \"$4\"\n", { mode: 0o755 });
  const sha = (bytes) => crypto.createHash("sha256").update(bytes).digest("hex");
  const install = (bytes) => {
    fs.writeFileSync(rootfs, bytes);
    fs.writeFileSync(path.join(root, "browser-vm/browser-vm-rootfs-manifest.json"),
      JSON.stringify({ sha256: sha(bytes), size: Buffer.byteLength(bytes) }));
  };
  const context = vm.createContext({ fs, path, process: { env: {} }, ROOTFS_POOL_DIR_ENV: "pool",
    ROOTFS_MANIFEST_ENV: "ELASTOS_BROWSER_VM_ROOTFS_MANIFEST", logPhase() {},
    validateAbsolutePath(file) { assert.ok(path.isAbsolute(file)); } });
  const start = source.indexOf("// Pool copies carry the admitted rootfs hash");
  const end = source.indexOf("\nfunction rootfsPoolRefillScript(", start);
  const api = vm.runInContext(`${source.slice(start, end)}\n({ admittedRootfsSha256, acquirePreparedRootfs })`, context);
  const refill = () => {
    const result = spawnSync(process.execPath, [new URL("./browser-vm-prepare-rootfs-pool.mjs", import.meta.url).pathname,
      "--data-dir", root, "--count", "1"], { env: { ...process.env, PATH: `${bin}:${process.env.PATH}` }, encoding: "utf8" });
    assert.equal(result.status, 0, result.stderr);
  };
  let launches = 0;
  const boot = () => {
    const launchRootfs = path.join(root, `session-${launches += 1}.ext4`);
    const imageSha256 = api.admittedRootfsSha256(rootfs, root);
    if (!api.acquirePreparedRootfs({ poolDir, launchRootfs, imageSha256 })) {
      refill();
      assert.ok(api.acquirePreparedRootfs({ poolDir, launchRootfs, imageSha256 }));
    }
    return fs.readFileSync(launchRootfs, "utf8");
  };

  install("image one");
  fs.writeFileSync(path.join(poolDir, "rootfs-legacy-name.ext4"), "unlabelled copy");
  refill();
  refill();
  assert.equal(boot(), "image one");
  assert.equal(fs.readdirSync(poolDir).some((name) => name.includes("legacy")), false);
  install("image two, updated");
  assert.equal(boot(), "image two, updated");
  refill();
  install("image one");
  assert.equal(boot(), "image one", "Undo must not boot the updated image's pooled copy");
  assert.deepEqual(fs.readdirSync(poolDir).filter((name) => !name.startsWith(`rootfs-${sha("image one")}-`)), []);
  fs.writeFileSync(path.join(root, "browser-vm/browser-vm-rootfs-manifest.json"), JSON.stringify({ sha256: sha("other"), size: 1 }));
  assert.throws(() => api.admittedRootfsSha256(rootfs, root), /does not describe/);
});


test("actual crosvm handoff refuses rootfs replacement after Runtime image admission", t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "browser-checked-boot-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  let seed = path.join(root, "seed.ext4");
  const disk = path.join(root, "launch.ext4");
  const bytes = "Runtime checked rootfs";
  const fileIdentity = (file, link = false) => {
    const stat = link ? fs.lstatSync(file, { bigint: true }) : fs.statSync(file, { bigint: true });
    return { dev: stat.dev, ino: stat.ino, len: stat.size, mode: stat.mode,
      mtime: [stat.mtimeNs / 1000000000n, stat.mtimeNs % 1000000000n],
      ctime: [stat.ctimeNs / 1000000000n, stat.ctimeNs % 1000000000n] };
  };
  const bootFiles = { kernel: path.join(root, "vmlinux"), initrd: path.join(root, "initrd") };
  const bootBytes = { kernel: "admitted kernel", initrd: "admitted initrd" };
  let boots = 0;
  let swapAtSpawn = false;
  const context = vm.createContext({ fs, path, crypto, Buffer, os, process: { platform: process.platform, arch: process.arch, env: { ELASTOS_BROWSER_VM_CROSVM_PIVOT_ROOT: root } },
    hasTurnServer: () => true, iceBootConfigHex: () => "",
    spawnTracked(_command, args, options) {
      boots++;
      if (swapAtSpawn) {
        fs.renameSync(disk, `${disk}.old`);
        fs.writeFileSync(disk, "replacement at spawn");
        for (const file of Object.values(bootFiles)) {
          fs.renameSync(file, `${file}.old`);
          fs.writeFileSync(file, "replacement at spawn");
        }
      }
      const block = args[args.indexOf("--block") + 1];
      const match = /^path=\/proc\/self\/fd\/(\d+),root=true$/.exec(block);
      // This child consumes the same inherited boot descriptor as crosvm.
      const reader = match ? Number(match[1]) : disk;
      const result = spawnSync(process.execPath, ["-e", `process.stdout.write(require('fs').readFileSync(${JSON.stringify(reader)}))`],
        { stdio: ["ignore", "pipe", "pipe", ...options.stdio.slice(3)], encoding: "utf8" });
      assert.equal(result.status, 0, result.stderr);
      assert.equal(result.stdout, bytes, "boot consumed replacement rootfs bytes");
      assert.ok(match, "boot reopened a named rootfs path");
      for (const [role, arg] of [["kernel", args.at(-1)], ["initrd", args[args.indexOf("--initrd") + 1]]]) {
        const fd = /^\/proc\/self\/fd\/(\d+)$/.exec(arg);
        assert.ok(fd, `boot reopened a named ${role} path`);
        const result = spawnSync(process.execPath, ["-e", `process.stdout.write(require('fs').readFileSync(${Number(fd[1])}))`],
          { stdio: ["ignore", "pipe", "pipe", ...options.stdio.slice(3)], encoding: "utf8" });
        assert.equal(result.status, 0, result.stderr);
        assert.equal(result.stdout, bootBytes[role], `boot consumed replacement ${role} bytes`);
        assert.equal(fs.fstatSync(options.stdio[Number(fd[1])]).nlink, 0);
      }
      assert.equal(fs.fstatSync(options.stdio.at(-1)).nlink, 0, "boot disk has a writable directory entry");
      return { once() {} };
    },
  });
  const start = source.indexOf("export function linuxTmpfileFlag");
  const fallback = source.indexOf("function startCrosvm(");
  const end = source.indexOf("\nfunction tailFile(", fallback);
  const startCrosvm = vm.runInContext(`${source.slice(start < 0 ? fallback : start, end).replace("export function", "function")}\nstartCrosvm`, context);
  const admit = () => {
    fs.writeFileSync(seed, bytes);
    fs.writeFileSync(disk, bytes);
    const identity = fileIdentity(seed);
    const bootIdentity = {};
    for (const [role, file] of Object.entries(bootFiles)) {
      fs.writeFileSync(file, bootBytes[role]);
      const identity = fileIdentity(file);
      bootIdentity[role] = { link: identity, target: { ...identity, len: bootBytes[role].length },
        sha256: crypto.createHash("sha256").update(bootBytes[role]).digest("hex") };
    }
    return { link: identity, target: { ...identity, len: bytes.length }, ...bootIdentity,
      sha256: crypto.createHash("sha256").update(bytes).digest("hex") };
  };
  const lockFd = fs.openSync(root, "r");
  t.after(() => fs.closeSync(lockFd));
  const boot = (verifiedRootfs) => startCrosvm({ crosvm: "fixture", kernel: bootFiles.kernel, initrd: bootFiles.initrd,
    rootfs: disk, seed, verifiedRootfs, sessionDir: root, profile: { profileKey: "fixture", diskPath: "profile", lockFd },
    iceConfig: {}, launch: {}, network: {}, vcpus: "1" });
  // Each refused attempt reaches the production start function, before spawn.
  for (const role of ["kernel", "initrd"]) {
    const admitted = admit();
    fs.renameSync(bootFiles[role], `${bootFiles[role]}.old`);
    fs.writeFileSync(bootFiles[role], bootBytes[role]);
    assert.throws(() => boot(admitted), /changed after Runtime admission/);
    assert.equal(boots, 0, `${role} replacement reached VM start`);
    const modified = admit();
    fs.writeFileSync(bootFiles[role], "X".repeat(bootBytes[role].length));
    assert.throws(() => boot(modified), /changed after Runtime admission/);
    assert.equal(boots, 0);
    const wrongDigest = admit();
    wrongDigest[role].sha256 = "0".repeat(64);
    assert.throws(() => boot(wrongDigest), /differs from Runtime checked bytes/);
    assert.equal(boots, 0);
    const missing = admit();
    delete missing[role];
    assert.throws(() => boot(missing), /digest and size/);
    assert.equal(boots, 0);
  }
  let admitted = admit();
  fs.renameSync(seed, `${seed}.old`);
  fs.writeFileSync(seed, bytes); // Even an identical replacement lost admission.
  assert.throws(() => boot(admitted), /changed after Runtime admission/);
  assert.equal(boots, 0);
  admitted = admit();
  fs.renameSync(disk, `${disk}.old`);
  fs.writeFileSync(disk, "X".repeat(bytes.length));
  assert.throws(() => boot(admitted), /differs from Runtime checked bytes/);
  assert.equal(boots, 0);
  admitted = admit();
  fs.writeFileSync(seed, "X".repeat(bytes.length));
  assert.throws(() => boot(admitted), /changed after Runtime admission/);
  assert.equal(boots, 0);
  admitted = admit();
  boot(admitted);
  assert.equal(boots, 1);
  const alias = path.join(root, "seed-link");
  fs.symlinkSync(seed, alias);
  seed = alias;
  admitted.link = fileIdentity(seed, true);
  for (const role of ["kernel", "initrd"]) {
    const alias = `${bootFiles[role]}-link`;
    fs.symlinkSync(bootFiles[role], alias);
    bootFiles[role] = alias;
    admitted[role].link = fileIdentity(alias, true);
  }
  // Match the Runtime wire format, including exact decimal identity strings.
  admitted = JSON.parse(JSON.stringify(admitted, (_key, value) => typeof value === "bigint" ? value.toString() : value));
  boot(admitted);
  assert.equal(boots, 2);
  swapAtSpawn = true;
  boot(admitted);
  assert.equal(boots, 3);
  assert.equal(fs.readFileSync(disk, "utf8"), "replacement at spawn");
  assert.equal(fs.existsSync(`${disk}.checked`), false);
  for (const role of ["rootfs", "kernel", "initrd"]) {
    assert.equal(fs.existsSync(path.join(root, `${role}.checked`)), false);
  }
});

test("Linux anonymous disk flags use each architecture's directory bit", () => {
  assert.equal(linuxTmpfileFlag("x64", { O_DIRECTORY: 0x10000 }), 0x410000);
  assert.equal(linuxTmpfileFlag("arm64", { O_DIRECTORY: 0x4000 }), 0x404000);
  assert.equal(linuxTmpfileFlag("arm64", { O_TMPFILE: 0x404000 }), 0x404000);
  assert.throws(() => linuxTmpfileFlag("unknown", { O_TMPFILE: 0x410000 }), /architecture/);
});

test("main boots a Runtime open envelope with exact identities and reclaims its prepared copy", async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "browser-main-boot-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const seed = path.join(root, "rootfs.ext4");
  const bytes = "Runtime checked bytes through main";
  fs.writeFileSync(seed, bytes);
  const stat = fs.statSync(seed, { bigint: true });
  // Simulate identities beyond JavaScript's exact numeric range, and POSIX
  // negative seconds with a positive nanosecond remainder.
  const exact = { dev: 9007199254740993n, ino: 18446744073709551614n,
    mtimeNs: -123456789n, ctimeNs: stat.ctimeNs };
  const split = ns => {
    const nanos = ((ns % 1000000000n) + 1000000000n) % 1000000000n;
    return [String((ns - nanos) / 1000000000n), String(nanos)];
  };
  const identity = { dev: String(exact.dev), ino: String(exact.ino), len: bytes.length,
    mode: Number(stat.mode), mtime: split(exact.mtimeNs), ctime: split(exact.ctimeNs) };
  const request = JSON.parse(JSON.stringify({ schema: "elastos.browser.vm-engine.open/v1",
    launch_request: { schema: "elastos.browser.engine.launch-request/v1", adapter: "local", stream_id: "main-test",
      engine: "chromium_microvm", display_mode: "webrtc_remote_display", network_mode: "runtime_net_only",
      direct_network: false, wallet_injection: false, relay_ipc: { kind: "unix_socket", path: "/fixture/relay" },
      verified_rootfs: { link: identity, target: identity, sha256: crypto.createHash("sha256").update(bytes).digest("hex"),
        kernel: { link: identity, target: identity, sha256: crypto.createHash("sha256").update(bytes).digest("hex") },
        initrd: { link: identity, target: identity, sha256: crypto.createHash("sha256").update(bytes).digest("hex") } } } }));
  let boots = 0;
  let prepared;
  const context = vm.createContext({ path, crypto, Buffer, os,
    fs: { ...fs,
      fstatSync(fd, options) {
        const value = fs.fstatSync(fd, options);
        return value.ino === stat.ino ? Object.assign(value, exact) : value;
      },
      statSync(file, options) {
        if (file === "/fixture/relay") return { isSocket: () => true };
        const value = fs.statSync(file, options);
        return file === seed ? Object.assign(value, exact) : value;
      },
      lstatSync(file, options) {
        const value = fs.lstatSync(file, options);
        return file === seed ? Object.assign(value, exact) : value;
      } },
    process: { platform: process.platform, arch: process.arch, env: { ELASTOS_BROWSER_VM_ROOTFS: seed, ELASTOS_BROWSER_VM_KERNEL: seed, ELASTOS_BROWSER_VM_INITRD: seed }, stdout: { write() {} } },
    fileURLToPath: () => "/fixture/launcher.mjs", ROOT_ENV: "ROOT", cleanupFns: [],
    readOpenRequest: () => request, defaultDataDir: () => root, defaultVmRoot: () => root,
    sessionSuffix: () => "session", requireFile() {}, requireLinuxNetwork() {},
    prepareProfileDisk: () => ({ lockFd: 0 }), acquireLinuxNetwork: async () => ({}),
    linuxSessionTurn: () => ({ iceConfig: {}, turn: { port: 1, relay: { min: 2, max: 3 } } }),
    logPhase() {}, startSessionTurnServer: async () => {}, startTcpToUnixBridge: async () => {}, startUnixToTcpBridge: async () => {},
    prepareLaunchRootfs({ launchRootfs }) { prepared = launchRootfs; fs.copyFileSync(seed, prepared); return { mode: "copy" }; },
    browserVmVcpus, hasTurnServer: () => true, iceBootConfigHex: () => "",
    waitForGuestControl: async () => {
      assert.equal(fs.existsSync(prepared), false, "prepared rootfs retained while VM runs");
      throw new Error("fixture reached guest control");
    },
    spawnTracked(_command, args, options) {
      boots++;
      assert.match(args[args.indexOf("--block") + 1], /^path=\/proc\/self\/fd\/\d+,root=true$/);
      const child = spawnSync(process.execPath, ["-e", `process.stdout.write(require('fs').readFileSync(${options.stdio.length - 1}))`],
        { stdio: ["ignore", "pipe", "pipe", ...options.stdio.slice(3)], encoding: "utf8" });
      assert.equal(child.status, 0, child.stderr);
      assert.equal(child.stdout, bytes);
      return { once() {} };
    },
  });
  const validateStart = source.indexOf("function safeId(");
  const validateEnd = source.indexOf("\nfunction defaultDataDir(", validateStart);
  // Keep production envelope validation; stdin is the fixture's serialized wire object.
  vm.runInContext(source.slice(validateStart, validateEnd).replace(/function readOpenRequest\(\) \{[\s\S]*?\n\}/, ""), context);
  const start = source.indexOf("export function linuxTmpfileFlag");
  const end = source.indexOf("\nfunction tailFile(", start);
  vm.runInContext(source.slice(start, end).replace("export function", "function"), context);
  const mainStart = source.indexOf("async function main()");
  const mainEnd = source.indexOf("\nif (process.argv[1]", mainStart);
  const main = vm.runInContext(`${source.slice(mainStart, mainEnd).replace("import.meta.url", '"file:///fixture/launcher.mjs"')}\nmain`, context);
  await assert.rejects(main(), /fixture reached guest control/);
  assert.equal(boots, 1);
});

test("generated crosvm environment boots Runtime-selected files", async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "browser-generated-boot-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const supplied = process.env.ELASTOS_TEST_BROWSER_BOOT_CONFIG;
  for (const release of supplied ? [false] : [false, true]) {
    let fixture;
    if (supplied) {
      fixture = JSON.parse(supplied);
    } else {
      const data = path.join(root, release ? "release" : "aliases");
      const result = spawnSync(process.execPath, [new URL("./browser-source-home-config.mjs", import.meta.url).pathname,
        "--data-dir", data, "--platform", "linux-arm64", "--vm-control-launcher",
        path.join(data, "bin/browser-vm-local-crosvm-launcher"), ...(release ? ["--release-image"] : [])], {
        env: { ELASTOS_BROWSER_VM_TURN_PROGRAM: "/fixture/turnserver", ELASTOS_BROWSER_VZ_TURN_ADVERTISED_HOST: "192.0.2.10" },
        encoding: "utf8",
      });
      assert.equal(result.status, 0, result.stderr);
      fixture = { config: JSON.parse(fs.readFileSync(path.join(data, "config/browser-engine-adapter.json"))),
        paths: release ? ["rootfs.ext4", "vmlinux", "initrd"].map(file => path.join(data, "browser-vm/image-set", file))
          : ["browser-vm/rootfs.ext4", "bin/vmlinux", "browser-vm/initrd"].map(file => path.join(data, file)) };
    }
    const env = fixture.config.adapters[0].supervisor.env;
    const [seed, kernel, initrd] = fixture.paths;
    const identity = stat => {
      const split = ns => [String(ns / 1000000000n), String(ns % 1000000000n)];
      return { dev: String(stat.dev), ino: String(stat.ino), len: Number(stat.size), mode: Number(stat.mode),
        mtime: split(stat.mtimeNs), ctime: split(stat.ctimeNs) };
    };
    const admit = file => ({ link: identity(fs.lstatSync(file, { bigint: true })),
      target: identity(fs.statSync(file, { bigint: true })), sha256: crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex") });
    const files = [seed, kernel, initrd];
    const bytes = ["admitted rootfs", "admitted kernel", "admitted initrd"];
    files.forEach((file, i) => { fs.mkdirSync(path.dirname(file), { recursive: true }); fs.writeFileSync(file, bytes[i]); });
    const verified = { ...admit(seed), kernel: admit(kernel), initrd: admit(initrd) };
    const request = { schema: "elastos.browser.vm-engine.open/v1", launch_request: {
      schema: "elastos.browser.engine.launch-request/v1", adapter: "local", stream_id: "generated",
      engine: "chromium_microvm", display_mode: "webrtc_remote_display", network_mode: "runtime_net_only",
      direct_network: false, wallet_injection: false, relay_ipc: { kind: "unix_socket", path: "/fixture/relay" }, verified_rootfs: verified } };
    let boots = 0;
    const context = vm.createContext({ path, crypto, Buffer, os,
      fs: { ...fs, statSync(file, options) { return file === "/fixture/relay" ? { isSocket: () => true } : fs.statSync(file, options); } },
      process: { platform: process.platform, arch: process.arch, env: { ...env, SESSIONS: root, ELASTOS_BROWSER_VM_CROSVM_PIVOT_ROOT: path.join(root, "pivot") }, stdout: { write() {} } },
      fileURLToPath: () => "/fixture/launcher.mjs", ROOT_ENV: "SESSIONS", cleanupFns: [],
      readOpenRequest: () => request, defaultDataDir: () => env.ELASTOS_BROWSER_VM_DATA_DIR, defaultVmRoot: () => root,
      sessionSuffix: () => "session", requireFile() {}, requireLinuxNetwork() {},
      prepareProfileDisk: () => ({ lockFd: 0 }), acquireLinuxNetwork: async () => ({}),
      linuxSessionTurn: () => ({ iceConfig: {}, turn: { port: 1, relay: { min: 2, max: 3 } } }),
      logPhase() {}, startSessionTurnServer: async () => {}, startTcpToUnixBridge: async () => {}, startUnixToTcpBridge: async () => {},
      prepareLaunchRootfs({ rootfs, launchRootfs }) { fs.copyFileSync(rootfs, launchRootfs); return { mode: "copy" }; },
      browserVmVcpus, hasTurnServer: () => true, iceBootConfigHex: () => "",
      waitForGuestControl: async () => { throw new Error("fixture reached guest control"); },
      spawnTracked(_command, args, options) {
        boots++;
        const refs = [args[args.indexOf("--block") + 1].match(/^path=(.*),root=true$/)[1],
          args.at(-1), args[args.indexOf("--initrd") + 1]];
        const child = spawnSync(process.execPath, ["-e", `const fs = require('fs'); process.stdout.write(JSON.stringify(${JSON.stringify(refs)}.map(p => fs.readFileSync(Number(p.split('/').at(-1)), 'utf8'))))`],
          { stdio: ["ignore", "pipe", "pipe", ...options.stdio.slice(3)], encoding: "utf8" });
        assert.equal(child.status, 0, child.stderr);
        assert.deepEqual(JSON.parse(child.stdout), bytes);
        return { once() {} };
      },
    });
    const validate = source.slice(source.indexOf("function safeId("), source.indexOf("\nfunction defaultDataDir("));
    vm.runInContext(validate.replace(/function readOpenRequest\(\) \{[\s\S]*?\n\}/, ""), context);
    vm.runInContext(source.slice(source.indexOf("export function linuxTmpfileFlag"), source.indexOf("\nfunction tailFile(")).replace("export function", "function"), context);
    const main = vm.runInContext(`${source.slice(source.indexOf("async function main()"), source.indexOf("\nif (process.argv[1]")).replace("import.meta.url", '"file:///fixture/launcher.mjs"')}\nmain`, context);
    await assert.rejects(main(), /fixture reached guest control/);
    assert.equal(boots, 1);
  }
});
