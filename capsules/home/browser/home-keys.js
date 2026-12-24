import { createHomeAuthorityCheck, fetchJson, getHomeAuthorityToken } from "./shell-core.js?v=home-wallpaper-20261030b";

// `done` runs once Home took the change. Closing the prompt first calls `closed`.
export async function manageHomeKeys(done, closed = () => {}) {
  const dialog = document.querySelector("#home-keys");
  if (!dialog || dialog.open) return;
  const form = dialog.querySelector("form"), [field, repeat, accept] = form.querySelectorAll("input");
  const later = form.querySelector('[type="button"]');
  const info = form.querySelector("p"), button = form.querySelector("button");
  const current = createHomeAuthorityCheck();
  let finished = false;
  const ask = async (action, body) => {
    const response = await fetch("/api/auth/home/" + action, {
      method: body ? "POST" : "GET", body: body && JSON.stringify(body), cache: "no-store", redirect: "error", signal: AbortSignal.timeout(60000),
      headers: { "content-type": "application/json", "x-elastos-home-token": getHomeAuthorityToken() },
    });
    if (response.ok) return response.json();
    throw Object.assign(new Error(response.status === 403 ? "Sign in with the owner passkey." : await response.text()), { status: response.status });
  };
  const show = (input, visible) => { input.parentElement.hidden = input.disabled = !visible; };
  let updated = false, answer = {};
  const render = ({ locked, kek_backend, wallet_closed }) => {
    // A new Home gets its first key here. An updated one wraps the key it has.
    updated = kek_backend === "legacy-plaintext";
    const setup = updated || kek_backend === "none";
    if (!setup && kek_backend !== "passphrase-argon2id") return void (info.textContent = "Home keys are unavailable.");
    show(accept, false);
    show(field, setup || locked);
    show(repeat, setup);
    later.textContent = updated ? "Later" : "Cancel";
    info.textContent = updated
      ? "A Home passphrase protects your private files and Wallet on this device. Home works as before until you set one. Choose 12 to 128 characters. Home cannot reset it, and you cannot change it yet. After a restart or power cut this Home waits until you unlock it. You can do that from another device."
      : setup
      ? "Choose 12 to 128 characters. Home cannot reset it, and you cannot change it yet. After a restart or power cut this Home waits until you unlock it. You can do that from another device."
      : locked ? "Home is locked. Private files, Wallet and apps stay closed until you unlock it." : (wallet_closed ? "Wallet is closed. " + wallet_closed + " " : "") + "Locking Home closes Wallet and private files and stops running apps.";
    button.textContent = setup ? "Set passphrase" : locked ? "Unlock Home" : "Lock Home";
    button.disabled = false;
    form.onsubmit = event => {
      event.preventDefault();
      // Home counts characters, so a keyboard's emoji counts once.
      const length = [...field.value].length;
      if (!field.disabled && (length < 12 || length > 128)) return void (info.textContent = "Use 12 to 128 characters.");
      if (setup && field.value !== repeat.value) return void (info.textContent = "The two passphrases differ. Type them again.");
      const key = field.disabled ? {} : { passphrase: field.value };
      field.value = repeat.value = "";
      // Setting the passphrase locks Home. The owner just typed it, so open Home with it.
      void change(setup ? ["wrap-keys", "unlock"] : [locked ? "unlock" : "lock"], key);
    };
    (field.disabled ? button : field).focus();
  };
  const finish = () => { dialog.close(); done(); };
  const change = async (actions, key) => {
    button.disabled = true;
    try {
      let result = null;
      for (const action of actions) {
        if (!current()) return dialog.close();
        result = await ask(action, action === "wrap-keys" && accept.checked ? { ...key, ...answer } : key);
      }
      finished = true;
      if (!result?.wallet_closed) return finish();
      // Home opened without its wallet, so it says so before it goes on.
      show(field, false);
      show(repeat, false);
      show(accept, false);
      info.textContent = "Home is open, but Wallet is closed. " + result.wallet_closed;
      button.textContent = "Continue";
      button.disabled = false;
      form.onsubmit = event => { event.preventDefault(); finish(); };
    } catch (error) {
      if (error.status !== 428) {
        // Part of the change can be done, so show what Home needs next.
        const status = error.status && error.status !== 403 ? await ask("lock-status").catch(() => null) : null;
        if (status) render(status);
        info.textContent = error.status ? error.message : "Home did not respond. Reopen Home keys to check its state.";
        button.disabled = !status;
        return;
      }
      info.textContent = error.message;
      button.disabled = false;
      const made = error.message.startsWith("Check that these people");
      answer = made ? { recovery_kit_saved: true } : { without_recovery_kit: true };
      accept.nextSibling.textContent = made ? " Everybody named here has their Recovery Kit file" : " I go on without a Recovery Kit for them";
      // Home keeps what the owner typed until they answer about the kit.
      show(field, false);
      show(repeat, false);
      show(accept, true);
      form.onsubmit = event => { event.preventDefault(); void change(actions, key); };
    }
  };
  later.onclick = () => dialog.close();
  dialog.onclose = () => {
    form.reset();
    form.onsubmit = null;
    // Inbox reminds the owner once a week from here.
    if (!finished && updated && current()) ask("later", {}).catch(() => {});
    if (!finished) closed();
  };
  show(field, false);
  show(repeat, false);
  show(accept, false);
  button.disabled = true;
  info.textContent = "";
  dialog.showModal();
  try { render(await ask("lock-status")); }
  catch (error) {
    // Home says what is wrong, for example which key file is missing.
    info.textContent = error?.status ? error.message : "Home did not respond. Reopen Home keys to check its state.";
  }
}

export async function homeKeysClosed() {
  const status = await fetchJson("/api/auth/home/lock-status", { cache: "no-store", signal: AbortSignal.timeout(10_000) });
  return status?.locked === true || status?.kek_backend === "none";
}

// An updated Home asks once. After "Later", Inbox reminds the owner.
export async function homeKeysWanted() {
  const status = await fetchJson("/api/auth/home/lock-status", { cache: "no-store", signal: AbortSignal.timeout(10_000) });
  return status?.locked === true || status?.kek_backend === "none"
    || (status?.kek_backend === "legacy-plaintext" && status.later !== true);
}

// Runtime stores a recovered account under the Home key, so recovery opens Home first.
export async function openHomeKeysForRecovery() {
  if (!await homeKeysClosed()) return;
  await new Promise((resolve, reject) => {
    void manageHomeKeys(resolve, () => reject(new Error("Recovery needs the Home passphrase. Choose your kit again to continue.")));
  });
}
