import "./words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { createHomeAuthorityCheck, getHomeAuthorityToken } from "./shell-core.js?v=home-wallpaper-20261030b";

const STORE = "/api/auth/home/key-store";

async function ask(path, body) {
  const response = await fetch(path, {
    method: "POST", body: JSON.stringify(body), cache: "no-store", redirect: "error", signal: AbortSignal.timeout(120000),
    headers: { "content-type": "application/json", "x-elastos-home-token": getHomeAuthorityToken() },
  });
  if (response.ok) return response.json();
  throw Object.assign(new Error(response.status === 403 ? say.english("home.sign_in_with_the_owner_passkey") : await response.text()), { status: response.status });
}

// What a person reads when Home refused, or when it did not answer at all.
export function why(error) {
  return error?.status ? say.again(elastosSheet.clean(error.message)) : say("home.home_did_not_respond_reopen_home_keys_to");
}

const usable = store => store && typeof store.name === "string" && typeof store.place === "string" && (store.on === true || store.offered === true) ? store : null;

// The key store of the computer that runs Home, or null when there is none.
export async function readKeyStore() {
  try { return usable(await ask(STORE, {})); } catch { return null; }
}
export const openWithKeyStore = () => ask(STORE + "/unlock", {});
export const turnKeyStoreOn = async passphrase => usable(await ask(STORE + "/turn-on", { passphrase }));

// One sheet for the two changes of an open Home: the store on and the store
// off. `back` opens Home keys again. Another passphrase has a sheet of its own
// (home-passphrase-change.js).
export function chooseHomeKeys(kind, store, back) {
  const dialog = document.querySelector("#home-key-choice");
  if (!dialog || dialog.open) return;
  const form = dialog.querySelector("form"), title = dialog.querySelector("h1");
  const present = form.querySelector("input");
  const [copy, status] = form.querySelectorAll("p");
  const [go, cancel] = form.querySelectorAll("button");
  const current = createHomeAuthorityCheck();
  const show = (node, visible) => {
    const box = node.parentElement.matches("label") ? node.parentElement : node;
    box.hidden = node.disabled = !visible;
  };
  let busy = false;
  const words = {
    on: [say("home.use_the_name", { name: store?.name }), say("home.turn_on"),
      say("home.home_keeps_its_key_in_place_too_after_you", { place: store?.place })],
    off: [say("home.stop_using_the_name", { name: store?.name }), say("home.turn_off"),
      say("home.from_now_on_only_your_passphrase_opens_home")],
  }[kind];
  const render = () => {
    title.textContent = words[0];
    go.textContent = words[1];
    copy.textContent = words[2];
    show(go, true);
    show(present, true);
    cancel.textContent = say("home.back");
    present.focus();
  };
  const finish = (text, note) => {
    title.textContent = text;
    copy.textContent = note || "";
    status.textContent = "";
    for (const node of [present, go]) show(node, false);
    cancel.textContent = say("home.done");
    cancel.disabled = false;
    cancel.focus();
  };
  const change = async () => {
    const passphrase = present.value;
    present.value = "";
    const state = await ask(`${STORE}/turn-${kind}`, { passphrase });
    return kind === "on"
      ? finish(say("home.the_name_opens_this_home", { name: store.name }), say("home.the_next_time_you_sign_in_to_a_locked_home_it"))
      : finish(say("home.the_name_no_longer_opens_this_home", { name: store.name }), state.left_behind || say("home.only_your_passphrase_opens_it"));
  };
  form.onsubmit = event => {
    event.preventDefault();
    if (busy || !current()) return;
    // The passphrase that is there may be kept with every mark on its own.
    const kept = [present.value, present.value.normalize("NFC"), present.value.normalize("NFD")].map(form => [...form].length);
    if (!kept.some(length => length >= 12 && length <= 128)) return void (status.textContent = say("home.use_12_to_128_characters"));
    busy = go.disabled = cancel.disabled = true;
    status.textContent = say("home.one_moment");
    change().catch(error => {
      status.textContent = why(error);
      go.disabled = cancel.disabled = false;
      render();
    }).finally(() => { busy = false; });
  };
  cancel.onclick = () => { dialog.close(); if (current()) back(); };
  dialog.oncancel = event => { if (busy) event.preventDefault(); };
  dialog.onclose = () => { form.reset(); form.onsubmit = null; };
  status.textContent = "";
  go.disabled = cancel.disabled = false;
  dialog.showModal();
  render();
}
