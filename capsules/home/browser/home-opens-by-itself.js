// Whether this Home opens by itself after a restart. System > Security has the
// button. The passphrase is typed here, on Home's own page, where no app reads it.
import "./home-opens-by-itself-words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { createHomeAuthorityCheck, getHomeAuthorityToken } from "./shell-core.js?v=home-wallpaper-20261030b";

// Home checks these again. They say what the fingerprint, face or PIN confirms.
const OPERATION = "home.opens-by-itself.on", REQUEST = {};

const SHEET = `<form method="dialog">
  <h1 id="itself-title" tabindex="-1"></h1>
  <p id="itself-why"></p>
  <p id="itself-risk"></p>
  <p id="itself-lock"></p>
  <div class="keys-part">
    <label for="itself-phrase">${say("home.home_passphrase")}</label>
    <div class="keys-field"><input id="itself-phrase" type="password" required /><button id="itself-eye" type="button" aria-label="${say("home.show_the_passphrase")}" aria-pressed="false"></button></div>
  </div>
  <p id="itself-said" role="status"></p>
  <button id="itself-go" class="home-prompt-button"></button>
  <button id="itself-close" type="button" class="home-prompt-button home-prompt-button-secondary">${say("home.cancel")}</button>
</form>`;

const OFF = {
  title: say("home.open_by_itself_after_a_restart"),
  why: say("home.this_is_for_a_computer_that_runs_without"),
  risk: say("home.whoever_has_this_computer_its_disk_or_a_full"),
  lock: say("home.home_also_stays_open_when_you_sign_out_lock"),
  go: say("home.let_home_open_by_itself"),
};
const ON = {
  title: say("home.this_home_opens_by_itself"),
  why: say("home.after_a_restart_it_opens_without_your"),
  risk: "",
  lock: say("home.when_you_turn_this_off_home_waits_for_your"),
  go: say("home.turn_it_off"),
};

// Ends when the sheet closes. `confirm` asks for the fingerprint, face or PIN,
// and `on` is what Home says at this moment.
export function chooseHomeOpening(confirm, on) {
  if (document.querySelector("#home-opens-itself")) return Promise.resolve();
  const dialog = document.createElement("dialog");
  dialog.id = "home-opens-itself";
  dialog.className = "home-prompt-card";
  dialog.setAttribute("aria-labelledby", "itself-title");
  dialog.setAttribute("aria-describedby", "itself-why itself-risk itself-lock");
  dialog.innerHTML = SHEET;
  const part = (id) => dialog.querySelector(id);
  const form = part("form"), title = part("#itself-title"), field = part("#itself-phrase"), said = part("#itself-said");
  const go = part("#itself-go"), close = part("#itself-close"), eye = part("#itself-eye");
  const work = elastosSheet.run(() => dialog.close());
  const shown = work.begin(), current = createHomeAuthorityCheck(), leave = new AbortController();
  const words = on ? ON : OFF;
  title.textContent = words.title;
  for (const name of ["why", "risk", "lock"]) part(`#itself-${name}`).textContent = words[name];
  go.textContent = words.go;
  title.style.outline = "none";
  said.style.cssText = "color:var(--brand-strong);font-weight:600";
  part("#itself-risk").style.color = "var(--text)";
  part(".keys-part").hidden = field.disabled = on;
  Object.assign(field, { autocomplete: "off", autocapitalize: "none", spellcheck: false });
  field.setAttribute("autocorrect", "off");
  // What Home said was about the words from before.
  field.oninput = () => { said.textContent = ""; };
  eye.append(document.querySelector("#keys-eye svg").cloneNode(true));
  eye.onclick = () => {
    const seen = eye.getAttribute("aria-pressed") === "false";
    eye.setAttribute("aria-pressed", String(seen));
    field.type = seen ? "text" : "password";
  };
  const post = (action, body) => fetch(`/api/auth/home/${action}`, {
    method: "POST", cache: "no-store", redirect: "error", signal: AbortSignal.timeout(120_000),
    headers: { "content-type": "application/json", "x-elastos-home-token": getHomeAuthorityToken() },
    body: JSON.stringify(body),
  }).then(async (answer) => ({ status: answer.status, text: await answer.text() }), () => ({ status: 0, text: "" }));
  const finish = () => {
    form.reset();
    title.textContent = on ? say("home.home_waits_for_your_passphrase_again") : say("home.home_opens_by_itself_now");
    part("#itself-why").textContent = on ? say("home.after_a_restart_it_stays_locked_until_an")
      : say("home.after_a_restart_it_opens_without_your_2");
    for (const node of dialog.querySelectorAll(".keys-part, #itself-risk, #itself-lock")) node.hidden = true;
    said.textContent = "";
    go.hidden = true;
    close.textContent = say("home.done");
    title.focus();
  };
  // One confirmation is good for the next try too, until Home has used it.
  let sending = false, yes = null;
  const send = async () => {
    const token = getHomeAuthorityToken();
    if (yes?.token !== token) yes = null;
    if (!on && !yes) {
      said.textContent = say("home.your_fingerprint_face_or_pin_confirms_it");
      yes = { token, proof: await confirm(token, OPERATION, REQUEST, { signal: shown.signal }) };
      if (!shown.live()) return;
    }
    said.textContent = say("home.one_moment");
    sending = close.disabled = true;
    const { status, text } = on ? await post("stay-locked", {})
      : await post("open-by-itself", { passphrase: field.value, step_up_token: yes.proof });
    if (!shown.live()) return;
    if (![401, 422, 429, 503].includes(status)) yes = null;
    if (status === 200) return finish();
    // Nobody knows then what Home did, so the page does not guess.
    if (!status) said.textContent = say("home.home_gave_no_answer_close_this_and_look_in");
    else if (status === 403) said.textContent = say("home.only_an_owner_who_signed_in_with_a");
    else if (status === 401) said.textContent = say("home.that_is_not_your_passphrase_nothing_was");
    else said.textContent = elastosSheet.clean(text);
    if (status === 401) field.focus();
  };
  form.onsubmit = (event) => {
    event.preventDefault();
    if (go.disabled || !current()) return;
    field.readOnly = go.disabled = true;
    // A confirmation that did not come has words for a person.
    void send().catch((error) => {
      if (shown.live()) said.textContent = ["NotAllowedError", "AbortError"].includes(error?.name) ? error.message : say("home.home_could_not_ask_you_to_confirm_try_again");
    }).finally(() => {
      field.readOnly = go.disabled = false;
      sending = close.disabled = false;
      // A button that waits loses the keyboard.
      if (dialog.open && !dialog.contains(document.activeElement)) (go.hidden ? close : go).focus();
    });
  };
  close.onclick = () => dialog.close();
  dialog.oncancel = (event) => { if (sending) event.preventDefault(); };
  addEventListener("keydown", (event) => { if (sending && event.key === "Escape") event.preventDefault(); }, { signal: leave.signal });
  // What somebody typed is nowhere but in its field, and goes with the page.
  addEventListener("pagehide", () => form.reset(), { signal: leave.signal });
  document.querySelector(".home-host-shell").append(dialog);
  dialog.showModal();
  // The words come first. A choice like this one is not made in passing.
  title.focus();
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
