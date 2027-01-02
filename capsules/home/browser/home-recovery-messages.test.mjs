import assert from "node:assert/strict";
import test from "node:test";
import "./words.js";
import answers from "./answers.js";

elastosWords.add(answers);

for (const language of ["de", "ar-XB", "en"]) {
  test(`${language}: Save without them names exactly the parts in Home's answer`, async () => {
    elastosWords.set(language);
    const { saveRecoveryKit } = await import(`./home-recovery-kit.js?lang=${language}`);
    let downloads = 0;
    globalThis.document = {
      body: { append() {} },
      createElement: () => ({ click() { downloads++; }, remove() {} }),
    };
    const wallet = say("home.wallet_keys"), contacts = say("system.contacts_of_a_kit");
    for (const [names, parts, expected] of [
      ["Wallet keys", ["wallet_keys"], wallet],
      ["contacts", ["contacts"], contacts],
      ["Wallet keys and contacts", ["wallet_keys", "contacts"], say("home.first_and_second", { first: wallet, second: contacts })],
    ]) {
      const detail = say.english("server.home_cannot_read_your_kit_parts_in_words_now", { kit_parts_in_words: names });
      const sent = [];
      const save = (without) => saveRecoveryKit({
        without, stepUp: async () => "fixture",
        fetchJson: async (url, options) => {
          if (url.endsWith("/status")) return {};
          sent.push(JSON.parse(options.body).leave_out);
          if (sent.length === 1) throw Object.assign(new Error(), { detail });
          return { included: { left_out: parts } };
        },
      });
      const refusal = await save().catch(error => error);
      const result = await save(refusal.without);
      assert.deepEqual(sent, [undefined, parts]);
      assert.ok(refusal.why.includes(result.missing));
      assert.equal(result.missing, expected);
    }
    assert.equal(downloads, 3);
  });

  test(`${language}: a retry names the button on this page`, async () => {
    elastosWords.set(language);
    const { saveRecoveryKit } = await import("./home-recovery-kit.js");
    const retry = say("home.press_save_the_kit_again");
    const empty = "server.path_is_empty_home_may_have_been_stopped";
    const file = { path: "photo.jpg", disk_folder: "Files" };
    const encrypted = "server.path_is_encrypted_but_this_home_has_no_key";
    // With the German retry this is 400 characters before the notice is translated.
    const longFile = {
      path: "Documents/Family records/Insurance/Receipts/Household contents/Replacement estimates/2026/November/Photographs/holiday.jpg",
      disk_folder: "your Home's data folder",
    };
    for (const [notice, expected, approval_used, key] of [
      ["Busy", "Busy.", "", "home.kit_preparation_retry"],
      [say.english(empty, file).slice(0, -1), say(empty, file), "; you will approve with your passkey again", "home.kit_preparation_retry_with_passkey"],
      [say.english(encrypted, longFile).slice(0, -1), say(encrypted, longFile), "; you will approve with your passkey again", "home.kit_preparation_retry_with_passkey"],
    ]) {
      const detail = say.english("server.home_could_not_prepare_your_recovery_kit_2", { notice, approval_used });
      if (language === "de" && notice.startsWith(longFile.path)) {
        const plain = detail.replace(say.english("home.select_download_recovery_kit_again"), retry).replace(/\.$/, "");
        assert.equal(plain.length, 400);
      }
      await assert.rejects(saveRecoveryKit({
        stepUp: async () => "fixture",
        fetchJson: async url => {
          if (url.endsWith("/status")) return {};
          throw Object.assign(new Error(), { detail });
        },
      }), error => {
        assert.ok(error.why.includes(retry));
        assert.ok(error.why.includes(say("home.save_the_kit")));
        const plain = say(key, { notice: expected, retry });
        assert.equal(error.why, say("home.the_kit_is_not_saved_yet_home_says_plain", { plain }));
        return true;
      });
    }
  });

  test(`${language}: only an unusable Profile points to This Home`, async () => {
    elastosWords.set(language);
    const { recoveryImportIncompleteMessage } = await import("./home-recovery-kit.js");
    const message = part => recoveryImportIncompleteMessage({
      schema: "elastos.full-recovery-bundle.import.response/v2",
      people_identity_restore: { status: "incomplete", reason: `the ${part} in this Recovery Kit cannot be used` },
      wallet_restore: { status: "complete" },
    });
    const profile = message("Profile"), contacts = message("contacts");
    assert.ok(profile.includes(say("home.home_cannot_use_the_refused_in_this_kit", { refused: say("home.profile") })));
    assert.ok(contacts.includes(say("home.home_cannot_use_the_refused_in_this_kit", { refused: say("system.contacts_of_a_kit") })));
    assert.ok(profile.endsWith(say("home.reload_this_page_and_sign_in_system_then")));
    assert.ok(contacts.endsWith(say("home.keep_this_kit_reload_this_page_and_sign_in_2")));
  });
}

test("only an uncertain change keeps the warning in front of the locked page", async () => {
  elastosWords.set("de");
  const fields = new Map();
  const field = selector => {
    if (!fields.has(selector)) fields.set(selector, { style: {}, setAttribute() {}, focus() {}, append() {}, reset() {} });
    return fields.get(selector);
  };
  const dialog = {
    dataset: {}, setAttribute() {}, querySelector: field, showModal() {}, remove() {},
  };
  globalThis.document = {
    querySelector: selector => ["#home-passphrase", "#home-desktop"].includes(selector) ? null : field(selector),
    createElement: () => dialog,
  };
  field("#keys-eye svg").cloneNode = () => ({});
  globalThis.addEventListener = () => {};
  const { changeHomePassphrase } = await import("./home-passphrase-change.js");
  const { setHomeAuthorityToken } = await import("./shell-core.js?v=home-wallpaper-20261030b");
  setHomeAuthorityToken("fixture");
  const closed = changeHomePassphrase(async () => "fixture");
  field("#pass-now").value = "previous example";
  field("#pass-new").value = field("#pass-again").value = "another example";
  const submit = async text => {
    globalThis.fetch = async () => new Response(text, { status: 409 });
    field("form").onsubmit({ preventDefault() {} });
    await new Promise(resolve => setImmediate(resolve));
  };
  await submit("Another conflict");
  assert.equal(field("#pass-said").textContent, "Another conflict");
  assert.equal(Object.hasOwn(dialog.dataset, "told"), false);
  const warning = answers["server.home_could_not_finish_changing_the_passphrase"];
  await submit(warning.en);
  assert.equal(Object.hasOwn(dialog.dataset, "told"), true);
  assert.equal(field("#pass-said").textContent, warning.de);
  dialog.onclose();
  await closed;
});
