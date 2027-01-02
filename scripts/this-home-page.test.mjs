// The same page supplies the desk and the phone. Their individual window and
// visibility checks are in home-desk's Seat tests and system-app-desk-smoke.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { factsOf, sessionOf } from "../capsules/home/browser/gui/desk/facts.js";
import { createStarts } from "../capsules/home/browser/gui/desk/starts.js";
import { said } from "../capsules/home/browser/gui/desk/words.js";
import { homesOwnPageQuery } from "../capsules/home/browser/home-own-page.js";
import { settingsAskedBy } from "../capsules/home/browser/home-settings.js";
import { MARKUP } from "../capsules/home/browser/settings/page.js";
import "../capsules/home/browser/settings/words.js";
import answers from "../capsules/home/browser/answers.js";
import { madeFrom, SOURCE, MADE } from "./system-page.mjs";

const summary = () => ({ targets: [{ target: "system", title: "System", window_policy: "single" }] });
const read = path => readFileSync(new URL("../" + path, import.meta.url), "utf8");

test("the window name follows each language change and is kept inside the close announcement", () => {
  for (const language of ["en", "de", "ar-XB", "en"]) {
    elastosWords.set(language);
    const name = say("home-desk.this_home");
    assert.equal(factsOf(summary()).this_home, name);
    if (language === "de") assert.equal(name, "Dieses Home");
    if (language === "ar-XB") assert.notEqual(name, "This Home");
    if (language === "de") assert.equal(said("\u2068Dieses Home\u2069 closed"), "Dieses Home geschlossen");
    assert.equal(said("\u2068This Home\u2069"), "This Home", "a person's own title stays as written");
  }
});

test("Search and links select the same window, including after a restore", () => {
  const starts = createStarts({ summary });
  assert.deepEqual(starts.of("system", { settings: "home" })?.query, { view: "page", settings: "about" });
  for (const language of ["en", "de", "en"]) {
    elastosWords.set(language);
    const { places, this_home } = factsOf(summary(), starts.named);
    for (const [page, title] of [["update", "Updates"], ["passkeys", "Passkeys"], ["recovery", "Recovery Kit"]]) {
      const name = language === "de" && page === "recovery" ? "Wiederherstellungskit" : title;
      const place = places.find(row => row.title === name);
      assert.equal(place?.kind, "home_setting", name);
      assert.ok(place.detail.includes(this_home));
      assert.ok(place.words.includes(title));
      const query = starts.of("system", { settings: { page: place.start } }).query;
      assert.deepEqual(query, homesOwnPageQuery(page));
      assert.deepEqual(settingsAskedBy("/?" + new URLSearchParams(query)), query);
      const windows = [query, { settings: "about" }].map(query => ({ target: "system", query }));
      assert.deepEqual(sessionOf({ windows }).windows.map(w => w.systemPage), [true, false]);
    }
    assert.ok(places.some(row => row.kind === "setting" && starts.of("system", { ticket: row.start }).query.settings === "personalization"));
  }
});

test("the embedded page and the fallback have the same accessible name", () => {
  assert.equal(readFileSync(MADE, "utf8"), madeFrom(readFileSync(SOURCE, "utf8")));
  assert.match(MARKUP, /<main [^>]*aria-label="This Home" data-say-aria-label="system.this_home"/);
  assert.match(read("capsules/home/browser/index.html"), /id="shell-host-recovery-system"[^>]*>\s*This Home\s*</);
});

