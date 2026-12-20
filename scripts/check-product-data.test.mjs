import {validateConnectionDisclosures} from './check-product-data.mjs';
import assert from "node:assert/strict";
import test from "node:test";
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, statSync, symlinkSync, unlinkSync, writeFileSync } from "node:fs";
import fs from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { checkProductData, validateProductWording, parsePublishData, validatePublishData, validateCapsule, validateComponents, validateContracts, walletViewAssets, validateWalletViewAssets } from "./check-product-data.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));
const HAS_POSIX_BASH = process.platform !== "win32";
const HAS_MKFIFO = process.platform !== "win32";
const PYTHON_BIN = (() => {
  for (const candidate of ["python3", "python", "py"]) {
    const probe = spawnSync(candidate, ["-c", "print(1)"], { encoding: "utf8", timeout: 5000 });
    if (probe.status === 0) return candidate;
  }
  return "python3";
})();
function canCreateSymlinks() {
  const dir = mkdtempSync(join(tmpdir(), "symlink-probe-"));
  try {
    writeFileSync(join(dir, "target"), "x");
    symlinkSync(join(dir, "target"), join(dir, "link"));
    return true;
  } catch {
    return false;
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}
const HAS_SYMLINKS = canCreateSymlinks();
const FOUR_KEY_BUDGET = {
  capsule_cold_start_ms: 500,
  confined_worker_rss_overhead_mib: 24,
  standard_app_bundle_mib: 2,
  home_idle_ram_mib: 250,
};

test("product wording uses the rejected terms list across release, docs and capsule sources", () => {
  const dir = mkdtempSync(join(tmpdir(), "product-wording-"));
  try {
    const put = (path, text) => {
      mkdirSync(dirname(join(dir, path)), { recursive: true });
      writeFileSync(join(dir, path), text);
    };
    put("scripts/rejected-terms.txt", '# 2026-11-16, Anders: "phone wallet"\nphone wallet\nrejected phrase\n');
    const paths = ["elastos/CHANGELOG.md", "scripts/walletconnect/adapter.mjs", "docs/nested/wallet.md", "capsules/app/browser/view.js", "capsules/app/browser/src/view.ts", "capsules/provider/src/lib.rs", "capsules/_shared/view.mjs"];
    for (const path of paths) put(path, "Connect wallet");
    put("capsules/app/vendor/sdk.js", "phone wallet");
    put("capsules/app/browser/vendor/sdk.js", "phone wallet");
    put("capsules/provider/target/cache.txt", "phone wallet");
    validateProductWording(dir);
    for (const path of paths) {
      for (const text of ["Your PHONE WALLET.", "Your phone\nwallet.", "A rejected phrase."]) {
        put(path, text);
        assert.throws(() => validateProductWording(dir), error => error.message.includes(`${path}:1: rejected term`));
      }
      put(path, "Connect wallet");
    }
    validateProductWording(dir);
    put("scripts/rejected-terms.txt", "# All former terms accepted by the owner.\n");
    for (const path of paths) put(path, "WalletConnect");
    validateProductWording(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("shipped product wording contains no rejected terms", () => validateProductWording(root));
const json = (path) => JSON.parse(readFileSync(resolve(root, path), "utf8"));
const manifests = {};
const paths = [];
for (const base of ["capsules", "elastos/capsules"]) {
  for (const entry of readdirSync(resolve(root, base), { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const path = `${base}/${entry.name}/capsule.json`;
    try {
      const value = json(path);
      manifests[value.name] = value;
      paths.push(path);
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
    }
  }
}
const components = json("components.json");

// Frozen from v2.0.2 manifest.rs (deny_unknown_fields) and setup.rs:2007,4183.
// Permissions, resource limits and MicroVmConfig allow extensions.
test("v2.0.2 can stage first-party provider manifests before cutover", () => {
  const fields = (path, value, allowed) => {
    for (const key of Object.keys(value)) {
      assert.ok(allowed.includes(key), `${path}: v2.0.2 rejects ${key}`);
    }
  };
  for (const path of paths) {
    const m = json(path);
    const name = basename(dirname(path));
    const packaged = components.external[name]?.provider_runtime;
    if (!packaged && m.role !== "provider") continue;
    assert.equal(m.role, "provider", path);
    assert.equal(m.name, name, path);
    validateCapsule(m);
    assert.ok(["microvm", "wasm", "native-provider"].includes(m.type), path);
    assert.ok(m.viewer == null && m.window_policy == null && m.model_content == null, path);
    fields(path, m, [
      "schema", "version", "name", "description", "author", "role", "type", "runtime_abi",
      "bus_contract", "wit_world_sha256", "execution", "projections", "window_policy", "model_content",
      "entrypoint", "requires", "provides", "authority", "capabilities", "interfaces", "resources",
      "permissions", "microvm", "providers", "icon", "viewer", "signature",
    ]);
    assert.deepEqual(Object.keys(m.authority).sort(), ["audit_events", "capabilities", "reason"], path);
    for (const cap of m.authority.capabilities) {
      assert.deepEqual(Object.keys(cap).sort(), ["actions", "operations", "resource"], path);
      for (const action of cap.actions) {
        assert.ok(["read", "write", "execute", "delete", "message", "admin", "buy"].includes(action), path);
      }
      assert.ok(cap.operations.length > 0 && cap.operations.every(op => op.trim()), path);
    }
    for (const req of m.requires ?? []) fields(path, req, ["name", "kind"]);
    for (const iface of m.interfaces ?? []) {
      fields(path, iface, ["id", "version", "description", "methods"]);
      for (const method of iface.methods) {
        fields(path, method, ["id", "description", "risk", "approval", "audit", "resource",
          "operation", "input_schema", "output_schema"]);
      }
    }
    if (packaged) {
      assert.ok(m.icon?.trim() && !m.icon.includes("..") && !m.icon.startsWith("/"), path);
      for (const size of [32, 64, 128, 256]) {
        readFileSync(resolve(root, dirname(path), m.icon, `icon-${size}.png`));
      }
    }
  }
});

const clone = (value) => structuredClone(value);
const shellPublish = readFileSync(resolve(root, "scripts/publish-release.sh"), "utf8");
const rustPublish = readFileSync(resolve(root, "elastos/crates/elastos-server/src/publish.rs"), "utf8");
const publish = parsePublishData(shellPublish, rustPublish);

for (const [name, mutate, message] of [
  ["missing shell default capsule", (_components, lists) => lists.shellDefault = lists.shellDefault.filter((name) => name !== "home-gui"), /shellDefault: published capsules/],
  ["missing Rust Home capsule", (_components, lists) => lists.rustHome = lists.rustHome.filter((name) => name !== "people"), /rustHome: published capsules/],
  ["hidden capsule published as a Home capsule", (_components, lists) => lists.rustHome.push("services"), /rustHome: published capsules/],
  ["missing shell required capsule", (_components, lists) => lists.shellRequired = lists.shellRequired.filter((name) => name !== "wallet-provider"), /shellRequired: missing Home capsule wallet-provider/],
  ["demo capsule in default publication", (_components, lists) => lists.shellDefault.push("gba-emulator"), /shellDefault: published capsules/],
  ["Home installation without publication parity", (value) => value.profiles.home.components = value.profiles.home.components.filter((name) => name !== "assistant"), /published capsules/],
  ["different supported capsule sets", (_components, lists) => lists.shellRequired.push("gba-emulator"), /supported publish capsules must match/],
]) {
  test(`publication data refuse ${name}`, () => {
    const value = clone(components), lists = clone(publish);
    mutate(value, lists);
    assert.throws(() => validatePublishData(value, manifests, lists), message);
  });
}

test("publish parser reads declared values and ignores comments", () => {
  assert.deepEqual(parsePublishData(shellPublish.replace("DEFAULT_CAPSULES=(", "DEFAULT_CAPSULES=( # comment-capsule"), rustPublish.replace('    "shell",', '    "shell", // "comment-capsule"')), publish);
  assert.deepEqual(parsePublishData(shellPublish.replace("\n    home-gui\n", '\n    "home-gui"\n'), rustPublish), publish);
  assert.throws(() => parsePublishData(shellPublish.replace("DEFAULT_CAPSULES=(", "DEFAULT_CAPSULES=(\n    home"), rustPublish), /duplicate entries/);
  assert.throws(() => parsePublishData(shellPublish.replace("DEFAULT_CAPSULES=(", "DEFAULT_CAPSULES=(\n    $(untrusted)"), rustPublish), /invalid publish capsule data/);
  assert.throws(() => parsePublishData(shellPublish, rustPublish.replace('"people"', "true")), /invalid publish capsule data/);
});

for (const [name, shell, rust, message] of [
  ["shell default", shellPublish.replace(/(DEFAULT_CAPSULES=\([\s\S]*?)\n    home-gui\n/, "$1\n"), rustPublish, /shellDefault: published capsules/],
  ["shell required", shellPublish.replace(/(REQUIRED_SUPPORTED_CAPSULES=\([\s\S]*?)\n    wallet-provider\n/, "$1\n"), rustPublish, /shellRequired: missing Home capsule/],
  ["Rust Home", shellPublish, rustPublish.replace(/(const HOME_PUBLISH_CAPSULES:[\s\S]*?)\n    "people",/, "$1"), /rustHome: published capsules/],
]) {
  test(`changed ${name} declared publication data is refused`, () => {
    assert.throws(() => validatePublishData(components, manifests, parsePublishData(shell, rust)), message);
  });
}

test("shipped capsule, profile, catalog and icon data pass together", () => {
  const result = checkProductData();
  assert.equal(result.capsules, paths.length);
  assert(result.capsules > 0 && result.profiles > 0 && result.method_contracts > 0);
});

for (const [name, mutate, message] of [
  ["unknown role", (value) => value.role = "root", /unknown role/],
  ["provider metadata on an app", (value) => value.authority = {}, /provider owns authority/],
  ["host process permission on an app", (value) => value.permissions = { host_process: true }, /provider owns host process/],
  ["guest network permission on an app", (value) => value.permissions = { guest_network: true }, /provider owns host process/],
  ["external app dependency", (value) => value.requires = [{ name: "curl", kind: "external" }], /Runtime owns external/],
  ["raw backend capability", (value) => value.capabilities = ["elastos://chain/*"], /Runtime owns backend/],
  ["raw backend storage", (value) => value.permissions = { storage: ["elastos://wallet/*"] }, /Runtime owns backend/],
  ["provider override", (value) => value.providers = { chain: "other" }, /Runtime owns provider/],
  ["unmanaged microVM ingress", (value) => value.microvm = { http_port: 8080 }, /Runtime owns microVM/],
  ["unsupported resource scheme", (value) => value.capabilities = ["https://example.com"], /invalid capability/],
  ["malformed capability list", (value) => value.capabilities = "", /capabilities must be an array/],
  ["malformed dependency list", (value) => value.requires = "", /requires must be an array/],
  ["wrong projection ABI", (value) => value.runtime_abi = "elastos:bus@v1", /projection ABI/],
  ["entrypoint traversal", (value) => value.entrypoint = "../wallet/browser/index.html", /safe artifact path/],
  ["absolute entrypoint", (value) => value.entrypoint = "/outside/index.html", /safe artifact path/],
  ["missing interfaces", (value) => delete value.interfaces, /interfaces are missing/],
  ["duplicate method ids", (value) => value.interfaces[0].methods.push(value.interfaces[0].methods[0]), /duplicate entries/],
  ["missing method approval", (value) => delete value.interfaces[0].methods[0].approval, /method approval/],
]) {
  test(`capsule refuses ${name}`, () => {
    const value = clone(manifests["archive-manager"]);
    mutate(value);
    assert.throws(() => validateCapsule(value), message);
  });
}

for (const [name, field, invalid, message] of [
  ["archive-manager", "type", "microvm", /projection type/],
  ["home-cli", "type", "native-provider", /projection type/],
  ["home-gui", "type", "microvm", /projection type/],
  ["browser", "execution", "component", /projection execution/],
  ["archive-manager", "execution", null, /projection execution/],
  ["archive-manager", "runtime_abi", "elastos.provider-stdio/v1", /projection ABI/],
  ["archive-manager", "microvm", {}, /projection.*metadata/],
  ["chain-provider", "type", "microvm", /native provider type/],
  ["chain-provider", "type", "wasm", /native provider type/],
  ["chain-provider", "execution", "microvm", /native provider execution/],
  ["chain-provider", "execution", null, /native provider execution/],
  ["chain-provider", "runtime_abi", "elastos.component/v1", /native provider ABI/],
  ["chain-provider", "microvm", {}, /native provider.*metadata/],
  ["chain-provider", "bus_contract", "elastos.runtime-projection/v1", /projection type/],
  ["shell", "type", "wasm", /native host type/],
  ["shell", "execution", null, /native host execution/],
  ["shell", "entrypoint", "arbitrary-program", /native host entrypoint/],
]) {
  test(`${name} refuses contradictory ${field}=${JSON.stringify(invalid)}`, () => {
    const value = clone(manifests[name]);
    if (value.role === "provider") Object.assign(value, {type: "native-provider", execution: "native-provider", runtime_abi: "elastos.provider-stdio/v1", entrypoint: value.name});
    if (name === "shell") Object.assign(value, {type: "native-host", execution: "native-host", runtime_abi: "native-host", entrypoint: "shell"});
    value[field] = invalid;
    assert.throws(() => validateCapsule(value), message);
  });
}

test("old and new provider and web projection formats validate during expansion", () => {
  const old = clone(manifests["chain-provider"]);
  assert.equal(old.type, "microvm");
  assert.equal(old.execution, undefined);
  assert.equal(old.runtime_abi, undefined);
  validateCapsule(old);
  validateCapsule({...old, type: "wasm"});
  validateCapsule({...old, type: "native-provider", execution: "native-provider", runtime_abi: "elastos.provider-stdio/v1", entrypoint: old.name});
  assert.equal(manifests["archive-manager"].type, "wasm");
  validateCapsule(manifests["archive-manager"]);
  validateCapsule({...manifests["archive-manager"], type: "web-projection"});
});

test("shipped execution enums stay readable by released Runtimes", () => {
  for (const manifest of Object.values(manifests)) {
    assert.ok(["wasm", "microvm", "oci", "media", "data"].includes(manifest.type), manifest.name);
    if (manifest.execution) assert.ok(["wasi-receipt", "wasi-app", "web-projection", "component", "microvm", "data"].includes(manifest.execution), manifest.name);
    if (manifest.runtime_abi) assert.ok(["wasi-preview1", "elastos.runtime-projection/v1", "elastos.component/v1", "microvm-linux", "data"].includes(manifest.runtime_abi), manifest.name);
  }
});

test("descriptive types require their execution metadata in both directions", () => {
  for (const [name, message] of [["archive-manager", /projection execution/], ["chain-provider", /native provider execution/], ["shell", /native host execution/]]) {
    const value = clone(manifests[name]);
    value.type = name === "chain-provider" ? "native-provider" : name === "shell" ? "native-host" : "web-projection";
    for (const field of ["execution", "runtime_abi", "bus_contract"]) delete value[field];
    assert.throws(() => validateCapsule(value), message);
  }
});

for (const name of ["home", "system", "services", "people", "documents", "library", "marketplace", "archive-manager", "inbox"]) {
  for (const platform of ["linux-amd64", "linux-arm64"]) {
    test(`${name} refuses missing ${platform} extraction metadata for a changed archive format`, () => {
      const value = clone(components);
      const metadata = clone(value.external[name].platforms[platform] ?? value.external[name].platforms["*"]);
      metadata.release_path = `${name}.zip`;
      delete metadata.extract_path;
      value.external[name].platforms[platform] = metadata;
      assert.throws(() => validateComponents(value, manifests), /archive extraction path/);
    });
  }
}

for (const [name, mutate, message] of [
  ["missing provider namespace", (value) => delete value.provides, /provider needs a resource/],
  ["missing provider authority", (value) => delete value.authority, /provider needs authority/],
  ["empty provider audit events", (value) => value.authority.audit_events = [], /audit events/],
  ["unsupported provider capability", (value) => value.authority.capabilities[0].resource = "https://example.com", /invalid authority/],
  ["malformed provider action", (value) => value.authority.capabilities[0].actions = [null], /actions are empty or invalid/],
]) {
  test(`provider refuses ${name}`, () => {
    const value = clone(manifests["chain-provider"]);
    mutate(value);
    assert.throws(() => validateCapsule(value), message);
  });
}

for (const [name, mutate, message] of [
  ["unsigned payment affordance", (value) => value.wallet.interfaces[0].methods.find((entry) => entry.id === "approval.sign").approval = "runtime_policy", /approval.sign contract/],
  ["raw Browser authority", (value) => value.browser.capabilities.push("elastos://net/stream"), /Runtime owns raw backend/],
  ["missing Browser dependency", (value) => value.browser.requires.pop(), /wallet-provider dependency/],
  ["private Wallet operation exposed", (value) => value["wallet-provider"].interfaces[0].methods.push({ id: "sign" }), /read-only status/],
  ["generic DID signing", (value) => value["did-provider"].authority.capabilities[0].operations.push("sign"), /typed signing intents/],
  ["shell authority mismatch", (value) => value["home-cli"].interfaces[0].methods.find((entry) => entry.id === "shell.switch").approval = "runtime_policy", /common authority/],
  ["missing viewer launch schema", (value) => delete value.documents.interfaces[0].methods.find((entry) => entry.id === "document.open").input_schema, /input_schema/],
]) {
  test(`affordance contracts refuse ${name}`, () => {
    const value = clone(manifests);
    mutate(value);
    assert.throws(() => validateContracts(value), message);
  });
}

for (const [name, mutate, message] of [
  ["unknown profile component", (value) => value.profiles.home.components.push("missing-provider"), /unknown component/],
  ["missing Wallet dependency", (value) => value.profiles.home.components = value.profiles.home.components.filter((entry) => entry !== "wallet-provider"), /Wallet\/Browser dependency/],
  ["Elacity Player without its protected providers", (value) => value.profiles.home.components.push("elacity-player"), /must occur once/],
  ...["services", "content-block-graph-provider", "media-tools"].map((name) =>
    [`hidden ${name} in default Home`, (value) => value.profiles.home.components.push(name), /hidden in 0\.8\.0/]),
  ["hidden component no longer published", (value) => delete value.external["content-block-graph-provider"], /stays published for --with/],
  ["default public edge service", (value) => value.profiles.home.components.push("tunnel-provider"), /developer --with component/],
  ["custody in default Home", (value) => value.profiles.home.components.push("custody-provider"), /developer --with component/],
  ["second setup profile", (value) => value.profiles.demo = { components: ["shell"] }, /Setup installs one Home/],
  ["helper set as a second user profile", (value) => { value.profiles.demo = value.profiles["browser-host"]; delete value.profiles["browser-host"]; }, /Setup installs one Home/],
  ["missing release path", (value) => delete value.external["chain-provider"].platforms["linux-amd64"].release_path, /release path/],
  ["missing archive extraction path", (value) => delete value.external.browser.platforms["*"].extract_path, /archive extraction/],
  ["artifact path traversal", (value) => value.external.browser.platforms["*"].extract_path = "../outside", /safe artifact path/],
  ["Windows absolute artifact path", (value) => value.external.browser.platforms["*"].extract_path = "C:\\Windows\\outside", /safe artifact path/],
  ["Windows drive relative artifact path", (value) => value.external.browser.platforms["*"].extract_path = "C:outside", /safe artifact path/],
  ["Windows artifact traversal", (value) => value.external.browser.platforms["*"].extract_path = "..\\outside", /safe artifact path/],
  ["missing release platform", (value) => delete value.external["chain-provider"].platforms["linux-arm64"], /release metadata/],
  ["Runtime-only provider exposed as a capsule", (value) => value.capsules["custody-provider"] = {}, /Runtime owns provider inventory/],
]) {
  test(`component data refuse ${name}`, () => {
    const value = clone(components);
    mutate(value);
    assert.throws(() => validateComponents(value, manifests), message);
  });
}

function dataFixture() {
  const fixture = mkdtempSync(join(tmpdir(), "product-data-fixture-"));
  try {
    // Copy only the declared small assets; fixture writes and icon paths stay isolated.
    for (const path of paths) {
      const value = json(path);
      const directory = resolve(fixture, dirname(path));
      mkdirSync(directory, { recursive: true });
      copyFileSync(resolve(root, path), resolve(fixture, path));
      if (value.execution === "web-projection") {
        mkdirSync(dirname(resolve(directory, value.entrypoint)), { recursive: true });
        writeFileSync(resolve(directory, value.entrypoint), "");
      }
      if (value.icon) {
        mkdirSync(resolve(directory, value.icon), { recursive: true });
        for (const size of [32, 64, 128, 256]) copyFileSync(resolve(root, dirname(path), value.icon, `icon-${size}.png`), resolve(directory, value.icon, `icon-${size}.png`));
      }
    }
    mkdirSync(resolve(fixture, "docs"));
    for (const path of ["scripts/rejected-terms.txt", "scripts/walletconnect/adapter.mjs", "elastos/CHANGELOG.md", "components.json", "capsules/home/browser/manifest.webmanifest", "capsules/home/browser/elastos-home-icon-192.png", "capsules/home/browser/elastos-home-icon-512.png", "scripts/publish-release.sh", "elastos/crates/elastos-server/src/publish.rs"]) {
      mkdirSync(dirname(resolve(fixture, path)), { recursive: true });
      copyFileSync(resolve(root, path), resolve(fixture, path));
    }
    for (const path of ["elastos/wit/elastos-bus-v1.wit", "elastos/wit-bus-v2/elastos-bus-v2.wit"]) {
      mkdirSync(dirname(resolve(fixture, path)), { recursive: true });
      copyFileSync(resolve(root, path), resolve(fixture, path));
    }
    const budgetSource = resolve(root, "elastos/perf-budgets.json");
    const budgetDest = resolve(fixture, "elastos/perf-budgets.json");
    mkdirSync(dirname(budgetDest), { recursive: true });
    if (existsSync(budgetSource)) {
      copyFileSync(budgetSource, budgetDest);
    } else {
      // Supply canonical budget fixture data when running failing-first tests on
      // a parent checkout that does not yet have elastos/perf-budgets.json.
      writeFileSync(
        budgetDest,
        JSON.stringify({
          capsule_cold_start_ms: 500,
          confined_worker_rss_overhead_mib: 24,
          standard_app_bundle_mib: 2,
          home_idle_ram_mib: 250,
        }, null, 2) + "\n",
      );
    }
    for (const path of paths) {
      const value = json(path);
      if (value.execution === "component" && value.entrypoint) {
        const source = resolve(root, dirname(path), value.entrypoint);
        const dest = resolve(fixture, dirname(path), value.entrypoint);
        mkdirSync(dirname(dest), { recursive: true });
        if (existsSync(source)) copyFileSync(source, dest);
        else writeFileSync(dest, "");
      }
    }
    for (const name of ['_shared', 'wallet-metamask/browser', 'wallet-unisat/browser', 'wallet-walletconnect/browser', 'home/browser']) {
      for (const asset of walletViewAssets) {
        if (name === 'home/browser' && ['wallet-connection-view.css','wallet-connection-loading.mjs'].includes(asset)) continue;
        const path = `capsules/${name}/${asset}`;
        mkdirSync(dirname(resolve(fixture, path)), { recursive: true });
        copyFileSync(resolve(root, name === 'home/browser' ? `capsules/_shared/${asset}` : path), resolve(fixture, path));
      }
    }
    return fixture;
  } catch (error) {
    rmSync(fixture, { recursive: true, force: true });
    throw error;
  }
}

test("product data refuses a Bus v2 standard app bundle over 2 MiB", () => {
  const fixture = dataFixture();
  try {
    const wasm = resolve(fixture, "capsules/documents/documents.component.wasm");
    mkdirSync(dirname(wasm), { recursive: true });
    writeFileSync(wasm, Buffer.alloc(2 * 1024 * 1024 + 1));
    const result = spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), fixture],
      { encoding: "utf8" },
    );
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /2 MiB/);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses a cumulative Bus v2 standard app bundle over 2 MiB", () => {
  const fixture = dataFixture();
  try {
    const capsuleDir = resolve(fixture, "capsules/documents");
    const manifestPath = resolve(capsuleDir, "capsule.json");
    const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
    assert.equal(manifest.role, "viewer");
    const wasm = resolve(capsuleDir, manifest.entrypoint);
    mkdirSync(dirname(wasm), { recursive: true });
    const limit = 2 * 1024 * 1024;
    const manifestBytes = readFileSync(manifestPath).length;
    const iconBytes = [32, 64, 128, 256].reduce(
      (sum, size) => sum + readFileSync(resolve(capsuleDir, manifest.icon, `icon-${size}.png`)).length,
      0,
    );
    const componentBytes = limit - manifestBytes - iconBytes + 1;
    assert.ok(componentBytes > 0);
    assert.ok(componentBytes < limit);
    assert.ok(manifestBytes + componentBytes + iconBytes > limit);
    writeFileSync(wasm, Buffer.alloc(componentBytes));
    const result = spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), fixture],
      { encoding: "utf8" },
    );
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /2 MiB/);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses a symlinked standard app bundle entrypoint", { skip: HAS_SYMLINKS ? false : "symlinks unavailable" }, () => {
  const fixture = dataFixture();
  try {
    const wasm = resolve(fixture, "capsules/documents/documents.component.wasm");
    mkdirSync(dirname(wasm), { recursive: true });
    if (existsSync(wasm)) unlinkSync(wasm);
    const target = resolve(fixture, "capsules/documents/outside.wasm");
    writeFileSync(target, Buffer.alloc(16));
    symlinkSync(target, wasm);
    const result = spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), fixture],
      { encoding: "utf8" },
    );
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /must not be a symlink/);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses a dangling standard app bundle entrypoint symlink", { skip: HAS_SYMLINKS ? false : "symlinks unavailable" }, () => {
  const fixture = dataFixture();
  try {
    const wasm = resolve(fixture, "capsules/documents/documents.component.wasm");
    mkdirSync(dirname(wasm), { recursive: true });
    if (existsSync(wasm)) unlinkSync(wasm);
    symlinkSync(resolve(fixture, "capsules/documents/missing.wasm"), wasm);
    const result = spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), fixture],
      { encoding: "utf8" },
    );
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /must not be a symlink/);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data accepts an exact 2 MiB Bus v2 standard app bundle", () => {
  const fixture = dataFixture();
  try {
    const capsuleDir = resolve(fixture, "capsules/documents");
    const manifestPath = resolve(capsuleDir, "capsule.json");
    const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
    const wasm = resolve(capsuleDir, manifest.entrypoint);
    const limit = 2 * 1024 * 1024;
    const manifestBytes = readFileSync(manifestPath).length;
    const iconBytes = [32, 64, 128, 256].reduce(
      (sum, size) => sum + readFileSync(resolve(capsuleDir, manifest.icon, `icon-${size}.png`)).length,
      0,
    );
    writeFileSync(wasm, Buffer.alloc(limit - manifestBytes - iconBytes));
    const result = spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), fixture],
      { encoding: "utf8" },
    );
    assert.equal(result.status, 0, result.stderr);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses a Bus v2 role=app standard app bundle over 2 MiB and accepts exact 2 MiB", () => {
  const fixture = dataFixture();
  try {
    const docsDir = resolve(fixture, "capsules/documents");
    const appDir = resolve(fixture, "capsules/demo-app");
    mkdirSync(resolve(appDir, "icons"), { recursive: true });
    const manifest = JSON.parse(readFileSync(resolve(docsDir, "capsule.json"), "utf8"));
    manifest.name = "demo-app";
    manifest.role = "app";
    manifest.entrypoint = "demo.component.wasm";
    const manifestPath = resolve(appDir, "capsule.json");
    writeFileSync(manifestPath, JSON.stringify(manifest, null, 2));
    for (const size of [32, 64, 128, 256]) {
      copyFileSync(resolve(docsDir, "icons", `icon-${size}.png`), resolve(appDir, "icons", `icon-${size}.png`));
    }
    const limit = 2 * 1024 * 1024;
    const manifestBytes = readFileSync(manifestPath).length;
    const iconBytes = [32, 64, 128, 256].reduce(
      (sum, size) => sum + readFileSync(resolve(appDir, "icons", `icon-${size}.png`)).length,
      0,
    );
    const wasm = resolve(appDir, manifest.entrypoint);
    writeFileSync(wasm, Buffer.alloc(limit - manifestBytes - iconBytes));
    let result = spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), fixture],
      { encoding: "utf8" },
    );
    assert.equal(result.status, 0, result.stderr);

    writeFileSync(wasm, Buffer.alloc(limit - manifestBytes - iconBytes + 1));
    result = spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), fixture],
      { encoding: "utf8" },
    );
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /2 MiB/);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses invalid, zero, boolean, missing, or non-object perf-budgets.json", () => {
  const fixture = dataFixture();
  try {
    const budgetPath = resolve(fixture, "elastos/perf-budgets.json");
    for (const payload of [
      "{",
      "null",
      "[]",
      "{}",
      JSON.stringify({ standard_app_bundle_mib: 0 }),
      JSON.stringify({ standard_app_bundle_mib: -1 }),
      JSON.stringify({ standard_app_bundle_mib: true }),
      JSON.stringify({ standard_app_bundle_mib: 2.5 }),
      JSON.stringify({ standard_app_bundle_mib: "2" }),
      JSON.stringify({ standard_app_bundle_mib: 1e308 }),
    ]) {
      writeFileSync(budgetPath, payload);
      const result = spawnSync(
        process.execPath,
        [resolve(root, "scripts/check-product-data.mjs"), fixture],
        { encoding: "utf8" },
      );
      assert.notEqual(result.status, 0, `expected failure for ${payload}`);
      assert.match(result.stderr, /standard_app_bundle_mib|perf-budgets\.json/);
    }
    writeFileSync(budgetPath, JSON.stringify({ ...FOUR_KEY_BUDGET, standard_app_bundle_mib: -1 }));
    const negative = spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), fixture],
      { encoding: "utf8" },
    );
    assert.notEqual(negative.status, 0);
    assert.match(negative.stderr, /positive/);
    writeFileSync(budgetPath, JSON.stringify({ ...FOUR_KEY_BUDGET, standard_app_bundle_mib: Number.MAX_SAFE_INTEGER }));
    const overflowing = spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), fixture],
      { encoding: "utf8" },
    );
    assert.notEqual(overflowing.status, 0);
    assert.match(overflowing.stderr, /overflows a byte budget|positive|u64/);

    writeFileSync(budgetPath, JSON.stringify({ ...FOUR_KEY_BUDGET, standard_app_bundle_mib: 65 }));
    const aboveWalkCap = spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), fixture],
      { encoding: "utf8" },
    );
    assert.notEqual(aboveWalkCap.status, 0);
    assert.match(aboveWalkCap.stderr, /exceeds bundle walk byte budget/);

    writeFileSync(budgetPath, JSON.stringify({ ...FOUR_KEY_BUDGET, standard_app_bundle_mib: 64 }));
    const atWalkCap = spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), fixture],
      { encoding: "utf8" },
    );
    assert.equal(atWalkCap.status, 0, atWalkCap.stderr);

    unlinkSync(budgetPath);
    const missing = spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), fixture],
      { encoding: "utf8" },
    );
    assert.notEqual(missing.status, 0);
    assert.match(missing.stderr, /perf-budgets\.json/);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses dangling or escaping parent symlinks, in-capsule directory symlinks, and dot segments", { skip: HAS_SYMLINKS ? false : "symlinks unavailable" }, () => {
  const fixture = dataFixture();
  const outside = mkdtempSync(join(tmpdir(), "product-data-outside-"));
  try {
    const capsuleDir = resolve(fixture, "capsules/documents");
    const manifestPath = resolve(capsuleDir, "capsule.json");
    const original = resolve(capsuleDir, "documents.component.wasm");
    if (existsSync(original)) unlinkSync(original);

    const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
    manifest.entrypoint = "nested/documents.component.wasm";
    writeFileSync(manifestPath, JSON.stringify(manifest, null, 2));

    const runCheck = () => spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), fixture],
      { encoding: "utf8" },
    );

    // Dangling parent symlink must fail closed rather than looking like ENOENT.
    const nested = resolve(capsuleDir, "nested");
    symlinkSync(resolve(capsuleDir, "missing-dir"), nested, "dir");
    let result = runCheck();
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /must not be a symlink/);

    // Escaping parent symlink to an empty outside folder must also fail closed.
    unlinkSync(nested);
    symlinkSync(outside, nested, "dir");
    result = runCheck();
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /must not be a symlink/);

    // In-capsule directory symlink for entrypoint must fail closed.
    unlinkSync(nested);
    const realNested = resolve(capsuleDir, "real_nested");
    mkdirSync(realNested, { recursive: true });
    writeFileSync(resolve(realNested, "documents.component.wasm"), Buffer.alloc(16));
    symlinkSync(realNested, nested, "dir");
    result = runCheck();
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /must not be a symlink/);

    // Real nested directory with valid component passes, and absent leaf in real dir passes.
    unlinkSync(nested);
    renameSync(realNested, nested);
    result = runCheck();
    assert.equal(result.status, 0, result.stderr);
    unlinkSync(resolve(nested, "documents.component.wasm"));
    result = runCheck();
    assert.equal(result.status, 0, result.stderr);

    // Missing parent directory must fail closed rather than skipping the check.
    rmSync(nested, { recursive: true });
    result = runCheck();
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /missing standard app bundle file/);

    // Restore real nested dir and verify in-capsule directory symlink for icons fails closed
    // even when the component entrypoint is absent.
    mkdirSync(nested, { recursive: true });
    const realIcons = resolve(capsuleDir, "real_icons");
    renameSync(resolve(capsuleDir, "icons"), realIcons);
    symlinkSync(realIcons, resolve(capsuleDir, "icons"), "dir");
    result = runCheck();
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /must not be a symlink/);

    // Restore icons. Safe '.' segments and a trailing slash stay inside the capsule.
    unlinkSync(resolve(capsuleDir, "icons"));
    renameSync(realIcons, resolve(capsuleDir, "icons"));
    writeFileSync(resolve(capsuleDir, "documents.component.wasm"), Buffer.alloc(16));
    for (const icon of ["icons", "icons/", "./icons", "icons/."]) {
      manifest.icon = icon;
      manifest.entrypoint = "documents.component.wasm";
      writeFileSync(manifestPath, JSON.stringify(manifest, null, 2));
      result = runCheck();
      assert.equal(result.status, 0, `${icon}: ${result.stderr}`);
    }
    manifest.icon = "icons";
    manifest.entrypoint = "./documents.component.wasm";
    writeFileSync(manifestPath, JSON.stringify(manifest, null, 2));
    result = runCheck();
    assert.equal(result.status, 0, result.stderr);

    // Traversal, empty middle segments, query punctuation, and mixed-case misses stay refused.
    for (const [field, value, pattern] of [
      ["entrypoint", "../documents.component.wasm", /must not contain empty, '\.' or '\.\.' segments|must be a relative path|safe artifact path/],
      ["entrypoint", "nested/../documents.component.wasm", /must not contain empty, '\.' or '\.\.' segments|safe artifact path/],
      ["entrypoint", "documents.component.wasm?", /missing standard app bundle file|must be a regular file|component entrypoint/],
      ["entrypoint", "documents.component.wasm#", /missing standard app bundle file|must be a regular file|component entrypoint/],
      ["icon", "../icons", /must not contain empty, '\.' or '\.\.' segments|must be a relative path/],
      ["icon", "icons//x", /must not contain empty, '\.' or '\.\.' segments/],
      ["icon", "", /must not be empty|icon path/],
    ]) {
      manifest.icon = "icons";
      manifest.entrypoint = "documents.component.wasm";
      manifest[field] = value;
      writeFileSync(manifestPath, JSON.stringify(manifest, null, 2));
      result = runCheck();
      assert.notEqual(result.status, 0, `${field}=${value} must fail`);
      assert.match(result.stderr, pattern, `${field}=${value}: ${result.stderr}`);
    }
    manifest.icon = "ICONS";
    manifest.entrypoint = "documents.component.wasm";
    writeFileSync(manifestPath, JSON.stringify(manifest, null, 2));
    result = runCheck();
    let mixedCaseSameDir = false;
    try {
      const iconsStat = statSync(resolve(capsuleDir, "icons"));
      const mixedStat = statSync(resolve(capsuleDir, "ICONS"));
      mixedCaseSameDir = iconsStat.dev === mixedStat.dev && iconsStat.ino === mixedStat.ino;
    } catch {
      mixedCaseSameDir = false;
    }
    if (mixedCaseSameDir) {
      assert.equal(result.status, 0, `ICONS on a case-insensitive volume: ${result.stderr}`);
    } else {
      assert.notEqual(result.status, 0, "ICONS must fail on a case-sensitive volume");
      assert.match(result.stderr, /missing standard app bundle file|missing 32px icon/);
    }
  } finally {
    rmSync(outside, { recursive: true, force: true });
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses a backslash in declared standard app bundle paths", () => {
  const fixture = dataFixture();
  try {
    const capsuleDir = resolve(fixture, "capsules/documents");
    const manifestPath = resolve(capsuleDir, "capsule.json");
    const wasm = resolve(capsuleDir, "documents.component.wasm");
    mkdirSync(dirname(wasm), { recursive: true });
    if (!existsSync(wasm)) writeFileSync(wasm, Buffer.alloc(16));
    const original = JSON.parse(readFileSync(manifestPath, "utf8"));
    const runCheck = (...args) => spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), ...args, fixture],
      { encoding: "utf8" },
    );

    // Ordinary declared paths still pass, including spaces already accepted on icon.
    let result = runCheck("--require-built-components");
    assert.equal(result.status, 0, result.stderr);

    for (const [field, value] of [
      ["icon", "icons\\"],
      ["icon", "icons\\."],
      ["icon", ".\\icons"],
      ["icon", "icons\\..\\icons"],
      ["entrypoint", ".\\documents.component.wasm"],
      ["entrypoint", "nested\\documents.component.wasm"],
    ]) {
      const manifest = { ...original, icon: "icons", entrypoint: "documents.component.wasm" };
      manifest[field] = value;
      writeFileSync(manifestPath, JSON.stringify(manifest, null, 2));
      for (const args of [[], ["--require-built-components"]]) {
        result = runCheck(...args);
        assert.notEqual(result.status, 0, `${field}=${JSON.stringify(value)} must fail`);
        assert.match(
          result.stderr,
          new RegExp(`standard app bundle ${field} must not contain a backslash`),
          `${field}=${JSON.stringify(value)}: ${result.stderr}`,
        );
      }
    }

    writeFileSync(manifestPath, JSON.stringify(original, null, 2));
    result = runCheck("--require-built-components");
    assert.equal(result.status, 0, result.stderr);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

