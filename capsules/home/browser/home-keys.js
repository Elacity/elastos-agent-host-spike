import "./words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { lateFile } from "./home-later-part.js";
import { createHomeAuthorityCheck, fetchJson, getHomeAuthorityToken } from "./shell-core.js?v=home-wallpaper-20261030b";

// Ends on Escape, Cancel, a person switch and a lock. The next person can open the same
// sheet, so a later answer writes nothing there.
const work = elastosSheet.run(() => {
  const dialog = document.querySelector("#home-keys");
  if (dialog?.open) dialog.close();
});

// The key store and the change of the passphrase. The first picture does not need them.
const keyChoice = lateFile((_, alone) => import(`./home-key-choice.js${alone}`));
const passphraseWords = lateFile((_, alone) => import(`./home-passphrase-words.js${alone}`));

// Home counts characters, so an emoji counts once, and so does "ạ", which
// some keyboards write as two.
const composed = value => value.normalize("NFC");
const letters = value => [...composed(value)].length;
const fits = text => [...text].length >= 12 && [...text].length <= 128;

// The rule about the length, before a mistake and not after it. Home checks it again.
function countLetters(count, value) {
  const typed = letters(value), missing = 12 - typed;
  const [bold, plain] = count.querySelectorAll("#keys-letters > *");
  bold.textContent = !typed ? say("home.12_letters_or_more") : missing > 0 ? say("home.missing_more_letters", { missing })
    : typed > 128 ? say("home.128_letters_at_most") : say("home.long_enough");
  plain.textContent = typed && missing > 0 ? say("home.typed_of_12", { typed }) : "";
  count.querySelector("i").style.width = `${Math.min(typed / 12, 1) * 100}%`;
  return missing <= 0 && typed <= 128;
}

// Setting the passphrase locks Home for a moment. Loading the page again then
// would cut off the unlock, and the owner would have to type it again.
let changes = 0, turns = 0, locksHere = false;
export const homeKeysChanging = () => changes > 0;

// Home names another number after each lock, so a page that was away learns also of one that is over.
let sinceLock, onLock;
export const onHomeLock = act => { onLock = act; };
// This page knows of that lock already.
export const homeLockKnown = () => { sinceLock = undefined; };
function heard(status, turn = turns) {
  // The lock that a change of this page asks for is a part of it. Any other one counts.
  if (status?.since_lock === undefined || turn !== turns) return status;
  if (sinceLock !== undefined && sinceLock !== status.since_lock && !locksHere) onLock?.();
  sinceLock = status.since_lock;
  return status;
}

// Another window set the passphrase first. This tab says so until its person goes on, if it can.
const second = () => history.state?.second || "";
const cameSecond = text => {
  try { if (text || second()) history.replaceState({ ...history.state, second: text }, ""); } catch {}
};

const LOCKED_LOOK_MS = 10_000;

// `done` runs once Home took the change, or is open again. Closing the prompt
// first calls `closed`. A guest cannot unlock Home, so they read whom to ask.
// A new Home saves its Recovery Kit with the same button: `saveKit` asks for the
// passkey and hands out the file. With `face` a locked Home asks on the sign-in
// picture. Whoever types there before they are signed in is signed in first by
// the arrow, and the question goes on. `signIn` starts again, for the key store.
let signedInOnFace = null;
const SILENT = say("home.home_did_not_respond_reopen_home_keys_to");

