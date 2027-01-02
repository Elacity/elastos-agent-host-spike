import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import test from "node:test";
import { foundOf } from "../capsules/home/browser/gui/desk/facts.js";
import { fileFace } from "../capsules/home/browser/gui/shell-search.js";

const root = new URL("../", import.meta.url);
const read = (path) => readFileSync(new URL(path, root), "utf8");
const desktop = "capsules/home/browser/gui/";

// Run just the directory selectors. Sourcing setup would build and install Home.
for (const [script, selector] of [["setup-source-home", "app_source_dir"], ["publish-release", "resolve_capsule_dir"]]) {
  const body = read(`scripts/${script}.sh`).match(new RegExp(`^${selector}\\(\\) \\{[^]*?^\\}`, "m"))[0];
  for (const app of ["library", "marketplace", "assistant"]) {
    test(`${script} installs sealed ${app} by default`, () => {
      const dir = execFileSync("bash", ["-ec", `ROOT=.\n${body}\n${selector} ${app}`],
        { cwd: root, env: { PATH: process.env.PATH }, encoding: "utf8" }).trim();
      const manifest = JSON.parse(read(`${dir}/capsule.json`));
      assert.equal(manifest.name, app);
      assert.equal(manifest.execution, "component");
      assert.equal(manifest.entrypoint, `${app}.component.wasm`);
      assert.equal(existsSync(new URL(`${dir}/browser/index.html`, root)), false);
      for (const size of [32, 64, 128, 256]) {
        assert.ok(existsSync(new URL(`${dir}/${manifest.icon}/icon-${size}.png`, root)));
      }
    });
  }
}

function fromDesktop(file, names, scope) {
  const source = read(desktop + file);
  const bodies = names.map((name) => source.match(new RegExp(`^(?:export )?(?:async )?function ${name}\\([^]*?^\\}`, "m"))[0]);
  return Function(...Object.keys(scope), `${bodies.join("\n").replace(/^export /gm, "")}\nreturn ${names.at(-1)};`)(...Object.values(scope));
}

test("each window has its three signs", () => {
  const made = read(`${desktop}desk/paint.js`).match(/function makeWindow\(\) \{[^]*?\n  \}/)[0];
  assert.match(made, /image\.src = `\/apps\/home\/gui\/\$\{picture\}\.svg`/);
  const signs = [...made.matchAll(/say\("home-gui\.\w+"\), "(\w+)"\]/g)].map(([, sign]) => sign);
  assert.equal(signs.length, 3);
  for (const sign of signs) assert.match(read(`${desktop}${sign}.svg`), /<svg\b/, sign);
});

test("Home supplies every file picture in search without the Library page", () => {
  const hits = ["a.pdf", "a.doc", "a.png", "a.mp4", "a.mp3", "a.zip", "a"].map((name) => ({ name }));
  hits.push({ name: "Letters", kind: "directory" });
  const { files } = foundOf({ hits: hits.map((hit, at) => ({ ...hit, uri: `localhost://${at}` })) }, "a", {}, () => 0);
  assert.equal(files.length, hits.length);
  const pictures = read(`${desktop}desk/pictures.js`);
  const names = Function(`return {${pictures.match(/const KINDS = \{([^}]*)\}/)[1]}}`)();
  files.forEach(({ icon }, i) => {
    const { icon: face } = fileFace(hits[i]);
    // A folder and a file of no known kind have the glyphs of the desktop.
    if (["file", "folder"].includes(face)) {
      assert.equal(icon.named, face);
      assert.match(pictures, new RegExp(`const GLYPHS = \\{[^}]*\\b${face}: "[a-z-]+"`));
      return;
    }
    assert.equal(names[icon.named], face);
    assert.match(read(`${desktop}assets/files/${face}.svg`), /<svg\b/);
  });
});

const api = "elastos/crates/elastos-server/src/api/";
const runtime = read(api + "gateway_home_runtime.rs") + "\n" + read(api + "gateway_home_summaries.rs");

