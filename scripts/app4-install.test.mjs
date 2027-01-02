import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";

const read = path => readFileSync(new URL("../" + path, import.meta.url), "utf8");
const manifest = JSON.parse(read("components.json"));
const source = read("scripts/setup-source-home.sh");
const release = read("scripts/publish-release.sh");
const choose = (script, name, app, env = {}) => {
  const body = script.match(new RegExp("^" + name + "\\(\\) \\{[\\s\\S]*?^}", "m"))[0];
  return execFileSync("bash", ["-eu", "-c", 'ROOT=.\n' + body + '\n' + name + ' "$1"', "bash", app],
    { cwd: new URL("../", import.meta.url), encoding: "utf8", env: { PATH: process.env.PATH, ...env } }).trim();
};

for (const app of ["wallet", "browser", "chat-room", "wallet-walletconnect", "people", "media-viewer", "gba-emulator"]) {
  for (const [script, name] of [[source, "app_source_dir"], [release, "resolve_capsule_dir"]]) {
    test(name + " installs sealed " + app + " by default", () => {
      const directory = choose(script, name, app);
      const flag = "ELASTOS_SEALED_" + app.toUpperCase().replaceAll("-", "_");
      assert.equal(choose(script, name, app, { [flag]: "0" }), directory);
      const card = JSON.parse(read(directory + "/capsule.json"));
      assert.equal(card.name, app);
      assert.equal(card.execution, "component");
      assert.equal(card.entrypoint, app + ".component.wasm");
      assert.ok(manifest.profiles.home.components.includes(app));
    });
  }
}

test("Home installs without the shell executable", () => {
  assert.ok(!manifest.profiles.home.components.includes("shell"));
  assert.ok(!manifest.external.shell && !manifest.capsules.shell);
  assert.doesNotMatch(release, /^ +shell$/m);
  assert.doesNotMatch(source, /capsules\/shell\/|bin\/shell\b|^ +"shell",/m);
  assert.doesNotMatch(read("scripts/build.sh"), /shell:elastos\/capsules\/shell/);
});

test("MetaMask and UniSat have no package of their own", () => {
  const list = (script, name) => script.split(name + "=(")[1].split(")")[0].trim().split(/\s+/);
  for (const app of ["wallet-metamask", "wallet-unisat"]) {
    assert.ok(!existsSync(new URL("../capsules/" + app, import.meta.url)), app);
    assert.ok(!manifest.external[app] && !manifest.capsules[app], app);
    for (const profile of Object.values(manifest.profiles)) assert.ok(!profile.components.includes(app), app);
    for (const name of ["DEFAULT_CAPSULES", "REQUIRED_SUPPORTED_CAPSULES", "UNIVERSAL_APPS"]) {
      assert.ok(!list(release, name).includes(app), name + " " + app);
    }
    assert.ok(!list(source, "APP_CAPSULES").includes(app), app);
    assert.ok(list(source, "RETIRED_SOURCE_HOME_CAPSULES").includes(app), app);
  }
  assert.ok(manifest.external["wallet-walletconnect"]);
  assert.ok(list(source, "APP_CAPSULES").includes("wallet-walletconnect"));
});

test("a new Home installs Media Viewer and one game with its player", () => {
  const guide = read("docs/INSTALL.md");
  assert.doesNotMatch(guide, /elastos setup --with gba-/);
  for (const title of ["Media Viewer", "Nonogram Advance", "GBA Emulator"]) assert.ok(guide.includes(title));
  const apps = manifest.profiles.home.components.filter(name => name === "media-viewer" || name.startsWith("gba-"));
  const games = Object.keys(manifest.external).filter(name => name.startsWith("gba-") && name !== "gba-emulator");
  assert.deepEqual(games, ["gba-nonogram"]);
  assert.deepEqual(apps, ["media-viewer", "gba-emulator", ...games]);
  const packed = release.split("UNIVERSAL_APPS=(")[1].split(")")[0].trim().split(/\s+/);
  assert.deepEqual(packed.filter(name => name.startsWith("gba-")).sort(), ["gba-emulator", ...games]);
  for (const app of apps) {
    assert.equal(manifest.external[app].platforms["*"].extract_path, app);
    assert.ok(release.split("UNIVERSAL_APPS=(")[1].split(")")[0].trim().split(/\s+/).includes(app));
  }
});

