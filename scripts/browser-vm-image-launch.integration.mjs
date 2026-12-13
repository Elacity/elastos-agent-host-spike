// Private supervisor for the cold-install test. Pass the same launch through
// the wire contracts on both sides of the control socket and into VZ.
// Run from elastos/ on Apple silicon under the build lease:
// cargo build --offline --manifest-path ../capsules/browser-engine-adapter/Cargo.toml
// cargo build --offline -p elastos-vz --bin browser-vz-engine-supervisor
// cargo test --offline -p elastos-vz --bin browser-vz-engine-supervisor --no-run
// cargo test --offline -p elastos-server --lib browser_image_cold_install_admits_first_launch_without_rehash
import assert from "node:assert/strict";
import { spawnSync, execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { validateLaunchRequest, vmControlOpenRequest } from "./browser-vm-engine-supervisor.mjs";
import { validateVmOpenRequest, vmLauncherRequest } from "./browser-vm-control-service.mjs";

const [, , supervisor, deps, data] = process.argv;
assert.equal(process.env.ELASTOS_BROWSER_ENGINE_REQUEST, undefined);
const launch = JSON.parse(fs.readFileSync(0, "utf8"));
validateLaunchRequest(launch);
const body = JSON.parse(JSON.stringify(vmControlOpenRequest(launch, "darwin-arm64")));
validateVmOpenRequest(body);
const request = vmLauncherRequest(body);
const input = JSON.stringify(request) + "\n";
const preflight = "tests::admitted_boot_image_preflight";
const parserBin = process.env.ELASTOS_TEST_BROWSER_VZ_PARSER ?? fs.readdirSync(deps)
  .filter(name => /^browser_vz_engine_supervisor-[0-9a-f]+$/.test(name))
  .map(name => path.join(deps, name))
  .sort((a, b) => fs.statSync(b).mtimeMs - fs.statSync(a).mtimeMs)
  .find(file => spawnSync(file, ["--list", "--exact", preflight],
    { encoding: "utf8", timeout: 5000 }).stdout?.includes(`${preflight}: test`));
assert.ok(parserBin, `Missing VZ parser in ${deps}. Run cargo test -p elastos-vz --bin browser-vz-engine-supervisor --no-run`);
const host = JSON.parse(execFileSync(supervisor, ["--host-capabilities"]));
const sessions = path.join(data, "sessions");
const initrd = path.join(data, "test-initrd");
fs.copyFileSync(path.join(data, "bin/initrd"), initrd);
// Measure the admitted files before the refusal case replaces the initrd.
const sha256 = file => createHash("sha256").update(fs.readFileSync(file)).digest("hex");
const kernel_sha256 = sha256(path.join(data, "bin/vmlinux"));
const initrd_sha256 = sha256(initrd);
const rootfs_sha256 = sha256(path.join(data, "browser-vm/rootfs.ext4"));
assert.equal(request.launch_request.kernel_sha256, kernel_sha256);
assert.equal(request.launch_request.initrd_sha256, initrd_sha256);
for (const fixture of ["admitted", "swapped"]) {
  if (fixture === "swapped") fs.writeFileSync(initrd, "swapped");
  const options = {
    input, encoding: "utf8", timeout: 5000,
    // fd 3 is the anonymous stream socket in the disposable transport binding.
    stdio: ["pipe", "pipe", "pipe", "pipe"],
    env: {
      ELASTOS_BROWSER_VM_TRACE: "1",
      ELASTOS_BROWSER_VM_DATA_DIR: data,
      ELASTOS_BROWSER_VM_ROOT: sessions,
      ELASTOS_BROWSER_VM_SOCKET_ROOT: path.join(data, "s"),
      ELASTOS_BROWSER_VM_INITRAMFS: initrd,
      // Stop after resolving paths, before setup or VM load.
      ELASTOS_BROWSER_VM_BOOT_ARGS: "elastos.browser_bootstrap_port=0",
    },
  };
  const parser = spawnSync(parserBin, ["--exact", preflight, "--nocapture"],
    { ...options, env: { ...options.env, ELASTOS_TEST_VM_LAUNCH_STDIN: fixture } });
  if (parser.error) throw parser.error;
  assert.equal(parser.status, 0, parser.stderr);
  assert.ok(parser.stdout.includes(`checked forwarded image: ${fixture}`));

  const result = spawnSync(supervisor, [], options);
  if (result.error) throw result.error;
  assert.notEqual(result.status, 0);
  assert.equal(result.stdout, "");
  assert.match(result.stderr, /"state":"did_not_act"/);
  assert.doesNotMatch(result.stderr, /stage=load_vm_start/);
  assert.equal(fs.existsSync(sessions), false);
  if (host.reason === "host_unsupported") {
    assert.match(result.stderr, /Browser needs Apple Virtualization/);
  } else if (fixture === "admitted") {
    assert.match(result.stderr, /stage=resolved_paths/);
  } else {
    assert.match(result.stderr, /initrd_sha256/);
    assert.doesNotMatch(result.stderr, /stage=resolved_paths/);
  }
}
const { verified_rootfs } = request.launch_request;
console.error(JSON.stringify({
  schema: "elastos.browser.engine.launch-error/v1",
  code: "image_preflight_checked",
  message: JSON.stringify({ verified_rootfs, rootfs_sha256, kernel_sha256, initrd_sha256 }),
}));
process.exitCode = 1;