export async function manageHomeKeys(done, closed, helpers = {}) {
  const { saveKit = null, face = null, changePassphrase, signIn, stays } = helpers;
  let { role = "" } = helpers;
  const dialog = document.querySelector("#home-keys");
  if (!dialog) return;
  if (dialog.open) {
    if (face?.signedIn) signedInOnFace?.(role);
    return;
  }
  // A browser can tell of a closing late, when the next question is open.
  dialog.onclose?.();
  document.querySelector(face ? "#home-unlock-keys" : ".home-host-shell").append(dialog);
  dialog.classList.toggle("keys-face", Boolean(face));
  const part = id => dialog.querySelector(id);
  const form = part("form"), field = part("#keys-phrase"), repeat = part("#keys-again"), accept = part("#keys-accept"), keep = part("#keys-keep");
  const later = part("#keys-later"), eye = part("#keys-eye"), count = part("#keys-count");
  const ready = part("#keys-ready"), written = part("#keys-written"), proof = part("#keys-proof"), right = part("#keys-right"), swap = part("#keys-swap");
  const info = part("#keys-said"), button = part("form > button:not([type])");
  const [storeButton, changeButton] = dialog.querySelectorAll(".home-keys-more button"), note = dialog.querySelector(".home-keys-more p");
  let current = createHomeAuthorityCheck();
  const shown = work.begin();
  const reason = part("#keys-reason"), forgot = part("#keys-forgot"), lost = part("#keys-lost");
  const kit = part("#keys-kit"), kitPassword = part("#keys-kit-password"), lockKit = part("#keys-lock-kit");
  // What the page tells the person after it has loaded again.
  let finished = false, ended = false, opened = false, kitSaved = false, elsewhere = false;
  const ask = async (action, body) => {
    const turn = turns;
    const response = await fetch("/api/auth/home/" + action, {
      method: body ? "POST" : "GET", body: body && JSON.stringify(body), cache: "no-store", redirect: "error", signal: AbortSignal.timeout(120000),
      headers: { "content-type": "application/json", "x-elastos-home-token": getHomeAuthorityToken() },
    });
    if (response.ok) return heard(await response.json(), turn);
    throw Object.assign(new Error(response.status === 403 ? say.english("home.sign_in_with_the_owner_passkey") : await response.text()), { status: response.status });
  };
  const show = (input, visible) => { (input.closest(".keys-part") || input.parentElement).hidden = input.disabled = !visible; };
  let updated = false, setup = false, answer = {};
  let state = {}, store = null, busy = false, keeps = false, moved = false;
  // The arrow was pressed before anybody was signed in.
  let waits = false, signedIn = !face || face.signedIn;
  // The prompt stands here until Home is open, whoever unlocks it.
  let shut = false, looking = false, answered = null, toldLocked = "";
  const guest = () => shut && signedIn && role === "guest";
  const why = part("#keys-why"), whySetup = why.textContent;
  // The passphrase that Home offers. Empty while the owner writes their own.
  let offered = "", made = "", own = false;
  // Whoever sees what they type types it once. Typed blind, it is typed twice.
  const look = visible => {
    field.type = visible ? "text" : "password";
    ready.textContent = visible ? offered : "•".repeat(offered.length);
    eye.setAttribute("aria-pressed", String(visible));
    show(repeat, setup && !offered && !visible);
    if (visible) repeat.value = "";
  };
  // The likely reason for a wrong passphrase. Home never says how close it was.
  let wrong = false, capsLock = false;
  const explain = () => {
    reason.hidden = setup || field.disabled || !(wrong || capsLock);
    reason.textContent = reason.hidden ? "" : capsLock ? say("home.caps_lock_is_on") : say("home.big_and_small_letters_count");
  };
  const notIt = () => {
    wrong = true;
    if (face) why.hidden = true;
    info.textContent = say("home.that_is_not_your_passphrase_look_at_what_you");
    explain();
    field.focus();
  };
  field.onkeydown = field.onkeyup = event => {
    capsLock = event.getModifierState?.("CapsLock") === true;
    explain();
  };
  forgot.onclick = () => {
    lost.hidden = !lost.hidden;
    forgot.setAttribute("aria-expanded", String(!lost.hidden));
  };
  eye.onclick = () => { look(eye.getAttribute("aria-pressed") === "false"); if (!offered) field.focus(); };
  // One word from the paper shows that the passphrase is on it.
  const wrote = () => proof.value.trim().toLowerCase() === offered.split("-").at(-1);
  const enough = () => {
    right.textContent = offered && wrote() ? say("home.right") : "";
    if (offered && wrote()) info.textContent = "";
    button.disabled = offered ? !wrote() : !countLetters(count, field.value);
  };
  field.oninput = () => { waits = false; if (setup) enough(); };
  proof.oninput = enough;
  proof.onchange = () => { if (proof.value.trim() && !wrote()) info.textContent = say("home.that_is_not_the_last_word"); };
  const offer = phrase => {
    offered = phrase;
    swap.hidden = !setup || !made;
    swap.textContent = phrase ? say("home.write_my_own") : say("home.use_a_ready_one");
    written.hidden = proof.disabled = ready.hidden = !phrase;
    count.hidden = !setup || !!phrase;
    field.hidden = !!phrase;
    field.disabled = !!phrase || field.disabled;
    proof.value = "";
    if (setup) enough();
  };
  swap.onclick = () => {
    own = !own;
    field.disabled = false;
    info.textContent = "";
    offer(own ? "" : made);
    look(true);
    (own ? field : proof).focus();
  };
  // The key store of the computer that runs Home, beside the passphrase. Its
  // answer comes a little later, and the sheet works without it.
  const renderStore = () => {
    const passphrase = state.kek_backend === "passphrase-argon2id", open = passphrase && !state.locked;
    const offers = store !== null && !store.on && (state.locked || !passphrase);
    show(keep, offers);
    if (offers) keep.nextSibling.textContent = ` ${say("home.keep_the_key_in_place_too_your_passkey_alone", { place: store.place })}`;
    changeButton.hidden = !open || !changePassphrase;
    storeButton.hidden = !(store && passphrase && (store.on || open));
    storeButton.textContent = open ? (store?.on ? say("home.stop_using_the_name_2", { name: store.name }) : say("home.use_the_name_2", { name: store?.name }))
      : store?.signed_in ? say("home.open_with_the_name", { name: store?.name }) : say("home.sign_in_again_to_use_the_name", { name: store?.name });
    storeButton.onclick = open ? () => choose(store.on ? "off" : "on")
      : store?.signed_in ? () => void openByStore()
      : face ? () => face.signIn() : () => { dialog.close(); if (!closed) signIn?.(); };
    changeButton.onclick = () => choose("change");
    note.textContent = store?.on && store.problem ? elastosSheet.clean(store.problem) : "";
    note.hidden = !note.textContent;
  };
  // Another sheet goes on from here and comes back to this one.
  const choose = kind => {
    moved = true;
    dialog.close();
    const back = () => void manageHomeKeys(done, closed, { ...helpers, role });
    if (kind === "change") void changePassphrase().then(back, back);
    else void keyChoice().then(choice => choice.chooseHomeKeys(kind, store, back));
  };
  const openByStore = async () => {
    if (busy || !current()) return;
    busy = button.disabled = storeButton.disabled = true;
    note.hidden = false;
    note.textContent = say("home.opening_home_with_place", { place: store.place });
    const { openWithKeyStore, readKeyStore, why: said } = await keyChoice();
    try {
      const result = await openWithKeyStore();
      cameSecond();
      if (!shown.live() || !current()) return;
      finished = opened = true;
      if (!result?.wallet_closed) return finish();
      openWithout(say("home.wallet_is_closed_wallet_closed", { wallet_closed: result.wallet_closed }));
    } catch (error) {
      if (!shown.live() || !current()) return;
      // The passphrase works whatever the store says.
      store = { ...store, ...await readKeyStore(), problem: said(error) };
      renderStore();
      field.focus();
    } finally {
      busy = storeButton.disabled = button.disabled = false;
    }
  };
  const lookForStore = async () => {
    if (!signedIn || guest()) return;
    const answered = await keyChoice().then(choice => choice.readKeyStore(), () => null);
    if (!answered || busy || finished || !shown.live() || !current()) return;
    store = answered;
    renderStore();
    // The owner has just signed in, and nothing went wrong the last time.
    if (state.locked && store.on && store.signed_in && !store.problem && !field.value) await openByStore();
  };
  // Home is open, and something else is not as the owner wanted it.
  const openWithout = (text, next = finish) => {
    shut = false;
    onlySay(say("home.home_is_open_but_text", { text }));
    button.textContent = say("home.continue");
    button.disabled = false;
    form.onsubmit = event => { event.preventDefault(); void next(); };
  };
  // Home may still end an app or put a disk under the lock, so a later look can say something else.
  const whileLocked = ({ stayed_locked, protection_stopped, lock_unfinished }) => toldLocked = [second(), stayed_locked, protection_stopped, ""].filter((said, at) => said || at === 3).join(" ") + (lock_unfinished || (face ? "" : say("home.home_is_locked_private_files_wallet_and_apps")));
  const render = status => {
    const { locked, kek_backend, wallet_closed } = answered = state = status;
    // A new Home gets its first key here. An updated one wraps the key it has.
    const asked = setup || field.disabled;
    updated = kek_backend === "legacy-plaintext";
    setup = updated || kek_backend === "none";
    shut = locked && !setup;
    button.hidden = guest();
    wrong = false;
    dialog.classList.toggle("keys-setup", setup);
    dialog.classList.toggle("keys-first", kek_backend === "none");
    part("#keys-end").hidden = !setup;
    why.hidden = !setup && !face;
    if (face) why.textContent = face.why;
    // An updated Home asks about the kits of all its people first, so the kit is no part of this there.
    const withKit = saveKit && kek_backend === "none";
    kit.hidden = part("#keys-away").hidden = !withKit;
    part("#keys-title").textContent = setup ? say("home.keep_your_home_safe") : say("home.home_keys");
    if (!setup && kek_backend !== "passphrase-argon2id") return button.hidden = true, onlySay(say("home.home_keys_are_unavailable"));
    show(accept, false);
    show(field, setup || locked);
    offer(setup && !own ? made : "");
    // A new question shows a new passphrase and hides an old one. After a refusal
    // the text and the eye stay as they are, so that one letter can be corrected.
    if (setup || asked) look(setup);
    explain();
    forgot.hidden = setup || !locked;
    later.textContent = updated ? say("home.later") : say("home.cancel");
    // A new Home goes on with a passphrase. If Home could not take it, the owner can leave.
    later.hidden = Boolean(face) || kek_backend === "none";
    info.textContent = updated ? say("home.home_works_as_before_until_you_set_one")
      : setup ? ""
      : locked ? whileLocked(status) : (wallet_closed ? say("home.wallet_is_closed_wallet_closed_locking_home", { wallet_closed }) : say("home.locking_home_closes_wallet_and_private_files"));
    button.textContent = withKit ? say("home.save_the_kit_and_open_home") : setup ? say("home.set_passphrase") : locked ? say("home.unlock_home") : say("home.lock_home");
    renderStore();
    if (!setup) button.disabled = false;
    if (guest()) {
      // What stands in the field stays there for an owner who signs in next.
      waits = false;
      show(field, false);
      show(keep, false);
      why.hidden = reason.hidden = forgot.hidden = lost.hidden = true;
      storeButton.hidden = changeButton.hidden = note.hidden = true;
      info.textContent = say("home.home_is_locked_only_an_owner_of_this_home_can");
      return void (face || later.focus());
    }
    form.onsubmit = event => {
      event.preventDefault();
      if (busy) return;
      // Home needs no try to know this one. One that is there may be kept with every mark on its own.
      const kept = [composed(field.value), field.value, field.value.normalize("NFD")];
      if (!setup && !field.disabled && !kept.some(fits)) return notIt();
      if (offered && !wrote()) return void (info.textContent = say("home.that_is_not_the_last_word"));
      if (setup && !field.disabled && !fits(composed(field.value))) return void (info.textContent = say("home.use_12_to_128_characters"));
      if (!repeat.disabled && composed(field.value) !== composed(repeat.value)) return void (info.textContent = say("home.the_two_passphrases_differ_type_them_again"));
      if (!signedIn) {
        waits = true;
        return face.signIn();
      }
      if (withKit && !kitPassword.disabled && !kitPassword.value.trim()) {
        info.textContent = say("home.type_a_password_for_the_kit");
        return kitPassword.focus();
      }
      const key = offered ? { passphrase: offered } : field.disabled ? {} : { passphrase: field.value };
      keeps = keep.checked && !keep.disabled;
      // Setting the passphrase locks Home. The owner just typed it, so open Home with it.
      void change(setup ? ["wrap-keys", "unlock"] : [locked ? "unlock" : "lock"], key, withKit);
    };
    (offered ? proof : field.disabled ? button : field).focus();
  };
  // Only a Home without a passphrase loads the words. Without them the owner writes their own.
  const load = async status => {
    if (!made && ["none", "legacy-plaintext"].includes(status.kek_backend)) {
      made = await passphraseWords().then(words => words.readyPassphrase(), () => "");
    }
    if (!shown.live()) return;
    render(status);
    if (second() && !setup && !status.locked) sayItWasSecond(second());
  };
  const sayItWasSecond = text => {
    info.textContent = text;
    button.textContent = say("home.open_home");
    later.hidden = finished = opened = elsewhere = true;
    form.onsubmit = event => { event.preventDefault(); cameSecond(); finish(); };
  };
  // The next person's Home has nothing to do with a yes to the person before.
  const finish = () => {
    ended = true;
    if (shown.live()) dialog.close();
    if (finished) done({ opened, kit: kitSaved, elsewhere });
  };
  // Somebody can unlock Home from elsewhere. What is under way here ends first.
  // A page that nobody sees asks nothing.
  const waiting = () => shut && !busy && shown.live() && face?.idle() !== false;
  const watch = setInterval(async () => {
    if (looking || document.hidden || !waiting()) return;
    looking = true;
    const status = await ask("lock-status").catch(() => null);
    looking = false;
    if (waiting() && status?.locked && info.textContent === toldLocked) info.textContent = whileLocked(answered = status);
    if (!waiting() || status?.locked !== false) return;
    finished = elsewhere = true;
    opened = signedIn;
    if (!signedIn) cameSecond();
    finish();
  }, LOCKED_LOOK_MS);
  const orLater = words => {
    button.textContent = words;
    later.textContent = say("home.later");
    button.disabled = later.hidden = false;
    button.focus();
  };
  // Home is open. Whoever does not save the kit now is reminded of it (shell-setup-sheet.js).
  const keepKit = async (without = "") => {
    onlySay(say("home.your_fingerprint_face_or_pin_saves_the_kit"));
    button.disabled = true;
    later.hidden = true;
    let given = null, refused = {};
    try {
      given = await saveKit(kitPassword.disabled ? "" : kitPassword.value.trim(), without);
    } catch (error) {
      refused = error;
      console.warn("home did not save the recovery kit", error);
    }
    if (!shown.live()) return;
    if (given) return askForTheFile(given);
    info.textContent = say("home.your_passphrase_is_set_why", { why: refused.why || say("home.the_kit_is_not_saved_yet") });
    orLater(refused.without ? say("home.save_without_them") : say("home.save_the_kit"));
    form.onsubmit = event => { event.preventDefault(); void keepKit(refused.without); };
  };
  // A page never learns if the browser kept the file, so it asks. The kit counts when the owner has it.
  const askForTheFile = given => {
    info.textContent = (given.missing ? say("home.home_asked_your_browser_to_save_name_it_does", { name: given.name, missing: given.missing }) : say("home.home_asked_your_browser_to_save_name_do_you", { name: given.name }));
    orLater(say("home.i_have_the_file"));
    form.onsubmit = async event => {
      event.preventDefault();
      button.disabled = true;
      try {
        await given.saved();
        kitSaved = true;
        return finish();
      } catch (error) {
        if (!shown.live()) return;
        button.disabled = false;
        if (error?.status !== 409) return void (info.textContent = say("home.home_could_not_note_that_you_have_the_file"));
        info.textContent = say("home.home_does_not_know_this_recovery_kit_file_any");
        button.textContent = say("home.save_the_kit");
        form.onsubmit = again => { again.preventDefault(); void keepKit(); };
      }
    };
  };
  const lockTheKit = locks => {
    show(kitPassword, locks);
    lockKit.textContent = locks ? say("home.without_a_password") : say("home.give_it_a_password");
  };
  lockKit.onclick = () => {
    lockTheKit(kitPassword.disabled);
    if (!kitPassword.disabled) kitPassword.focus();
  };
  let told = 0;
  const change = async (actions, key, withKit = false) => {
    const waited = shut;
    shut = false;
    busy = button.disabled = true;
    if (setup) info.textContent = say("home.one_moment");
    changes += 1;
    turns += 1;
    locksHere = actions[0] !== "unlock";
    let asked;
    try {
      let result = null;
      for (const action of actions) {
        asked = action;
        if (!current()) return void (shown.live() && dialog.close());
        result = await ask(action, action === "wrap-keys" && accept.checked ? { ...key, ...answer } : key);
      }
      locksHere = false;
      cameSecond();
      finished = current();
      opened = finished && actions.at(-1) === "unlock";
      if (!finished || !shown.live()) return finish();
      const kept = keeps && key.passphrase ? await keyChoice().then(choice => choice.turnKeyStoreOn(key.passphrase).then(() => "", choice.why)) : "";
      finished = current();
      if (!finished || !shown.live()) return finish();
      const closedWallet = result?.wallet_closed ? say("home.wallet_is_closed_wallet_closed", { wallet_closed: result.wallet_closed }) : "";
      // It says so before it goes on. A kit without the Wallet keys is not offered here.
      if (closedWallet || kept) {
        const without = [closedWallet, kept && say("home.the_name_does_not_have_its_key_kept", { name: store.name, kept })].filter(Boolean).join(" Also, ");
        return openWithout(without, withKit && !closedWallet ? keepKit : finish);
      }
      return withKit ? await keepKit() : finish();
    } catch (error) {
      if (!shown.live()) return;
      if (error.status !== 428) {
        // Part of the change can be done, so show what Home needs next.
        const status = error.status && error.status !== 403 ? await ask("lock-status").catch(() => null) : null;
        if (!shown.live()) return;
        if (status) render(status);
        else shut = waited;
        later.hidden = Boolean(face);
        // Only the owner opens Home. The arrow asks for another passkey then.
        if (face && error.status === 403) {
          signedIn = button.disabled = false;
          info.textContent = say.again(error.message);
          return;
        }
        if (face && !error.status) {
          button.disabled = false;
          info.textContent = say("home.home_is_not_responding_check_that_elastos_is");
          return;
        }
        // Home is open all the same, and says on its desktop what is missing.
        if (face && status?.locked === false) {
          finished = opened = true;
          return finish();
        }
        if (error.status === 401 && status?.locked !== false) {
          button.disabled = false;
          return notIt();
        }
        if (asked === "wrap-keys" && error.status === 422 && !setup) {
          const text = say("home.another_window_has_set_the_passphrase_of_this");
          cameSecond(stays ? "" : text);
          if (!status.locked) return sayItWasSecond(text);
          // A recovery stays, and a page that keeps nothing.
          if (!second()) return void (info.textContent = text);
          // The sheet covers the desktop until the page goes.
          finished = true;
          return done({ elsewhere: true });
        }
        const why = status?.lock_unfinished || error.message;
        info.textContent = error.status ? say.again(elastosSheet.clean(why)) : SILENT;
        // What Cancel means, now that it is there.
        if (setup && !updated) info.append(` ${say("home.without_a_passphrase_you_cannot_create_your")}`);
        if (!status) button.disabled = true;
        return;
      }
      // It can name people of this Home.
      onlySay(say.again(elastosSheet.clean(error.message)));
      button.disabled = false;
      const kits = error.message.startsWith("Check that these people");
      answer = kits ? { recovery_kit_saved: true } : { without_recovery_kit: true };
      accept.nextSibling.textContent = kits ? ` ${say("home.everybody_named_here_has_their_recovery_kit")}` : ` ${say("home.i_go_on_without_a_recovery_kit_for_them")}`;
      // Home keeps what the owner typed until they answer about the kit.
      show(accept, true);
      form.onsubmit = event => { event.preventDefault(); void change(actions, key); };
    } finally {
      busy = locksHere = false;
      turns += 1;
      // What Home said stays until the person has answered. Late news of
      // that lock can still arrive then.
      if (finished && !second() && shown.live()) told += 1;
      else changes -= 1;
    }
  };
  const onlySay = words => {
    for (const input of [field, repeat, accept, keep]) show(input, false);
    storeButton.hidden = changeButton.hidden = note.hidden = true;
    count.hidden = written.hidden = kit.hidden = why.hidden = reason.hidden = forgot.hidden = lost.hidden = true;
    // It stays enabled: the kit is saved after this.
    kitPassword.closest(".keys-part").hidden = true;
    info.textContent = words;
  };
  later.onclick = () => dialog.close();
  dialog.oncancel = event => { if (later.hidden) event.preventDefault(); };
  // What somebody typed is nowhere but in its field, and goes with the page.
  const leave = new AbortController();
  addEventListener("pagehide", () => form.reset(), { signal: leave.signal });
  // The desktop behind gets ready and takes the keyboard for its own first question. This one keeps it.
  let at = button;
  dialog.addEventListener("focusin", event => { at = event.target; }, { signal: leave.signal });
  addEventListener("blur", () => setTimeout(() => {
    if (!dialog.open || document.activeElement?.tagName !== "IFRAME") return;
    at.focus();
    if (document.activeElement !== at) button.focus();
  }), { signal: leave.signal });
  dialog.onclose = () => {
    if (dialog.open) return;
    dialog.onclose = null;
    shut = false;
    changes -= told;
    told = 0;
    clearInterval(watch);
    shown.done();
    leave.abort();
    form.reset();
    signedInOnFace = null;
    why.textContent = whySetup;
    forgot.setAttribute("aria-expanded", "false");
    form.onsubmit = null;
    made = offered = ready.textContent = info.textContent = "";
    // Inbox reminds the owner once a week from here.
    if (!finished && updated && current()) ask("later", {}).catch(() => {});
    if (moved) return;
    if (!ended) cameSecond();
    if (!finished) closed?.();
    else if (!ended) done({ opened, kit: false });
  };
  onlySay("");
  lockTheKit(false);
  later.hidden = !!face;
  button.hidden = button.disabled = true;
  if (face) {
    signedInOnFace = person => {
      const before = guest();
      current = createHomeAuthorityCheck();
      signedIn = true;
      role = person;
      if (answered && (before || guest())) render(answered);
      if (waits) form.requestSubmit();
      else void lookForStore();
    };
    dialog.show();
  } else {
    dialog.showModal();
  }
  try { await load(await ask("lock-status")); }
  catch (error) {
    if (!shown.live()) return;
    // Home says what is wrong, for example which key file is missing.
    info.textContent = error?.status ? say.again(error.message) : SILENT;
    later.hidden = false;
    return;
  }
  await lookForStore();
}

export const homeLockStatus = async (turn = turns) =>
  heard(await fetchJson("/api/auth/home/lock-status", { cache: "no-store", signal: AbortSignal.timeout(10_000) })
    .catch(error => { heard({ since_lock: error.sinceLock }, turn); throw error; }), turn);

export async function homeKeysClosed() {
  const { locked, kek_backend } = await homeLockStatus() || {};
  return locked === true || kek_backend === "none";
}

// An updated Home asks once. After "Later", Inbox reminds the owner.
export async function homeKeysWanted() {
  const { locked, kek_backend, later } = await homeLockStatus() || {};
  return second() || locked === true || kek_backend === "none" || (kek_backend === "legacy-plaintext" && later !== true);
}

// Runtime stores a recovered account under the Home key, so recovery opens Home first.
export async function openHomeKeysForRecovery(role) {
  if (!await homeKeysClosed()) return;
  await new Promise((resolve, reject) => {
    void manageHomeKeys(resolve, () => reject(new Error(say.english("home.recovery_needs_the_home_passphrase_choose"))), { role, stays: true });
  });
}