function extractProductionBlock(source, startNeedle, endNeedle, label) {
  const start = source.indexOf(startNeedle);
  const end = source.indexOf(endNeedle, start + startNeedle.length);
  assert.ok(start >= 0 && end > start, `${label} is missing its production measurement block`);
  return source.slice(start, end);
}

function copyProductionGateScripts(fixture) {
  for (const path of [
    "scripts/check-product-data.mjs",
    "scripts/standard_app_bundle_budget.py",
  ]) {
    mkdirSync(dirname(resolve(fixture, path)), { recursive: true });
    copyFileSync(resolve(root, path), resolve(fixture, path));
  }
}

function addStandardAppClone(fixture, name) {
  const src = resolve(fixture, "capsules/documents");
  const dest = resolve(fixture, "capsules", name);
  mkdirSync(dest, { recursive: true });
  const manifest = JSON.parse(readFileSync(resolve(src, "capsule.json"), "utf8"));
  manifest.name = name;
  manifest.entrypoint = `${name}.component.wasm`;
  writeFileSync(resolve(dest, "capsule.json"), JSON.stringify(manifest, null, 2));
  mkdirSync(resolve(dest, "icons"), { recursive: true });
  for (const size of [32, 64, 128, 256]) {
    copyFileSync(resolve(src, "icons", `icon-${size}.png`), resolve(dest, "icons", `icon-${size}.png`));
  }
  return dest;
}

