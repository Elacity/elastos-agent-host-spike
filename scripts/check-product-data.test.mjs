import {validateConnectionDisclosures} from './check-product-data.mjs';
import assert from "node:assert/strict";
import test from "node:test";
import { execFileSync, spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { checkProductData, validateProductWording, parsePublishData, validatePublishData, testInstalls, validateTestInstalls, validateCapsule, validateComponents, validateContracts, validateLocalNames, walletViewAssets, validateWalletViewAssets } from "./check-product-data.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));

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

test("NS1 ordinary apps leave raw services to Runtime on both schemes", () => {
  for (const scheme of ["localhost", "elastos"]) {
    for (const path of ["ipfs/*", "net/*", "exit/*", "browser-engine/*", "object/*",
      "NET?x", "IpFs#x", "/./ExIt/stream", "exit:1/open_stream", "net//../x"]) {
      const uri = `${scheme}://${path}`;
      for (const field of [{ capabilities: [uri] }, { permissions: { storage: [uri] } }]) {
        assert.throws(() => validateCapsule({ ...manifests["gba-emulator"], ...field }),
          { message: `gba-emulator: Runtime owns backend resource ${uri}` });
      }
    }
  }
  const valid = { ...manifests["gba-emulator"], capabilities: [
    "localhost://nets/*", "localhost://netApp/read", "localhost://Public/🦀:notes", "elastos://content/asset",
  ] };
  const original = clone(valid);
  validateCapsule(valid);
  assert.deepEqual(valid, original);
});

test("NS1 ordinary apps require a service or root name", () => {
  for (const path of ["/", ".", "../net", "[::1]/net", "?net", "#exit"]) {
    const uri = `localhost://${path}`;
    assert.throws(() => validateCapsule({ ...manifests["gba-emulator"], capabilities: [uri] }),
      { message: `gba-emulator: invalid resource name ${uri}` });
  }
  const key = { "localhost://net/*": "read" };
  assert.throws(() => validateCapsule({ ...manifests["gba-emulator"], capabilities: [key] }),
    { message: "gba-emulator: invalid capability resource [object Object]" });
});

test("NS1 shipped providers use local names", () => {
  for (const value of Object.values(manifests)) {
    const runtime = components.external[value.name]?.provider_runtime;
    if (runtime) assert.equal(runtime.provides, value.provides, value.name);
    if (value.role === "provider" && !["chain-provider", "availability-provider"].includes(value.name))
      assert.match(value.provides, /^localhost:\/\//, value.name);
  }
});

test("NS1 shell launches and Browser use local names", () => {
  for (const name of ["home-gui", "home-cli"])
    assert.equal(manifests[name].interfaces[0].methods.find(m => m.id === "capsule.open").resource, "localhost://capsules/*");
  for (const item of ["page", "display", "exit", "profile", "wallet-bridge"])
    assert.ok(manifests.browser.capabilities.includes(`localhost://browser/${item}`));
});

test("NS1 shipped contracts identify missing and non-string resources", () => {
  for (const resource of [undefined, null, 42, "", { "localhost://capsules/*": true }]) {
    const value = clone(manifests);
    const method = value.marketplace.interfaces[0].methods.find(m => m.id === "content.use");
    if (resource === undefined) delete method.resource;
    else method.resource = resource;
    assert.throws(() => validateContracts(value), { message: "marketplace: invalid resource URI" });
    const browser = clone(manifests.browser);
    browser.capabilities.push(resource);
    assert.throws(() => validateContracts({ ...manifests, browser }), { message: "browser: invalid resource URI" });
  }
  const valid = clone(manifests);
  valid.marketplace.interfaces[0].methods[0].description = "Select a model: 🦀";
  const original = clone(valid);
  validateContracts(valid);
  assert.deepEqual(valid, original);
});

test("NS1 shipped contracts refuse a stale name in each resource field", () => {
  for (const [name, field] of [
    ["model-provider", m => m], ["did-provider", m => m.authority.capabilities[0]],
    ["assistant", m => m.interfaces[0].methods[0]],
  ]) {
    const value = clone(manifests);
    const row = field(value[name]);
    const key = row.provides ? "provides" : "resource";
    row[key] = row[key].replace("localhost:", "elastos:");
    assert.throws(() => validateContracts(value), { message: `${name}: use localhost:// for ${row[key]}` });
  }
});

const shellPublish = readFileSync(resolve(root, "scripts/publish-release.sh"), "utf8");
const rustPublish = readFileSync(resolve(root, "elastos/crates/elastos-server/src/publish.rs"), "utf8");
const publish = parsePublishData(shellPublish, rustPublish);

for (const [name, mutate, message] of [
  ["missing shell default capsule", (_components, lists) => lists.shellDefault = lists.shellDefault.filter((name) => name !== "home-gui"), /shellDefault: published capsules/],
  ["missing Rust Home capsule", (_components, lists) => lists.rustHome = lists.rustHome.filter((name) => name !== "people"), /rustHome: published capsules/],
  ["hidden capsule published as a Home capsule", (_components, lists) => lists.rustHome.push("creator"), /rustHome: published capsules/],
  ["missing shell required capsule", (_components, lists) => lists.shellRequired = lists.shellRequired.filter((name) => name !== "wallet-provider"), /shellRequired: missing Home capsule wallet-provider/],
  ["demo capsule in default publication", (_components, lists) => lists.shellDefault.push("gba-emulator"), /shellDefault: published capsules/],
  ["Home installation without publication parity", (value) => value.profiles.home.components = value.profiles.home.components.filter((name) => name !== "assistant"), /published capsules/],
  ["different supported capsule sets", (_components, lists) => lists.shellRequired.push("gba-emulator"), /supported publish capsules must match/],
  ["an app for agents that no script packs", (_components, lists) => lists.shellUniversal = lists.shellUniversal.filter((name) => name !== "helper"), /no script packs helper, an app for agents/],
  ["a listed app that no script packs", (_components, lists) => lists.shellUniversal = lists.shellUniversal.filter((name) => name !== "documents"), /shellUniversal: a release packs exactly/],
  ["a packed app that components.json does not list for all systems", (_components, lists) => lists.shellUniversal.push("home-cli"), /shellUniversal: a release packs exactly/],
]) {
  test(`publication data refuse ${name}`, () => {
    const value = clone(components), lists = clone(publish);
    mutate(value, lists);
    assert.throws(() => validatePublishData(value, manifests, lists), message);
  });
}

test("publish parser reads declared values and ignores comments", () => {
  const commented = rustPublish.replace('    "localhost-provider",', '$& // "comment-capsule"');
  assert.notEqual(commented, rustPublish, "inject a Rust comment into the Home list");
  assert.deepEqual(parsePublishData(shellPublish.replace("DEFAULT_CAPSULES=(", "DEFAULT_CAPSULES=( # comment-capsule"), commented), publish);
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

for (const path of Object.keys(testInstalls)) {
  test(`the test install of ${path} packs every app of Home`, () => {
    const read = (name) => readFileSync(resolve(root, name), "utf8");
    const without = (app) => (name) => {
      const source = read(name), changed = source.replace(new RegExp(`^    "?${app}"?(:.*)?\\n`, "m"), "");
      if (name === path) assert.notEqual(changed, source);
      return name === path ? changed : source;
    };
    validateTestInstalls(components, read);
    for (const app of ["helper", "library"]) {
      assert.throws(() => validateTestInstalls(components, without(app)), { message: `${path}: does not pack ${app}, which every Home has` });
    }
    assert.throws(() => validateTestInstalls(components, (name) => name === path ? "" : read(name)), /missing declared list of apps/);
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
    const value = clone(manifests["gba-emulator"]);
    mutate(value);
    assert.throws(() => validateCapsule(value), message);
  });
}

for (const [name, field, invalid, message] of [
  ["gba-emulator", "type", "microvm", /projection type/],
  ["home-cli", "type", "native-provider", /native provider execution/],
  ["home-gui", "type", "microvm", /projection type/],
  ["browser", "execution", "component", /projection execution/],
  ["gba-emulator", "execution", null, /projection execution/],
  ["gba-emulator", "runtime_abi", "elastos.provider-stdio/v1", /projection ABI/],
  ["gba-emulator", "microvm", {}, /projection.*metadata/],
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
  assert.equal(manifests["gba-emulator"].type, "wasm");
  validateCapsule(manifests["gba-emulator"]);
  validateCapsule({...manifests["gba-emulator"], type: "web-projection"});
});

test("Archive is a sealed app that may ask only its three questions about an opened archive", () => {
  const archive = manifests["archive-manager"];
  assert.equal(archive.execution, "component");
  assert.equal(archive.runtime_abi, "elastos.component/v1");
  assert.equal(archive.bus_contract, "elastos:bus@2.0.0");
  assert.equal(archive.wit_world_sha256, manifests.documents.wit_world_sha256);
  assert.equal(archive.projections, undefined);
  assert.equal(archive.capabilities, undefined);
  assert.equal(archive.permissions, undefined);
  assert.equal(archive.window_policy, "single");
  assert.deepEqual(archive.asks, [
    { resource: "localhost://object/archive_entries", actions: ["read"] },
    { resource: "localhost://object/archive_preview_entry", actions: ["read"] },
    { resource: "localhost://object/archive_extract_entries", actions: ["write"] },
  ]);
  assert(!existsSync(resolve(root, "capsules/archive-manager/browser")), "the web version is gone");
});

test("shipped execution enums stay readable by released Runtimes", () => {
  for (const manifest of Object.values(manifests)) {
    assert.ok(["wasm", "microvm", "oci", "media", "data"].includes(manifest.type), manifest.name);
    if (manifest.execution) assert.ok(["wasi-receipt", "wasi-app", "web-projection", "component", "microvm", "data"].includes(manifest.execution), manifest.name);
    if (manifest.runtime_abi) assert.ok(["wasi-preview1", "elastos.runtime-projection/v1", "elastos.component/v1", "microvm-linux", "data"].includes(manifest.runtime_abi), manifest.name);
  }
});

test("descriptive types require their execution metadata in both directions", () => {
  for (const [name, message] of [["gba-emulator", /projection execution/], ["chain-provider", /native provider execution/], ["shell", /native host execution/]]) {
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
  ["a page for Terminal", (value) => Object.assign(value["home-cli"], { execution: "web-projection" }), /Terminal: execution/],
  ["a right for Terminal", (value) => value["home-cli"].asks = [{ resource: "localhost://home/facts", actions: ["read"] }], /asks would be a right/],
  ["an app that asks under an old name", (value) => value["archive-manager"].asks[0].resource = "elastos://object/archive_entries", /archive-manager: use localhost:\/\/ for elastos:\/\/object\/archive_entries/],
  ["a new app that asks under an old name", (value) => value.notes = { name: "notes", asks: [{ resource: "elastos://did/*", actions: ["read"] }] }, /notes: use localhost:\/\/ for elastos:\/\/did/],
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
  ["Elacity Player without its protected providers", (value) => value.profiles.home.components = value.profiles.home.components.filter((entry) => entry !== "media-provider"), /must occur once/],
  ...["content-block-graph-provider", "custody", "media-tools"].map((name) =>
    [`hidden ${name} in default Home`, (value) => value.profiles.home.components.push(name), /hidden from default Home/]),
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
  ["an app for agents without its mark", (value) => delete value.external.helper.agent_app, /the mark of an app for agents/],
  ["the mark on an app that is for people", (value) => value.external.library.agent_app = true, /the mark of an app for agents/],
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
    for (const path of ["scripts/rejected-terms.txt", "scripts/walletconnect/adapter.mjs", "elastos/CHANGELOG.md", "components.json", "capsules/home/browser/manifest.webmanifest", "capsules/home/browser/elastos-home-icon-192.png", "capsules/home/browser/elastos-home-icon-512.png", "scripts/publish-release.sh", ...Object.keys(testInstalls), "elastos/crates/elastos-server/src/publish.rs", "elastos/crates/elastos-common/src/localhost.rs"]) {
      mkdirSync(dirname(resolve(fixture, path)), { recursive: true });
      copyFileSync(resolve(root, path), resolve(fixture, path));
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

test("a new app of ours calls local services by their local names, in its manifest and in its source", () => {
  const fixture = dataFixture();
  const source = resolve(fixture, "capsules/notes/src/lib.rs");
  const app = clone(manifests["archive-manager"]);
  Object.assign(app, { name: "notes", asks: [{ resource: "localhost://object/read", actions: ["read"] }] });
  delete app.icon;
  const write = (asked, code) => {
    writeFileSync(resolve(fixture, "capsules/notes/capsule.json"), JSON.stringify({ ...app, asks: [{ resource: asked, actions: ["read"] }] }));
    writeFileSync(source, code);
  };
  try {
    mkdirSync(dirname(source), { recursive: true });
    write("localhost://object/read", 'let to = format!("localhost://object/{}", name);\nlet picture = "elastos://content/asset";\n');
    checkProductData(fixture);
    write("elastos://object/read", "");
    assert.throws(() => checkProductData(fixture), /notes: use localhost:\/\/ for elastos:\/\/object\/read/);
    for (const name of ["object", "did", "archive"]) {
      write("localhost://object/read", `// first\nlet to = format!("elastos://${name}/{}", name);\n`);
      assert.throws(() => checkProductData(fixture), new RegExp(`capsules/notes/src/lib.rs:2: use localhost:// for ${name}`));
    }
    // A reader of manifests takes both spellings.
    write("localhost://object/read", 'matches!(name, "localhost://capsules/*" | "elastos://capsules/*");\n');
    checkProductData(fixture);
    // Without the product's own list the check says so and does not pass.
    writeFileSync(resolve(fixture, "elastos/crates/elastos-common/src/localhost.rs"), "");
    assert.throws(() => validateLocalNames(manifests, fixture), /list of local services is missing/);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("product data accepts a symlink alias for its repository root", () => {
  const fixture = dataFixture(), alias = `${fixture}-alias`;
  try {
    symlinkSync(fixture, alias, "dir");
    assert.equal(checkProductData(alias).capsules, paths.length);
  } finally {
    rmSync(alias, { force: true });
    rmSync(fixture, { recursive: true, force: true });
  }
});

for (const asset of ['wallet-connection-view.mjs','wallet-connection-loading.mjs']) for (const kind of ['missing', 'drift', 'escaping symlink']) test(`product data refuses shared wallet view ${asset} ${kind}`, () => {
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
  test(`product data refuses escaping ${name} symlink`, () => {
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
