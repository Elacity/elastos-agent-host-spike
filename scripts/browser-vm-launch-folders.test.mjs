import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = readFileSync(new URL("./browser-vm-control-service.mjs", import.meta.url), "utf8");
const start = source.indexOf("function launchRootOfUser(");
const end = source.indexOf("\nfunction ownerMatchesTransportLaunch(", start);
assert.ok(start > 0 && end > start);

function launchPaths(owners, env = {}) {
  const context = vm.createContext({
    path: { join: (...parts) => parts.join("/") },
    fs: { lstatSync: (folder) => Object.hasOwn(owners, folder) ? { uid: owners[folder] } : undefined },
    process: { env, getuid: () => 502 },
  });
  const read = vm.runInContext(`${source.slice(start, end)}\nvzTransportLaunchPaths`, context);
  return read({ binding_hash: `sha256:${"a".repeat(64)}` });
}
const segment = "a".repeat(32);

test("the service looks for a launch where the launcher of the same account keeps it", () => {
  const common = launchPaths({});
  assert.equal(common.session_dir, `/tmp/evzs/vz-${segment}`);
  assert.equal(common.owner_path, `/tmp/evzrc/${segment}/owner.json`);
  assert.deepEqual({ ...launchPaths({ "/tmp/evzs": 502, "/tmp/evzrc": 502 }) }, { ...common });

  // Another account used Browser first. Saved settings can name the common folder.
  const second = launchPaths({ "/tmp/evzs": 501, "/tmp/evzrc": 501 }, { ELASTOS_BROWSER_VM_ROOT: "/tmp/evzs" });
  assert.equal(second.session_dir, `/tmp/evzs-502/vz-${segment}`);
  assert.equal(second.owner_path, `/tmp/evzrc-502/${segment}/owner.json`);
  assert.equal(launchPaths({ "/tmp/evzrc-502": 502 }).socket_dir, `/tmp/evzrc-502/${segment}`);
  assert.equal(launchPaths({}, { ELASTOS_BROWSER_VM_ROOT: "/data/bvm" }).session_dir, `/data/bvm/vz-${segment}`);
});