test("Marketplace sends a start value to sealed Wallet", () => {
  const host = read("capsules/home/browser/home-shell-host.js");
  const branch = host.slice(host.indexOf('if (context.kind === "app-frame" && context.targetId === "marketplace" && target === "wallet"'),
    host.indexOf('if (context.kind === "app-frame" && context.targetId === WALLET_CONNECTOR && target === "wallet"'));
  const open = new Function("context", "target", "data", "openValidateData", "hasExactMessageKeys", "WALLET_CONNECTIONS",
    "openTargetFromHomeGui", branch);
  for (const connect of ["wallet-metamask", "wallet-unisat", "wallet-walletconnect"]) {
    const calls = [];
    const record = async (...args) => calls.push(args);
    open({ kind: "app-frame", targetId: "marketplace" }, "wallet", { query: { connect } }, {}, () => true,
      new Set([connect]), record);
    assert.deepEqual(calls, [["wallet", { query: { start: JSON.stringify({ connect }) } }]]);
  }
});

test("Wallet selects one connector until the person asks for all wallets", () => {
  const wallet = read("capsules/_next/wallet/src/app.rs");
  assert.match(wallet.slice(wallet.indexOf("async fn grant_wish"), wallet.indexOf("fn arrive(")), /Method::of_connector\(&text\("connect"\)\)/);
  assert.match(read("capsules/_next/wallet/src/screens.rs").split("fn signers_page")[1].split("fn settings_page")[0], /self\.connector/);
  assert.match(read("capsules/_next/wallet/src/screens.rs"), /browser::draw\(page, self\.browser, self\.phone && self\.connector\.is_none\(\)\)/);
  assert.match(read("capsules/_next/wallet/src/browser.rs").split("pub fn draw(")[1], /if phone \{\s+page\.group\("phone\.card"/);
});

const api = "elastos/crates/elastos-server/src/api/";
test("catalogue and launcher both offer sealed Browser on Linux x86-64", () => {
  const browser = read(api + "browser_capsules.rs");
  assert.match(browser, /fn browser_app_available[\s\S]*?"linux-amd64"[\s\S]*?is_component_capsule\(\)/);
  assert.match(browser, /!browser_app_available\(manifest, platform\)/);
  assert.match(read(api + "gateway_capsule_catalog/read_model.rs"), /browser_app_available\(manifest, platform\)/);
  assert.doesNotMatch(read(api + "../setup/browser_config.rs").split("pub fn browser_available")[1].split("}")[0], /linux-amd64/);
});

test("the game close response waits for the app to finish its turn", () => {
  const handler = read(api + "screen_routes.rs").split("async fn say(")[1].split("struct PictureQuery")[0];
  assert.match(handler, /closing = tokio::spawn[\s\S]*end_when_left\([^)]*game[^)]*TIME_TO_SAVE\)\.await[\s\S]*if game && !matches!\(closing\.await, Ok\(true\)\)/);
  const end = handler.split("async fn end_when_left(")[1];
  assert.match(end, /match game \{\s*true => screen\.confirmed_close\(limit\)\.await,\s*false => screen\.is_left\(limit\)\.await,[\s\S]*if !done \{\s*return false;[\s\S]*stop_capsule_with_reason\(run, "closed"\)/);
});

test("the app manifest identifies a retired page even when the name is new", () => {
  const assets = read(api + "browser_capsules.rs").split("async fn serve_browser_capsule_asset")[1].split("let relative_path")[0];
  assert.match(assets, /is_component_capsule\(\)[\s\S]*removed_page\(app\)/);
});

test("APP-4 opens each installed game again through Home", () => {
  const path = read("scripts/v3-acceptance/path-19-wallet-browser-games-and-views.py");
  assert.match(path, /for game in GAMES:[\s\S]+Screen\(home, game\)[\s\S]+window-closed[\s\S]+Screen\(home, game\)/);
});

test("an immediate reopen waits for Home's outstanding game close", async () => {
  const source = read("capsules/home/browser/home-shell-host.js");
  const entry = source.slice(source.indexOf("async function launchHomeTarget("), source.indexOf("  const pickerOwner = target ==="));
  let release;
  const gameClosing = new Promise(resolve => { release = resolve; });
  const launches = new Map([["game", { screenApp: "gba-emulator", gameClosing }]]);
  const games = ["gba-nonogram", "puzzle", "gba-emulator"];
  const targets = games.slice(0, 2).map(target => ({ target, viewer: "gba-emulator" }));
  const launch = new Function("createHomeAuthorityCheck", "homeLockSignal", "launchedAppContexts", "targetById", "shellState",
    entry + " return true; } return launchHomeTarget;")(() => () => true, () => null, launches,
    (summary, id) => summary.targets.find(app => app.target === id), { currentSummary: { targets } });
  const started = [];
  const opening = games.map(game => launch(game).then(() => started.push(game)));
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(started, []);
  release(true);
  await Promise.all(opening);
  assert.deepEqual(started.sort(), games.sort());
});

test("Home retires ordinary windows immediately and games only after a successful close", async () => {
  const source = read("capsules/home/browser/home-shell-host.js");
  const entries = new Map();
  const closeSource = source.slice(source.indexOf("async function screenWindowClosed("),
    source.indexOf("// An app says that its own question"));
  for (const [screenApp, ok] of [["wallet", true], ["gba-emulator", false], ["gba-emulator", true]]) {
    let answer;
    const response = new Promise(resolve => { answer = resolve; });
    const left = [];
    entries.set("token", { screenApp, screens: { leave: n => left.push(n) } });
    const close = new Function("launchedAppContexts", "fetchJson", "isBoundedOpenTargetRequestId", "hasExactMessageKeys",
      "HOME_GUI_SHELL_ID", "getHomeAuthorityToken", "retireLaunchedAppContext",
      closeSource + " return screenWindowClosed;")(entries, () => response, () => true, () => true, "home-gui",
      () => "", token => entries.delete(token));
    const result = close({ kind: "shell-frame", targetId: "home-gui" }, { appToken: "token", window: 0 });
    assert.equal(entries.has("token"), screenApp === "gba-emulator");
    answer([ok ? { ok: null } : { refused: {} }]);
    assert.equal(await result, ok);
    assert.deepEqual(left, ok ? [0] : []);
    assert.equal(entries.has("token"), !ok);
  }
});

test("Home tells that its own page of System was closed, with that page's launch", async () => {
  const source = read("capsules/home/browser/home-shell-host.js");
  const closeSource = source.slice(source.indexOf("async function screenWindowClosed("),
    source.indexOf("// An app says that its own question"));
  const entries = new Map([["page", { targetId: "system", screenApp: "", capsuleId: "other", screens: null }],
    ["library", { targetId: "library", screenApp: "", capsuleId: "", screens: null }]]);
  const sent = [];
  const close = new Function("launchedAppContexts", "fetchJson", "isBoundedOpenTargetRequestId", "hasExactMessageKeys",
    "HOME_GUI_SHELL_ID", "getHomeAuthorityToken", "retireLaunchedAppContext",
    closeSource + " return screenWindowClosed;")(entries, async (url, init) => { sent.push([url, JSON.parse(init.body)]); return []; },
    () => true, () => true, "home-gui", () => "", token => entries.delete(token));
  const shell = { kind: "shell-frame", targetId: "home-gui" };
  assert.equal(await close(shell, { appToken: "library", window: 0 }), true);
  assert.equal(await close(shell, { appToken: "page", window: 1 }), true);
  assert.equal(await close({ kind: "app-frame", targetId: "system" }, { appToken: "page", window: 0 }), false);
  assert.deepEqual(sent, []);
  assert.equal(await close(shell, { appToken: "page", window: 0 }), true);
  assert.deepEqual(sent, [["/api/apps/home/window-closed", { app: "system", app_token: "page", run: "", window: 0 }]]);
  assert.equal(entries.has("page"), true);
});

test("closing System in desktop recovery reports its window before retirement", async () => {
  const source = read("capsules/home/browser/home-shell-host.js");
  const recovery = source.slice(source.indexOf("const settingsFile"), source.indexOf("const isSettingsRoute"))
    .replace(/const settingsFile = .*;/, "const settingsFile = async () => settings;");
  const close = source.slice(source.indexOf("async function finishScreenClose("),
    source.indexOf("// An app says that its own question"));
  const entries = new Map([["page", { targetId: "system", screens: null }]]);
  const calls = [];
  const settings = { createHomeSettings: ({ ended }) => ({ open: () => ended("route") }) };
  const open = new Function("settings", "document", "launchedAppContexts", "fetchJson", "getHomeAuthorityToken",
    "homeLaunchTokenFromRoute", "retireLaunchedAppContext", "SYSTEM_APP_ID", recovery + close + " return openSettingsHere;")(
    settings, { querySelector() {} }, entries, async (url, init) => calls.push([url, JSON.parse(init.body)]),
    () => "home", route => route === "route" ? "page" : "", token => { calls.push(token); entries.delete(token); }, "system");
  await open();
  assert.deepEqual(calls, [["/api/apps/home/window-closed", { app: "system", app_token: "page", run: "", window: 0 }], "page"]);
  assert.equal(entries.size, 0);
});

test("Home's page takes its own pages of System along, and no app", () => {
  const source = read("capsules/home/browser/home-shell-host.js");
  const part = source.slice(source.indexOf("function tellSystemPagesGone("), source.indexOf("bindHomeEventLifecycle();\n"));
  const entries = new Map([["page", { targetId: "system", screens: null }], ["run", { targetId: "system", screens: {} }],
    ["library", { targetId: "library", screens: null }]]);
  const sent = [], heard = {};
  const window = { addEventListener: (type, act) => { heard[type] = act; } };
  new Function("launchedAppContexts", "fetch", "getHomeAuthorityToken", "window", "stopHomeEventChannel",
    "let homeEventsChannelActive = true; " + part + " bindHomeEventLifecycle();")(entries,
    async (url, init) => { sent.push([url, init.keepalive, init.headers["x-elastos-home-token"], JSON.parse(init.body)]); }, () => "home", window, () => {});
  assert.deepEqual(sent, []);
  heard.pagehide();
  assert.deepEqual(sent, [["/api/apps/home/window-closed", true, "home", { app: "system", app_token: "page", run: "", window: 0 }]]);
});

test("the sealed WalletConnect package gets Home's verified config without a page or SDK", async (t) => {
  const { mkdtempSync, copyFileSync, existsSync, statSync, writeFileSync, rmSync } = await import("node:fs");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const { createHash } = await import("node:crypto");
  const { fileURLToPath } = await import("node:url");
  const root = fileURLToPath(new URL("../", import.meta.url));
  const stage = mkdtempSync(join(tmpdir(), "sealed-walletconnect-"));
  t.after(() => rmSync(stage, { recursive: true, force: true }));
  const card = join(root, "capsules/wallet-walletconnect/sealed/capsule.json");
  copyFileSync(card, join(stage, "capsule.json"));
  const project = join(stage, "fixture-number");
  writeFileSync(project, "fixture-project-id");
  execFileSync(process.execPath, ["scripts/stage-walletconnect-release.mjs", stage], {
    cwd: root, env: { ...process.env, ELASTOS_WALLETCONNECT_PROJECT_FILE: project },
  });
  const file = join(stage, "vendor/connector.json");
  const config = JSON.parse(readFileSync(file));
  assert.equal(config.project_id, "fixture-project-id");
  assert.equal(statSync(file).mode & 0o777, 0o600);
  const sdk = readFileSync(join(root, "capsules/wallet-walletconnect/vendor/reown-appkit.js"));
  assert.equal(config.sdk_sha256, createHash("sha256").update(sdk).digest("hex"));
  assert(!existsSync(join(stage, "vendor/reown-appkit.js")));
  assert(!existsSync(join(stage, "browser")));
});
