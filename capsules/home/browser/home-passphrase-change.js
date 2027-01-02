// Another passphrase for this Home. System > Security and Home keys have the
// button, and the passphrases are typed here, on Home's own page, where no app
// can read them.
import "./home-passphrase-change-words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { createHomeAuthorityCheck, getHomeAuthorityToken } from "./shell-core.js?v=home-wallpaper-20261030b";

// Home checks these again. They say what the fingerprint, face or PIN confirms.
const OPERATION = "home.passphrase.change", REQUEST = {};
// The same for an owner who no longer knows the passphrase. Home is open for
// it, so its keys are there.
const REPLACE = "home.passphrase.replace", REPLACE_REQUEST = { schema: "elastos.home.passphrase.replace.intent/v1" };

const SHEET = `<form method="dialog">
  <h1 id="pass-title" tabindex="-1">${say("home.change_the_passphrase")}</h1>
  <p id="pass-why">${say("home.it_opens_this_home_after_a_restart_or_a_lock")}</p>
  <div class="keys-part">
    <label for="pass-now">${say("home.passphrase_you_have_now")}</label>
    <div class="keys-field"><input id="pass-now" type="password" required /><button id="pass-eye" type="button" aria-label="${say("home.show_the_passphrases")}" aria-pressed="false"></button></div>
  </div>
  <div class="keys-part">
    <label for="pass-new">${say("home.new_passphrase")}</label>
    <div class="keys-field"><input id="pass-new" type="password" required aria-describedby="pass-count pass-note" /></div>
    <p id="pass-count" aria-live="polite"></p>
  </div>
  <div class="keys-part">
    <label for="pass-again">${say("home.new_passphrase_again")}</label>
    <div class="keys-field"><input id="pass-again" type="password" required /></div>
  </div>
  <button id="pass-lost" class="keys-quiet" type="button">${say("home.i_forgot_the_passphrase")}</button>
  <p id="pass-note">${say("home.write_the_new_one_down_now_nobody_can_reset")}</p>
  <p id="pass-said" role="status"></p>
  <button class="home-prompt-button">${say("home.change_the_passphrase")}</button>
  <button id="pass-close" type="button" class="home-prompt-button home-prompt-button-secondary">${say("home.cancel")}</button>
</form>`;

// Home counts characters, so "ạ" is one letter on every keyboard.
const composed = (value) => value.normalize("NFC");
const letters = (value) => [...composed(value)].length;

function count(value) {
  const typed = letters(value), missing = 12 - typed;
  return !typed ? say("home.12_letters_or_more") : missing > 0 ? say("home.missing_more_letters", { missing })
    : typed > 128 ? say("home.128_letters_at_most") : say("home.long_enough");
}

