#!/usr/bin/env node

// Validate shipped data. Runtime and UI behaviour belongs in executable tests.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  closeSync,
  constants as fsConstants,
  existsSync,
  fstatSync,
  lstatSync,
  openSync,
  readSync,
  readdirSync,
  statSync,
} from "node:fs";
import { dirname, isAbsolute, resolve, sep, win32 } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const roles = new Set(["shell", "app", "viewer", "provider", "content"]);
const privilegedApps = new Set([
  "home", "system", "wallet", "wallet-metamask", "wallet-unisat",
  "wallet-walletconnect", "browser", "library",
]);
const rawBackends = new Set([
  "elacity", "elacity-sdk", "elacity_sdk", "gateway", "chain", "wallet",
  "library", "ipfs", "ipfs-cluster", "ipfs-provider", "kubo",
  "net", "exit", "browser-engine", "object", "availability", "drm", "rights", "key", "decrypt",
]);
const object = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const text = (value) => typeof value === "string" && value.trim().length > 0;
const resource = (value) => text(value) && /^(elastos|localhost):\/\/[^\s]+$/.test(value);
const backend = (value) => value?.match(/^elastos:\/\/([^/?#]+)/)?.[1];
const requireList = (value, label) => {
  assert(Array.isArray(value), `${label} must be an array`);
  return value;
};
const unique = (values, label) => assert.equal(new Set(values).size, values.length, `${label} has duplicate entries`);
const present = (value, label) => assert(text(value), `${label} must be nonempty`);
const same = (value, expected, label) => assert.deepEqual(value, expected, label);
const safePath = (value, label) => {
  present(value, label);
  assert(!isAbsolute(value) && !win32.isAbsolute(value) && !/^[a-z]:/i.test(value) && !value.includes("\0") && !value.split(/[\\/]/).includes(".."), `${label}: safe artifact path`);
};

export function validateCapsule(manifest, label = manifest?.name) {
  assert(object(manifest), `${label}: manifest must be an object`);
  same(manifest.schema, "elastos.capsule/v1", `${label}: capsule schema`);
  present(manifest.name, `${label}: name`);
  assert(roles.has(manifest.role), `${label}: unknown role ${manifest.role}`);
  safePath(manifest.entrypoint, `${label}: entrypoint`);
  const permissions = manifest.permissions ?? {};
  assert(object(permissions), `${label}: permissions must be an object`);
  for (const key of ["storage", "messaging"]) {
    if (permissions[key] !== undefined) requireList(permissions[key], `${label}: permissions.${key}`);
  }
  for (const key of ["capabilities", "requires"]) {
    if (manifest[key] !== undefined) requireList(manifest[key], `${label}: ${key}`);
  }
  for (const value of permissions.storage ?? []) assert(resource(value), `${label}: invalid storage resource ${value}`);
  for (const value of manifest.capabilities ?? []) assert(resource(value), `${label}: invalid capability resource ${value}`);
  if (manifest.provides) assert(resource(manifest.provides), `${label}: invalid provides resource`);
  if (manifest.role === "provider") {
    assert(resource(manifest.provides), `${label}: provider needs a resource namespace`);
    assert(object(manifest.authority), `${label}: provider needs authority metadata`);
    present(manifest.authority.reason, `${label}: authority reason`);
    const capabilities = requireList(manifest.authority.capabilities, `${label}: authority capabilities`);
    assert(capabilities.length > 0, `${label}: authority capabilities are empty`);
    for (const capability of capabilities) {
      assert(object(capability) && resource(capability.resource), `${label}: invalid authority resource`);
      const actions = requireList(capability.actions, `${label}: authority actions`);
      assert(actions.length > 0 && actions.every(text), `${label}: authority actions are empty or invalid`);
    }
    const events = requireList(manifest.authority.audit_events, `${label}: audit events`);
    assert(events.length > 0 && events.every(text), `${label}: audit events are empty or invalid`);
  } else {
    assert(manifest.provides === undefined, `${label}: provider owns resource namespaces`);
    assert(manifest.authority === undefined, `${label}: provider owns authority metadata`);
    assert(!permissions.host_process && !permissions.guest_network, `${label}: provider owns host process and network access`);
  }
  if (["app", "viewer", "content"].includes(manifest.role) && !privilegedApps.has(manifest.name)) {
    assert(!manifest.providers, `${label}: Runtime owns provider implementation selection`);
    assert(!manifest.microvm?.http_port, `${label}: Runtime owns microVM ingress`);
    for (const value of [...(manifest.capabilities ?? []), ...(permissions.storage ?? [])]) {
      assert(!rawBackends.has(backend(value)), `${label}: Runtime owns backend resource ${value}`);
    }
    for (const dependency of manifest.requires ?? []) assert(dependency.kind !== "external", `${label}: Runtime owns external dependencies`);
  }
  if (manifest.type === "web-projection" || manifest.execution === "web-projection"
      || manifest.runtime_abi === "elastos.runtime-projection/v1" || manifest.bus_contract === "elastos.runtime-projection/v1") {
    assert(["wasm", "web-projection"].includes(manifest.type), `${label}: projection type`);
    same(manifest.execution, "web-projection", `${label}: projection execution`);
    assert(["app", "viewer", "shell"].includes(manifest.role), `${label}: projection role`);
    same(manifest.runtime_abi, "elastos.runtime-projection/v1", `${label}: projection ABI`);
    same(manifest.bus_contract, "elastos.runtime-projection/v1", `${label}: projection bus`);
    assert(manifest.microvm === undefined && manifest.wit_world_sha256 === undefined, `${label}: incompatible projection execution metadata`);
    assert(requireList(manifest.projections, `${label}: projections`).includes("web"), `${label}: web projection is missing`);
  }
  if (manifest.type === "native-provider" || manifest.execution === "native-provider" || manifest.runtime_abi === "elastos.provider-stdio/v1") {
    same(manifest.type, "native-provider", `${label}: native provider type`);
    same(manifest.execution, "native-provider", `${label}: native provider execution`);
    same(manifest.role, "provider", `${label}: native provider role`);
    same(manifest.runtime_abi, "elastos.provider-stdio/v1", `${label}: native provider ABI`);
    assert(manifest.microvm === undefined && manifest.bus_contract === undefined && manifest.wit_world_sha256 === undefined, `${label}: incompatible native provider execution metadata`);
  }
  if (manifest.type === "native-host" || manifest.execution === "native-host" || manifest.runtime_abi === "native-host") {
    same(manifest.type, "native-host", `${label}: native host type`);
    same(manifest.execution, "native-host", `${label}: native host execution`);
    same(manifest.runtime_abi, "native-host", `${label}: native host ABI`);
    same(manifest.role, "shell", `${label}: native host role`);
    same(manifest.name, "shell", `${label}: native host name`);
    same(manifest.entrypoint, "shell", `${label}: native host entrypoint`);
    assert(manifest.microvm === undefined && manifest.bus_contract === undefined && manifest.wit_world_sha256 === undefined && !(manifest.projections?.length), `${label}: incompatible native host execution metadata`);
  }
  if (manifest.execution === "component"
      || manifest.runtime_abi === "elastos.component/v1"
      || (manifest.bus_contract !== undefined && manifest.bus_contract !== "elastos.runtime-projection/v1")
      || manifest.wit_world_sha256 !== undefined
      || manifest.entrypoint.endsWith(".component.wasm")) {
    same(manifest.type, "wasm", `${label}: component type`);
    assert(["shell", "app", "viewer", "provider"].includes(manifest.role), `${label}: component role`);
    same(manifest.execution, "component", `${label}: component execution`);
    same(manifest.runtime_abi, "elastos.component/v1", `${label}: component ABI`);
    assert(
      ["elastos:bus@v1", "elastos:bus@2.0.0"].includes(manifest.bus_contract),
      `${label}: component bus_contract`,
    );
    assert(
      typeof manifest.wit_world_sha256 === "string" && /^[0-9a-f]{64}$/.test(manifest.wit_world_sha256),
      `${label}: component wit_world_sha256`,
    );
    assert(manifest.microvm === undefined, `${label}: incompatible component execution metadata`);
    assert(manifest.entrypoint.endsWith(".component.wasm"), `${label}: component entrypoint`);
  }
  if (manifest.interfaces !== undefined) {
    const interfaces = requireList(manifest.interfaces, `${label}: interfaces`);
    assert(interfaces.length > 0, `${label}: interfaces are empty`);
    unique(interfaces.map((iface) => iface.id), `${label}: interface ids`);
    for (const iface of interfaces) {
      for (const key of ["id", "version", "description"]) present(iface[key], `${label}: interface ${key}`);
      const methods = requireList(iface.methods, `${label}: ${iface.id} methods`);
      assert(methods.length > 0, `${label}: ${iface.id} methods are empty`);
      unique(methods.map((method) => method.id), `${label}: ${iface.id} method ids`);
      for (const method of methods) {
        for (const key of ["id", "description", "risk", "approval", "audit", "operation"]) present(method[key], `${label}: ${iface.id} method ${key}`);
        assert(resource(method.resource), `${label}: ${iface.id}.${method.id} resource`);
      }
    }
  } else {
    assert(["shell", "localhost-provider"].includes(manifest.name), `${label}: interfaces are missing`);
  }
}

// Security-relevant published affordances: risk, approval, audit, resource, operation.
const methodContracts = [
  ["home-gui", "elastos.shell.gui", "desktop.render", "read", "runtime_policy", "summary", "elastos://home/desktop", "render"],
  ["home-gui", "elastos.shell.gui", "capsule.open", "launch", "runtime_policy", "event", "elastos://capsules/*", "launch"],
  ["home-cli", "elastos.shell.cli", "facts.search", "read", "runtime_policy", "summary", "elastos://home/facts", "search"],
  ["home-cli", "elastos.shell.cli", "capsule.open", "launch", "runtime_policy", "event", "elastos://capsules/*", "launch"],
  ["browser", "elastos.browser.page", "page.open", "launch", "runtime_policy", "event", "elastos://browser/page", "open"],
  ["browser", "elastos.browser.page", "exit.select", "write", "runtime_policy", "event", "elastos://browser/exit", "select"],
  ["wallet", "elastos.wallet.accounts", "approval.sign", "payment", "user", "full", "elastos://wallet/sign", "sign"],
  ["inbox", "elastos.inbox.approvals", "request.approve", "privileged", "user", "full", "elastos://inbox/request", "approve"],
  ["services", "elastos.services.offers", "browser.exit.select", "write", "runtime_policy", "event", "elastos://browser/exit", "select"],
  ["people", "elastos.people.contacts", "people.summary", "read", "runtime_policy", "summary", "elastos://people", "read"],
  ["system", "elastos.system.shell", "shell.switch", "privileged", "user", "event", "elastos://home/shell", "switch"],
  ["library", "elastos.library.objects", "object.choose", "read", "user", "event"],
  ["documents", "elastos.documents.editor", "document.open", "read", "runtime_policy", "event"],
  ["archive-manager", "elastos.archive.viewer", "entry.extract", "write", "user", "event"],
  ["chat-room", "elastos.chat.room", "guest.approve", "privileged", "user", "full"],
  ["marketplace", "elastos.marketplace.catalog", "capsule.install", "privileged", "user", "full"],
  ["gba-ucity", "elastos.content.asset", "asset.open", "launch", "runtime_policy", "event"],
  ...["wallet-metamask", "wallet-unisat", "wallet-walletconnect"].map((name) => [name, "elastos.wallet.approval-method", "method.connect", "privileged", "user", "event"]),
  ["browser-engine-adapter", "elastos.provider.browser.engine", "launch", "launch", "runtime_policy", "event", "elastos://browser-engine/*", "launch"],
  ["exit-provider", "elastos.provider.exit", "open_stream", "write", "runtime_policy", "event", "elastos://exit/*", "open_stream"],
  ["net-provider", "elastos.provider.net", "stream", "write", "runtime_policy", "event", "elastos://net/*", "stream"],
  ["chain-provider", "elastos.provider.chain", "broadcast_transaction", "payment", "user", "full", "elastos://chain/*", "broadcast_transaction"],
  ["wallet-provider", "elastos.provider.wallet", "status", "read", "runtime_policy", "summary", "elastos://wallet/meta/status", "status"],
  ["object-provider", "elastos.provider.object", "delete_permanently", "privileged", "user", "full", "elastos://object/*", "delete_permanently"],
];
const schemaContracts = [
  ["documents", "elastos.documents.editor", "document.open", "input_schema", "elastos.documents.document-open/v1", "library_object"],
  ["archive-manager", "elastos.archive.viewer", "archive.open", "input_schema", "elastos.archive.open/v1", "library_object"],
  ["gba-emulator", "elastos.gba.emulator", "game.open", "input_schema", "elastos.gba.rom-open/v1", "content_capsule"],
  ["gba-ucity", "elastos.content.asset", "asset.open", "output_schema", "elastos.content.asset-opened/v1"],
];
const method = (manifests, name, iface, id) => {
  const value = manifests[name]?.interfaces?.find((entry) => entry.id === iface)?.methods?.find((entry) => entry.id === id);
  assert(value, `${name}: missing ${iface}.${id}`);
  return value;
};

export function validateContracts(manifests) {
  for (const [name, iface, id, ...values] of methodContracts) {
    const value = method(manifests, name, iface, id);
    values.forEach((expected, index) => same(value[["risk", "approval", "audit", "resource", "operation"][index]], expected, `${name}: ${id} contract`));
  }
  for (const [name, iface, id, key, schema, kind] of schemaContracts) {
    const value = method(manifests, name, iface, id)[key];
    same(value?.schema, schema, `${name}: ${id} ${key}`);
    if (kind) assert(value.accepts?.some((entry) => entry.kind === kind), `${name}: ${id} accepts ${kind}`);
  }
  same(manifests.home.role, "app", "Home host role");
  for (const name of ["home-cli", "home-gui"]) {
    const shell = manifests[name];
    same(shell.role, "shell", `${name}: shell role`);
    same(shell.execution, "web-projection", `${name}: execution`);
    same(shell.permissions, { storage: [], messaging: [] }, `${name}: Runtime owns storage and messaging`);
  }
  for (const key of ["runtime_abi", "bus_contract", "execution", "resources", "permissions"]) {
    same(manifests["home-gui"][key], manifests["home-cli"][key], `Home shells: ${key}`);
  }
  const commonMethods = (shell) => shell.interfaces.flatMap((iface) => iface.methods)
    .filter((entry) => ["capsule.open", "shell.switch"].includes(entry.id))
    .map(({ description, ...entry }) => entry).sort((a, b) => a.id.localeCompare(b.id));
  same(commonMethods(manifests["home-gui"]), commonMethods(manifests["home-cli"]), "Home shells: common authority");
  const browser = manifests.browser;
  same(browser.execution, "web-projection", "Browser execution");
  same(browser.entrypoint, "browser/index.html", "Browser entrypoint");
  same(browser.role, "app", "Browser role");
  for (const capability of ["page", "display", "exit", "profile", "wallet-bridge"]) assert(browser.capabilities.includes(`elastos://browser/${capability}`), `Browser: ${capability} capability`);
  for (const capability of browser.capabilities) assert(backend(capability) === "browser", `Browser: Runtime owns raw backend ${capability}`);
  for (const name of ["browser-engine-adapter", "exit-provider", "net-provider", "wallet-provider"]) assert(browser.requires.some((entry) => entry.name === name && entry.kind === "capsule"), `Browser: ${name} dependency`);
  same(manifests["wallet-provider"].provides, "elastos://wallet/meta/status", "Wallet public namespace");
  same(manifests["wallet-provider"].interfaces.flatMap((iface) => iface.methods).map((entry) => entry.id), ["status"], "Wallet exposes read-only status");
  assert(manifests["did-provider"].authority.capabilities.every((entry) => !entry.operations?.includes("sign")), "DID provider uses typed signing intents");
  for (const name of ["people", "inbox", "wallet", "system"]) same(manifests[name].window_policy, "single", `${name}: single window policy`);
  same(manifests["gba-nonogram"].role, "content", "Nonogram role");
  same(manifests["gba-nonogram"].type, "data", "Nonogram type");
  same(manifests["gba-nonogram"].viewer, "gba-emulator", "Nonogram viewer");
}

const homeCore = [
  "shell", "localhost-provider", "did-provider", "chain-provider", "net-provider", "exit-provider",
  "browser-engine-adapter", "browser-local-exit",
  "webspace-provider", "object-provider", "wallet-provider", "model-provider",
  "home", "home-cli", "home-gui", "system", "people", "browser", "documents", "library", "marketplace", "archive-manager", "inbox", "chat-room",
];
const protectedProviders = ["protected-content-protect-provider", "media-provider", "custody-provider", "protected-content-decrypt-provider"];
const obsolete = ["browser-engine-supervisor", "browser-native-proxy-engine", "browser-stream-bridge", "chat", "agent", "esp-shell", "capsule-inspector", "gba-engine-provider", "ai-provider", "llama-provider", "drm-provider", "rights-provider", "key-provider", "decrypt-provider"];
const archiveAssets = ["home", "system", "services", "people", "documents", "library", "marketplace", "archive-manager", "inbox"];
// Hidden in 0.8.0: fresh Homes do not install them; they stay published for `setup --with` and updates.
const hiddenFromHome = ["services", "content-block-graph-provider", "creator", "custody", "elacity-player", "elacity-reader", "protected-content-protect-provider", "protected-content-decrypt-provider", "media-provider", "media-tools"];

export function parsePublishData(shellSource, rustSource) {
  const shell = (name) => {
    const body = shellSource.match(new RegExp(`^${name}=\\(([\\s\\S]*?)^\\)`, "m"))?.[1];
    assert(body !== undefined, `${name}: missing declared publish data`);
    return body.replace(/#[^\n]*/g, "").trim().split(/\s+/).filter(Boolean).map((entry) => entry.replace(/^(['"])(.*)\1$/, "$2"));
  };
  const support = shell("SUPPORT_BINARY_ASSETS");
  for (const provider of new Set([...protectedProviders, ...support])) {
    assert.equal(support.filter((entry) => entry === provider).length, 1, `release support inventory must include ${provider} exactly once`);
  }
  const rust = (name) => {
    const body = rustSource.match(new RegExp(`const\\s+${name}:\\s*&\\[&str\\]\\s*=\\s*&\\[([\\s\\S]*?)\\];`))?.[1];
    assert(body !== undefined, `${name}: missing declared publish data`);
    return body.replace(/\/\/[^\n]*/g, "").split(",").map((entry) => entry.trim()).filter(Boolean).map((entry) => JSON.parse(entry));
  };
  const lists = {
    shellDefault: shell("DEFAULT_CAPSULES"), shellRequired: shell("REQUIRED_SUPPORTED_CAPSULES"),
    rustHome: rust("HOME_PUBLISH_CAPSULES"),
  };
  for (const [name, values] of Object.entries(lists)) {
    assert(values.length > 0 && values.every((value) => typeof value === "string" && /^[a-z0-9][a-z0-9-]*$/.test(value)), `${name}: invalid publish capsule data`);
    unique(values, `${name}: publish capsules`);
  }
  return lists;
}

export function validatePublishData(components, manifests, lists) {
  const installedHome = components.profiles.home.components.filter((name) => Object.hasOwn(manifests, name)).sort();
  for (const name of ["shellDefault", "rustHome"]) same([...lists[name]].sort(), installedHome, `${name}: published capsules must match the Home profile`);
  for (const capsule of installedHome) assert(lists.shellRequired.includes(capsule), `shellRequired: missing Home capsule ${capsule}`);
  same([...lists.shellRequired].sort(), [...lists.rustHome].sort(), "Shell and Rust supported publish capsules must match");
  for (const [name, values] of Object.entries(lists)) {
    unique(values, `${name}: publish capsules`);
    for (const capsule of values) assert(Object.hasOwn(manifests, capsule) && !obsolete.includes(capsule), `${name}: unknown or retired publish capsule ${capsule}`);
  }
}

export function validateComponents(components, manifests) {
  same(components.schema, "elastos.components/v1", "Components schema");
  assert(object(components.external) && object(components.capsules) && object(components.profiles), "Components need external, capsules and profiles maps");
  const known = new Set([...Object.keys(components.external), ...Object.keys(components.capsules)]);
  for (const name of obsolete) assert(!known.has(name), `Retired component ${name} is packaged`);
  for (const [name, profile] of Object.entries(components.profiles)) {
    const list = requireList(profile.components, `${name}: components`);
    // Profile entries must name known, unretired components.
    const installed = new Set(list);
    for (const entry of list) assert(known.has(entry) && !obsolete.includes(entry), `${name}: unknown component ${entry}`);
    if (["wallet", "wallet-metamask", "wallet-unisat", "wallet-walletconnect", "browser", "inbox"].some((entry) => installed.has(entry))) {
      for (const dependency of ["chain-provider", "wallet-provider"]) assert(installed.has(dependency), `${name}: missing Wallet/Browser dependency ${dependency}`);
    }
    if (["library", "marketplace", "elacity-player"].every((entry) => installed.has(entry))) {
      for (const dependency of ["chain-provider", "wallet-provider", "kubo", "ipfs-provider", ...protectedProviders.filter((entry) => entry !== "custody-provider")]) {
        assert.equal(list.filter((entry) => entry === dependency).length, 1, `${name}: protected-content dependency ${dependency} must occur once`);
      }
    }
  }
  // browser-host is the helper set setup adds on supported hosts, not a user profile.
  same(Object.keys(components.profiles).filter((name) => name !== "browser-host"), ["home"], "Setup installs one Home: profiles");
  const home = components.profiles.home.components;
  for (const name of homeCore) assert(home.includes(name), `home: required component ${name}`);
  for (const name of ["availability-provider", "site-provider", "tunnel-provider", "cloudflared", "custody-provider", "gba-emulator", "gba-ucity"]) assert(!home.includes(name), `Home: ${name} is a developer --with component`);
  for (const name of hiddenFromHome) {
    assert(!home.includes(name), `Home: ${name} is hidden in 0.8.0 and installs only with --with`);
    assert(object(components.external[name]?.platforms), `${name}: hidden component stays published for --with`);
  }
  // Local AI is optional: Assistant fetches the engine and models from the signed release on demand (#217).
  // model-provider is the Runtime's model broker, not a model.
  const localAi = home.filter((name) => name === "llama-server" || (name.startsWith("model-") && name !== "model-provider"));
  assert(localAi.length === 0, `Home: local AI installs on demand, found ${localAi.join(", ")}`);
  for (const [name, component] of Object.entries(components.external)) {
    // A capsule record is keyed by (name, release_path) and names one platform,
    // so one file cannot serve two platform rows.
    const rowsByPath = new Map();
    for (const [platform, metadata] of Object.entries(object(component.platforms) ? component.platforms : {})) {
      const path = metadata?.release_path;
      if (path === undefined) continue;
      assert(!rowsByPath.has(path), `${name}: platforms ${rowsByPath.get(path)} and ${platform} share release_path ${path}; one record cannot serve both`);
      rowsByPath.set(path, platform);
    }
    // microVM pieces publish no platform until signed, artifact-backed bytes exist.
    const unreleased = ["crosvm", "vmlinux"].includes(name);
    assert(object(component.platforms) && (unreleased || Object.keys(component.platforms).length > 0), `${name}: release platforms`);
    for (const [platform, metadata] of Object.entries(component.platforms)) {
      assert(object(metadata), `${name}: ${platform} metadata`);
      present(metadata.release_path, `${name}: ${platform} release path`);
      const installPath = metadata.install_path ?? component.install_path;
      present(installPath, `${name}: ${platform} install path`);
      for (const path of [metadata.release_path, installPath, metadata.extract_path].filter((value) => value !== undefined)) safePath(path, `${name}: ${platform} artifact`);
      if (metadata.release_path?.endsWith(".tar.gz") && manifests[name]?.execution === "web-projection") present(metadata.extract_path, `${name}: ${platform} archive extraction path`);
    }
  }
  for (const name of [...homeCore, "availability-provider"]) {
    for (const platform of ["linux-amd64", "linux-arm64"]) assert(components.external[name]?.platforms[platform] ?? components.external[name]?.platforms["*"], `${name}: release metadata for ${platform}`);
  }
  for (const name of archiveAssets) {
    for (const platform of ["linux-amd64", "linux-arm64"]) {
      const metadata = components.external[name]?.platforms[platform] ?? components.external[name]?.platforms["*"];
      present(metadata?.extract_path, `${name}: ${platform} archive extraction path`);
    }
  }
  for (const name of protectedProviders) {
    const provider = components.external[name]?.provider_runtime;
    assert(provider?.role === "provider" && provider.substrate === "native" && provider.runtime_abi === "elastos.provider-stdio/v1" && provider.execution === "native-provider", `${name}: Runtime-only native provider metadata`);
    assert(!components.capsules[name], `${name}: Runtime owns provider inventory`);
  }
}

export const walletViewAssets = ['wallet-connection-loading.mjs', 'wallet-connection-view.mjs', 'wallet-connection-screens.mjs', 'wallet-connection-view.css', 'connection-wallet.png', 'connection-walletconnect.png', 'connection-metamask.png', 'connection-unisat.png'];
export function validateWalletViewAssets(repoRoot) {
  for (const asset of walletViewAssets) {
    const source = readRegularFileSync(resolve(repoRoot, 'capsules/_shared', asset), `capsules/_shared/${asset}`, { maxBytes: 64 * 1024 * 1024 });
    for (const name of ['wallet-metamask', 'wallet-unisat', 'wallet-walletconnect', 'home']) {
      if (name === 'home' && ['wallet-connection-view.css','wallet-connection-loading.mjs'].includes(asset)) continue;
      const path = resolve(repoRoot, 'capsules', name, 'browser', asset);
      assert(existsSync(path), `shared wallet view asset missing: ${name}/${asset}`);
      assertConfinedPath(resolve(repoRoot, 'capsules', name), path, `shared wallet view asset stays in its capsule: ${name}/${asset}`);
      assert(source.equals(readRegularFileSync(path, `${name}/${asset}`, { maxBytes: 64 * 1024 * 1024 })), `shared wallet view asset drift: ${name}/${asset}`);
    }
  }
}

export function validateProductWording(repoRoot = root) {
  const terms = decodeUtf8Strict(
    readRegularFileSync(resolve(repoRoot, "scripts/rejected-terms.txt"), "scripts/rejected-terms.txt", { maxBytes: 1024 * 1024 }),
    "scripts/rejected-terms.txt",
  )
    .split(/\r?\n/).map(line => line.trim()).filter(line => line && !line.startsWith("#"));
  const patterns = terms.map(term => [term, new RegExp(`\\b${term.split(/\s+/).map(word => word.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("\\s+")}\\b`, "i")]);
  const files = ["elastos/CHANGELOG.md", "scripts/walletconnect/adapter.mjs"];
  const walk = (directory, scan) => {
    for (const entry of readdirSync(resolve(repoRoot, directory), { withFileTypes: true })) {
      if (["vendor", "target", "node_modules"].includes(entry.name)) continue;
      const path = `${directory}/${entry.name}`;
      if (entry.isDirectory()) walk(path, scan || ["browser", "src", "_shared"].includes(entry.name));
      else if (entry.isFile() && scan) files.push(path);
    }
  };
  walk("docs", true);
  walk("capsules", false);
  const findings = [];
  for (const path of files.sort()) {
    const bytes = readRegularFileSync(resolve(repoRoot, path), path, { maxBytes: 64 * 1024 * 1024 });
    if (bytes.includes(0)) continue;
    const source = decodeUtf8Strict(bytes, path);
    for (const [term, pattern] of patterns) {
      const match = pattern.exec(source);
      if (match) findings.push(`${path}:${source.slice(0, match.index).split("\n").length}: rejected term "${term}"`);
    }
  }
  assert.equal(findings.length, 0, findings.join("\n"));
}

export function validateConnectionDisclosures(repoRoot = root) {
  const findings = [];
  const patterns = [/<\/?(?:details|summary)\b/i, /(?:createElement|node)\(\s*['"](?:details|summary)['"]/i,
    /(?:message\s+details|(?:show|hide|toggle)\s+(?:message\s+)?details)/i,
    /(?:aria-expanded|data-(?:toggle|collapse))[^\n]{0,160}details|details[^\n]{0,160}(?:aria-expanded|data-(?:toggle|collapse))/i];
  function walk(directory) {
    for (const entry of readdirSync(resolve(repoRoot, directory), {withFileTypes:true})) {
      if (['vendor','target','node_modules'].includes(entry.name)) continue;
      const path = `${directory}/${entry.name}`;
      if (entry.isDirectory()) walk(path);
      else if (entry.isFile() && /\.(?:html|[cm]?js|tsx?)$/.test(entry.name)) {
        const source = decodeUtf8Strict(readRegularFileSync(resolve(repoRoot, path), path, { maxBytes: 64 * 1024 * 1024 }), path);
        for (const pattern of patterns) {
          const match = pattern.exec(source);
          if (match) findings.push(`${path}:${source.slice(0,match.index).split('\n').length}: connection text stays visible`);
        }
      }
    }
  }
  for (const name of ['home','system','wallet','wallet-metamask','wallet-unisat','wallet-walletconnect']) walk(`capsules/${name}`);
  assert.equal(findings.length,0,findings.join('\n'));
}

const BYTES_PER_MIB = 1024 * 1024;
const BUNDLE_WALK_MAX_TOTAL_BYTES = 64 * BYTES_PER_MIB;

const BUS_WIT_FILES = {
  "elastos:bus@v1": "elastos/wit/elastos-bus-v1.wit",
  "elastos:bus@2.0.0": "elastos/wit-bus-v2/elastos-bus-v2.wit",
};

function parseJsonStrict(source, label, { integersOnly = false } = {}) {
  let parsed;
  try {
    parsed = JSON.parse(source);
  } catch (error) {
    throw new SyntaxError(`${label}: cannot read JSON: ${error.message}`);
  }
  let index = 0;
  const len = source.length;
  const skipWs = () => {
    while (index < len) {
      const code = source.charCodeAt(index);
      if (code === 0x20 || code === 0x09 || code === 0x0a || code === 0x0d) index += 1;
      else break;
    }
  };
  const readString = () => {
    const start = index;
    index += 1;
    while (index < len) {
      const code = source.charCodeAt(index);
      if (code === 0x5c) index += 2;
      else if (code === 0x22) {
        index += 1;
        return JSON.parse(source.slice(start, index));
      } else {
        index += 1;
      }
    }
    assert.fail(`${label}: unterminated JSON string`);
  };
  const skipPrimitive = () => {
    const start = index;
    while (index < len) {
      const code = source.charCodeAt(index);
      if (
        code === 0x20 || code === 0x09 || code === 0x0a || code === 0x0d
        || code === 0x2c || code === 0x5d || code === 0x7d
      ) break;
      index += 1;
    }
    if (!integersOnly) return;
    const token = source.slice(start, index);
    if (token.length > 0 && (token[0] === "-" || (token[0] >= "0" && token[0] <= "9"))) {
      assert(
        /^-?(0|[1-9][0-9]*)$/.test(token),
        `${label}: JSON numbers must be integers`,
      );
    }
  };
  const frames = [];
  const startValue = () => {
    skipWs();
    const ch = source[index];
    if (ch === "{") {
      index += 1;
      skipWs();
      if (source[index] === "}") {
        index += 1;
        return;
      }
      frames.push({ kind: "object", seen: new Set(), expectKey: true });
    } else if (ch === "[") {
      index += 1;
      skipWs();
      if (source[index] === "]") {
        index += 1;
        return;
      }
      frames.push({ kind: "array", first: true });
    } else if (ch === '"') {
      readString();
    } else {
      skipPrimitive();
    }
  };
  startValue();
  while (frames.length > 0) {
    const top = frames[frames.length - 1];
    skipWs();
    if (top.kind === "object") {
      if (top.expectKey) {
        const key = readString();
        assert(!top.seen.has(key), `${label}: duplicate JSON key ${JSON.stringify(key)}`);
        top.seen.add(key);
        skipWs();
        assert.equal(source[index], ":", `${label}: expected ':' in JSON object`);
        index += 1;
        top.expectKey = false;
        startValue();
      } else if (source[index] === ",") {
        index += 1;
        top.expectKey = true;
      } else {
        assert.equal(source[index], "}", `${label}: expected '}' in JSON object`);
        index += 1;
        frames.pop();
      }
    } else if (top.first) {
      top.first = false;
      startValue();
    } else if (source[index] === ",") {
      index += 1;
      startValue();
    } else {
      assert.equal(source[index], "]", `${label}: expected ']' in JSON array`);
      index += 1;
      frames.pop();
    }
  }
  return parsed;
}

// Every budget-gate read checks the file type before reading bytes: a FIFO
// must not block the gate and a device must not stream into it. The path is
// inspected first, then opened non-blocking and checked again on the handle.
// noFollow refuses a symlink at the leaf (as the Python and Rust gates do).
export function readRegularFileSync(path, label, { noFollow = true, maxBytes = 64 * 1024 * 1024 } = {}) {
  let stat;
  try {
    stat = noFollow ? lstatSync(path) : statSync(path);
  } catch (error) {
    assert.fail(`${label}: cannot read ${error.message}`);
  }
  assert(!stat.isSymbolicLink(), `${label}: must not be a symlink`);
  assert(stat.isFile(), `${label}: must be a regular file`);
  assert(stat.size <= maxBytes, `${label}: exceeds ${maxBytes} bytes`);
  const flags = fsConstants.O_RDONLY
    | (fsConstants.O_NONBLOCK ?? 0)
    | (noFollow ? (fsConstants.O_NOFOLLOW ?? 0) : 0);
  let fd;
  try {
    fd = openSync(path, flags);
  } catch (error) {
    assert.fail(`${label}: cannot read ${error.message}`);
  }
  try {
    const opened = fstatSync(fd);
    assert(opened.isFile(), `${label}: must be a regular file`);
    assert(opened.size <= maxBytes, `${label}: exceeds ${maxBytes} bytes`);
    const bytes = Buffer.alloc(Math.min(opened.size + 1, maxBytes + 1));
    const got = readSync(fd, bytes, 0, bytes.length, 0);
    assert(got <= maxBytes, `${label}: exceeds ${maxBytes} bytes`);
    return bytes.subarray(0, got);
  } finally {
    closeSync(fd);
  }
}

// Decode a file the gate then trusts as strict UTF-8. Buffer#toString would
// replace invalid bytes with U+FFFD and let corrupted input parse; Python's
// decode and Rust's serde_json both refuse it. A BOM is kept, so JSON parsing
// refuses it as they do.
const strictUtf8 = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
export function decodeUtf8Strict(bytes, label) {
  try {
    return strictUtf8.decode(bytes);
  } catch (error) {
    assert.fail(`${label}: not valid UTF-8: ${error.message}`);
  }
}

const REQUIRED_BUDGET_KEYS = [
  "capsule_cold_start_ms",
  "confined_worker_rss_overhead_mib",
  "standard_app_bundle_mib",
  "home_idle_ram_mib",
];

function loadStandardAppBundleBudget(repoRoot) {
  const path = "elastos/perf-budgets.json";
  const source = decodeUtf8Strict(
    readRegularFileSync(resolve(repoRoot, path), `${path}: perf-budgets.json`, { maxBytes: 1024 * 1024 }),
    `${path}: perf-budgets.json`,
  );
  const budgets = parseJsonStrict(source, path, { integersOnly: true });
  assert(object(budgets), `${path}: perf-budgets.json must be a JSON object`);
  for (const key of REQUIRED_BUDGET_KEYS) {
    const value = budgets[key];
    assert(
      Number.isSafeInteger(value) && value > 0,
      `${path}: ${key} must be a positive safe integer`,
    );
  }
  const mib = budgets.standard_app_bundle_mib;
  const bytes = mib * BYTES_PER_MIB;
  assert(
    Number.isSafeInteger(bytes),
    `${path}: standard_app_bundle_mib overflows a byte budget`,
  );
  assert(
    bytes <= BUNDLE_WALK_MAX_TOTAL_BYTES,
    `${path}: standard_app_bundle_mib (${mib} MiB) exceeds bundle walk byte budget (${BUNDLE_WALK_MAX_TOTAL_BYTES} bytes)`,
  );
  return { mib, bytes };
}

function verifyComponentWitHash(repoRoot, manifest, label) {
  if (!(
    manifest.execution === "component"
    || manifest.runtime_abi === "elastos.component/v1"
    || (manifest.bus_contract !== undefined && manifest.bus_contract !== "elastos.runtime-projection/v1")
    || manifest.wit_world_sha256 !== undefined
    || (typeof manifest.entrypoint === "string" && manifest.entrypoint.endsWith(".component.wasm"))
  )) {
    return;
  }
  const witRel = BUS_WIT_FILES[manifest.bus_contract];
  assert(witRel, `${label}: component bus_contract`);
  const witBytes = readRegularFileSync(resolve(repoRoot, witRel), `${label}: ${witRel}`, { maxBytes: 1024 * 1024 });
  const expected = createHash("sha256").update(witBytes).digest("hex");
  assert.equal(
    manifest.wit_world_sha256,
    expected,
    `${label}: wit_world_sha256 ${JSON.stringify(manifest.wit_world_sha256)} does not match ${expected} for ${manifest.bus_contract}`,
  );
}

function isBusV2StandardAppBundle(manifest) {
  // Checked-in documents is role "viewer"; new scaffolds are role "app".
  // Both share this Bus v2 component shape and the PERF-1 bundle budget.
  return (manifest.role === "app" || manifest.role === "viewer")
    && manifest.execution === "component"
    && manifest.bus_contract === "elastos:bus@2.0.0";
}

// Closed ASCII grammar shared with Python and Rust: trim only space, tab, LF, CR.
function trimStandardBundlePath(raw) {
  return raw.replace(/^[ \t\n\r]+|[ \t\n\r]+$/g, "");
}

function forbiddenBundlePathChar(raw) {
  for (const ch of raw) {
    const code = ch.codePointAt(0);
    if (
      code <= 0x1f
      || code === 0x7f
      || ch === "\\"
      || ch === ":"
      || ch === "\0"
      || ch === "\u0085"
      || ch === "\u00a0"
      || ch === "\u2028"
      || ch === "\u2029"
      || ch === "\ufeff"
    ) {
      return ch;
    }
  }
  return null;
}

function relativePathParts(raw, field, label, { trim = false } = {}) {
  assert(typeof raw === "string", `${label}: standard app bundle ${field} must be a string path`);
  const forbidden = forbiddenBundlePathChar(raw);
  assert(forbidden !== "\0", `${label}: standard app bundle ${field} contains a NUL byte`);
  assert(forbidden !== "\\", `${label}: standard app bundle ${field} must not contain a backslash`);
  assert(forbidden !== ":", `${label}: standard app bundle ${field} must not contain ':'`);
  assert(
    forbidden === null,
    `${label}: standard app bundle ${field} must not contain whitespace, control, or non-ASCII path characters`,
  );
  assert(
    trim || trimStandardBundlePath(raw) === raw,
    `${label}: standard app bundle ${field} must not contain surrounding whitespace`,
  );
  const value = trim ? trimStandardBundlePath(raw) : raw;
  assert(value.length > 0, `${label}: standard app bundle ${field} must not be empty`);
  assert(
    !isAbsolute(value) && !win32.isAbsolute(value) && !/^[a-z]:/i.test(value) && !value.includes("\0"),
    `${label}: standard app bundle ${field} must be a relative path`,
  );
  // Linux and macOS treat '\' as a literal filename character. Refuse it so
  // this gate measures the declared file, matching the Rust builder.
  assert(
    !value.includes("\\"),
    `${label}: standard app bundle ${field} must not contain a backslash`,
  );
  // A ':' names a drive or an NTFS stream on Windows and is a literal on Unix.
  // The Python and Rust gates refuse it too, so all three measure one file.
  assert(
    !value.includes(":"),
    `${label}: standard app bundle ${field} must not contain ':'`,
  );
  let parts = value.split("/");
  // Accept the same safe relative forms the base and Rust builder already open:
  // a trailing slash and '.' segments stay inside the capsule. Empty middle
  // segments and '..' still refuse.
  if (parts.length > 1 && parts[parts.length - 1] === "") {
    parts = parts.slice(0, -1);
  }
  parts = parts.filter((part) => part !== ".");
  assert(
    parts.length > 0 && parts.every((part) => part !== "" && part !== "." && part !== ".."),
    `${label}: standard app bundle ${field} must not contain empty, '.' or '..' segments`,
  );
  return parts;
}

function inspectStandardAppBundleFile(
  repoRoot,
  capsuleDir,
  relative,
  field,
  { allowMissingLeaf = false, trim = false } = {},
) {
  const capsuleRoot = resolve(repoRoot, capsuleDir);
  const capsuleStat = lstatSync(capsuleRoot);
  assert(!capsuleStat.isSymbolicLink(), `${capsuleDir}: capsule directory must not be a symlink`);
  assert(capsuleStat.isDirectory(), `${capsuleDir}: capsule directory must be a directory`);
  const parts = relativePathParts(relative, field, capsuleDir, { trim });
  let cursor = capsuleRoot;
  let leafStat = null;
  for (let index = 0; index < parts.length; index += 1) {
    cursor = resolve(cursor, parts[index]);
    const isLeaf = index === parts.length - 1;
    let stat;
    try {
      stat = lstatSync(cursor);
    } catch (error) {
      if (error?.code === "ENOENT") {
        if (allowMissingLeaf && isLeaf) return null;
        assert.fail(`${capsuleDir}: missing standard app bundle file ${relative}`);
      }
      assert.fail(`${capsuleDir}: cannot stat ${relative}: ${error.message}`);
    }
    assert(!stat.isSymbolicLink(), `${capsuleDir}: standard app bundle file ${relative} must not be a symlink`);
    if (isLeaf) {
      assert(stat.isFile(), `${capsuleDir}: standard app bundle file ${relative} must be a regular file`);
      leafStat = stat;
    } else {
      assert(stat.isDirectory(), `${capsuleDir}: standard app bundle path ${relative} has a non-directory parent`);
    }
  }
  assert(
    resolve(cursor).startsWith(capsuleRoot + sep),
    `${capsuleDir}: standard app bundle file ${relative} must stay in its capsule`,
  );
  return leafStat;
}

// Walk from a caller-chosen confine root and refuse every symlink inside the
// tree. A repository-root alias stays accepted because resolve() keeps the
// alias path and lstat follows only parent aliases, not the leaf.
function assertConfinedPath(confineRoot, target, message) {
  const root = resolve(confineRoot);
  const dest = resolve(target);
  assert(dest === root || dest.startsWith(root + sep), message);
  const relative = dest === root
    ? []
    : dest.slice(root.length + (root.endsWith(sep) ? 0 : 1)).split(sep);
  let cursor = root;
  for (const part of relative) {
    if (!part || part === ".") continue;
    cursor = resolve(cursor, part);
    let stat;
    try {
      stat = lstatSync(cursor);
    } catch (error) {
      assert.fail(`${message}: ${error.message}`);
    }
    assert(!stat.isSymbolicLink(), message);
  }
}

function inspectCapsuleManifest(repoRoot, relativePath) {
  const abs = resolve(repoRoot, relativePath);
  let stat;
  try {
    stat = lstatSync(abs);
  } catch (error) {
    // ENOTDIR: a regular file such as capsules/.DS_Store has no manifest,
    // matching the base gate's existsSync skip.
    if (error?.code === "ENOENT" || error?.code === "ENOTDIR") return false;
    assert.fail(`${relativePath}: cannot stat capsule.json: ${error.message}`);
  }
  // readFileSync follows a FIFO or symlink and can block or leave the capsule.
  // Refuse those before any manifest bytes are read.
  assert(!stat.isSymbolicLink(), `${relativePath}: capsule.json must not be a symlink`);
  assert(stat.isFile(), `${relativePath}: capsule.json must be a regular file`);
  return true;
}

function standardAppBundleBytes(repoRoot, capsuleDir, manifest, entryStat, manifestBytes) {
  // Account from the parsed capsule.json buffer, then read the entrypoint and
  // each declared icon once. PNG validation later reuses these exact buffers.
  // Guarded by: product data accounts the standard app bundle from one snapshot
  let total = manifestBytes.length;
  if (entryStat !== null) {
    const entryParts = relativePathParts(manifest.entrypoint, "entrypoint", capsuleDir);
    total += readRegularFileSync(
      resolve(repoRoot, capsuleDir, ...entryParts),
      `${capsuleDir}/capsule.json: ${manifest.entrypoint}`,
      { noFollow: true, maxBytes: 64 * 1024 * 1024 },
    ).length;
  }
  let iconRoot = null;
  let iconBuffers = null;
  if (manifest.icon !== undefined) {
    const iconParts = relativePathParts(manifest.icon, "icon", capsuleDir, { trim: true });
    const iconDir = iconParts.join("/");
    iconRoot = resolve(repoRoot, capsuleDir, ...iconParts);
    iconBuffers = {};
    for (const size of [32, 64, 128, 256]) {
      inspectStandardAppBundleFile(
        repoRoot,
        capsuleDir,
        `${iconDir}/icon-${size}.png`,
        "icon",
      );
      iconBuffers[size] = readRegularFileSync(
        resolve(iconRoot, `icon-${size}.png`),
        `${capsuleDir}/capsule.json: ${size}px icon`,
        { noFollow: true, maxBytes: 64 * 1024 * 1024 },
      );
      total += iconBuffers[size].length;
    }
  }
  return { total, iconRoot, iconBuffers };
}

function pythonBin() {
  for (const candidate of ["python3", "python", "py"]) {
    const probe = spawnSync(candidate, ["-c", "print(1)"], { encoding: "utf8", timeout: 5000 });
    if (probe.status === 0) return candidate;
  }
  assert.fail("python is required for the standard app bundle gate");
}

function runPythonBudget(repoRoot, requireBuiltComponents) {
  const helper = fileURLToPath(new URL("./standard_app_bundle_budget.py", import.meta.url));
  const args = ["-I", helper, "--repo-root", repoRoot];
  if (requireBuiltComponents) args.push("--require-built-components");
  const result = spawnSync(pythonBin(), args, { encoding: "utf8", timeout: 60000 });
  assert.equal(result.status, 0, result.stderr || result.stdout || "standard app bundle budget helper failed");
  return result.stdout;
}

export function checkProductData(repoRoot = root, { requireBuiltComponents = false } = {}) {
  validateConnectionDisclosures(repoRoot);
  validateProductWording(repoRoot);
  for (const witRel of Object.values(BUS_WIT_FILES)) {
    readRegularFileSync(resolve(repoRoot, witRel), witRel, { maxBytes: 1024 * 1024 });
  }
  const json = (path) => parseJsonStrict(
    decodeUtf8Strict(readRegularFileSync(resolve(repoRoot, path), path, { maxBytes: 64 * 1024 * 1024 }), path),
    path,
  );
  const budget = loadStandardAppBundleBudget(repoRoot);
  const manifests = {};
  const manifestPaths = [];
  const unbuiltStandardApps = [];
  const standardApps = [];
  for (const base of ["capsules", "elastos/capsules"]) {
    for (const entry of readdirSync(resolve(repoRoot, base), { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      if (entry.isSymbolicLink()) {
        assert.fail(`${base}/${entry.name}: capsule directory must not be a symlink`);
      }
      if (!entry.isDirectory()) continue;
      const name = entry.name;
      const path = `${base}/${name}/capsule.json`;
      if (!inspectCapsuleManifest(repoRoot, path)) continue;
      const manifestBytes = readRegularFileSync(resolve(repoRoot, path), `${path}: capsule.json`, { maxBytes: 64 * 1024 * 1024 });
      const manifest = parseJsonStrict(
        decodeUtf8Strict(manifestBytes, `${path}: capsule.json`),
        path,
      );
      validateCapsule(manifest, path);
      verifyComponentWitHash(repoRoot, manifest, path);
      assert(!manifests[manifest.name], `${path}: duplicate capsule name`);
      manifests[manifest.name] = manifest;
      manifestPaths.push(path);
      if (manifest.execution === "web-projection") assert(existsSync(resolve(repoRoot, dirname(path), manifest.entrypoint)), `${path}: missing entrypoint`);
      let verifiedIconRoot = null;
      let iconBuffers = null;
      if (isBusV2StandardAppBundle(manifest)) {
        standardApps.push(manifest.name);
        const capsuleDir = dirname(path);
        // Inspect declared bundle files (regular-file/no-symlink checks) and
        // enforce the byte budget before PNG validation reads icon contents, so
        // a FIFO cannot block and an oversized icon cannot exhaust memory.
        // Checked-in trees omit gitignored *.wasm; pass --require-built-components
        // for acceptance after building. Even without a built leaf, missing parent
        // directories, symlinks, and available manifest/icon bytes are enforced.
        const entryStat = inspectStandardAppBundleFile(
          repoRoot,
          capsuleDir,
          manifest.entrypoint,
          "entrypoint",
          { allowMissingLeaf: !requireBuiltComponents },
        );
        if (entryStat === null) unbuiltStandardApps.push(manifest.name);
        const measured = standardAppBundleBytes(
          repoRoot,
          capsuleDir,
          manifest,
          entryStat,
          manifestBytes,
        );
        verifiedIconRoot = measured.iconRoot;
        iconBuffers = measured.iconBuffers;
        const total = measured.total;
        assert(
          Number.isSafeInteger(total),
          `${path}: standard app bundle size overflows byte accounting`,
        );
        assert(
          total <= budget.bytes,
          `${path}: standard app bundle is ${total} bytes; the limit is ${budget.bytes} bytes (${budget.mib} MiB)`,
        );
      }
      if (manifest.icon !== undefined) {
        assert(typeof manifest.icon === "string", `${path}: icon path must be a string`);
        relativePathParts(manifest.icon, "icon", path, { trim: true });
        const capsuleRoot = resolve(repoRoot, dirname(path));
        const iconName = typeof manifest.icon === "string"
          ? manifest.icon.replace(/^[ \t\n\r]+|[ \t\n\r]+$/g, "")
          : manifest.icon;
        const iconRoot = verifiedIconRoot ?? resolve(capsuleRoot, iconName);
        assert(iconRoot.startsWith(capsuleRoot + sep), `${path}: icon stays in its capsule`);
        if (existsSync(iconRoot)) {
          assertConfinedPath(capsuleRoot, iconRoot, `${path}: icon stays in its capsule`);
        }
        for (const size of [32, 64, 128, 256]) {
          const icon = resolve(iconRoot, `icon-${size}.png`);
          assert(existsSync(icon), `${path}: missing ${size}px icon`);
          assert(resolve(icon).startsWith(capsuleRoot + sep), `${path}: icon stays in its capsule`);
          assertConfinedPath(capsuleRoot, icon, `${path}: icon stays in its capsule`);
          // Reuse the budget-check icon buffers for standard apps so PNG
          // validation reads the same bytes that passed the size gate.
          const bytes = iconBuffers?.[size] ?? readRegularFileSync(icon, `${path}: ${size}px icon`, { noFollow: true, maxBytes: 64 * 1024 * 1024 });
          same(bytes.subarray(0, 8).toString("hex"), "89504e470d0a1a0a", `${path}: ${size}px PNG signature`);
          same([bytes.readUInt32BE(16), bytes.readUInt32BE(20)], [size, size], `${path}: ${size}px icon dimensions`);
        }
      }
    }
  }
  // A clean checkout omits every gitignored component. Once any standard app is
  // built, a missing sibling is a partial measurement and refuses.
  // Guarded by: product data source-gate refuses a partial standard app measurement
  if (
    !requireBuiltComponents
    && unbuiltStandardApps.length > 0
    && unbuiltStandardApps.length < standardApps.length
  ) {
    assert.fail(
      `${unbuiltStandardApps.join(", ")}: missing standard app bundle file`,
    );
  }
  validateContracts(manifests);
  validateWalletViewAssets(repoRoot);
  const components = json("components.json");
  validateComponents(components, manifests);
  validatePublishData(components, manifests, parsePublishData(
    decodeUtf8Strict(readRegularFileSync(resolve(repoRoot, "scripts/publish-release.sh"), "scripts/publish-release.sh", { maxBytes: 64 * 1024 * 1024 }), "scripts/publish-release.sh"),
    decodeUtf8Strict(readRegularFileSync(resolve(repoRoot, "elastos/crates/elastos-server/src/publish.rs"), "elastos/crates/elastos-server/src/publish.rs", { maxBytes: 64 * 1024 * 1024 }), "elastos/crates/elastos-server/src/publish.rs"),
  ));
  const pwa = json("capsules/home/browser/manifest.webmanifest");
  same(pwa.display, "standalone", "Home PWA display");
  for (const size of [192, 512]) {
    const icon = pwa.icons.find((entry) => entry.sizes === `${size}x${size}` && entry.type === "image/png");
    assert(icon, `Home PWA ${size}px icon`);
    const path = resolve(repoRoot, "capsules/home/browser", icon.src);
    assert(path.startsWith(resolve(repoRoot, "capsules/home/browser") + sep), "Home PWA icon stays in its capsule");
    assertConfinedPath(resolve(repoRoot, "capsules/home/browser"), path, "Home PWA icon stays in its capsule");
    const bytes = readRegularFileSync(path, `Home PWA ${size}px icon`, { maxBytes: 64 * 1024 * 1024 });
    same(bytes.subarray(0, 8).toString("hex"), "89504e470d0a1a0a", `Home PWA ${size}px PNG signature`);
    same([bytes.readUInt32BE(16), bytes.readUInt32BE(20)], [size, size], `Home PWA ${size}px dimensions`);
  }
  runPythonBudget(repoRoot, requireBuiltComponents);
  return {
    capsules: manifestPaths.length,
    profiles: Object.keys(components.profiles).length,
    method_contracts: methodContracts.length,
    unbuilt_standard_apps: unbuiltStandardApps,
    standard_apps: standardApps,
  };
}

function parseCliArgs(argv) {
  let repoRoot;
  let requireBuiltComponents = false;
  for (const arg of argv) {
    if (arg === "--require-built-components") {
      requireBuiltComponents = true;
    } else if (arg.startsWith("-")) {
      throw new Error(`unknown option: ${arg}`);
    } else if (repoRoot === undefined) {
      repoRoot = arg;
    } else {
      throw new Error(`unexpected argument: ${arg}`);
    }
  }
  return { repoRoot, requireBuiltComponents };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const { repoRoot, requireBuiltComponents } = parseCliArgs(process.argv.slice(2));
    console.log(JSON.stringify({ ok: true, ...checkProductData(repoRoot, { requireBuiltComponents }) }));
  } catch (error) {
    console.error(`[product-data] ${error.message}`);
    process.exitCode = 1;
  }
}
