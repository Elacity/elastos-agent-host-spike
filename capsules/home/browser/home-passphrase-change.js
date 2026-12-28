// Another passphrase for this Home. System > Security has the button, and the
// passphrases are typed here, on Home's own page, where no app can read them.
import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { createHomeAuthorityCheck, getHomeAuthorityToken } from "./shell-core.js?v=home-wallpaper-20261030b";

// Home checks these again. They say what the fingerprint, face or PIN confirms.
const OPERATION = "home.passphrase.change", REQUEST = {};

const SHEET = `<form method="dialog">
  <h1 id="pass-title" tabindex="-1">Change the passphrase</h1>
  <p id="pass-why">It opens this Home after a restart or a lock, for every owner.</p>
  <div class="keys-part">
    <label for="pass-now">Passphrase you have now</label>
    <div class="keys-field"><input id="pass-now" type="password" required /><button id="pass-eye" type="button" aria-label="Show the passphrases" aria-pressed="false"></button></div>
  </div>
  <p id="pass-lost" hidden>Forgotten? Home cannot change it without the old one. While Home is open, save a new Recovery Kit and download your files.</p>
  <div class="keys-part">
    <label for="pass-new">New passphrase</label>
    <div class="keys-field"><input id="pass-new" type="password" required aria-describedby="pass-count pass-note" /></div>
    <p id="pass-count" aria-live="polite"></p>
  </div>
  <div class="keys-part">
    <label for="pass-again">New passphrase again</label>
    <div class="keys-field"><input id="pass-again" type="password" required /></div>
  </div>
  <p id="pass-note">Write the new one down now. Nobody can reset it.</p>
  <p id="pass-said" role="status"></p>
  <button class="home-prompt-button">Change the passphrase</button>
  <button id="pass-close" type="button" class="home-prompt-button home-prompt-button-secondary">Cancel</button>
</form>`;

// Home counts characters, so "ạ" is one letter on every keyboard.
const composed = (value) => value.normalize("NFC");
const letters = (value) => [...composed(value)].length;

function count(value) {
  const typed = letters(value), missing = 12 - typed;
  return !typed ? "12 letters or more" : missing > 0 ? `${missing} more letter${missing === 1 ? "" : "s"}`
    : typed > 128 ? "128 letters at most" : "Long enough";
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
  const said = part("#pass-said"), go = part("form > button:not([type])"), close = part("#pass-close"), eye = part("#pass-eye");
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
  const busy = (on) => { for (const field of [now, next, again]) field.readOnly = on; go.disabled = on; };
  const stay = (words, field) => { said.textContent = words; field?.focus(); };
  const finish = (note) => {
    form.reset();
    part("#pass-title").textContent = "Your new passphrase is set";
    part("#pass-why").textContent = `${note ? `${elastosSheet.clean(note)} ` : ""}From now on it opens this Home, and the old one does not.`;
    for (const node of dialog.querySelectorAll(".keys-part, #pass-lost, #pass-note")) node.hidden = true;
    for (const words of [
      "A Recovery Kit that you saved before still works, with its own password. You do not need a new one.",
      "Everybody stays signed in. Tell the other owners the new passphrase before this Home is locked or restarted.",
      "Copies of Home’s folder from before still open with the old passphrase. Delete those that you do not need.",
    ]) said.before(Object.assign(document.createElement("p"), { textContent: words }));
    said.textContent = "";
    go.hidden = true;
    close.textContent = "Done";
    close.disabled = false;
    part("#pass-title").focus();
  };
  // One confirmation is good for the next try too, until Home has used it.
  let sending = false, yes = null;
  const send = async () => {
    const token = getHomeAuthorityToken();
    if (yes?.token !== token) yes = null;
    if (!yes) {
      said.textContent = "Your fingerprint, face or PIN confirms it.";
      yes = { token, proof: await confirm(token, OPERATION, REQUEST, { signal: shown.signal }) };
      if (!shown.live()) return;
    }
    said.textContent = "One moment.";
    sending = close.disabled = true;
    // If the change locks Home, the page stays until the answer is read (home-shell-host.js).
    dialog.dataset.told = "";
    const response = await fetch("/api/auth/home/change-passphrase", {
      method: "POST", cache: "no-store", redirect: "error", signal: AbortSignal.timeout(120_000),
      headers: { "content-type": "application/json", "x-elastos-home-token": token },
      body: JSON.stringify({ passphrase: now.value, new_passphrase: next.value, step_up_token: yes.proof }),
    }).then(async (answer) => ({ status: answer.status, text: await answer.text() }), () => ({ status: 0, text: "" }));
    if (!shown.live()) return;
    const { status, text } = response;
    if (![401, 409, 422, 429].includes(status)) yes = null;
    if (status === 200) return finish(JSON.parse(text).note);
    if (status && !/locked itself/.test(text)) delete dialog.dataset.told;
    if (!status) return stay("Home did not answer, so it may have the old passphrase or the new one. When it asks next, try the new one first and then the old one.");
    if (status === 403) return stay("Only an owner who signed in with a fingerprint, face or PIN can change it.");
    part("#pass-lost").hidden = status !== 401;
    stay(elastosSheet.clean(text), status === 401 ? now : null);
  };
  form.onsubmit = (event) => {
    event.preventDefault();
    if (go.disabled || !current()) return;
    if (letters(next.value) < 12 || letters(next.value) > 128) return stay("The new passphrase needs 12 to 128 letters.", next);
    if (!again.disabled && composed(next.value) !== composed(again.value)) return stay("The two new passphrases differ. Type them again.", again);
    if (composed(now.value) === composed(next.value)) return stay("The new passphrase is the one you have now. Choose another one.", next);
    busy(true);
    // A confirmation that did not come has words for a person.
    void send().catch((error) => {
      if (shown.live()) stay(["NotAllowedError", "AbortError"].includes(error?.name) ? error.message : "Home could not ask you to confirm. Try again.");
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
