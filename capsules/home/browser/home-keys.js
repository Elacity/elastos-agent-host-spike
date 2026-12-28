import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { createHomeAuthorityCheck, fetchJson, getHomeAuthorityToken } from "./shell-core.js?v=home-wallpaper-20261030b";

// Ends on Escape, Cancel, a person switch and a lock. The next person can open the same
// sheet, so an answer that comes later writes nothing there.
const work = elastosSheet.run(() => {
  const dialog = document.querySelector("#home-keys");
  if (dialog?.open) dialog.close();
});

// Home counts characters, so a keyboard's emoji counts once, and so does
// "ạ", which some keyboards write as two.
const composed = value => value.normalize("NFC");
const letters = value => [...composed(value)].length;
const fits = text => [...text].length >= 12 && [...text].length <= 128;

// The rule about the length, before a mistake and not after it. Home checks it again.
function countLetters(count, value) {
  const typed = letters(value), missing = 12 - typed;
  const [bold, plain] = count.querySelectorAll("#keys-letters > *");
  bold.textContent = !typed ? "12 letters or more" : missing > 0 ? `${missing} more letter${missing === 1 ? "" : "s"}`
    : typed > 128 ? "128 letters at most" : "Long enough";
  plain.textContent = typed && missing > 0 ? `${typed} of 12` : "";
  count.querySelector("i").style.width = `${Math.min(typed / 12, 1) * 100}%`;
  return missing <= 0 && typed <= 128;
}

// Setting the passphrase locks Home for a moment. The page must not load again
// then: that would cut off the unlock, and the owner would have to type it again.
let changes = 0;
export const homeKeysChanging = () => changes > 0;

const LOCKED_LOOK_MS = 10_000;

// `done` runs once Home took the change, or is open again. Closing the prompt
// first calls `closed`. A guest cannot unlock Home, so they read whom to ask.
// A new Home saves its Recovery Kit with the same button: `saveKit` asks for the
// owner's passkey and hands out the file. With `face` a locked Home asks on the
// sign-in picture. There somebody can type before they are signed in: the arrow
// then signs them in first, and the question goes on when Home calls again.
let signedInOnFace = null;
const SILENT = "Home did not respond. Reopen Home keys to check its state.";