test("the earlier Browser page retires its request instead of opening an unusable Library", () => {
  const posted = [], notices = [];
  const choose = fromDesktop("../../../browser/browser/browser.js", ["openLibraryFilePicker"], {
    window: { parent: {}, top: { postMessage: message => posted.push(message) } },
    libraryPickerRequest: { requestId: "file-1" }, libraryPickerDocumentNonce: "doc-1",
    launchToken: "browser", homeParentOrigin: "https://home.test",
    say: key => key, showStatus: (key, options) => notices.push([key, options]),
  });
  assert.equal(choose(), false);
  assert.deepEqual(posted, []);
  assert.equal(notices.length, 1);
  assert.equal(notices[0][1].sticky, true);
});

test("System hears a batch of changes to sharing once", () => {
  const mount = read(desktop + "screen/mount.js");
  const delivery = mount.slice(mount.indexOf("  const SERVICES ="), mount.indexOf("  // -- the screen"));
  const heard = [];
  const changed = Function("first", "life", "sayer", "app", delivery + "\nreturn changed;")(
    true, { live: () => true }, { async say({ changed }) { heard.push(changed.service); } }, "system");
  const answer = { scope: "services", kind: "services.changed" };
  changed([answer, answer]);
  assert.deepEqual(heard, ["settings"]);
});

test("local model and storage offers name the app for Home to launch", () => {
  const offers = runtime.slice(runtime.indexOf("fn home_local_service_offers("), runtime.indexOf("fn home_profile_card_from_room_profile("));
  const routes = [...offers.matchAll(/capsule_hint: Some\(("assistant"|LIBRARY_CAPSULE_ID)\.to_string\(\)\),\s+route: (.*),/g)];
  assert.deepEqual(routes.map(([, app, route]) => [app, route]), [
    ['"assistant"', "None"], ['"assistant"', "None"], ["LIBRARY_CAPSULE_ID", "None"], ["LIBRARY_CAPSULE_ID", "None"],
  ]);
});

test("Home installs System as the only app for Sharing", () => {
  const components = JSON.parse(read("components.json"));
  assert.ok(components.profiles.home.components.includes("system"));
  assert.ok(!components.profiles.home.components.includes("services"));
  assert.equal(components.external.services, undefined);
  assert.match(runtime, /\(SHARING_APP, SYSTEM_CAPSULE_ID\)/);
});