// Ends when the sheet closes. `confirm` asks for the fingerprint, face or PIN.
export function changeHomePassphrase(confirm) {
  if (document.querySelector("#home-passphrase")) return Promise.resolve();
  const dialog = document.createElement("dialog");
  dialog.id = "home-passphrase";
  dialog.className = "home-prompt-card";
  dialog.setAttribute("aria-labelledby", "pass-title");
  dialog.setAttribute("aria-describedby", "pass-why");
  dialog.innerHTML = SHEET;
  const part = (id) => dialog.querySelector(id);
  const form = part("form"), now = part("#pass-now"), next = part("#pass-new"), again = part("#pass-again");
  const said = part("#pass-said"), go = part("form>button:not([type])"), close = part("#pass-close"), eye = part("#pass-eye"), lost = part("#pass-lost");
  const work = elastosSheet.run(() => dialog.close());
  const shown = work.begin(), current = createHomeAuthorityCheck(), leave = new AbortController();
  for (const field of [now, next, again]) {
    Object.assign(field, { autocomplete: "off", autocapitalize: "none", spellcheck: false });
    field.setAttribute("autocorrect", "off");
    // What Home said was about the words from before.
    field.oninput = () => { said.textContent = ""; part("#pass-count").textContent = count(next.value); };
  }
  // What Home answers stands out from its explanations.
  said.style.cssText = "color:var(--brand-strong);font-weight:600";
  part("#pass-title").style.outline = "none";
  eye.append(document.querySelector("#keys-eye svg").cloneNode(true));
  // Whoever sees what they type types it once.
  eye.onclick = () => {
    const seen = eye.getAttribute("aria-pressed") === "false";
    eye.setAttribute("aria-pressed", String(seen));
    now.type = next.type = seen ? "text" : "password";
    again.disabled = part(".keys-part:has(#pass-again)").hidden = seen;
    if (seen) again.value = "";
  };
  // What is sent is what stands there.
  const busy = (on) => { for (const field of [now, next, again]) field.readOnly = on; go.disabled = lost.disabled = on; };
  const stay = (words, field) => { said.textContent = words; field?.focus(); };
  const finish = ({ note, locked }) => {
    form.reset();
    part("#pass-title").textContent = say("home.your_new_passphrase_is_set");
    part("#pass-why").textContent = say("home.value_from_now_on_it_opens_this_home_and_the", { value: note ? `${say.again(elastosSheet.clean(note))} ` : "" });
    for (const node of dialog.querySelectorAll(".keys-part, #pass-lost, #pass-note")) node.hidden = true;
    for (const words of [
      say("home.a_recovery_kit_that_you_saved_before_still"),
      // A Home that locked itself is open for nobody until the new one is typed.
      locked === true ? say("home.tell_the_other_owners_the_new_passphrase_now") : say("home.everybody_stays_signed_in_tell_the_other"),
      say("home.copies_of_homes_folder_from_before_still_open"),
    ]) said.before(Object.assign(document.createElement("p"), { textContent: words }));
    said.textContent = "";
    go.hidden = true;
    close.textContent = say("home.done");
    close.disabled = false;
    part("#pass-title").focus();
  };
  // One confirmation is good for the next try too, until Home has used it.
  let sending = false, yes = null, forgotten = false;
  // The old one is asked no more. The fingerprint, face or PIN stands for it.
  lost.onclick = () => {
    forgotten = true;
    yes = null;
    now.value = said.textContent = "";
    now.disabled = part(".keys-part:has(#pass-now)").hidden = lost.hidden = true;
    part("#pass-why").textContent = say("home.home_is_open_so_your_fingerprint_face_or_pin");
    part(".keys-part:has(#pass-new) .keys-field").append(eye);
    next.focus();
  };
  const send = async () => {
    const token = getHomeAuthorityToken();
    if (yes?.token !== token) yes = null;
    if (!yes) {
      said.textContent = say("home.your_fingerprint_face_or_pin_confirms_it");
      yes = { token, proof: await confirm(token, forgotten ? REPLACE : OPERATION, forgotten ? REPLACE_REQUEST : REQUEST, { signal: shown.signal }) };
      if (!shown.live()) return;
    }
    said.textContent = say("home.one_moment");
    sending = close.disabled = true;
    // If the change locks Home, the page stays until the answer is read (home-shell-host.js).
    dialog.dataset.told = "";
    const response = await fetch("/api/auth/home/change-passphrase", {
      method: "POST", cache: "no-store", redirect: "error", signal: AbortSignal.timeout(120_000),
      headers: { "content-type": "application/json", "x-elastos-home-token": token },
      body: JSON.stringify({ ...(forgotten ? {} : { passphrase: now.value }), new_passphrase: next.value, step_up_token: yes.proof }),
    }).then(async (answer) => ({ status: answer.status, text: await answer.text() }), () => ({ status: 0, text: "" }));
    if (!shown.live()) return;
    const { status, text } = response;
    if (![401, 409, 422, 429].includes(status)) yes = null;
    if (status === 200) return finish(JSON.parse(text));
    // Nobody knows which passphrase opens Home now. It locked itself, and what to
    // try first stays here until it is read.
    if (status && !/^Home could not finish changing the passphrase\b/.test(text)) delete dialog.dataset.told;
    if (!status) return stay(say("home.home_did_not_answer_so_it_may_have_the_old"));
    if (status === 403) return stay(say("home.only_an_owner_who_signed_in_with_a"));
    stay(say.again(elastosSheet.clean(text)), status === 401 ? now : null);
  };
  form.onsubmit = (event) => {
    event.preventDefault();
    if (go.disabled || !current()) return;
    if (letters(next.value) < 12 || letters(next.value) > 128) return stay(say("home.the_new_passphrase_needs_12_to_128_letters"), next);
    if (!again.disabled && composed(next.value) !== composed(again.value)) return stay(say("home.the_two_new_passphrases_differ_type_them"), again);
    if (!forgotten && composed(now.value) === composed(next.value)) return stay(say("home.the_new_passphrase_is_the_one_you_have_now"), next);
    busy(true);
    // A confirmation that did not come has words for a person.
    void send().catch((error) => {
      if (shown.live()) stay(["NotAllowedError", "AbortError"].includes(error?.name) ? error.message : say("home.home_could_not_ask_you_to_confirm_try_again"));
    }).finally(() => {
      busy(false);
      sending = close.disabled = false;
      // A button that waits loses the keyboard.
      if (dialog.open && !dialog.contains(document.activeElement)) go.focus();
    });
  };
  close.onclick = () => dialog.close();
  dialog.oncancel = (event) => { if (sending) event.preventDefault(); };
  addEventListener("keydown", (event) => { if (sending && event.key === "Escape") event.preventDefault(); }, { signal: leave.signal });
  // What somebody typed is nowhere but in its field, and goes with the page.
  addEventListener("pagehide", () => form.reset(), { signal: leave.signal });
  part("#pass-count").textContent = count("");
  document.querySelector(".home-host-shell").append(dialog);
  dialog.showModal();
  now.focus();
  return new Promise((closed) => {
    dialog.onclose = () => {
      // A phone's way back can close a sheet whatever it answers. Home's answer is still to come.
      if (sending && shown.live()) return dialog.showModal();
      work.end();
      leave.abort();
      form.reset();
      dialog.remove();
      closed();
    };
  });
}
