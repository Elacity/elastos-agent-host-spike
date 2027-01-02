#!/usr/bin/env node

// Validate shipped data. Runtime and UI behaviour belongs in executable tests.
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync, realpathSync } from "node:fs";
import { dirname, isAbsolute, resolve, sep, win32 } from "node:path";
import { fileURLToPath } from "node:url";

// What Home itself answers for an app has this name everywhere (localhost.rs of elastos-common).
const homeServices = new Set([...(readFileSync(new URL("../elastos/crates/elastos-common/src/localhost.rs", import.meta.url), "utf8")
  .match(/HOME_SERVICE_NAMES: [^=]+= &?\[([^\]]+)\]/)?.[1] ?? "").matchAll(/"([a-z]+)"/g)].map(([, name]) => `elastos://home/${name}`));

const root = fileURLToPath(new URL("../", import.meta.url));
const roles = new Set(["shell", "app", "viewer", "provider", "content"]);
const privilegedApps = new Set([
  "home", "system", "wallet", "wallet-walletconnect", "browser", "library",
]);
const rawBackends = new Set([
  "elacity", "elacity-sdk", "elacity_sdk", "gateway", "chain", "wallet",
  "library", "ipfs", "ipfs-cluster", "ipfs-provider", "kubo",
  "net", "exit", "browser-engine", "object", "availability", "drm", "rights", "key", "decrypt",
]);
const object = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const text = (value) => typeof value === "string" && value.trim().length > 0;
const resource = (value) => text(value) && /^(elastos|localhost):\/\/[^\s]+$/.test(value);
const backend = (value) => {
  const name = value.match(/^(?:elastos|localhost):\/\/(?:\/|\.\/)*([^/?#]+)/)?.[1]?.toLowerCase();
  return name?.startsWith("exit:") ? "exit" : name;
};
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
      const name = backend(value);
      assert(name && name !== "." && name !== ".." && !name.startsWith("["), `${label}: invalid resource name ${value}`);
      assert(!rawBackends.has(name), `${label}: Runtime owns backend resource ${value}`);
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
  if (manifest.execution === "component") {
    // Each interface by its own version and digest. One digest for a whole file is how apps of 2.0.2 name theirs.
    assert(manifest.bus_contract === undefined && manifest.wit_world_sha256 === undefined, `${label}: names a whole interface file`);
    assert(object(manifest.wit_interfaces) && manifest.wit_interfaces["elastos:core@0.1"], `${label}: names no elastos:core@0.1`);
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
    // AgentPlane launches this guest directly. It exposes no app methods.
    const agentHost = label === "capsules/agent-host/capsule.json" && manifest.name === "agent-host"
      && manifest.role === "app" && manifest.execution === "component" && manifest.agent?.kind === "agent";
    assert(agentHost || ["shell", "localhost-provider"].includes(manifest.name), `${label}: interfaces are missing`);
  }
}

// Security-relevant published affordances: risk, approval, audit, resource, operation.
const methodContracts = [
  ["home-desk", "elastos.shell.gui", "desktop.render", "read", "runtime_policy", "summary", "localhost://home/desktop", "render"],
  ["home-desk", "elastos.shell.gui", "capsule.open", "launch", "runtime_policy", "event", "localhost://capsules/*", "launch"],
  ["home-cli", "elastos.shell.cli", "facts.search", "read", "runtime_policy", "summary", "localhost://home/facts", "search"],
  ["home-cli", "elastos.shell.cli", "capsule.open", "launch", "runtime_policy", "event", "localhost://capsules/*", "launch"],
  ["browser", "elastos.browser.page", "page.open", "launch", "runtime_policy", "event", "localhost://browser/page", "open"],
  ["browser", "elastos.browser.page", "exit.select", "write", "runtime_policy", "event", "localhost://browser/exit", "select"],
  ["wallet", "elastos.wallet.accounts", "approval.sign", "payment", "user", "full", "localhost://wallet/sign", "sign"],
  ["inbox", "elastos.inbox.approvals", "request.approve", "privileged", "user", "full", "localhost://inbox/request", "approve"],
  ["system", "elastos.system.home", "offers.list", "read", "runtime_policy", "summary", "localhost://services/offers", "list"],
  ["system", "elastos.system.home", "offer.change", "write", "runtime_policy", "event", "localhost://services/offers", "change"],
  ["people", "elastos.people.contacts", "people.summary", "read", "runtime_policy", "summary", "localhost://people", "read"],
  ["system", "elastos.system.shell", "shell.switch", "privileged", "user", "event", "localhost://home/shell", "switch"],
  ["library", "elastos.library.objects", "object.choose", "read", "user", "event"],
  ["documents", "elastos.documents.editor", "document.open", "read", "runtime_policy", "event"],
  ["archive-manager", "elastos.archive.viewer", "entry.extract", "write", "user", "event"],
  ["file-viewer", "elastos.file.viewer", "file.open", "read", "runtime_policy", "event", "localhost://file-viewer/file", "open"],
  ["chat-room", "elastos.chat.room", "guest.approve", "privileged", "user", "full"],
  ["marketplace", "elastos.marketplace.catalog", "capsules.browse", "read", "runtime_policy", "summary"],
  ["gba-nonogram", "elastos.content.asset", "asset.open", "launch", "runtime_policy", "event"],
  ["wallet-walletconnect", "elastos.wallet.approval-method", "method.connect", "privileged", "user", "event"],
  ["browser-engine-adapter", "elastos.provider.browser.engine", "launch", "launch", "runtime_policy", "event", "localhost://browser-engine/*", "launch"],
  ["exit-provider", "elastos.provider.exit", "open_stream", "write", "runtime_policy", "event", "localhost://exit/*", "open_stream"],
  ["net-provider", "elastos.provider.net", "stream", "write", "runtime_policy", "event", "localhost://net/*", "stream"],
  ["chain-provider", "elastos.provider.chain", "broadcast_transaction", "payment", "user", "full", "elastos://chain/*", "broadcast_transaction"],
  ["wallet-provider", "elastos.provider.wallet", "status", "read", "runtime_policy", "summary", "localhost://wallet/meta/status", "status"],
  ["object-provider", "elastos.provider.object", "delete_permanently", "privileged", "user", "full", "localhost://object/*", "delete_permanently"],
];
const schemaContracts = [
  ["documents", "elastos.documents.editor", "document.open", "input_schema", "elastos.documents.document-open/v1", "library_object"],
  ["archive-manager", "elastos.archive.viewer", "archive.open", "input_schema", "elastos.archive.open/v1", "library_object"],
  ["file-viewer", "elastos.file.viewer", "file.open", "input_schema", "elastos.file-viewer.open/v1", "library_object"],
  ["gba-emulator", "elastos.gba.emulator", "game.open", "input_schema", "elastos.gba.rom-open/v1", "content_capsule"],
  ["gba-nonogram", "elastos.content.asset", "asset.open", "output_schema", "elastos.content.asset-opened/v1"],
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
  for (const name of ["home-cli", "home-desk"]) {
    const shell = manifests[name];
    same(shell.role, "shell", `${name}: shell role`);
    same(shell.permissions, { storage: [], messaging: [] }, `${name}: Runtime owns storage and messaging`);
  }
  // Terminal and the desktop are sealed: they ask for nothing and have no page that could.
  same(Object.keys(manifests["home-cli"].wit_interfaces ?? {}).sort(), ["elastos:core@0.1", "elastos:ui@0.2"], "Terminal: interfaces");
  same(Object.keys(manifests["home-desk"].wit_interfaces ?? {}).sort(), ["elastos:core@0.1", "elastos:home-view@0.1"], "home-desk: interfaces");
  for (const [name, label] of [["home-cli", "Terminal"], ["home-desk", "Desktop"]]) {
    const view = manifests[name];
    for (const [key, value] of [["runtime_abi", "elastos.component/v1"], ["execution", "component"],
      ["entrypoint", `${name}.component.wasm`], ["requires", []]]) same(view[key], value, `${label}: ${key}`);
    for (const key of ["asks", "capabilities", "authority", "providers", "access"]) assert(view[key] === undefined, `${label}: ${key} would be a right`);
  }
  const commonMethods = (shell) => shell.interfaces.flatMap((iface) => iface.methods)
    .filter((entry) => ["capsule.open", "shell.switch"].includes(entry.id))
    .map(({ description, ...entry }) => entry).sort((a, b) => a.id.localeCompare(b.id));
  same(commonMethods(manifests["home-desk"]), commonMethods(manifests["home-cli"]), `home-cli: common authority of Home's views`);
  const connector = manifests["wallet-walletconnect"];
  same(connector.execution, "component", "WalletConnect execution");
  same(connector.runtime_abi, "elastos.component/v1", "WalletConnect ABI");
  same(connector.entrypoint, "wallet-walletconnect.component.wasm", "WalletConnect entrypoint");
  const browser = manifests.browser;
  same(browser.execution, "web-projection", "Browser execution");
  same(browser.entrypoint, "browser/index.html", "Browser entrypoint");
  same(browser.role, "app", "Browser role");
  for (const capability of ["page", "display", "exit", "profile", "wallet-bridge"]) assert(browser.capabilities.includes(`localhost://browser/${capability}`), `Browser: ${capability} capability`);
  for (const capability of browser.capabilities) {
    assert(resource(capability), "browser: invalid resource URI");
    assert(capability.startsWith("localhost://browser/"), `Browser: Runtime owns raw backend ${capability}`);
  }
  for (const name of ["browser-engine-adapter", "exit-provider", "net-provider", "wallet-provider"]) assert(browser.requires.some((entry) => entry.name === name && entry.kind === "capsule"), `Browser: ${name} dependency`);
  same(manifests["wallet-provider"].provides, "localhost://wallet/meta/status", "Wallet public namespace");
  same(manifests["wallet-provider"].interfaces.flatMap((iface) => iface.methods).map((entry) => entry.id), ["status"], "Wallet exposes read-only status");
  assert(manifests["did-provider"].authority.capabilities.every((entry) => !entry.operations?.includes("sign")), "DID provider uses typed signing intents");
  for (const name of ["people", "inbox", "wallet", "system"]) same(manifests[name].window_policy, "single", `${name}: single window policy`);
  same(manifests["gba-nonogram"].role, "content", "Nonogram role");
  same(manifests["gba-nonogram"].type, "data", "Nonogram type");
  same(manifests["gba-nonogram"].viewer, "gba-emulator", "Nonogram viewer");
  same(manifests["gba-nonogram"].requires, [{ name: "gba-emulator", kind: "capsule" }], "Nonogram player");
  same(manifests["gba-nonogram"].entrypoint, "nonogram.gba", "Nonogram game file");
  // These are the published contracts. Installed manifests may still use old names.
  for (const manifest of Object.values(manifests)) {
    const { name, provides, capabilities, permissions, authority, interfaces, asks } = manifest;
    const names = [
      ...(provides === undefined ? [] : [provides]), ...(capabilities ?? []), ...(permissions?.storage ?? []),
      ...(authority?.capabilities ?? []).map(c => c.resource),
      ...(interfaces ?? []).flatMap(i => i.methods.map(method => method.resource)),
      ...(asks ?? []).map(ask => ask.resource),
    ];
    for (const uri of names) {
      assert(resource(uri), `${name}: invalid resource URI`);
      if (["elastos://chain/*", "elastos://availability/*", "elastos://content/asset"].includes(uri)) continue;
      // What Home itself answers for an app keeps this name everywhere (HOME_SERVICE_NAMES in elastos-common).
      if (homeServices.has(uri)) continue;
      assert(uri.startsWith("localhost://"), `${name}: use localhost:// for ${uri}`);
    }
  }
}

const mediaApps = ["media-viewer", "gba-emulator", "gba-nonogram"];
const homeCore = [
  ...mediaApps,
  "localhost-provider", "did-provider", "chain-provider", "net-provider", "exit-provider",
  "browser-engine-adapter", "browser-local-exit",
  "webspace-provider", "object-provider", "wallet-provider", "model-provider",
  "home", "home-cli", "home-desk", "system", "assistant", "people", "browser", "documents", "library", "marketplace", "archive-manager", "file-viewer", "inbox", "chat-room",
];
const protectedProviders = ["protected-content-protect-provider", "media-provider", "custody-provider", "protected-content-decrypt-provider"];
const obsolete = ["services", "shell", "home-gui", "browser-engine-supervisor", "browser-native-proxy-engine", "browser-stream-bridge", "chat", "agent", "esp-shell", "capsule-inspector", "gba-engine-provider", "ai-provider", "llama-provider", "drm-provider", "rights-provider", "key-provider", "decrypt-provider", "wallet-metamask", "wallet-unisat"];
const archiveAssets = [...mediaApps, "home", "system", "assistant", "people", "documents", "library", "marketplace", "archive-manager", "file-viewer", "inbox"];
// Excluded from default Home install: they stay published for `setup --with` and updates.
const hiddenFromHome = ["content-block-graph-provider", "custody", "media-tools"];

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
    shellDefault: shell("DEFAULT_CAPSULES"), shellRequired: shell("REQUIRED_SUPPORTED_CAPSULES"), shellUniversal: shell("UNIVERSAL_APPS"),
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
  same([...lists.shellDefault].sort(), installedHome, "shellDefault: published capsules must match the Home profile");
  same([...lists.rustHome].sort(), installedHome, "rustHome: published capsules must match Home");
  for (const capsule of installedHome) assert(lists.shellRequired.includes(capsule), `shellRequired: missing Home capsule ${capsule}`);
  same([...lists.shellRequired].sort(), installedHome, "Default and supported publish capsules must match");
  for (const [name, values] of Object.entries(lists)) {
    unique(values, `${name}: publish capsules`);
    for (const capsule of values) assert(Object.hasOwn(manifests, capsule) && !obsolete.includes(capsule), `${name}: unknown or retired publish capsule ${capsule}`);
  }
  // The signer refuses a release in which a marked app is missing, and that shows only after all builds.
  for (const name of agentApps(components)) assert(lists.shellUniversal.includes(name), `shellUniversal: no script packs ${name}, an app for agents, so no release could be signed`);
  same([...lists.shellUniversal].sort(), Object.keys(components.external).filter((name) => Object.hasOwn(components.external[name].platforms, "*")).sort(),
    "shellUniversal: a release packs exactly the apps that components.json lists once for all systems");
}

const agentApps = (components) => Object.keys(components.external).filter((name) => components.external[name].agent_app !== undefined);

// The test installs of the whole Home, each with a list of its own of the apps that it packs. The other test installs that
// sign a release name their few parts themselves, or take the marked apps from components.json.
export const testInstalls = {
  "scripts/setup-source-home.sh": /^APP_CAPSULES=\(\n([\s\S]*?)^\)/m,
  "scripts/home-frontdoor-smoke.sh": /^browser_capsules = \{\n([\s\S]*?)^\}/m,
  "scripts/local-carrier-setup-smoke.sh": /^browser_capsules = \{\n([\s\S]*?)^\}/m,
};
export function validateTestInstalls(components, read) {
  const apps = components.profiles.home.components.filter((name) => Object.hasOwn(components.external[name]?.platforms ?? {}, "*"));
  for (const [path, list] of Object.entries(testInstalls)) {
    const body = read(path).match(list)?.[1];
    assert(body !== undefined, `${path}: missing declared list of apps`);
    const packed = new Set([...body.matchAll(/^    "?([a-z0-9-]+)"?(?::.*)?$/gm)].map((found) => found[1]));
    for (const name of new Set([...apps, ...agentApps(components)])) assert(packed.has(name), `${path}: does not pack ${name}, which every Home has`);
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
    if (["wallet", "wallet-walletconnect", "browser", "inbox"].some((entry) => installed.has(entry))) {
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
  for (const name of homeCore) assert.equal(home.filter(id => id === name).length, 1, `home: required component ${name} must occur once`);
  for (const name of ["availability-provider", "site-provider", "tunnel-provider", "cloudflared", "custody-provider"]) assert(!home.includes(name), `Home: ${name} is a developer --with component`);
  for (const name of hiddenFromHome) {
    assert(!home.includes(name), `Home: ${name} is hidden from default Home and installs only with --with`);
    assert(object(components.external[name]?.platforms), `${name}: hidden component stays published for --with`);
  }
  // Local AI is optional: Assistant fetches the engine and models from the signed release on demand (#217).
  // model-provider is the Runtime's model broker, not a model.
  const localAi = home.filter((name) => name === "llama-server" || (name.startsWith("model-") && name !== "model-provider"));
  assert(localAi.length === 0, `Home: local AI installs on demand, found ${localAi.join(", ")}`);
  for (const [name, component] of Object.entries(components.external)) {
    // The signer of a release reads this mark, and System offers only a marked app for agents.
    same(component.agent_app, manifests[name]?.agent === undefined ? undefined : true, `${name}: agent_app must be true exactly when its manifest declares an agent, the mark of an app for agents`);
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
  for (const [name, manifest] of Object.entries(manifests)) {
    assert(manifest.agent === undefined || components.external[name], `${name}: an agent app is a component of the release`);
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
    const source = readFileSync(resolve(repoRoot, 'capsules/_shared', asset));
    for (const name of ['wallet-walletconnect', 'home']) {
      if (name === 'home' && ['wallet-connection-view.css','wallet-connection-loading.mjs'].includes(asset)) continue;
      const path = resolve(repoRoot, 'capsules', name, 'browser', asset);
      assert(existsSync(path), `shared wallet view asset missing: ${name}/${asset}`);
      assert(realpathSync(path).startsWith(realpathSync(resolve(repoRoot, 'capsules', name)) + sep), `shared wallet view asset stays in its capsule: ${name}/${asset}`);
      assert(source.equals(readFileSync(path)), `shared wallet view asset drift: ${name}/${asset}`);
    }
  }
}

export function validateProductWording(repoRoot = root) {
  const terms = readFileSync(resolve(repoRoot, "scripts/rejected-terms.txt"), "utf8")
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
  walk("elastos/crates", false);
  const findings = [];
  for (const path of files.sort()) {
    // Runtime's sentences reach the page too. A comment in its source does not.
    const runtime = path.startsWith("elastos/crates/");
    if (runtime && !path.endsWith(".rs")) continue;
    const bytes = readFileSync(resolve(repoRoot, path));
    if (bytes.includes(0)) continue;
    let source = bytes.toString("utf8");
    if (runtime) source = source.replace(/^[ \t]*\/\/.*$/gm, "");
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
        const source = readFileSync(resolve(repoRoot,path),'utf8');
        for (const pattern of patterns) {
          const match = pattern.exec(source);
          if (match) findings.push(`${path}:${source.slice(0,match.index).split('\n').length}: connection text stays visible`);
        }
      }
    }
  }
  for (const name of ['home','system','wallet','wallet-walletconnect']) walk(`capsules/${name}`);
  assert.equal(findings.length,0,findings.join('\n'));
}

// An app calls what its manifest names, so its own source uses the same names. A line that takes both spellings is fine:
// it reads what an older manifest says. Services answer to both, and are not looked at.
export function validateLocalNames(manifests, repoRoot = root) {
  const table = readFileSync(resolve(repoRoot, "elastos/crates/elastos-common/src/localhost.rs"), "utf8")
    .match(/pub const LOCAL_SERVICE_NAMES: &\[&str\] = &\[([^\]]*)\];/)?.[1];
  const names = new Set([...(table ?? "").matchAll(/"([^"]+)"/g)].map((found) => found[1]));
  assert(names.size > 0, "the product's list of local services is missing");
  for (const [, name] of JSON.stringify(manifests).matchAll(/"localhost:\/\/([^/"*]+)/g)) names.add(name);
  const findings = [];
  const walk = (directory) => {
    for (const entry of readdirSync(resolve(repoRoot, directory), { withFileTypes: true })) {
      if (["vendor", "target", "node_modules", "tests"].includes(entry.name) || /(?:^|[._])tests?\.\w+$/.test(entry.name)) continue;
      const path = `${directory}/${entry.name}`;
      if (entry.isDirectory()) walk(path);
      else if (/\.(?:rs|[cm]?js|html)$/.test(entry.name)) {
        readFileSync(resolve(repoRoot, path), "utf8").split("\n").forEach((line, index) => {
          for (const [, whole, name] of line.matchAll(/["'`](elastos:\/\/([a-z-]+)(?:\/[a-z]+)?)/g)) {
            if (!homeServices.has(whole) && names.has(name) && !line.includes(`localhost://${name}`)) findings.push(`${path}:${index + 1}: use localhost:// for ${name}`);
          }
        });
      }
    }
  };
  for (const entry of readdirSync(resolve(repoRoot, "capsules"), { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const manifest = resolve(repoRoot, "capsules", entry.name, "capsule.json");
    if (existsSync(manifest) && JSON.parse(readFileSync(manifest, "utf8")).role === "provider") continue;
    walk(`capsules/${entry.name}`);
  }
  assert.equal(findings.length, 0, findings.join("\n"));
}

export function capsuleManifestPath(base, name) {
  const folder = base === "capsules" && name === "chat-room" ? "chat-room/app"
    : base === "capsules" && ["inbox", "library", "marketplace", "assistant", "wallet-walletconnect"].includes(name) ? `${name}/sealed`
      : base === "capsules" && name === "people" ? "_next/people" : name;
  return `${base}/${folder}/capsule.json`;
}

export function checkProductData(repoRoot = root) {
  validateConnectionDisclosures(repoRoot);
  validateProductWording(repoRoot);
  const json = (path) => JSON.parse(readFileSync(resolve(repoRoot, path), "utf8"));
  function readCapsule(path) {
    const manifest = json(path);
    validateCapsule(manifest, path);
    if (manifest.execution === "web-projection") assert(existsSync(resolve(repoRoot, dirname(path), manifest.entrypoint)), `${path}: missing entrypoint`);
    if (manifest.icon !== undefined) {
      present(manifest.icon, `${path}: icon path`);
      const capsuleRoot = realpathSync(resolve(repoRoot, dirname(path)));
      const iconRoot = resolve(capsuleRoot, manifest.icon);
      assert(iconRoot.startsWith(capsuleRoot + sep), `${path}: icon stays in its capsule`);
      for (const size of [32, 64, 128, 256]) {
        const icon = resolve(iconRoot, `icon-${size}.png`);
        assert(existsSync(icon), `${path}: missing ${size}px icon`);
        assert(realpathSync(icon).startsWith(capsuleRoot + sep), `${path}: icon stays in its capsule`);
        const bytes = readFileSync(icon);
        same(bytes.subarray(0, 8).toString("hex"), "89504e470d0a1a0a", `${path}: ${size}px PNG signature`);
        same([bytes.readUInt32BE(16), bytes.readUInt32BE(20)], [size, size], `${path}: ${size}px icon dimensions`);
      }
    }
    return manifest;
  }
  const manifests = {};
  const manifestPaths = [];
  for (const base of ["capsules", "elastos/capsules"]) {
    // People is packed from capsules/_next. Its folder of version 0.3 stays in the source for its tests.
    const names = new Set([...readdirSync(resolve(repoRoot, base)), ...(base === "capsules" ? ["people"] : [])]);
    for (const name of [...names].sort()) {
      const path = capsuleManifestPath(base, name);
      if (!existsSync(resolve(repoRoot, path))) continue;
      const manifest = readCapsule(path);
      assert(!manifests[manifest.name], `${path}: duplicate capsule name`);
      manifests[manifest.name] = manifest;
      manifestPaths.push(path);
    }
  }
  // The sealed screen is the default install. The earlier page stays in the source for its tests.
  const page = readCapsule("capsules/wallet-walletconnect/capsule.json");
  same(page.name, "wallet-walletconnect", "WalletConnect page name");
  same(page.execution, "web-projection", "WalletConnect page execution");
  same(page.runtime_abi, "elastos.runtime-projection/v1", "WalletConnect page ABI");
  same(page.entrypoint, "browser/index.html", "WalletConnect page entrypoint");
  same(page.interfaces, manifests[page.name].interfaces, "WalletConnect interfaces");
  const packages = { ...manifests, "wallet-walletconnect/page": page };
  validateContracts(packages);
  validateLocalNames(packages, repoRoot);
  validateWalletViewAssets(repoRoot);
  const components = json("components.json");
  validateComponents(components, manifests);
  validatePublishData(components, manifests, parsePublishData(
    readFileSync(resolve(repoRoot, "scripts/publish-release.sh"), "utf8"),
    readFileSync(resolve(repoRoot, "elastos/crates/elastos-server/src/publish.rs"), "utf8"),
  ));
  validateTestInstalls(components, (path) => readFileSync(resolve(repoRoot, path), "utf8"));
  const pwa = json("capsules/home/browser/manifest.webmanifest");
  same(pwa.display, "standalone", "Home PWA display");
  for (const size of [192, 512]) {
    const icon = pwa.icons.find((entry) => entry.sizes === `${size}x${size}` && entry.type === "image/png");
    assert(icon, `Home PWA ${size}px icon`);
    const path = resolve(repoRoot, "capsules/home/browser", icon.src);
    assert(path.startsWith(resolve(repoRoot, "capsules/home/browser") + sep), "Home PWA icon stays in its capsule");
    assert(realpathSync(path).startsWith(realpathSync(resolve(repoRoot, "capsules/home/browser")) + sep), "Home PWA icon stays in its capsule");
    const bytes = readFileSync(path);
    same(bytes.subarray(0, 8).toString("hex"), "89504e470d0a1a0a", `Home PWA ${size}px PNG signature`);
    same([bytes.readUInt32BE(16), bytes.readUInt32BE(20)], [size, size], `Home PWA ${size}px dimensions`);
  }
  return { capsules: manifestPaths.length, profiles: Object.keys(components.profiles).length, method_contracts: methodContracts.length };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    console.log(JSON.stringify({ ok: true, ...checkProductData(process.argv[2]) }));
  } catch (error) {
    console.error(`[product-data] ${error.message}`);
    process.exitCode = 1;
  }
}