for (const script of ["home-frontdoor-smoke", "local-carrier-setup-smoke"]) {
  test(`${script} checks the same app packages as the release`, () => {
    const source = read(`scripts/${script}.sh`);
    const release = read("scripts/publish-release.sh").match(/^resolve_capsule_dir\(\) \{[^]*?^\}/m)[0];
    // Where a name of the script leads in the end: to a folder of this source.
    const folder = (name) => {
      const value = source.match(new RegExp(`(?:^|\\s)${name}="([^"]+)"`, "m"))[1];
      return value.match(/capsules\/(.+)$/)?.[0] ?? folder(value.slice(1));
    };
    const list = source.match(/^browser_capsules = \{\n([^]*?)^\}/m)[1];
    const packed = [...list.matchAll(/^    "([a-z-]+)": (?:pathlib\.Path\(os\.environ\["(\w+)"\]\)|components_src\.parent \/ "([^"]+)"),$/gm)]
      .map(([, app, name, place]) => [app, place ?? folder(name)]);
    assert.equal(packed.length, list.trimEnd().split("\n").length, "every line of the list is read");
    const shipped = packed.map(([app]) => [app, execFileSync("bash", ["-ec", `${release}\nresolve_capsule_dir ${app}`],
      { cwd: root, env: { PATH: process.env.PATH }, encoding: "utf8" }).trim()]);
    assert.deepEqual(packed, shipped);
    for (const [app, place] of packed) {
      const sealed = JSON.parse(read(`${place}/capsule.json`)).execution === "component";
      const built = source.match(/^for sealed in (.*); do$/m)[1].split(" ").includes(place.slice("capsules/".length));
      assert.equal(built, sealed, `${app} is built before it is packed`);
      assert.ok(!sealed || !source.includes(`capsules/${app}/browser/index.html`), `${app} has no page`);
    }
  });
}

test("the APP-3 installer stages the release apps with Sharing in System", () => {
  const script = read("scripts/v3-acceptance/path-18-everyday-apps.py");
  const installer = script.slice(script.indexOf("v3home.PAGES ="), script.indexOf("def in_no_list"));
  assert.equal(installer.includes("SHARING"), false);
  assert.ok(installer.includes('settings="sharing"'));
  assert.ok(script.includes("Sharing(home, open_run=app.run)"));
});

test("Home opens the sealed Appearance editor and keeps the language choice", () => {
  const html = read("capsules/home/browser/settings/index.html");
  const js = read("capsules/home/browser/settings/system.js");
  assert.ok(html.includes('id="language-choice"'));
  assert.ok(html.includes('id="open-appearance"'));
  for (const id of ["theme-segment", "accent-picker", "dock-autohide", "ui-sounds", "background-input", "background-overlay"]) {
    assert.ok(!html.includes(`id="${id}"`), id);
  }
  assert.doesNotMatch(js, /writeAppearancePreference|\/appearance\/background-/);
  const calls = [];
  let click;
  fromDesktop("../settings/system.js", ["configureAppearanceEditor"], {
    document: { getElementById(id) {
      assert.equal(id, "open-appearance");
      return { addEventListener(event, handler) { assert.equal(event, "click"); click = handler; } };
    } },
    openCapsuleTarget: (...args) => calls.push(args),
  })();
  click();
  assert.deepEqual(calls, [["system", { view: "app", settings: "personalization" }]]);
  const appearance = JSON.parse(read("scripts/lib/system-app-screens.json")).Appearance.elements;
  for (const id of ["theme", "accent", "dock", "sounds", "back"]) assert.ok(appearance.some(it => it.id === id), id);
});

test("a language change from Home sends only the language and keeps the last saved choice", async () => {
  const writes = [], languageChoice = { value: "en" };
  let refreshes = 0;
  const save = fromDesktop("../settings/system.js", [
    "setLanguageDisabled", "applyAppearance", "acceptAppearance", "saveLanguage",
  ], {
    languageChoice, languageWriteQueue: Promise.resolve(), currentAppearance: { revision: 1, language: "en" },
    window: {}, elastosWords: { set() {} }, hasShellAccess: () => true, clearError() {},
    shellHeaders: headers => headers, parseAppearance: record => record,
    notifyHomeSummaryChanged() { refreshes++; },
    showError: error => { throw error; },
    fetchJson(path, request) {
      assert.equal(path, "/api/apps/system/appearance/preferences");
      assert.equal(request.method, "POST");
      assert.equal(languageChoice.disabled, true);
      writes.push(JSON.parse(request.body));
      return writes.length === 1 ? { revision: 2, language: "de" } : { revision: 1, language: "en" };
    },
  });
  await save("de");
  assert.equal(languageChoice.value, "de");
  await save("en");
  assert.equal(languageChoice.value, "de");
  assert.equal(languageChoice.disabled, false);
  assert.equal(refreshes, 1);
  assert.deepEqual(writes, [{ language: "de" }, { language: "en" }]);
});

test("only sealed sources supply Library, Marketplace and Assistant", async () => {
  const { capsuleManifestPath } = await import("./check-product-data.mjs");
  for (const name of ["library", "marketplace", "assistant"]) {
    const dir = `capsules/${name}`;
    assert.equal(capsuleManifestPath("capsules", name), `${dir}/sealed/capsule.json`);
    assert.equal(existsSync(new URL(`${dir}/capsule.json`, root)), false, name);
    assert.equal(existsSync(new URL(`${dir}/browser`, root)), false, name);
  }
});
