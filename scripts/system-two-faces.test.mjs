// System's app and Home's own page for the careful steps: which one a person gets.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import {
  isHomesOwnPage, PASSKEYS_AND_RECOVERY, pageQuery, wantsHomesOwnPage,
} from "../capsules/home/browser/gui/shell-system.js";

const PAGE = "/apps/system/";
const APP = "/home/screen?app=system";
const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");

test("a careful step always goes to Home's own page", () => {
  for (const listed of [PAGE, APP, "", undefined]) {
    for (const query of [
      { settings: "account" }, { settings: "security" }, { settings: "security", recovery: "import" },
      { settings: "about", focus: "update" }, { settings: "models", focus: "www" }, { settings: "agents" }, { settings: "permissions" }, { view: "page" },
    ]) assert.equal(wantsHomesOwnPage(query, listed), true, `${listed} ${JSON.stringify(query)}`);
    assert.equal(wantsHomesOwnPage({ view: "app", settings: "security" }, listed), false);
  }
});

test("everything else goes to what Home lists as System", () => {
  for (const query of [undefined, {}, { settings: "personalization" }, { settings: "about" }, { settings: "sharing" }]) {
    assert.equal(wantsHomesOwnPage(query, PAGE), true);
    assert.equal(wantsHomesOwnPage(query, APP), false);
  }
});