for (const [lang, name] of [["en", "This Home"], ["de", "Dieses Home"]]) {
  test(lang + " Search names the window that each settings ticket opens", t => {
    const before = elastosWords.language();
    t.after(() => elastosWords.set(before));
    elastosWords.set(lang);
    const starts = createStarts({ summary });
    const { apps, places } = factsOf(summary(), starts.named);
    const app = apps.find(row => row.id === "system").title;
    assert.equal(app, "System");
    for (const row of places.filter(row => row.app === "system")) {
      const { query } = starts.of("system", { ticket: row.start });
      const page = query.view === "page";
      assert.equal(row.kind, page ? "home_setting" : "setting");
      assert.ok(row.detail.startsWith((page ? name : app) + " · "), row.detail);
    }
    const light = places.find(row => row.title === say("home-gui.light_or_dark"));
    assert.equal(light.detail, app + " · " + say("home-gui.appearance"));
  });

  for (const [key, section, control] of [
    ["system.copy_this_code_to_your_new_home_open_system", "accounts", "move"],
    ["system.everything_it_has_given_so_far_is_here_open_2", "accounts", "move"],
    ["system.everything_it_has_given_so_far_is_here_open_3", "accounts", "move"],
    ["system.people_you_know_reach_you_here_your_old_home", "accounts", "move"],
    ["server.you_finished_your_move_to_another_home_this", "accounts", "move"],
    ["system.name_can_take_your_number", "about"],
    ["server.this_number_suddenly_leads_to_somebody_else", "about"],
    ["server.this_number_suddenly_leads_to_somebody_else_in_app", "about"],
  ]) {
    test(lang + " directions to " + section + " in " + key, t => {
      const before = elastosWords.language();
      t.after(() => elastosWords.set(before));
      elastosWords.set(lang);
      const text = key.startsWith("server.") ? answers[key]?.[lang] : say(key, { name: "Ada" });
      assert.ok(text, key);
      assert.doesNotMatch(text, /\b(?:System|Internet|network|Carrier|DID)\b/);
      assert.ok(text.includes(name), text);
      assert.ok(text.includes(say("system." + section)), text);
      if (control) assert.ok(text.includes(say("system." + control)), text);
      else if (key.startsWith("system.")) assert.ok(text.includes("Ada"), text);
    });
  }

  test(lang + " instructions for updates, passkeys and recovery point to the page", () => {
    for (const area of ["home", "home-desk", "system", "server", "cli", "wallet", "people", "creator", "inbox"]) {
      const entries = JSON.parse(read("words/" + lang + "/" + area + ".json"));
      for (const [key, text] of Object.entries(entries)) {
        if (typeof text !== "string" || !/recovery_kit|open_system_from_home_to_.*passkey|update_channel|home_is_finishing_the_update|home_is_back_reloading|check_for_updates|use_recovery_in|recovery_settings_are|open_system_to_check_setup|the_approved_update|installing_an_update|open_this_home/.test(key)) continue;
        assert.doesNotMatch(text, /(?<![/\w])System(?![/\w])/, key);
      }
    }
    for (const key of [
      "home.system_did_not_open_try_again", "home.only_an_admin_of_this_home_can_bring_another",
      "home.to_bring_your_old_account_back_sign_in_if_you", "home-gui.this_home_where",
      "home-desk.this_home", "system.this_home", "system.system_sections", "system.system_elastos",
      "system.home_has_not_confirmed_the_update_open_system", "system.home_has_not_completed_the_update_open_system",
      "system.channel_saved_update_status_is_unavailable", "server.path_is_encrypted_but_this_home_has_no_key",
      "terminal.update_command", "server.open_this_home", "people.open_system", "inbox.open_this_home",
      "wallet.restore_from_kit", "wallet.open_this_home",
    ]) {
      const area = key.split(".")[0];
      const line = JSON.parse(read("words/" + lang + "/" + area + ".json"))[key];
      assert.ok(line.includes(name), key);
      assert.doesNotMatch(line, /\b(?:System|Internet|network|Carrier|DID)\b/, key);
    }
    const gui = JSON.parse(read("words/" + lang + "/home-desk.json"));
    assert.ok(gui["home-desk.download_your_recovery_kit_in_system_and_keep"].includes(name));
    assert.equal(gui["home-desk.system"], "System");
  });
}

test("the install guide names both windows and points to This Home for the three tasks", () => {
  const guide = read("docs/INSTALL.md");
  assert.match(guide, /open This Home, choose Accounts and select Add passkey/);
  assert.match(guide, /Check for updates automatically\*\* in \*\*This Home > About/);
  assert.match(guide, /In This Home, choose \*\*Download Recovery Kit/);
  assert.match(guide, /sealed System app/);
});
