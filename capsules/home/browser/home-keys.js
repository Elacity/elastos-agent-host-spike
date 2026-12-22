import { createHomeAuthorityCheck, fetchJson, getHomeAuthorityToken } from "./shell-core.js?v=home-wallpaper-20261030b";

// `done` runs once Home took the change. Closing the prompt first calls `closed`.
export async function manageHomeKeys(done, closed = () => {}) {
  const dialog = document.querySelector("#home-keys");
  if (!dialog || dialog.open) return;
  const form = dialog.querySelector("form"), [field, repeat] = form.querySelectorAll("input");
  const info = form.querySelector("p"), button = form.querySelector("button");
  const current = createHomeAuthorityCheck();
  let finished = false;
  const ask = async (action, body) => {
    const response = await fetch("/api/auth/home/" + action, {
      method: body ? "POST" : "GET", body: JSON.stringify(body), cache: "no-store", redirect: "error", signal: AbortSignal.timeout(60000),
      headers: { "content-type": "application/json", "x-elastos-home-token": getHomeAuthorityToken() },
    });
    if (response.ok) return response.json();
    throw Object.assign(new Error(response.status === 403 ? "Sign in with the owner passkey." : await response.text()), { status: response.status });
  };
  const show = (input, visible) => { input.parentElement.hidden = input.disabled = !visible; };
  const render = ({ locked, kek_backend }) => {
    // A new Home gets its first key here. An updated one wraps the key it has.
    const updated = kek_backend === "legacy-plaintext";
    const setup = updated || kek_backend === "none";
    if (!setup && kek_backend !== "passphrase-argon2id") return void (info.textContent = "Home keys are unavailable.");
    show(field, setup || locked);
    show(repeat, setup);
    info.textContent = updated
      ? "Your private files and Wallet are here and stay closed until you set a passphrase. Choose 12 to 128 characters. Home asks for it after each restart and after you lock it. Home cannot reset it."
      : setup
      ? "Choose 12 to 128 characters. Home asks for this passphrase after each restart and after you lock it. Home cannot reset it."
      : locked ? "Home is locked. Private files, Wallet and apps stay closed until you unlock it." : "Locking Home closes Wallet and private files and stops running apps.";
    button.textContent = setup ? "Set passphrase" : locked ? "Unlock Home" : "Lock Home";
    button.disabled = false;
    form.onsubmit = event => {
      event.preventDefault();
      if (setup && field.value !== repeat.value) return void (info.textContent = "The two passphrases differ. Type them again.");
      const key = field.disabled ? {} : { passphrase: field.value };
      field.value = repeat.value = "";
      // Setting the passphrase locks Home. The owner just typed it, so open Home with it.
      void change(setup ? ["wrap-keys", "unlock"] : [locked ? "unlock" : "lock"], key);
    };
    (field.disabled ? button : field).focus();
  };
  const change = async (actions, key) => {
    button.disabled = true;
    try {
      for (const action of actions) {
        if (!current()) return dialog.close();
        await ask(action, key);
      }
      finished = true;
      dialog.close();
      done();
    } catch (error) {
      info.textContent = error.status ? error.message : "Home did not respond. Reopen Home keys to check its state.";
      button.disabled = !error.status || error.status === 403;
    }
  };
  form.querySelector('[type="button"]').onclick = () => dialog.close();
  dialog.onclose = () => {
    form.reset();
    form.onsubmit = null;
    if (!finished) closed();
  };
  show(field, false);
  show(repeat, false);
  button.disabled = true;
  info.textContent = "";
  dialog.showModal();
  try { render(await ask("lock-status")); }
  catch { info.textContent = "Home did not respond. Reopen Home keys to check its state."; }
}

export async function homeKeysClosed() {
  const status = await fetchJson("/api/auth/home/lock-status", { cache: "no-store", signal: AbortSignal.timeout(10_000) });
  return status?.locked === true || status?.kek_backend === "none";
}

// Runtime stores a recovered account under the Home key, so recovery opens Home first.
export async function openHomeKeysForRecovery() {
  if (!await homeKeysClosed()) return;
  await new Promise((resolve, reject) => {
    void manageHomeKeys(resolve, () => reject(new Error("Recovery needs the Home passphrase. Choose your kit again to continue.")));
  });
}