test("both desktops use the sealed System controls in German", async () => {
  const { inTheirLanguage } = await import("../capsules/home/browser/gui/screen/again.js");
  const screens = JSON.parse(read("scripts/lib/system-app-screens.json"));
  const original = screens.Appearance;
  const rows = { sections: { rows: original.rows.sections.map((row, i) => [i, row]) } };
  const screen = { elements: original.elements, rows };
  elastosWords.set("de");
  try {
    const translated = inTheirLanguage("system", screen);
    const body = (id) => translated.elements.find(element => element.id === id).body;
    assert.equal(body("find").field.label, "Einstellungen suchen");
    assert.equal(body("theme").choice.label, "Design");
    assert.deepEqual(body("theme").choice.options.map(option => [option.key, option.label]),
      [["auto", "Automatisch"], ["light", "Hell"], ["dark", "Dunkel"]]);
    assert.equal(body("open.language").button.label, "Sprache wählen");
    const about = inTheirLanguage("system", { elements: screens["About this Home"].elements });
    const licences = about.elements.find(element => element.id === "open.licences");
    assert.equal(licences?.body.button.label, "Lizenzen und Quellen");
    const sections = translated.rows.sections.rows.map(([, row]) => [row.key, row.cells[0][0].text]);
    assert.equal(new Map(sections).get("sharing"), "Teilen");
    assert.equal(new Map(sections).get("personalization"), "Erscheinungsbild");
    const sharing = structuredClone(screens.Sharing.elements);
    sharing.find(element => element.id === "mine.1").body.toggle.label = "Appearance";
    const shared = inTheirLanguage("system", { elements: sharing });
    const item = id => shared.elements.find(element => element.id === id).body;
    assert.equal(item("mine.0").toggle.label, "KI-Modell");
    assert.equal(item("mine.1").toggle.label, "Appearance");
    assert.equal(item("others").group.label, "Was deine Kontakte teilen");
    assert.equal(item("again").button.label, "Erneut prüfen");
    for (const query of [{}, { settings: "sharing" }, { settings: "about" }]) {
      assert.equal(wantsHomesOwnPage(query, APP), false);
    }
    assert.doesNotMatch(read("capsules/home/browser/gui/desk/contents.js"), /inTheirLanguage\(/);
  } finally {
    elastosWords.set("en");
  }
  assert.deepEqual(inTheirLanguage("system", screen), screen);
});

test("German translates the account badge and keeps the account name", async (t) => {
  const { inTheirLanguage } = await import("../capsules/home/browser/gui/screen/again.js");
  const before = elastosWords.language();
  t.after(() => elastosWords.set(before));
  elastosWords.set("de");
  const account = { cells: [[{ text: "Appearance" }]], badges: [{ label: "You", tone: "accent" }] };
  const screen = { elements: [], rows: { accounts: { rows: [[0, account]] } } };
  const translated = inTheirLanguage("system", screen).rows.accounts.rows[0][1];
  assert.deepEqual(translated.badges, [{ label: "Du", tone: "accent" }]);
  assert.equal(translated.cells[0][0].text, "Appearance");
  assert.equal(account.badges[0].label, "You");
});

test("German translates the service in Remove and keeps the contact name", async (t) => {
  const { inTheirLanguage } = await import("../capsules/home/browser/gui/screen/again.js");
  const before = elastosWords.language();
  t.after(() => elastosWords.set(before));
  elastosWords.set("de");
  for (const [kind, translated] of [["AI model", "KI-Modell"], ["Browser Engine", "Browser-Engine"], ["Browser Exit", "Browser-Ausgang"]]) {
    const dialog = { title: `Remove the ${kind} of Appearance of Home?`, confirm: "Remove" };
    const screen = { elements: [{ id: "question", body: { dialog } }] };
    const result = inTheirLanguage("system", screen).elements[0].body.dialog;
    assert.equal(result.title, `${translated} von Appearance of Home entfernen?`);
    assert.equal(result.confirm, "Entfernen");
  }
});

test("a window is known by its address, with any query and token", () => {
  assert.equal(isHomesOwnPage(`${PAGE}?settings=security#home_token=t`), true);
  assert.equal(isHomesOwnPage(`${APP}&run=r#home_token=t`), false);
  assert.equal(isHomesOwnPage("/apps/system-other/"), false);
  assert.equal(isHomesOwnPage("http://["), false);
  assert.deepEqual(pageQuery({ view: "page", settings: "security" }), { settings: "security" });
  assert.deepEqual(pageQuery({ view: "app" }), {});
  assert.deepEqual(pageQuery(undefined), {});
  assert.equal(wantsHomesOwnPage(PASSKEYS_AND_RECOVERY, APP), true);
});

test("a section that only the app has is shown by the page where it has the same", () => {
  const page = read("capsules/home/browser/settings/index.html");
  for (const section of ["backup", "updates", "details", "sharing", "shell", "personalization", "about"]) {
    const { settings } = pageQuery({ view: "app", settings: section });
    assert.match(page, new RegExp(`data-settings="${settings}"`), section);
  }
  assert.deepEqual(pageQuery({ settings: "updates" }), { settings: "about", focus: "update" });
});

// Home and its desktop keep the same rule in two languages.
test("the desktop and Home name the same careful sections", () => {
  const home = read("elastos/crates/elastos-server/src/api/gateway_home_page.rs");
  const desk = read("capsules/home/browser/gui/shell-system.js");
  const names = (text, from, to) => [...text.slice(text.indexOf(from), text.indexOf(to, text.indexOf(from))).matchAll(/"([a-z]+)"/g)]
    .map((found) => found[1]);
  const careful = names(home, "const CAREFUL", ";");
  assert.equal(careful.length, 5);
  assert.deepEqual(names(desk, "new Set([", "]"), careful);
});

test("each page that an app may ask for is there, and is Home's own", async () => {
  const { homesOwnPageQuery } = await import("../capsules/home/browser/home-own-page.js");
  const page = read("capsules/home/browser/settings/index.html");
  const host = read("capsules/home/browser/home-shell-host.js");
  const sections = new Map(page.split('<section class="settings-content').slice(1)
    .map((section) => [/data-settings="(\w+)"/.exec(section)[1], section]));
  // Each name leads to the section that has the button for its step.
  for (const [name, button] of Object.entries({
    passkeys: "passkey-add",
    recovery: "recovery-download",
    update: "runtime-update-apply",
    models: "ai-provider-add",
    agents: "agent-allow",
    connection: "connection-choice",
    numbers: "number-switch",
    licences: "open-notices",
    permissions: "rights-title",
  })) {
    const query = homesOwnPageQuery(name);
    assert.equal(wantsHomesOwnPage(query, APP), true, name);
    assert.ok(sections.get(query.settings)?.includes(`id="${button}"`), name);
  }
  assert.deepEqual(homesOwnPageQuery("constructor"), { view: "page" });
  assert.deepEqual(homesOwnPageQuery("licences"), { view: "page", settings: "about", focus: "licences" });
  const services = read("elastos/crates/elastos-server/src/api/gateway_app_services.rs");
  assert.match(services.split("const SETTINGS_PAGES:")[1].split(";")[0], /"licences"/);
  // Whoever pressed Start at one agent arrives at that agent.
  const agent = { view: "page", settings: "agents", focus: "agent:v2:a" };
  assert.deepEqual(homesOwnPageQuery("agents", "agent:v2:a"), agent);
  assert.equal(wantsHomesOwnPage(agent, APP), true);
  assert.deepEqual(homesOwnPageQuery("security", "agent:v2:a").focus, undefined);
  assert.match(read("capsules/home/browser/gui/screen/mount.js"), /agent \? \{ page, agent \} : \{ page \}/);
  // The passphrase has a dialog of Home.
  assert.match(host, /ask\.page === "lock"\) void manageHomeKeys\(/);
});

test("the connection and language buttons name the control to focus", async () => {
  const { homesOwnPageQuery } = await import("../capsules/home/browser/home-own-page.js");
  for (const [focus, settings] of [["connection", "about"], ["language", "personalization"]]) {
    assert.deepEqual(homesOwnPageQuery(focus), { view: "page", settings, focus });
  }
});

test("what Home draws of the page is made from its source", async () => {
  const { MADE, SOURCE, madeFrom } = await import("./system-page.mjs");
  const read = (at) => readFileSync(at, "utf8");
  assert.equal(read(MADE), madeFrom(read(SOURCE)), "node scripts/system-page.mjs build");
  assert.throws(() => madeFrom(read(SOURCE).replace("</main>", "<script>1</script></main>")));
});