test("product data source-gate refuses a partial standard app measurement", { skip: HAS_POSIX_BASH ? false : "POSIX bash is required" }, () => {
  // perf1u1-r14 finding 1: a clean checkout may omit every gitignored component.
  // Once any standard app is built, a missing sibling component must refuse.
  const fixture = realpathSync(dataFixture());
  try {
    copyProductionGateScripts(fixture);
    const notesDir = addStandardAppClone(fixture, "notes");
    const documentsWasm = resolve(fixture, "capsules/documents/documents.component.wasm");
    const notesWasm = resolve(notesDir, "notes.component.wasm");
    if (existsSync(documentsWasm)) unlinkSync(documentsWasm);
    if (existsSync(notesWasm)) unlinkSync(notesWasm);

    const sourceGate = extractProductionBlock(
      readFileSync(resolve(root, "scripts/test-source-gate.sh"), "utf8"),
      "product_json=\"$(node scripts/check-product-data.mjs)\"",
      "node scripts/run-node-tests.mjs scripts/check-product-data.test.mjs",
      "scripts/test-source-gate.sh",
    );
    const runGate = () => spawnSync(
      "/bin/bash",
      ["-c", `set -euo pipefail\n${sourceGate}`],
      { encoding: "utf8", cwd: fixture },
    );
    const runCheck = (...args) => spawnSync(
      process.execPath,
      [resolve(fixture, "scripts/check-product-data.mjs"), ...args, fixture],
      { encoding: "utf8" },
    );

    const clean = runGate();
    assert.equal(clean.status, 0, `clean checkout must pass: ${clean.stderr}`);
    const cleanJson = runCheck();
    assert.equal(cleanJson.status, 0, cleanJson.stderr);
    assert.deepEqual(JSON.parse(cleanJson.stdout).unbuilt_standard_apps.sort(), ["documents", "notes"]);

    writeFileSync(documentsWasm, Buffer.alloc(16));
    const partialGate = runGate();
    assert.notEqual(partialGate.status, 0, "source-gate must refuse a partial standard app measurement");
    assert.match(partialGate.stderr, /missing standard app bundle file/);
    const partialCheck = runCheck();
    assert.notEqual(partialCheck.status, 0, "product data must refuse a partial standard app measurement");
    assert.match(partialCheck.stderr, /missing standard app bundle file/);

    writeFileSync(notesWasm, Buffer.alloc(16));
    const built = runGate();
    assert.equal(built.status, 0, `complete measurement must pass: ${built.stderr}`);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data keeps a leading U+FEFF in a declared icon path", () => {
  // Closed ASCII grammar: U+FEFF is refused even when that directory exists.
  const fixture = dataFixture();
  try {
    const capsuleDir = resolve(fixture, "capsules/documents");
    const manifestPath = resolve(capsuleDir, "capsule.json");
    const wasm = resolve(capsuleDir, "documents.component.wasm");
    mkdirSync(dirname(wasm), { recursive: true });
    if (!existsSync(wasm)) writeFileSync(wasm, Buffer.alloc(16));
    const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
    const runCheck = () => spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), "--require-built-components", fixture],
      { encoding: "utf8" },
    );

    manifest.icon = "  icons  ";
    writeFileSync(manifestPath, JSON.stringify(manifest, null, 2));
    let result = runCheck();
    assert.equal(result.status, 0, `spaced icon path must still pass: ${result.stderr}`);

    manifest.icon = "\uFEFFicons";
    writeFileSync(manifestPath, JSON.stringify(manifest, null, 2));
    result = runCheck();
    assert.notEqual(result.status, 0, "U+FEFF icon path must not resolve to icons");
    assert.match(result.stderr, /whitespace, control, or non-ASCII|missing standard app bundle file|missing 32px icon/);

    mkdirSync(resolve(capsuleDir, "\uFEFFicons"), { recursive: true });
    for (const size of [32, 64, 128, 256]) {
      copyFileSync(
        resolve(capsuleDir, "icons", `icon-${size}.png`),
        resolve(capsuleDir, "\uFEFFicons", `icon-${size}.png`),
      );
    }
    result = runCheck();
    assert.notEqual(result.status, 0, `declared U+FEFF icon directory must refuse: ${result.stderr}`);
    assert.match(result.stderr, /whitespace, control, or non-ASCII/);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data production checks require built standard app components after a build", { skip: HAS_POSIX_BASH ? false : "POSIX bash is required" }, () => {
  const fixture = realpathSync(dataFixture());
  try {
    copyProductionGateScripts(fixture);
    const capsuleDir = resolve(fixture, "capsules/documents");
    const wasm = resolve(capsuleDir, "documents.component.wasm");
    mkdirSync(dirname(wasm), { recursive: true });
    writeFileSync(wasm, Buffer.alloc(16));

    const sourceGate = extractProductionBlock(
      readFileSync(resolve(root, "scripts/test-source-gate.sh"), "utf8"),
      "product_json=\"$(node scripts/check-product-data.mjs)\"",
      "node scripts/run-node-tests.mjs scripts/check-product-data.test.mjs",
      "scripts/test-source-gate.sh",
    );
    const setup = extractProductionBlock(
      readFileSync(resolve(root, "scripts/setup-source-home.sh"), "utf8"),
      "echo \"[setup-source-home] measure installed standard app bundles\"",
      "if [[ -n \"${ELASTOS_WALLETCONNECT_PROJECT_FILE:-}\" ]]; then",
      "scripts/setup-source-home.sh",
    );
    mkdirSync(resolve(fixture, "installed-capsules"), { recursive: true });
    const prepareSource = readFileSync(resolve(root, "scripts/prepare-release-platform.sh"), "utf8");
    const prepare = extractProductionBlock(
      prepareSource,
      "# Measure every standard app archive the prepared release ships, on both fresh",
      "if [[ \"$SETUP_PLATFORM\" == linux-* ]]; then",
      "scripts/prepare-release-platform.sh",
    );
    const freshOnly = extractProductionBlock(
      prepareSource,
      "if [[ -z \"$REUSE_SUPPORT\" ]]; then\nNATIVE_ASSETS=$(build_supported_direct_assets",
      "\n# Measure every standard app archive the prepared release ships, on both fresh\n",
      "scripts/prepare-release-platform.sh",
    );
    assert.match(freshOnly, /\nfi\n$/);
    assert.doesNotMatch(freshOnly, /--archive|--release-root/);
    // perf1u1-r12 finding 2: the release gate selects archives from the staged
    // inventory and manifest metadata, never by a product file name.
    assert.match(prepare, /--release-root "\$STAGING" "\$SOURCE_ROOT"/);
    assert.doesNotMatch(prepare, /documents\.tar\.gz/);
    const archiveNeedle = "--release-root \"$STAGING\"";
    assert.equal(prepareSource.includes(archiveNeedle), true);
    assert.equal(prepareSource.replaceAll(archiveNeedle, "").includes(archiveNeedle), false);
    assert.equal(prepareSource.includes("if [[ -z \"$REUSE_SUPPORT\" ]]; then\nNATIVE_ASSETS=$(build_supported_direct_assets"), true);
    const carrier = "python3 -I \"${REPO_ROOT}/scripts/standard_app_bundle_budget.py\" \"${REPO_ROOT}/capsules/documents\" \"${REPO_ROOT}\"";
    const carrierRelease = "python3 -I \"${REPO_ROOT}/scripts/standard_app_bundle_budget.py\" --release-root \"${PUBLISHER_ROOT}\" \"${REPO_ROOT}\" --platform \"${SETUP_PLATFORM}\"";
    const frontdoorRelease = "python3 -I \"$ROOT/scripts/standard_app_bundle_budget.py\" --release-root \"$SOURCE_RUNTIME_DATA_DIR/ElastOS/SystemServices/Publisher\" \"$ROOT\" --platform \"$SETUP_PLATFORM\"";
    const carrierSource = readFileSync(resolve(root, "scripts/local-carrier-setup-smoke.sh"), "utf8");
    const frontdoorSource = readFileSync(resolve(root, "scripts/home-frontdoor-smoke.sh"), "utf8");
    assert.equal(
      carrierSource.includes(carrierRelease),
      true,
      "local-carrier-setup-smoke.sh must measure the staged publisher with --release-root",
    );
    assert.equal(
      frontdoorSource.includes(frontdoorRelease),
      true,
      "home-frontdoor-smoke.sh must measure the staged publisher with --release-root",
    );
    assert.equal(carrierSource.replaceAll(carrierRelease, "").includes(carrierRelease), false);
    assert.equal(frontdoorSource.replaceAll(frontdoorRelease, "").includes(frontdoorRelease), false);
    const frontdoor = extractProductionBlock(
      readFileSync(resolve(root, "scripts/home-frontdoor-smoke.sh"), "utf8"),
      "node \"${ROOT}/scripts/check-product-data.mjs\" --require-built-components",
      "echo \"[home-frontdoor] verify first-party runtime projection entrypoints\"",
      "scripts/home-frontdoor-smoke.sh",
    );

    const run = (script, extraEnv = {}) => spawnSync(
      "/bin/bash",
      ["-c", `set -euo pipefail\n${script}`],
      { encoding: "utf8", cwd: fixture, env: { ...process.env, ...extraEnv } },
    );
    const staging = resolve(fixture, "release-staging");
    mkdirSync(resolve(staging, "artifacts"), { recursive: true });
    copyFileSync(resolve(fixture, "components.json"), resolve(staging, "components.json"));
    const packDocumentsArchive = () => {
      execFileSync(PYTHON_BIN, [
        "-c",
        "import sys, tarfile\narchive, capsule = sys.argv[1], sys.argv[2]\nwith tarfile.open(archive, 'w:gz') as package:\n    package.add(capsule, arcname='documents')\n",
        resolve(staging, "artifacts/documents.tar.gz"),
        resolve(fixture, "capsules/documents"),
      ]);
      const publisherArchive = resolve(
        fixture,
        "publisher/ElastOS/SystemServices/Publisher/artifacts/documents.tar.gz",
      );
      if (existsSync(dirname(publisherArchive))) {
        copyFileSync(resolve(staging, "artifacts/documents.tar.gz"), publisherArchive);
      }
    };
    packDocumentsArchive();
    const prepareScript = `die() { echo "$*" >&2; exit 1; }\n${prepare}`;
    const prepareEnv = { SOURCE_ROOT: fixture, STAGING: staging, SETUP_PLATFORM: "darwin-arm64" };
    writeFileSync(resolve(staging, "components.json"), JSON.stringify({
      external: {
        documents: {
          install_path: "capsules/documents",
          platforms: { "*": { release_path: "documents.tar.gz", extract_path: "documents", install_path: "capsules/documents" } },
        },
      },
    }));

    const publisher = resolve(fixture, "publisher");
    mkdirSync(resolve(publisher, "ElastOS/SystemServices/Publisher/artifacts"), { recursive: true });
    copyFileSync(resolve(staging, "components.json"), resolve(publisher, "ElastOS/SystemServices/Publisher/components.json"));
    copyFileSync(resolve(staging, "artifacts/documents.tar.gz"), resolve(publisher, "ElastOS/SystemServices/Publisher/artifacts/documents.tar.gz"));
    const smokeEnv = {
      REPO_ROOT: fixture,
      ROOT: fixture,
      PUBLISHER_ROOT: resolve(publisher, "ElastOS/SystemServices/Publisher"),
      SOURCE_RUNTIME_DATA_DIR: publisher,
      SETUP_PLATFORM: "darwin-arm64",
    };
    const built = [
      ["source-gate", sourceGate, {}],
      ["setup-source-home", `budget_helper="${fixture}/scripts/standard_app_bundle_budget.py"\nROOT="${fixture}"\nDATA_DIR="${fixture}"\n${setup}`, { ROOT: fixture, DATA_DIR: fixture }],
      ["prepare-release-platform", prepareScript, prepareEnv],
      ["local-carrier-setup-smoke", carrier, { REPO_ROOT: fixture }],
      ["local-carrier-setup-smoke-release-root", carrierRelease, smokeEnv],
      ["home-frontdoor-smoke", frontdoor, { ROOT: fixture }],
      ["home-frontdoor-smoke-release-root", frontdoorRelease, smokeEnv],
    ];
    for (const [label, script, env] of built) {
      const result = run(script, env);
      assert.equal(result.status, 0, `${label} must accept a built in-budget component: ${result.stderr}`);
    }

    writeFileSync(wasm, Buffer.alloc(2 * 1024 * 1024 + 1));
    packDocumentsArchive();
    for (const [label, script, env] of built) {
      const result = run(script, env);
      assert.notEqual(result.status, 0, `${label} must refuse an oversized component`);
      assert.match(result.stderr, /2 MiB/, `${label}: ${result.stderr}`);
    }

    unlinkSync(wasm);
    packDocumentsArchive();
    for (const [label, script, env] of [
      ["setup-source-home", `budget_helper="${fixture}/scripts/standard_app_bundle_budget.py"\nROOT="${fixture}"\nDATA_DIR="${fixture}"\n${setup}`, { ROOT: fixture, DATA_DIR: fixture }],
      ["prepare-release-platform", prepareScript, prepareEnv],
      ["local-carrier-setup-smoke", carrier, { REPO_ROOT: fixture }],
      ["local-carrier-setup-smoke-release-root", carrierRelease, smokeEnv],
      ["home-frontdoor-smoke", frontdoor, { ROOT: fixture }],
      ["home-frontdoor-smoke-release-root", frontdoorRelease, smokeEnv],
    ]) {
      const result = run(script, env);
      assert.notEqual(result.status, 0, `${label} must refuse a missing built component`);
      assert.match(
        result.stderr,
        /missing standard app bundle file/,
        `${label}: ${result.stderr}`,
      );
    }

    writeFileSync(wasm, Buffer.alloc(16));
    unlinkSync(resolve(staging, "artifacts/documents.tar.gz"));
    const missingArchive = run(prepareScript, prepareEnv);
    assert.notEqual(missingArchive.status, 0, "prepare-release-platform must refuse a missing documents archive");
    assert.match(missingArchive.stderr, /standard app documents release archive is missing/);

    // perf1u1-r11 finding 2: an incomplete Documents manifest must not exempt
    // the selected release archive (fresh or reused) from measurement.
    const documentsManifest = resolve(capsuleDir, "capsule.json");
    const fullManifest = readFileSync(documentsManifest);
    writeFileSync(documentsManifest, JSON.stringify({ role: "viewer", name: "documents", type: "wasm" }));
    packDocumentsArchive();
    const incomplete = run(prepareScript, prepareEnv);
    assert.notEqual(incomplete.status, 0, "prepare-release-platform must refuse an incomplete documents manifest");
    assert.match(incomplete.stderr, /must be a Bus v2 standard app bundle|unknown capsule schema|unknown or missing capsule role/);
    writeFileSync(documentsManifest, fullManifest);
    packDocumentsArchive();
    assert.equal(run(prepareScript, prepareEnv).status, 0, "restored documents archive must pass");

    // perf1u1-r11 finding 1: a missing helper must refuse, not skip measurement.
    const helper = resolve(fixture, "scripts/standard_app_bundle_budget.py");
    renameSync(helper, `${helper}.moved`);
    try {
      for (const [label, script, env, needle] of [
        ["setup-source-home", `budget_helper="${fixture}/scripts/standard_app_bundle_budget.py"\nROOT="${fixture}"\nDATA_DIR="${fixture}"\n${setup}`, { ROOT: fixture, DATA_DIR: fixture }, /can't open file|No such file|standard app bundle budget helper/],
        ["prepare-release-platform", prepareScript, prepareEnv, /Standard app bundle budget helper is missing/],
      ]) {
        const result = run(script, env);
        assert.notEqual(result.status, 0, `${label} must refuse when the budget helper is missing`);
        assert.match(result.stderr, needle, `${label}: ${result.stderr}`);
      }
    } finally {
      renameSync(`${helper}.moved`, helper);
    }
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data measures available bundle bytes when Wasm is absent and enforces --require-built-components", () => {
  const fixture = dataFixture();
  try {
    const capsuleDir = resolve(fixture, "capsules/documents");
    const wasm = resolve(capsuleDir, "documents.component.wasm");
    if (existsSync(wasm)) unlinkSync(wasm);

    const lint = resolve(root, "scripts/check-product-data.mjs");
    const run = (...args) => spawnSync(process.execPath, [lint, ...args], { encoding: "utf8" });

    // Clean-checkout mode passes within budget and explicitly reports unbuilt standard apps.
    let result = run(fixture);
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(JSON.parse(result.stdout).unbuilt_standard_apps, ["documents"]);

    // Acceptance mode fails closed when the built component entrypoint is absent.
    result = run("--require-built-components", fixture);
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /missing standard app bundle file/);

    // Unknown CLI option fails closed.
    result = run("--unknown-flag", fixture);
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /unknown option/);

    // Even without Wasm, icons alone exceeding 2 MiB must fail closed.
    const icon32Path = resolve(capsuleDir, "icons/icon-32.png");
    const originalIcon32 = readFileSync(icon32Path);
    writeFileSync(icon32Path, Buffer.concat([originalIcon32, Buffer.alloc(2 * 1024 * 1024)]));
    result = run(fixture);
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /2 MiB/);

    // Restore valid icon and provide built Wasm: acceptance mode now passes with none unbuilt.
    writeFileSync(icon32Path, originalIcon32);
    writeFileSync(wasm, Buffer.alloc(16));
    result = run(fixture, "--require-built-components");
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(JSON.parse(result.stdout).unbuilt_standard_apps, []);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data inspects standard app bundle icons and enforces budget before reading PNG contents", () => {
  const fixture = dataFixture();
  try {
    const capsuleDir = resolve(fixture, "capsules/documents");
    const icon32Path = resolve(capsuleDir, "icons/icon-32.png");
    const lint = resolve(root, "scripts/check-product-data.mjs");
    const run = () => spawnSync(
      process.execPath,
      [lint, fixture],
      { encoding: "utf8", timeout: 5000 },
    );

    // Within-budget invalid PNG still fails PNG signature validation.
    writeFileSync(icon32Path, Buffer.alloc(32));
    let result = run();
    assert.equal(result.error, undefined, result.error?.message);
    assert.equal(result.signal, null, result.stderr);
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /32px PNG signature/);

    // An oversized non-PNG icon must fail on the bundle byte budget before PNG
    // validation reads it into memory.
    writeFileSync(icon32Path, Buffer.alloc(2 * 1024 * 1024 + 1));
    result = run();
    assert.equal(result.error, undefined, result.error?.message);
    assert.equal(result.signal, null, result.stderr);
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /2 MiB/);
    assert.doesNotMatch(result.stderr, /PNG signature/);

    // A FIFO icon must be refused as a non-regular file before readFileSync
    // can block on it.
    if (process.platform !== "win32") {
      unlinkSync(icon32Path);
      execFileSync("mkfifo", [icon32Path]);
      result = run();
      assert.equal(result.error, undefined, result.error?.message);
      assert.equal(result.signal, null, result.stderr);
      assert.notEqual(result.status, 0, result.stderr);
      assert.match(result.stderr, /must be a regular file/);
    }
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses a FIFO capsule.json before reading the manifest", { skip: HAS_SYMLINKS ? false : "symlinks unavailable" }, () => {
  const fixture = dataFixture();
  try {
    const manifestPath = resolve(fixture, "capsules/documents/capsule.json");
    const original = readFileSync(manifestPath);
    const lint = resolve(root, "scripts/check-product-data.mjs");
    const run = () => spawnSync(
      process.execPath,
      [lint, fixture],
      { encoding: "utf8", timeout: 5000 },
    );

    let result = run();
    assert.equal(result.status, 0, result.stderr);

    if (process.platform !== "win32") {
      unlinkSync(manifestPath);
      execFileSync("mkfifo", [manifestPath]);
      result = run();
      assert.equal(result.error, undefined, result.error?.message);
      assert.equal(result.signal, null, result.stderr);
      assert.notEqual(result.status, 0, result.stderr);
      assert.match(result.stderr, /capsule\.json must be a regular file/);
    }
    // POSIX removes the FIFO here; Windows (no FIFO case) removes the original
    // manifest, so the symlink below never lands on an occupied path.
    unlinkSync(manifestPath);

    const target = resolve(fixture, "capsules/documents/capsule.json.real");
    writeFileSync(target, original);
    symlinkSync(target, manifestPath);
    result = run();
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /capsule\.json must not be a symlink/);
    unlinkSync(manifestPath);
    mkdirSync(manifestPath);
    result = run();
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /capsule\.json must be a regular file/);
    rmSync(manifestPath, { recursive: true, force: true });
    writeFileSync(manifestPath, original);
    result = run();
    assert.equal(result.status, 0, result.stderr);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data skips a regular file beside capsule folders", () => {
  // perf1u1-r11 Low: capsules/.DS_Store has no capsule.json; the base gate
  // skipped it and the manifest inspection must not fail with ENOTDIR.
  const fixture = dataFixture();
  try {
    writeFileSync(resolve(fixture, "capsules/.DS_Store"), "Finder metadata");
    writeFileSync(resolve(fixture, "elastos/capsules/.DS_Store"), "Finder metadata");
    const result = spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), fixture],
      { encoding: "utf8", timeout: 30000 },
    );
    assert.equal(result.status, 0, result.stderr);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses FIFO gate inputs before reading them", { skip: HAS_MKFIFO ? false : "Windows has no mkfifo FIFOs" }, () => {
  // perf1u1-r10 finding 2 class: every gate read checks the file type first,
  // so a FIFO refuses instead of blocking the gate.
  const fixture = dataFixture();
  try {
    const lint = resolve(root, "scripts/check-product-data.mjs");
    const run = () => spawnSync(process.execPath, [lint, fixture], { encoding: "utf8", timeout: 30000 });
    let result = run();
    assert.equal(result.status, 0, result.stderr);
    const iconCapsule = paths.find((path) => {
      const value = json(path);
      return value.icon !== undefined && value.execution !== "component";
    });
    assert.ok(iconCapsule, "a non-standard capsule with icons is needed for this test");
    const iconValue = json(iconCapsule).icon;
    for (const relative of [
      "elastos/perf-budgets.json",
      "elastos/wit/elastos-bus-v1.wit",
      "elastos/wit-bus-v2/elastos-bus-v2.wit",
      "components.json",
      "capsules/home/browser/manifest.webmanifest",
      "scripts/publish-release.sh",
      "elastos/crates/elastos-server/src/publish.rs",
      "scripts/rejected-terms.txt",
      "capsules/home/browser/elastos-home-icon-192.png",
      `${dirname(iconCapsule)}/${iconValue}/icon-64.png`,
    ]) {
      const target = resolve(fixture, relative);
      const saved = readFileSync(target);
      unlinkSync(target);
      execFileSync("mkfifo", [target]);
      try {
        result = run();
      } finally {
        unlinkSync(target);
        writeFileSync(target, saved);
      }
      assert.equal(result.error, undefined, `${relative}: ${result.error?.message}`);
      assert.equal(result.signal, null, `${relative}: ${result.stderr}`);
      assert.notEqual(result.status, 0, `${relative} FIFO must be refused`);
      assert.match(result.stderr, /must be a regular file/, `${relative}: ${result.stderr}`);
    }
    result = run();
    assert.equal(result.status, 0, result.stderr);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses ':' in declared standard app bundle paths like Python and Rust", () => {
  const fixture = dataFixture();
  try {
    const manifestPath = resolve(fixture, "capsules/documents/capsule.json");
    const original = JSON.parse(readFileSync(manifestPath, "utf8"));
    const lint = resolve(root, "scripts/check-product-data.mjs");
    for (const [field, value] of [
      ["entrypoint", "documents:stream.component.wasm"],
      ["icon", "icons:alt"],
    ]) {
      writeFileSync(manifestPath, JSON.stringify({ ...original, [field]: value }, null, 2));
      const result = spawnSync(process.execPath, [lint, fixture], { encoding: "utf8", timeout: 30000 });
      assert.notEqual(result.status, 0, `${field}=${value} must be refused`);
      assert.match(result.stderr, new RegExp(`standard app bundle ${field} must not contain ':'`));
    }
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses invalid UTF-8 in perf-budgets.json, capsule.json and components.json like Python", () => {
  // perf1u1-r12 finding 3: Buffer#toString replaced invalid bytes with U+FFFD,
  // so corrupted budget and manifest bytes parsed. The gate now decodes fatally.
  const fixture = dataFixture();
  try {
    const lint = resolve(root, "scripts/check-product-data.mjs");
    const helper = resolve(root, "scripts/standard_app_bundle_budget.py");
    const run = () => spawnSync(process.execPath, [lint, fixture], { encoding: "utf8", timeout: 30000 });
    assert.equal(run().status, 0);
    const corrupt = (text, needle) => {
      const at = text.indexOf(needle);
      assert.ok(at > 0, `${needle} not found`);
      const bytes = Buffer.from(text, "utf8");
      const offset = Buffer.byteLength(text.slice(0, at + needle.length), "utf8");
      // Replace the first character of the string value with an invalid byte.
      return Buffer.concat([bytes.subarray(0, offset), Buffer.from([0xff]), bytes.subarray(offset + 1)]);
    };
    for (const [relative, needle, python] of [
      ["elastos/perf-budgets.json", null, true],
      ["capsules/documents/capsule.json", "\"description\": \"", true],
      ["components.json", "\"schema\": \"", false],
    ]) {
      const target = resolve(fixture, relative);
      const saved = readFileSync(target);
      const text = saved.toString("utf8");
      // perf-budgets.json has no strings: put the invalid byte inside a key.
      const broken = needle === null ? corrupt(text, "\"capsule_cold_") : corrupt(text, needle);
      writeFileSync(target, broken);
      try {
        const result = run();
        assert.notEqual(result.status, 0, `${relative} with invalid UTF-8 must be refused`);
        assert.match(result.stderr, /not valid UTF-8/, `${relative}: ${result.stderr}`);
        if (python) {
          const py = spawnSync(PYTHON_BIN, ["-I", helper, resolve(fixture, "capsules/documents"), fixture], { encoding: "utf8", timeout: 30000 });
          assert.notEqual(py.status, 0, `Python must refuse ${relative} too`);
          assert.match(py.stderr, /cannot read|codec can't decode/, `${relative}: ${py.stderr}`);
        }
      } finally {
        writeFileSync(target, saved);
      }
    }
    assert.equal(run().status, 0);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses incomplete component metadata and preserves valid non-standard exemptions", () => {
  const fixture = dataFixture();
  try {
    const lint = resolve(root, "scripts/check-product-data.mjs");
    const run = (...args) => spawnSync(process.execPath, [lint, ...args], { encoding: "utf8" });
    const docsDir = resolve(fixture, "capsules/documents");
    const docsManifestPath = resolve(docsDir, "capsule.json");
    const originalDocsManifest = JSON.parse(readFileSync(docsManifestPath, "utf8"));
    const docsWasm = resolve(docsDir, originalDocsManifest.entrypoint);
    writeFileSync(docsWasm, Buffer.alloc(2 * 1024 * 1024 + 1));

    const incompleteCases = [
      ["missing bus_contract", (m) => { delete m.bus_contract; }, /component bus_contract/],
      ["missing execution", (m) => { delete m.execution; }, /component execution/],
      ["missing runtime_abi", (m) => { delete m.runtime_abi; }, /component ABI/],
      ["missing wit_world_sha256", (m) => { delete m.wit_world_sha256; }, /component wit_world_sha256/],
      ["unknown bus_contract", (m) => { m.bus_contract = "elastos:bus@2.0"; }, /component bus_contract/],
      ["wrong component type", (m) => { m.type = "microvm"; }, /component type/],
      ["content role on component", (m) => { m.role = "content"; }, /component role/],
      ["all component fields stripped", (m) => {
        delete m.bus_contract;
        delete m.execution;
        delete m.runtime_abi;
        delete m.wit_world_sha256;
      }, /component execution/],
    ];

    for (const [label, mutate, expected] of incompleteCases) {
      const mutated = clone(originalDocsManifest);
      mutate(mutated);
      writeFileSync(docsManifestPath, JSON.stringify(mutated, null, 2));
      for (const extraArgs of [[], ["--require-built-components"]]) {
        const result = run(...extraArgs, fixture);
        assert.notEqual(result.status, 0, `${label} (${extraArgs.join(" ")}) must fail`);
        assert.match(result.stderr, expected, `${label}: ${result.stderr}`);
      }
    }

    // Restore valid small documents bundle, then verify valid exemptions remain allowed over 2 MiB.
    writeFileSync(docsManifestPath, JSON.stringify(originalDocsManifest, null, 2));
    writeFileSync(docsWasm, Buffer.alloc(16));

    const shellDir = resolve(fixture, "capsules/demo-shell");
    mkdirSync(shellDir, { recursive: true });
    const shellManifest = clone(originalDocsManifest);
    shellManifest.name = "demo-shell";
    shellManifest.role = "shell";
    shellManifest.entrypoint = "demo-shell.component.wasm";
    delete shellManifest.icon;
    delete shellManifest.window_policy;
    writeFileSync(resolve(shellDir, "capsule.json"), JSON.stringify(shellManifest, null, 2));
    writeFileSync(resolve(shellDir, shellManifest.entrypoint), Buffer.alloc(2 * 1024 * 1024 + 1));

    const busV1Dir = resolve(fixture, "capsules/demo-bus-v1");
    mkdirSync(busV1Dir, { recursive: true });
    const busV1Manifest = clone(originalDocsManifest);
    busV1Manifest.name = "demo-bus-v1";
    busV1Manifest.role = "app";
    busV1Manifest.bus_contract = "elastos:bus@v1";
    busV1Manifest.wit_world_sha256 = createHash("sha256")
      .update(readFileSync(resolve(root, "elastos/wit/elastos-bus-v1.wit")))
      .digest("hex");
    busV1Manifest.entrypoint = "demo-bus-v1.component.wasm";
    delete busV1Manifest.icon;
    writeFileSync(resolve(busV1Dir, "capsule.json"), JSON.stringify(busV1Manifest, null, 2));
    writeFileSync(resolve(busV1Dir, busV1Manifest.entrypoint), Buffer.alloc(2 * 1024 * 1024 + 1));

    for (const extraArgs of [[], ["--require-built-components"]]) {
      const result = run(...extraArgs, fixture);
      assert.equal(result.status, 0, `${extraArgs.join(" ")}: ${result.stderr}`);
    }
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses a Bus contract whose wit_world_sha256 belongs to the other Bus", () => {
  const fixture = dataFixture();
  try {
    const lint = resolve(root, "scripts/check-product-data.mjs");
    const run = (...args) => spawnSync(process.execPath, [lint, ...args], { encoding: "utf8" });
    const docsManifestPath = resolve(fixture, "capsules/documents/capsule.json");
    const originalDocsManifest = JSON.parse(readFileSync(docsManifestPath, "utf8"));
    const mutated = clone(originalDocsManifest);
    mutated.bus_contract = "elastos:bus@v1";
    writeFileSync(docsManifestPath, JSON.stringify(mutated, null, 2));
    for (const extraArgs of [[], ["--require-built-components"]]) {
      const result = run(...extraArgs, fixture);
      assert.notEqual(result.status, 0, `${extraArgs.join(" ")} must refuse a Bus v1 contract with a Bus v2 WIT hash`);
      assert.match(result.stderr, /wit_world_sha256/);
      assert.match(result.stderr, /elastos:bus@v1/);
    }

    writeFileSync(docsManifestPath, JSON.stringify(originalDocsManifest, null, 2));
    const mixed = clone(originalDocsManifest);
    mixed.wit_world_sha256 = originalDocsManifest.wit_world_sha256.toUpperCase();
    writeFileSync(docsManifestPath, JSON.stringify(mixed, null, 2));
    const mixedResult = run(fixture);
    assert.notEqual(mixedResult.status, 0, mixedResult.stderr);
    assert.match(mixedResult.stderr, /wit_world_sha256/);

    writeFileSync(docsManifestPath, JSON.stringify(originalDocsManifest, null, 2));
    const valid = run(fixture);
    assert.equal(valid.status, 0, valid.stderr);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data keeps SyntaxError for malformed capsule JSON", () => {
  const fixture = dataFixture();
  try {
    writeFileSync(resolve(fixture, "capsules/assistant/capsule.json"), "{");
    assert.throws(() => checkProductData(fixture), SyntaxError);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses rounded, fractional, exponent, and non-finite perf-budget numbers", () => {
  const fixture = dataFixture();
  try {
    const lint = resolve(root, "scripts/check-product-data.mjs");
    const run = () => spawnSync(process.execPath, [lint, fixture], { encoding: "utf8" });
    const budgetPath = resolve(fixture, "elastos/perf-budgets.json");
    const originalBudget = readFileSync(budgetPath, "utf8");
    for (const payload of [
      '{"capsule_cold_start_ms":500,"confined_worker_rss_overhead_mib":24,"standard_app_bundle_mib":2.9999999999999999999,"home_idle_ram_mib":250}',
      '{"capsule_cold_start_ms":500,"confined_worker_rss_overhead_mib":24,"standard_app_bundle_mib":2.0,"home_idle_ram_mib":250}',
      '{"capsule_cold_start_ms":500,"confined_worker_rss_overhead_mib":24,"standard_app_bundle_mib":2e0,"home_idle_ram_mib":250}',
      '{"capsule_cold_start_ms":500,"confined_worker_rss_overhead_mib":24,"standard_app_bundle_mib":2,"home_idle_ram_mib":NaN}',
      '{"capsule_cold_start_ms":500,"confined_worker_rss_overhead_mib":24,"standard_app_bundle_mib":2,"home_idle_ram_mib":Infinity}',
    ]) {
      writeFileSync(budgetPath, payload);
      const result = run();
      assert.notEqual(result.status, 0, `expected failure for ${payload}`);
      if (payload.includes("NaN") || payload.includes("Infinity")) {
        assert.match(result.stderr, /cannot read JSON|invalid JSON constant/);
      } else {
        assert.match(result.stderr, /JSON numbers must be integers/);
      }
    }
    writeFileSync(budgetPath, originalBudget);
    const valid = run();
    assert.equal(valid.status, 0, valid.stderr);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses duplicate JSON keys in perf-budgets.json and capsule.json", () => {
  const fixture = dataFixture();
  try {
    const lint = resolve(root, "scripts/check-product-data.mjs");
    const run = () => spawnSync(process.execPath, [lint, fixture], { encoding: "utf8" });
    const budgetPath = resolve(fixture, "elastos/perf-budgets.json");
    const originalBudget = readFileSync(budgetPath, "utf8");

    for (const [payload, expected] of [
      ['{"standard_app_bundle_mib":2,"standard_app_bundle_mib":64}', /duplicate JSON key "standard_app_bundle_mib"/],
      ['{"standard_app_bundle_mib":2,"standard_app_bundle_\\u006dib":64}', /duplicate JSON key "standard_app_bundle_mib"/],
      ['{"home_idle_ram_mib":250,"home_idle_ram_mib":500,"standard_app_bundle_mib":2}', /duplicate JSON key "home_idle_ram_mib"/],
      ['{"nested":{"a":1,"a":2},"standard_app_bundle_mib":2}', /duplicate JSON key "a"/],
    ]) {
      writeFileSync(budgetPath, payload);
      const result = run();
      assert.notEqual(result.status, 0, `expected failure for ${payload}`);
      assert.match(result.stderr, expected);
    }

    writeFileSync(budgetPath, originalBudget);
    const docsManifestPath = resolve(fixture, "capsules/documents/capsule.json");
    const originalManifest = readFileSync(docsManifestPath, "utf8");
    const duplicatedManifest = originalManifest.replace(
      '"bus_contract": "elastos:bus@2.0.0",',
      '"bus_contract": "elastos:bus@2.0.0",\n  "bus_contract": "elastos:bus@v1",',
    );
    assert.notEqual(duplicatedManifest, originalManifest);
    writeFileSync(docsManifestPath, duplicatedManifest);
    const result = run();
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /duplicate JSON key "bus_contract"/);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("CLI exits unsuccessfully on a broken manifest and missing declared icon fixture", () => {
  const fixture = dataFixture();
  try {
    const lint = resolve(root, "scripts/check-product-data.mjs");
    assert.equal(JSON.parse(execFileSync(process.execPath, [lint, fixture], { encoding: "utf8" })).ok, true);
    const path = resolve(fixture, "capsules/assistant/capsule.json");
    const value = json("capsules/assistant/capsule.json");
    value.role = "root";
    writeFileSync(path, JSON.stringify(value));
    let result = spawnSync(process.execPath, [lint, fixture], { encoding: "utf8" });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /capsules\/assistant\/capsule.json: unknown role/);
    value.role = "app";
    value.icon = "missing-icons";
    writeFileSync(path, JSON.stringify(value));
    result = spawnSync(process.execPath, [lint, fixture], { encoding: "utf8" });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /missing 32px icon/);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

for (const [name, mutate, message] of [
  ["duplicate release support entry", (source) => source.replace("SUPPORT_BINARY_ASSETS=(", "SUPPORT_BINARY_ASSETS=(\n    shell"), /shell exactly once/],
  ["duplicate release provider on a shared line with a comment", (source) => source.replace("SUPPORT_BINARY_ASSETS=(", 'SUPPORT_BINARY_ASSETS=(\n    "media-provider" media-provider # duplicate'), /media-provider exactly once/],
  ...["custody-provider", "media-provider", "protected-content-protect-provider", "protected-content-decrypt-provider"].map((provider) =>
    [`missing required release provider ${provider}`, (source) => source.replace(`\n    ${provider}\n`, "\n"), new RegExp(`${provider} exactly once`)]),
]) {
  test(`product data CLI refuses ${name}`, () => {
    const fixture = dataFixture();
    try {
      const source = mutate(shellPublish);
      assert.notEqual(source, shellPublish);
      writeFileSync(resolve(fixture, "scripts/publish-release.sh"), source);
      const result = spawnSync(process.execPath, [resolve(root, "scripts/check-product-data.mjs"), fixture], { encoding: "utf8" });
      assert.equal(result.status, 1);
      assert.match(result.stderr, message);
    } finally {
      rmSync(fixture, { recursive: true, force: true });
    }
  });
}

test("product data accepts a symlink alias for its repository root", { skip: HAS_SYMLINKS ? false : "symlinks unavailable" }, () => {
  const fixture = dataFixture(), alias = `${fixture}-alias`;
  try {
    symlinkSync(fixture, alias, "dir");
    assert.equal(checkProductData(alias).capsules, paths.length);
  } finally {
    rmSync(alias, { force: true });
    rmSync(fixture, { recursive: true, force: true });
  }
});

for (const asset of ['wallet-connection-view.mjs','wallet-connection-loading.mjs']) for (const kind of ['missing', 'drift', 'escaping symlink']) test(`product data refuses shared wallet view ${asset} ${kind}`, { skip: kind === 'escaping symlink' && !HAS_SYMLINKS ? "symlinks unavailable" : false }, () => {
  const fixture = dataFixture();
  const path = resolve(fixture, 'capsules/wallet-unisat/browser', asset);
  try {
    if (kind === 'drift') writeFileSync(path, '// changed copy');
    else {
      rmSync(path);
      if (kind === 'escaping symlink') symlinkSync(resolve(root, 'capsules/_shared', asset), path);
    }
    assert.throws(() => validateWalletViewAssets(fixture), /shared wallet view asset (missing|drift|stays in its capsule)/);
  } finally { rmSync(fixture, {recursive:true, force:true}); }
});

for (const [name, path, type, message] of [
  ["capsule icon directory", "capsules/assistant/browser/icons", "dir", /icon stays in its capsule/],
  ["capsule icon file", "capsules/assistant/browser/icons/icon-32.png", "file", /icon stays in its capsule/],
  ["Home PWA icon file", "capsules/home/browser/elastos-home-icon-192.png", "file", /Home PWA icon stays in its capsule/],
]) {
  test(`product data refuses escaping ${name} symlink`, { skip: HAS_SYMLINKS ? false : "symlinks unavailable" }, () => {
    const fixture = dataFixture();
    try {
      rmSync(resolve(fixture, path), { recursive: true });
      symlinkSync(resolve(root, path), resolve(fixture, path), type);
      assert.throws(() => checkProductData(fixture), message);
    } finally {
      rmSync(fixture, { recursive: true, force: true });
    }
  });
}


test('Home, System and connector text stays visible', () => validateConnectionDisclosures(root));
test('connection disclosure guard rejects markup, generated elements and custom toggles', () => {
  const dir = mkdtempSync(join(tmpdir(),'connection-text-'));
  try {
    for (const name of ['home','system','wallet','wallet-metamask','wallet-unisat','wallet-walletconnect']) mkdirSync(join(dir,'capsules',name,'browser'),{recursive:true});
    for (const name of ['home','system','wallet','wallet-metamask','wallet-unisat','wallet-walletconnect']) {
      const folder=join(dir,'capsules',name,'browser');mkdirSync(folder,{recursive:true});
      const path=join(folder,'view.mjs');
      for (const source of ['<details>','<summary>','document.createElement("details")',"node('summary')",'Message details','<button aria-expanded="false">Show details</button>','<button data-toggle="details">More</button>']) {
        writeFileSync(path,source);assert.throws(()=>validateConnectionDisclosures(dir),/connection text stays visible/);
      }
      writeFileSync(path,'<p>Request for Home</p>');validateConnectionDisclosures(dir);
    }
  } finally { rmSync(dir,{recursive:true,force:true}); }
});

test("product data delegates standard app bundle checks to the Python helper", () => {
  const productDataSource = readFileSync(resolve(root, "scripts/check-product-data.mjs"), "utf8");
  for (const needle of [
    'new URL("./standard_app_bundle_budget.py"',
    '"--repo-root"',
    "runPythonBudget(repoRoot, requireBuiltComponents)",
  ]) {
    assert.equal(productDataSource.includes(needle), true, `check-product-data.mjs must invoke the Python helper: ${needle}`);
    assert.equal(
      productDataSource.replaceAll(needle, "").includes(needle),
      false,
      `delegation source-scan self-test: ${needle} must fire`,
    );
  }
  const fixture = dataFixture();
  try {
    const wasm = resolve(fixture, "capsules/documents/documents.component.wasm");
    mkdirSync(dirname(wasm), { recursive: true });
    writeFileSync(wasm, Buffer.alloc(16));
    const nodeOk = spawnSync(process.execPath, [resolve(root, "scripts/check-product-data.mjs"), fixture], { encoding: "utf8" });
    const pyOk = spawnSync(PYTHON_BIN, ["-I", resolve(root, "scripts/standard_app_bundle_budget.py"), "--repo-root", fixture], { encoding: "utf8" });
    assert.equal(nodeOk.status, 0, nodeOk.stderr);
    assert.equal(pyOk.status, 0, pyOk.stderr);
    writeFileSync(wasm, Buffer.alloc(2 * 1024 * 1024 + 1));
    const nodeOver = spawnSync(process.execPath, [resolve(root, "scripts/check-product-data.mjs"), fixture], { encoding: "utf8" });
    const pyOver = spawnSync(PYTHON_BIN, ["-I", resolve(root, "scripts/standard_app_bundle_budget.py"), "--repo-root", fixture, "--require-built-components"], { encoding: "utf8" });
    assert.notEqual(nodeOver.status, 0, nodeOver.stderr);
    assert.notEqual(pyOver.status, 0, pyOver.stderr);
    assert.match(nodeOver.stderr, /2 MiB/);
    assert.match(pyOver.stderr, /2 MiB/);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses a symlinked capsules directory", { skip: HAS_SYMLINKS ? false : "symlinks unavailable" }, () => {
  const fixture = dataFixture();
  const outside = mkdtempSync(join(tmpdir(), "product-data-linked-capsule-"));
  try {
    const capsuleDir = resolve(fixture, "capsules/documents");
    renameSync(capsuleDir, resolve(outside, "documents"));
    symlinkSync(resolve(outside, "documents"), capsuleDir, "dir");
    const result = spawnSync(process.execPath, [resolve(root, "scripts/check-product-data.mjs"), fixture], { encoding: "utf8" });
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /symlink/);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
    rmSync(outside, { recursive: true, force: true });
  }
});

test("product data refuses U+0085 and U+001C in declared icon and entrypoint paths", () => {
  const fixture = dataFixture();
  try {
    const capsuleDir = resolve(fixture, "capsules/documents");
    const manifestPath = resolve(capsuleDir, "capsule.json");
    const wasm = resolve(capsuleDir, "documents.component.wasm");
    mkdirSync(dirname(wasm), { recursive: true });
    if (!existsSync(wasm)) writeFileSync(wasm, Buffer.alloc(16));
    const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
    const runCheck = () => spawnSync(
      process.execPath,
      [resolve(root, "scripts/check-product-data.mjs"), "--require-built-components", fixture],
      { encoding: "utf8" },
    );
    for (const raw of ["\u0085icons", "\u001cicons", "icons\u00a0"]) {
      manifest.icon = raw;
      writeFileSync(manifestPath, JSON.stringify(manifest, null, 2));
      const result = runCheck();
      assert.notEqual(result.status, 0, `${JSON.stringify(raw)}: ${result.stderr}`);
      assert.match(result.stderr, /whitespace, control, or non-ASCII/);
    }
    manifest.icon = "icons";
    for (const raw of ["\u0085documents.component.wasm", "\u001cdocuments.component.wasm"]) {
      manifest.entrypoint = raw;
      writeFileSync(manifestPath, JSON.stringify(manifest, null, 2));
      const result = runCheck();
      assert.notEqual(result.status, 0, `${JSON.stringify(raw)}: ${result.stderr}`);
    }
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data accounts the standard app bundle from one snapshot", () => {
  const fixture = dataFixture();
  const opens = [];
  const realOpen = fs.openSync;
  fs.openSync = (path, ...rest) => {
    opens.push(String(path));
    return realOpen(path, ...rest);
  };
  syncBuiltinESMExports();
  try {
    checkProductData(fixture);
    const iconOpens = opens.filter((path) => path.endsWith(`${join("capsules", "documents", "icons", "icon-32.png")}`) || path.endsWith("capsules/documents/icons/icon-32.png"));
    const manifestOpens = opens.filter((path) => path.endsWith(`${join("capsules", "documents", "capsule.json")}`) || path.endsWith("capsules/documents/capsule.json"));
    const entryOpens = opens.filter((path) => path.endsWith("documents.component.wasm"));
    assert.equal(iconOpens.length, 1, `icon-32.png opens: ${iconOpens.join(", ")}`);
    assert.equal(manifestOpens.length, 1, `capsule.json opens: ${manifestOpens.join(", ")}`);
    assert.equal(entryOpens.length, 1, `entrypoint opens: ${entryOpens.join(", ")}`);
  } finally {
    fs.openSync = realOpen;
    syncBuiltinESMExports();
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data refuses oversized regular-file reads", () => {
  const fixture = dataFixture();
  try {
    writeFileSync(resolve(fixture, "elastos/perf-budgets.json"), `{${" ".repeat(1024 * 1024)}}`);
    const result = spawnSync(process.execPath, [resolve(root, "scripts/check-product-data.mjs"), fixture], { encoding: "utf8" });
    assert.notEqual(result.status, 0, result.stderr);
    assert.match(result.stderr, /exceeds/);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});