export async function manageHomeKeys(done, closed = () => {}, { saveKit = null, face = null, role = "" } = {}) {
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
  const form = part("form"), field = part("#keys-phrase"), repeat = part("#keys-again"), accept = part("#keys-accept");
  const later = part("#keys-later"), eye = part("#keys-eye"), count = part("#keys-count");
  const ready = part("#keys-ready"), written = part("#keys-written"), proof = part("#keys-proof"), right = part("#keys-right"), swap = part("#keys-swap");
  const info = part("#keys-said"), button = part("form > button:not([type])");
  let current = createHomeAuthorityCheck();
  const shown = work.begin();
  const reason = part("#keys-reason"), forgot = part("#keys-forgot"), lost = part("#keys-lost");
  const kit = part("#keys-kit"), kitPassword = part("#keys-kit-password"), lockKit = part("#keys-lock-kit");
  // What the page tells the person after it has loaded again.
  let finished = false, ended = false, opened = false, kitSaved = false, elsewhere = false;
  const ask = async (action, body) => {
    const response = await fetch("/api/auth/home/" + action, {
      method: body ? "POST" : "GET", body: body && JSON.stringify(body), cache: "no-store", redirect: "error", signal: AbortSignal.timeout(120000),
      headers: { "content-type": "application/json", "x-elastos-home-token": getHomeAuthorityToken() },
    });
    if (response.ok) return response.json();
    throw Object.assign(new Error(response.status === 403 ? "Sign in with the owner passkey." : await response.text()), { status: response.status });
  };
  const show = (input, visible) => { (input.closest(".keys-part") || input.parentElement).hidden = input.disabled = !visible; };
  let updated = false, setup = false, answer = {};
  // The arrow was pressed before anybody was signed in.
  let waits = false, signedIn = !face || face.signedIn;
  // The prompt stands here until Home is open, whoever unlocks it.
  let shut = false, looking = false, answered = null;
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
    reason.textContent = reason.hidden ? "" : capsLock ? "Caps Lock is on" : "Big and small letters count";
  };
  const notIt = () => {
    wrong = true;
    if (face) why.hidden = true;
    info.textContent = "That is not your passphrase. Look at what you typed and correct it.";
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
    right.textContent = offered && wrote() ? "Right" : "";
    if (offered && wrote()) info.textContent = "";
    button.disabled = offered ? !wrote() : !countLetters(count, field.value);
  };
  field.oninput = () => { waits = false; if (setup) enough(); };
  proof.oninput = enough;
  proof.onchange = () => { if (proof.value.trim() && !wrote()) info.textContent = "That is not the last word."; };
  const offer = phrase => {
    offered = phrase;
    swap.hidden = !setup || !made;
    swap.textContent = phrase ? "Write my own" : "Use a ready one";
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
  const render = status => {
    const { locked, kek_backend, wallet_closed, lock_unfinished, protection_stopped } = answered = status;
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
    // An updated Home asks about the kits of all its people first, so there the kit is not part of this.
    const withKit = saveKit && kek_backend === "none";
    kit.hidden = part("#keys-away").hidden = !withKit;
    part("#keys-title").textContent = setup ? "Keep your Home safe" : "Home keys";
    if (!setup && kek_backend !== "passphrase-argon2id") return button.hidden = true, onlySay("Home keys are unavailable.");
    show(accept, false);
    show(field, setup || locked);
    offer(setup && !own ? made : "");
    // A new question shows a new passphrase and hides an old one. After a refusal
    // the text and the eye stay as they are, so that one letter can be corrected.
    if (setup || asked) look(setup);
    explain();
    forgot.hidden = setup || !locked;
    later.textContent = updated ? "Later" : "Cancel";
    // A new Home goes on with a passphrase. If Home could not take it, the owner can leave.
    later.hidden = Boolean(face) || kek_backend === "none";
    info.textContent = updated ? "Home works as before until you set one."
      : setup ? ""
      : locked ? (protection_stopped ? protection_stopped + " " : "") + (lock_unfinished || (face ? "" : "Home is locked. Private files, Wallet and apps stay closed until you unlock it.")) : (wallet_closed ? "Wallet is closed. " + wallet_closed + " " : "") + "Locking Home closes Wallet and private files and stops running apps.";
    button.textContent = withKit ? "Save the kit and open Home" : setup ? "Set passphrase" : locked ? "Unlock Home" : "Lock Home";
    if (!setup) button.disabled = false;
    if (guest()) {
      // What stands in the field stays there for an owner who signs in next.
      waits = false;
      show(field, false);
      why.hidden = reason.hidden = forgot.hidden = lost.hidden = true;
      info.textContent = "Home is locked. Only an owner of this Home can unlock it. Ask them. Private files, Wallet and apps stay closed until then. This page opens when Home is open.";
      return void (face || later.focus());
    }
    form.onsubmit = event => {
      event.preventDefault();
      // Home needs no try to know this one. One that is there may be kept with every mark on its own.
      const kept = [composed(field.value), field.value, field.value.normalize("NFD")];
      if (!setup && !field.disabled && !kept.some(fits)) return notIt();
      if (offered && !wrote()) return void (info.textContent = "That is not the last word.");
      if (setup && !field.disabled && !fits(composed(field.value))) return void (info.textContent = "Use 12 to 128 characters.");
      if (!repeat.disabled && composed(field.value) !== composed(repeat.value)) return void (info.textContent = "The two passphrases differ. Type them again.");
      if (!signedIn) {
        waits = true;
        return face.signIn();
      }
      if (withKit && !kitPassword.disabled && !kitPassword.value.trim()) {
        info.textContent = "Type a password for the kit.";
        return kitPassword.focus();
      }
      const key = offered ? { passphrase: offered } : field.disabled ? {} : { passphrase: field.value };
      // Setting the passphrase locks Home. The owner just typed it, so open Home with it.
      void change(setup ? ["wrap-keys", "unlock"] : [locked ? "unlock" : "lock"], key, withKit);
    };
    (offered ? proof : field.disabled ? button : field).focus();
  };
  // Only a Home without a passphrase loads the words. Without them the owner writes their own.
  const load = async status => {
    if (!made && ["none", "legacy-plaintext"].includes(status.kek_backend)) {
      made = await import("./home-passphrase-words.js").then(words => words.readyPassphrase(), () => "");
    }
    if (shown.live()) render(status);
  };
  // The next person's Home has nothing to do with a yes to the person before.
  const finish = () => {
    ended = true;
    if (shown.live()) dialog.close();
    if (finished) done({ opened, kit: kitSaved, elsewhere });
  };
  // Somebody can unlock Home from elsewhere. What is under way here ends first,
  // and a page that nobody sees asks nothing.
  const waiting = () => shut && shown.live() && face?.idle() !== false;
  const watch = setInterval(async () => {
    if (looking || document.hidden || !waiting()) return;
    looking = true;
    const status = await ask("lock-status").catch(() => null);
    looking = false;
    if (!waiting() || status?.locked !== false) return;
    finished = elsewhere = true;
    opened = signedIn;
    finish();
  }, LOCKED_LOOK_MS);
  const orLater = words => {
    button.textContent = words;
    later.textContent = "Later";
    button.disabled = later.hidden = false;
    button.focus();
  };
  // Home is open. Whoever does not save the kit now is reminded of it (shell-setup-sheet.js).
  const keepKit = async (without = "") => {
    onlySay("Your fingerprint, face or PIN saves the kit.");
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
    info.textContent = `Your passphrase is set. ${refused.why || "The kit is not saved yet."}`;
    orLater(refused.without ? "Save without them" : "Save the kit");
    form.onsubmit = event => { event.preventDefault(); void keepKit(refused.without); };
  };
  // A page never learns if the browser kept the file, so it asks. The kit counts when the owner has it.
  const askForTheFile = given => {
    info.textContent = `Home asked your browser to save ${given.name}.${given.missing ? ` It does not have your ${given.missing}.` : ""} Do you have the file?`;
    orLater("I have the file");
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
        if (error?.status !== 409) return void (info.textContent = "Home could not note that you have the file. Try again.");
        info.textContent = "Home does not know this Recovery Kit file any more. Save the kit again.";
        button.textContent = "Save the kit";
        form.onsubmit = again => { again.preventDefault(); void keepKit(); };
      }
    };
  };
  const lockTheKit = locks => {
    show(kitPassword, locks);
    lockKit.textContent = locks ? "Without a password" : "Give it a password";
  };
  lockKit.onclick = () => {
    lockTheKit(kitPassword.disabled);
    if (!kitPassword.disabled) kitPassword.focus();
  };
  let told = 0;
  const change = async (actions, key, withKit = false) => {
    const waited = shut;
    shut = false;
    button.disabled = true;
    if (setup) info.textContent = "One moment.";
    changes += 1;
    let asked;
    try {
      let result = null;
      for (const action of actions) {
        asked = action;
        if (!current()) return void (shown.live() && dialog.close());
        result = await ask(action, action === "wrap-keys" && accept.checked ? { ...key, ...answer } : key);
      }
      finished = current();
      opened = finished && actions.at(-1) === "unlock";
      if (!finished || !shown.live()) return finish();
      if (!result?.wallet_closed) return withKit ? await keepKit() : finish();
      // Home opened without its wallet, so it says so before it goes on.
      onlySay("Home is open, but Wallet is closed. " + result.wallet_closed);
      button.textContent = "Continue";
      button.disabled = false;
      form.onsubmit = event => { event.preventDefault(); finish(); };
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
          info.textContent = error.message;
          return;
        }
        if (face && !error.status) {
          button.disabled = false;
          info.textContent = "Home is not responding. Check that ElastOS is running, then try again.";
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
          info.textContent = "Another window has set the passphrase of this Home. That one counts, not this one.";
          if (status.locked) return;
          button.textContent = "Open Home";
          later.hidden = finished = opened = elsewhere = true;
          return void (form.onsubmit = event => { event.preventDefault(); finish(); });
        }
        const why = status?.lock_unfinished || error.message;
        info.textContent = error.status ? elastosSheet.clean(why) : SILENT;
        // What Cancel means, now that it is there.
        if (setup && !updated) info.append(" Without a passphrase you cannot create your Profile or save a kit. Home asks again when you reload.");
        if (!status) button.disabled = true;
        return;
      }
      // It can name people of this Home.
      onlySay(elastosSheet.clean(error.message));
      button.disabled = false;
      const kits = error.message.startsWith("Check that these people");
      answer = kits ? { recovery_kit_saved: true } : { without_recovery_kit: true };
      accept.nextSibling.textContent = kits ? " Everybody named here has their Recovery Kit file" : " I go on without a Recovery Kit for them";
      // Home keeps what the owner typed until they answer about the kit.
      show(accept, true);
      form.onsubmit = event => { event.preventDefault(); void change(actions, key); };
    } finally {
      // What Home said about it stays until the person has answered. News from the
      // moment in which Home was locked can still arrive then.
      if (finished && shown.live()) told += 1;
      else changes -= 1;
    }
  };
  const onlySay = words => {
    for (const input of [field, repeat, accept]) show(input, false);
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
  // The desktop behind gets ready meanwhile and takes the keyboard for its own first question. This one keeps it.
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
    if (!finished) closed();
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
    };
    dialog.show();
  } else {
    dialog.showModal();
  }
  try { await load(await ask("lock-status")); }
  catch (error) {
    if (!shown.live()) return;
    // Home says what is wrong, for example which key file is missing.
    info.textContent = error?.status ? error.message : SILENT;
    later.hidden = false;
  }
}

export const homeLockStatus = () => fetchJson("/api/auth/home/lock-status", { cache: "no-store", signal: AbortSignal.timeout(10_000) });

export async function homeKeysClosed() {
  const { locked, kek_backend } = await homeLockStatus() || {};
  return locked === true || kek_backend === "none";
}

// An updated Home asks once. After "Later", Inbox reminds the owner.
export async function homeKeysWanted() {
  const { locked, kek_backend, later } = await homeLockStatus() || {};
  return locked === true || kek_backend === "none" || (kek_backend === "legacy-plaintext" && later !== true);
}

// Runtime stores a recovered account under the Home key, so recovery opens Home first.
export async function openHomeKeysForRecovery(role) {
  if (!await homeKeysClosed()) return;
  await new Promise((resolve, reject) => {
    void manageHomeKeys(resolve, () => reject(new Error("Recovery needs the Home passphrase. Choose your kit again to continue.")), { role });
  });
}
