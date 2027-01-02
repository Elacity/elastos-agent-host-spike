import "./words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { COPIED_KEY } from "./home-clipboard-host.js?v=home-31-1";
import { homeLockKnown, homeLockStatus, onHomeLock, openHomeKeysForRecovery } from "./home-keys.js";
import { isTopQuestion, keepTab } from "./home-top-question.js";
import { createHomeWalletSignin } from "./wallet-signin-view.mjs?v=wallet-signin-4";
import {
  SYSTEM_APP_ID,
  clearHomeAuthorityToken,
  homeAuthorityToken,
  fetchJson,
  setHomeAuthorityToken,
} from "./shell-core.js?v=home-wallpaper-20261030b";

export { setHomeAuthorityToken };
// A passkey answers for the Home token it was asked with. A session refresh
// changes the token, so the card keeps the old one for its approve request.
let publisherTrustStepUpHomeToken = "";
// Home's first picture does not need the prompt, so it comes once somebody is signed in.
let publisherTrustPrompt = null, publisherTrustWatched = false, publisherTrustTries = 0, publisherTrustAsked = false;
function watchPublisherTrust(on) {
  publisherTrustWatched = on;
  if (publisherTrustPrompt) return on ? publisherTrustPrompt.start() : publisherTrustPrompt.stop();
  // One try at a time.
  if (!on || publisherTrustAsked) return;
  publisherTrustAsked = true;
  import(publisherTrustTries ? `./home-publisher-trust.js?try=${publisherTrustTries}` : "./home-publisher-trust.js?v=home-publisher-trust-r9").then(({ createPublisherTrustPrompt, publisherTrustPost }) => {
    const send = publisherTrustPost(fetchJson);
    publisherTrustPrompt ||= createPublisherTrustPrompt({
      document,
      post: (action, body) => send(action, body,
        action === "approve" && publisherTrustStepUpHomeToken
          ? { headers: { "x-elastos-home-token": publisherTrustStepUpHomeToken } }
          : {}),
      stepUp: (operation, request, options) => {
        const homeToken = homeAuthorityToken;
        publisherTrustStepUpHomeToken = homeToken;
        return requestPasskeyStepUp(homeToken, operation, request, options);
      },
      schedule: (callback, delay) => window.setInterval(promptLook(callback, "#home-publisher-trust-prompt"), delay),
      unschedule: (timer) => window.clearInterval(timer),
    });
    if (publisherTrustWatched) publisherTrustPrompt.start();
  }).catch((error) => {
    console.warn("publisher approvals did not load", error);
    window.setTimeout(() => { publisherTrustAsked = false; watchPublisherTrust(publisherTrustWatched); }, Math.min(2000 * 2 ** publisherTrustTries++, PROMPT_LOOK_ANYWAY_MS));
  });
}
// While its events are live, Home says when a terminal or a publisher asks something. Asking every two seconds is then
// only for a question on the screen, which ends by itself. Nobody can answer on a page that is not shown.
const PROMPT_LOOK_ANYWAY_MS = 30_000;
function promptLook(look, panel) {
  let looked = 0;
  return () => {
    if (document.hidden) {
      looked = 0;
      return;
    }
    const told = document.body?.dataset?.homeEvents === "live" && document.querySelector(panel)?.hidden !== false;
    if (told && Date.now() - looked < PROMPT_LOOK_ANYWAY_MS) return;
    looked = Date.now();
    look();
  };
}
window.addEventListener("home:prompts-changed", () => {
  if (!cliMintTimer) return;
  refreshHomeCliMintPrompt().catch(() => {});
  publisherTrustPrompt?.refresh();
});
import { ownerRecoveryCommand } from "./owner-recovery-command.js?v=home-update-20261003a";

const unlockPanel = document.querySelector("#home-unlock");
const unlockFace = document.querySelector(".home-unlock-face");
const unlockCard = document.querySelector(".home-unlock-card");
const unlockDate = document.querySelector("#home-unlock-date");
const unlockTime = document.querySelector("#home-unlock-time");
const unlockTitle = document.querySelector("#home-unlock-title");
const unlockCopy = document.querySelector("#home-unlock-copy");
const unlockPerson = document.querySelector("#home-unlock-person");
const unlockPersonName = document.querySelector("#home-unlock-person-name");
const unlockGreeting = document.querySelector("#home-unlock-greeting");
const unlockDaytime = document.querySelector("#home-unlock-daytime");
const unlockNotMe = document.querySelector("#home-unlock-not-me");
const unlockMonogram = document.querySelector("#home-unlock-monogram");
const unlockPrimary = document.querySelector("#home-unlock-primary");
const unlockSecondary = document.querySelector("#home-unlock-secondary");
const unlockCreate = document.querySelector("#home-unlock-create");
const unlockStatus = document.querySelector("#home-unlock-status");
const unlockFaceStatus = document.querySelector("#home-unlock-face-status");
const cliMintPrompt = document.querySelector("#home-cli-mint-prompt");
const cliMintCopy = document.querySelector("#home-cli-mint-copy");
const cliMintStatus = document.querySelector("#home-cli-mint-status");
const cliMintApprove = document.querySelector("#home-cli-mint-approve");
const cliMintCancel = document.querySelector("#home-cli-mint-cancel");
const cliMintChoices = document.querySelector("#home-cli-mint-choices");
const cliMintTitle = document.querySelector("#home-cli-mint-title");
const unlockName = document.querySelector("#home-unlock-name");
const ownerToken = document.querySelector("#home-owner-token");
const ownerTokenLabel = document.querySelector("#home-owner-token-label");
const unlockNext = document.querySelector("#home-unlock-next");
const enrollmentSwitch = document.querySelector("#home-enrollment-switch");
const enrollmentDismiss = document.querySelector("#home-enrollment-dismiss");
const recoveryKitPanel = document.querySelector("#home-recovery-kit");
const recoveryLockedNote = document.querySelector("#home-recovery-locked");
const recoveryFile = document.querySelector("#home-recovery-file");
const recoveryPassword = document.querySelector("#home-recovery-password");
const recoveryPasswordLabel = document.querySelector("#home-recovery-password-label");
const recoverOwner = document.querySelector("#home-recover-owner");
const ownerRecoveryCode = document.querySelector("#home-owner-recovery-code");
const ownerRecoveryCodeLabel = document.querySelector("#home-owner-recovery-code-label");
// What a person does to get a new Home beside the files of this one.
const A_NEW_HOME = () => say("home.give_its_data_folder_usually_library");
const RECOVERY_SELECTION_MS = 10 * 60 * 1000;
let recoveryKit = null;
let recovery = null;
let recoverySelectionVersion = 0;
let recoverySelectionTimer = 0;
let lockLook = 0, looksForLock = false, heardAt = 0;
let recoverySession = null;
let recoveryTerminalToken = "";
const PENDING_REGISTRATION_KEY = "elastos.home.pending-registration/v1";
const PENDING_REGISTRATION_MS = 12 * 60 * 60 * 1000;
const MAX_PENDING_REGISTRATION_CHARS = 65536;
const SESSION_REFRESH_TIMEOUT_MS = 10_000;
const SIGN_IN_TIMEOUT_MS = 10_000;
let pendingRegistration = null;
let pendingRegistrationInvalid = false;
let enrollmentPurpose = "create";
let guestRegistrationAvailable = false;

let unlockMode = "signin";
let unlockPresentation = "modal";
let unlockCallback = null;
let busy = false;
let sessionRefreshInFlight = null;
let sessionRefreshSeq = 0;
let sessionRefreshAbort = null;
let signInEndsAt = 0;
let signedIn = {}, othersHome = false;
let homeLockAbort = new AbortController();

export function homeLockSignal() {
  return homeLockAbort.signal;
}

export function abortHomeLock() {
  homeLockAbort.abort();
}

export function renewHomeLockAbort() {
  if (homeLockAbort.signal.aborted) {
    homeLockAbort = new AbortController();
  }
}

function throwIfLockAborted(signal) {
  if (signal?.aborted) {
    const error = new Error(say.english("home.passkey_verification_was_cancelled"));
    error.name = "AbortError";
    throw error;
  }
}

// A question ends with the sheet that asked it, with the lock and with a
// person switch.
function questionSignal(signal) {
  const ends = [signal, homeLockSignal(), elastosSheet.personSignal()].filter(Boolean);
  const question = new AbortController();
  const end = () => question.abort();
  if (ends.some((one) => one.aborted)) end();
  else for (const one of ends) one.addEventListener("abort", end, { once: true });
  return question.signal;
}

// Without an end, a line that was cut keeps every button of the sign-in off. The
// question itself goes on, so `late` can give back what Home still began for it.
function answeredInTime(asked, late = () => {}) {
  return new Promise((resolve, reject) => {
    let over = false;
    const timer = window.setTimeout(() => {
      over = true;
      reject(Object.assign(new Error(HOME_SILENT()), { name: "TimeoutError" }));
    }, SIGN_IN_TIMEOUT_MS);
    asked.finally(() => window.clearTimeout(timer))
      .then((answer) => over ? late(answer) : resolve(answer), reject);
  });
}

export function abortHomeSessionRefresh() {
  sessionRefreshAbort?.abort();
}

let unlockClockTimer = 0;
let unlockLeaveTimer = 0;
let unlockPersonLabel = "";
let unlockFaceShown = null;
let unlockShown = 0;

// The name this browser greets with, whose it is, and whether somebody locked
// Home from here. Only an owner is greeted, of two the first one here: no other
// name stays for others. "Not me" takes it away.
const PERSON_KEY = "elastos.home.person/v1", PERSON_OF_KEY = "elastos.home.person-of/v1";
const LOCKED_HERE_KEY = "elastos.home.locked-here/v1";
// When the sign-in of this browser ends, if nobody renews it: a page that loads
// after that reads here why Home asks. A lock takes it away. "0": Home refused
// it, as after a recovery in another window.
const SIGN_IN_ENDS_KEY = "elastos.home.sign-in-ends/v1";

function remember(key, value) {
  try { value ? window.localStorage.setItem(key, value) : window.localStorage.removeItem(key); } catch (_) {}
}

export function recall(key) {
  try { return window.localStorage.getItem(key) || ""; } catch (_) { return ""; }
}

function forgetPerson() {
  for (const key of [PERSON_KEY, PERSON_OF_KEY, SIGN_IN_ENDS_KEY]) remember(key, "");
  unlockPersonLabel = "";
}

// What Home copied for who left goes too. `print` is what was copied when Home
// was asked if somebody is signed in: a newer copy is not theirs.
export async function takeBackCopies(print = recall(COPIED_KEY)) {
  if (!print || print !== recall(COPIED_KEY)) return;
  await import("./home-copied.js").then((it) => it.takeBackCopies()).catch(console.warn);
}

export function rememberPerson(name, principal) {
  const person = readUnlockPersonLabel(name), of = recall(PERSON_OF_KEY);
  if (of && (of !== principal || !person)) return;
  const owner = signedIn.role === "admin" && signedIn.principal_id === principal;
  remember(PERSON_KEY, owner ? person : "");
  remember(PERSON_OF_KEY, owner ? principal : "");
}

export function rememberLockedHere(locked) {
  remember(LOCKED_HERE_KEY, locked ? "1" : "");
  if (locked) remember(SIGN_IN_ENDS_KEY, "");
}

export function lockedHere() { return recall(LOCKED_HERE_KEY) === "1"; }

export function unlockFaceVisible() {
  return Boolean(unlockPanel && !unlockPanel.hidden && unlockFace && !unlockFace.hidden);
}

function daytime(hour) {
  return hour >= 5 && hour < 12 ? say("home.good_morning") : hour >= 12 && hour < 18 ? say("home.good_afternoon") : say("home.good_evening");
}

let signinAvailability = {passkey:true,walletconnect:false,connectors:[]};
let openSigninRequest=()=>{};
const walletSignin = createHomeWalletSignin({
  onShowRequest: query=>openSigninRequest(query),
  approve: requestPasskeyStepUp,
  onPasskey: ({signal}={}) => runPasskeySignIn({signal}).catch(error=>{reportUnlockError(error);throw error;}),
  onSignin: async response => {
    setHomeAuthorityToken(response.app_token, response);
    try { await unlockComplete(response, {walletSignin:true}); }
    catch (error) { reportUnlockError(signInFailure("open", error)); }
  },
});
export function manageWalletSignin(options) { return walletSignin.start(options); }
// Home calls this at a person switch and at the sign-in gate. Nobody can still
// answer the last person's question, so every sheet closes, not only this one.
export function closeWalletSignin() { elastosSheet.retireAll(); }
export function cancelHomeWalletSignin() { return walletSignin.cancel(); }

export function isHomeAuthError(error) {
  const status = Number(error && error.status);
  return status === 401 || status === 403;
}

export async function showHomeUnlock(onUnlocked, options = {}) {
  unlockCallback = typeof onUnlocked === "function" ? onUnlocked : null;
  unlockPresentation = options && options.presentation === "prompt" ? "prompt" : "modal";
  unlockPersonLabel = recall(PERSON_OF_KEY) && readUnlockPersonLabel(recall(PERSON_KEY));
  unlockFaceShown = options && typeof options.onFace === "function" ? options.onFace : null;
  if (!unlockPanel) {
    throw new Error(say.english("home.home_unlock_surface_is_missing"));
  }
  cancelUnlockLeave();
  unlockHeld = unlockHideWanted = false;
  enrolledName = "";
  document.body.dataset.homeStatus = unlockPresentation === "prompt" ? "ready" : "locked";
  unlockPanel.dataset.mode = unlockPresentation;
  unlockPanel.dataset.surface = "neutral";
  delete unlockPanel.dataset.flow;
  unlockPanel.style.removeProperty("--home-unlock-ground");
  signinAvailability = {passkey:true,walletconnect:false,connectors:[]};
  renderUnlockChecking();
  unlockPanel.hidden = false;
  unlockPanel.setAttribute("aria-hidden", "false");
  unlockCard?.setAttribute("aria-modal", "true");
  if (!othersHome) void takeBackCopies();
  lockLook ||= window.setInterval(lookForLock, 2_000);

  globalThis.homeArrival?.wait();
  const mine = ++unlockShown;
  try {
    const status = await answeredInTime(fetchJson("/api/auth/passkey/status")).finally(() => globalThis.homeArrival?.end());
    if (mine !== unlockShown) return;
    signinAvailability = {passkey:status.registered === true,walletconnect:status.walletconnect_signin_available === true,connectors:status.wallet_signin_connectors||[],relayNotice:status.wallet_signin_relay_notice||""};
    // A Home without an owner greets nobody, and takes the name of its next one.
    if (status.setup_completed === false) forgetPerson();
    if (!window.PublicKeyCredential) {
      unlockMode = "unsupported";
      renderUnlockMode({ registered: status.registered === true, guestRegistrationEnabled: false });
      setUnlockStatus(say("home.passkeys_are_not_available_in_this_browser"), "error");
      return;
    }
    const registered = status.registered === true;
    const guestRegistrationEnabled = status.guest_registration_enabled === true;
    guestRegistrationAvailable = guestRegistrationEnabled;
    if (!registered && status.setup_completed === true) {
      // This Home has an owner, and Home would refuse a new first passkey.
      unlockMode = "unsupported";
      renderUnlockMode({ registered: true, guestRegistrationEnabled: false });
      setUnlockStatus(say("home.this_home_is_set_up_but_its_list_of_passkeys", { a_new_home: A_NEW_HOME() }), "error");
      return;
    }
    unlockMode = status.owner_setup_pending === true ? "resume_owner" : registered
      ? (guestRegistrationEnabled ? "signin_guest_enabled" : "signin")
      : "create";
    pendingRegistration = null;
    pendingRegistrationInvalid = false;
    let notice = readText(options.notice);
    try {
      pendingRegistration = readPendingRegistration();
      if (registered && status.owner_setup_pending !== true && endsWithSetup(pendingRegistration)
        && !(pendingRegistration.owner && pendingRegistration.response)) {
        const { owner } = pendingRegistration;
        pendingRegistration = null;
        enrollmentPurpose = "create";
        if (!owner && guestRegistrationEnabled) unlockMode = "create_guest";
        notice = [notice, owner ? OWNER_WAY : guestRecoveryWay(guestRegistrationEnabled)].filter(Boolean).join(" ");
      } else if (pendingRegistration) {
        enrollmentPurpose = pendingRegistration.intent.purpose;
        if (unlockName) unlockName.value = pendingRegistration.intent.public_name || "";
        if (pendingRegistration.response) unlockMode = "resume_registration";
        else {
          pendingRegistration = null;
          if (registered && guestRegistrationEnabled && unlockMode !== "resume_owner") {
            unlockMode = "retry_registration";
          }
        }
      }
    } catch (error) {
      if (pendingRegistrationInvalid) {
        unlockMode = "invalid_saved";
        renderUnlockMode({ registered, guestRegistrationEnabled });
        setUnlockStatus(error.message, "error");
        return;
      }
      if (!registered || status.owner_setup_pending === true) {
        renderUnlockMode({ registered, guestRegistrationEnabled });
        setUnlockStatus(error.message, "error");
        return;
      }
    }
    renderUnlockMode({ registered, guestRegistrationEnabled });
    setUnlockStatus(notice, "muted");
    // Enter goes on: from the name, or with the device's own check.
    (unlockName?.hidden === false && !unlockName.disabled ? unlockName
      : unlockFace?.hidden === false ? unlockPerson : unlockPrimary)?.focus?.();
  } catch (error) {
    // The page was opened again since, or Home is open.
    if (mine !== unlockShown) return;
    unlockMode = "signin";
    renderUnlockMode({ registered: true, guestRegistrationEnabled: false });
    setUnlockStatus(signInFailure("start", error).message, "error");
  }
}

// After the first passkey the landscape stays until the passphrase question lies
// over it, so a new owner sees no app before their Home has a passphrase.
let enrolledName = "";
let unlockHeld = false;
let unlockHideWanted = false;

// The name somebody just gave on the first page. Home has it only after the passphrase.
export function newOwnerName() { return enrolledName; }

export function releaseHomeUnlock() {
  const hide = unlockHeld && unlockHideWanted;
  unlockHeld = unlockHideWanted = false;
  if (hide) hideHomeUnlock();
}

// The sign-in picture stands there and nobody is answering anything: no passkey
// prompt, no sheet, no form. The passphrase field of a locked Home is part of it.
export function homeSignInIsIdle() {
  return !busy && unlockPanel?.hidden === false && unlockPanel.dataset.surface === "lock-face"
    && !document.querySelector("dialog[open]:not(.keys-face), .home-prompt:not([hidden])");
}

export function hideHomeUnlock() {
  if (!unlockPanel) {
    return;
  }
  if (unlockHeld) {
    unlockHideWanted = true;
    return;
  }
  unlockShown++;
  if (!unlockPanel.hidden && !walletSignin.managing) {
    void walletSignin.cancel();
  }
  forgetRecovery();
  const finish = () => {
    closeFaceKeys();
    unlockPanel.hidden = true;
    unlockPanel.setAttribute("aria-hidden", "true");
    unlockPanel.classList.remove("home-unlock-leaving");
    delete unlockPanel.dataset.mode;
    delete unlockPanel.dataset.surface;
    delete unlockPanel.dataset.flow;
    unlockPanel.style.removeProperty("--home-unlock-ground");
    setUnlockNameVisible(false);
    if (unlockName) unlockName.value = "";
    setUnlockStatus("", "muted");
    stopUnlockClock();
    window.clearInterval(lockLook);
    lockLook = 0;
  };
  if (unlockPanel.hidden || prefersReducedMotion()) {
    finish();
    return;
  }
  cancelUnlockLeave();
  unlockPanel.classList.add("home-unlock-leaving");
  unlockLeaveTimer = window.setTimeout(() => {
    unlockLeaveTimer = 0;
    finish();
  }, 320);
}

export function bindHomeUnlock({openTarget,signInEnded}={}) {
  if(openTarget)openSigninRequest=query=>openTarget('inbox',{query});
  recoveryFile?.addEventListener("change", selectRecoveryKit);
  // Another tab ended the sign-in: the windows here close now, too.
  window.addEventListener("storage", (event) => {
    if (event.key !== SIGN_IN_ENDS_KEY || Number(event.newValue)) return;
    if (!event.newValue) dropRecovery();
    homeLockStatus().catch(() => {});
    signInEnded?.();
  });
  window.addEventListener("pagehide", () => {
    void walletSignin.cancel();
    forgetRecovery();
  });
  enrollmentSwitch?.addEventListener("click", () => {
    if (busy || pendingRegistration || recoverySession) return;
    enrollmentPurpose = enrollmentPurpose === "create" ? "recover" : "create";
    clearRecoverySelection();
    setUnlockStatus("", "muted");
    renderEnrollmentChoice();
    if (enrollmentPurpose === "recover") recoveryFile?.click();
    else unlockName?.focus();
  });
  enrollmentDismiss?.addEventListener("click", dismissPendingSetup);
  recoverOwner?.addEventListener("click", () => {
    if (busy || recoverySession) return;
    unlockMode = "recover_owner";
    enrollmentPurpose = "recover";
    clearRecoverySelection();
    renderUnlockMode({ registered: true, guestRegistrationEnabled: guestRegistrationAvailable });
    setUnlockStatus("", "muted");
    ownerRecoveryCode?.focus();
  });
  unlockNotMe?.addEventListener("click", () => {
    forgetPerson();
    renderUnlockPerson();
    unlockPerson?.focus();
  });
  startFaceSignIn = () => startUnlock();
  const startUnlock = () => {
    if (unlockMode === "invalid_saved") {
      dismissInvalidPendingRegistration();
      return;
    }
    if (unlockMode === "recover_owner") {
      runOwnerRecovery().catch(reportUnlockError);
      return;
    }
    if (["create", "create_guest", "resume_owner", "resume_registration", "retry_registration"].includes(unlockMode)) {
      runPasskeyCreate().catch(reportUnlockError);
      return;
    }
    if(signinAvailability.connectors.length)void walletSignin.start({action:"signin",availability:signinAvailability});
    else runPasskeySignIn().catch(reportUnlockError);
  };
  unlockPrimary?.addEventListener("click", startUnlock);
  unlockCard?.addEventListener("keydown", (event) => {
    // An open suggestion or composed letter takes its own Enter first.
    if (event.key !== "Enter" || event.isComposing || event.target?.tagName !== "INPUT" || event.target.type === "file") return;
    event.preventDefault();
    if (!unlockPrimary?.disabled) startUnlock();
  });
  unlockPerson?.addEventListener("click", startUnlock);
  // First-visit entry on the lock face: the same guest enrollment the card's
  // secondary action opens, reachable without first failing a passkey prompt.
  unlockCreate?.addEventListener("click", () => {
    if (busy || !guestRegistrationAvailable) return;
    if (endsWithSetup(pendingRegistration)) pendingRegistration = null;
    forgetRecovery();
    enrollmentPurpose = "create";
    pendingRegistration = null;
    unlockMode = "create_guest";
    renderUnlockMode({ registered: true, guestRegistrationEnabled: true });
  });
  unlockSecondary?.addEventListener("click", () => {
    forgetRecovery();
    if (unlockMode === "resume_registration" || unlockMode === "retry_registration") {
      if (!clearPendingRegistration()) return;
      unlockMode = guestRegistrationAvailable ? "signin_guest_enabled" : "signin";
      renderUnlockMode({ registered: true, guestRegistrationEnabled: guestRegistrationAvailable });
      return;
    }
    if (unlockMode === "recover_owner") {
      if (ownerRecoveryCode) ownerRecoveryCode.value = "";
      unlockMode = guestRegistrationAvailable ? "signin_guest_enabled" : "signin";
      renderUnlockMode({ registered: true, guestRegistrationEnabled: guestRegistrationAvailable });
      return;
    }
    if (unlockMode === "signin_guest_enabled") {
      enrollmentPurpose = "create";
      unlockMode = "create_guest";
      renderUnlockMode({ registered: true, guestRegistrationEnabled: true });
      return;
    }
    if (unlockMode === "create_guest") {
      unlockMode = "signin_guest_enabled";
      renderUnlockMode({ registered: true, guestRegistrationEnabled: true });
      return;
    }
    runPasskeySignIn().catch(reportUnlockError);
  });
}

// The passphrase field stands on the sign-in picture (home-keys.js). Its arrow
// asks for the passkey first, in the way this Home signs people in.
let startFaceSignIn = () => {};

export function signInOnFace() { startFaceSignIn(); }

export function clearUnlockStatus(sentence) {
  if (!sentence || unlockFaceStatus?.textContent === sentence) setUnlockStatus("", "muted");
}

function closeFaceKeys() {
  document.querySelector("#home-unlock-keys > dialog")?.close?.();
}

// Asked once Home has refused the sign-in: is it over because nobody renewed it
// in time? With any other reason a later reload has nothing to say about it.
export function homeSignInRanOut() {
  const ends = signInEndsAt || Number(recall(SIGN_IN_ENDS_KEY));
  if (ends > 0 && Date.now() >= ends) return true;
  if (recall(SIGN_IN_ENDS_KEY)) remember(SIGN_IN_ENDS_KEY, "0");
  return false;
}

export function refreshHomeSession({ signal, fresh } = {}) {
  if (!fresh && sessionRefreshInFlight) {
    return sessionRefreshInFlight;
  }
  if (fresh) {
    sessionRefreshAbort?.abort();
  }
  const seq = ++sessionRefreshSeq;
  const controller = signal ? null : new AbortController();
  sessionRefreshAbort = controller;
  const deadline = controller ? window.setTimeout(() => {
    const error = new Error(say.english("home.home_session_refresh_timed_out"));
    error.name = "TimeoutError";
    controller.abort(error);
  }, SESSION_REFRESH_TIMEOUT_MS) : null;
  sessionRefreshInFlight = fetchJson("/api/auth/sessions/refresh", {
    method: "POST",
    signal: signal || controller.signal,
  })
    .then((response) => {
      if (seq !== sessionRefreshSeq) return response;
      if (signal?.aborted || controller?.signal.aborted) {
        const error = new Error(say.english("home.home_session_refresh_was_cancelled"));
        error.name = "AbortError";
        throw error;
      }
      setHomeAuthorityToken(response?.home_token, response);
      signedIn = response || {};
      // The one of the other tab has ended.
      if (othersHome) void takeBackCopies();
      othersHome = false;
      signInEndsAt = Number(response?.expires_at) * 1000 || 0;
      remember(SIGN_IN_ENDS_KEY, String(signInEndsAt || ""));
      return response;
    })
    .catch((error) => {
      if (seq === sessionRefreshSeq && isHomeAuthError(error)) {
        clearHomeAuthorityToken();
      }
      throw error;
    })
    .finally(() => {
      window.clearTimeout(deadline);
      if (seq === sessionRefreshSeq) {
        sessionRefreshInFlight = null;
        sessionRefreshAbort = null;
      }
    });
  return sessionRefreshInFlight;
}

// True until Home has answered this page's sign-out.
export let homeSignsOut = false;

// Resolves once the sign-in has ended, with Home's sentence when it is locked and
// still stops an app. A press ends only the sign-in of `shownPerson`, whose desktop
// was there: Home says so when somebody else signed in from another tab. A renewal
// may name them already; it counts only where no desktop came. `lock`: the person
// chose Lock Screen. A Home that opens by itself locks only for that.
export async function signOutHome(shownPerson, { lock = false } = {}) {
  elastosSheet.retireAll();
  homeSignsOut = true;
  const person = shownPerson || readText(signedIn.principal_id);
  try {
    const response = await fetch("/api/auth/sessions/sign-out", {
      method: "POST",
      headers: { "content-type": "application/json", ...(person && { "x-elastos-home-person": person }) },
      body: JSON.stringify({ lock }),
    });
    if (response.status === 412) {
      // What was copied last is of the person who works there now.
      othersHome = true;
      return response.text();
    }
    if (response.ok) {
      rememberLockedHere(true);
      return readText((await response.json().catch(() => null))?.lock_unfinished);
    }
    // Home can end the sign-in and fail in a later step. The summary answers
    // only a browser that is signed in.
    if (isHomeAuthError(response) || isHomeAuthError(await fetch("/api/apps/home/summary", { cache: "no-store" }))) {
      rememberLockedHere(true);
      // Home cannot lock for somebody whose sign-in had ended before. An owner
      // hears it when Home then stays open, or when nobody knows.
      if (!lock || signedIn.role !== "admin") return "";
      const status = await homeLockStatus().catch(() => null);
      return !status || status.opens_by_itself && !status.locked ? say("home.home_may_still_be_open_sign_in_and_choose") : "";
    }
    const detail = await response.text().catch(() => "");
    throw new Error(say.english("home.request_failed_status_status_text_value", { status: response.status, statusText: response.statusText, value: detail ? ` ${detail}` : "" }));
  } finally {
    homeSignsOut = false;
    clearHomeAuthorityToken();
  }
}

const PASSKEY_STEP_UP_TARGETS = new Set(["inbox", SYSTEM_APP_ID, "wallet"]);

export function canRequestAppPasskeyStepUp(targetId, operation) {
  if (targetId === "marketplace" && operation === "web-access.allow") return true;
  if (targetId === "marketplace") return operation === "protected_content.default_pool.connect";
  return PASSKEY_STEP_UP_TARGETS.has(targetId);
}

const PASSKEY_NOT_CONFIRMED = () => say("home.you_did_not_confirm_with_your_passkey_so_home");

// A caller that owns no sheet still loses its passkey at a lock and a person switch.
export async function requestPasskeyStepUp(appToken, operation, request, { signal } = {}) {
  if (!window.PublicKeyCredential) {
    throw new Error(say.english("home.passkey_verification_is_unavailable_in_this"));
  }
  const lockSignal = questionSignal(signal);
  throwIfLockAborted(lockSignal);
  let ceremonyId = "";
  const release = (id) => answeredInTime(fetchJson("/api/auth/passkey-step-up/cancel", {
    method: "POST",
    body: JSON.stringify({
      schema: "elastos.auth.passkey-step-up.cancel.request/v1",
      ceremony_id: id,
    }),
  })).catch(() => {});
  try {
    const begin = await answeredInTime(fetchJson("/api/auth/passkey-step-up/begin", {
      method: "POST",
      signal: lockSignal,
      body: JSON.stringify({
        schema: "elastos.auth.passkey-step-up.begin.request/v1",
        app_token: appToken,
        operation,
        request,
      }),
    }), (late) => release(late.ceremony_id));
    throwIfLockAborted(lockSignal);
    ceremonyId = readText(begin?.ceremony_id);
    if (
      begin?.schema !== "elastos.auth.passkey-step-up.begin.result/v1"
      || !ceremonyId
      || !begin?.options
    ) {
      throw new Error(say.english("home.passkey_verification_returned_an_invalid"));
    }
    const credential = await navigator.credentials.get({
      ...toRequestOptions(begin.options),
      signal: lockSignal,
    });
    throwIfLockAborted(lockSignal);
    if (!credential) {
      throw Object.assign(new Error(say.english("home.passkey_verification_was_cancelled")), { name: "NotAllowedError" });
    }
    const response = await fetchJson("/api/auth/passkey-step-up/complete", {
      method: "POST",
      signal: lockSignal,
      body: JSON.stringify({
        schema: "elastos.auth.passkey-step-up.complete.request/v1",
        ceremony_id: ceremonyId,
        response: serializeAssertionCredential(credential),
      }),
    });
    throwIfLockAborted(lockSignal);
    const stepUpToken = readText(response?.step_up_token);
    if (
      response?.schema !== "elastos.auth.passkey-step-up.complete.result/v1"
      || !stepUpToken
    ) {
      throw new Error(say.english("home.passkey_verification_did_not_return_step_up"));
    }
    ceremonyId = "";
    return stepUpToken;
  } catch (error) {
    if (ceremonyId) await release(ceremonyId);
    // The browser's own words for a passkey that was not used are not for people.
    if (["NotAllowedError", "AbortError"].includes(error?.name)) {
      throw Object.assign(new Error(PASSKEY_NOT_CONFIRMED()), { name: error.name });
    }
    throw error;
  }
}

const CLI_MINT_WAITING = "/api/home/cli-mint/waiting";
const CLI_MINT_BEGIN = "/api/home/cli-mint/begin";
const CLI_MINT_APPROVE = "/api/home/cli-mint/approve";
const CLI_MINT_CANCEL = "/api/home/cli-mint/cancel";
const CLI_MINT_WAITING_SCHEMA = "elastos.home.cli-mint.waiting/v1";
const CLI_MINT_WAITING_RESULT = "elastos.home.cli-mint.waiting.result/v1";
const CLI_MINT_BEGIN_SCHEMA = "elastos.home.cli-mint.begin/v1";
const CLI_MINT_BEGIN_RESULT = "elastos.home.cli-mint.begin.result/v1";
const CLI_MINT_APPROVE_SCHEMA = "elastos.home.cli-mint.approve/v1";
const CLI_MINT_APPROVE_RESULT = "elastos.home.cli-mint.approve.result/v1";
const CLI_MINT_CANCEL_SCHEMA = "elastos.home.cli-mint.cancel/v1";
let cliMintTimer = 0;
let cliMintBound = false;
let cliMintGeneration = 0;
// An owner who signed in with a wallet closed the note about a waiting terminal.
let cliMintNoteClosed = false;
// Ends on Escape, Cancel, a person switch and a lock.
const cliMintWork = elastosSheet.run(() => stopHomeCliMintWatch());

// The terminal prints this same code. It is the first eight hex characters of
// the request id, in upper case, with a hyphen in the middle. It is not the secret.
export function terminalRequestCode(requestId) {
  const id = String(requestId || "");
  if (!/^[0-9a-f]{32}$/.test(id)) return "";
  const head = id.slice(0, 8).toUpperCase();
  return `${head.slice(0, 4)}-${head.slice(4)}`;
}

function bindHomeCliMintPrompt() {
  if (cliMintBound || !cliMintApprove || !cliMintCancel) return;
  cliMintBound = true;
  cliMintApprove.addEventListener("click", () => {
    approveHomeCliMintRequest().catch((error) => setCliMintStatus(cliMintFailure(error), "error"));
  });
  const cancel = () => {
    if (closeCliMintNote()) return;
    (cliMintPrompt?.dataset.mode === "pick" ? cancelShownHomeCliMintPicker() : cancelShownHomeCliMint())
      .catch((error) => setCliMintStatus(cliMintFailure(error), "error"));
  };
  cliMintCancel.addEventListener("click", cancel);
  window.addEventListener("keydown", (event) => {
    if (!cliMintPrompt || cliMintPrompt.hidden || !isTopQuestion(cliMintPrompt)) return;
    keepTab(event, cliMintPrompt);
    if (event?.key !== "Escape") return;
    event.preventDefault?.();
    event.stopImmediatePropagation?.();
    cancel();
  });
}

function setCliMintStatus(message, tone) {
  if (!cliMintStatus) return;
  cliMintStatus.textContent = say.again(message || "");
  cliMintStatus.hidden = !message;
  cliMintStatus.dataset.tone = tone || "muted";
}

function clearCliMintChoices() {
  if (!cliMintChoices) return;
  while (cliMintChoices.firstChild) {
    cliMintChoices.removeChild(cliMintChoices.firstChild);
  }
  cliMintChoices.hidden = true;
}

function setCliMintActionsVisible(visible) {
  if (cliMintApprove) cliMintApprove.hidden = !visible;
  if (cliMintCancel) cliMintCancel.hidden = !visible;
}

function hideHomeCliMintPrompt() {
  if (!cliMintPrompt) return;
  if (!cliMintPrompt.hidden) cliMintPrompt.hidden = true;  // the windows are told of each time it goes
  cliMintPrompt.setAttribute("aria-hidden", "true");
  delete cliMintPrompt.dataset.requestId;
  delete cliMintPrompt.dataset.shown;
  delete cliMintPrompt.dataset.mode;
  delete cliMintPrompt.dataset.choiceKey;
  clearCliMintChoices();
  setCliMintActionsVisible(true);
  if (cliMintCancel) cliMintCancel.textContent = say("home.cancel");
  if (cliMintTitle) cliMintTitle.textContent = say("home.allow_this_terminal");
  setCliMintStatus("", "muted");
}

// Only a passkey session answers a terminal. An owner who signed in with a
// wallet reads that one waits and what to do; closing it answers nothing.
function showCliMintNote(signIn) {
  if (cliMintNoteClosed || cliMintPrompt.dataset.mode === "note") return;
  hideHomeCliMintPrompt();
  bindHomeCliMintPrompt();
  cliMintPrompt.dataset.mode = "note";
  if (cliMintCopy) cliMintCopy.textContent = say("home.a_terminal_is_waiting_for_your_answer_sign_in", { signIn });
  if (cliMintApprove) cliMintApprove.hidden = true;
  if (cliMintCancel) cliMintCancel.textContent = say("home.close");
  cliMintPrompt.hidden = false;
  cliMintPrompt.setAttribute("aria-hidden", "false");
  cliMintCancel?.focus();
}

function closeCliMintNote() {
  if (cliMintPrompt?.dataset.mode !== "note") return false;
  cliMintNoteClosed = true;
  hideHomeCliMintPrompt();
  return true;
}

function showHomeCliMintPrompt(request) {
  if (!cliMintPrompt) return;
  bindHomeCliMintPrompt();
  const requestId = readText(request && request.request_id);
  const code = terminalRequestCode(requestId);
  if (!code) return;
  cliMintPrompt.dataset.mode = "approve";
  cliMintPrompt.dataset.requestId = requestId;
  delete cliMintPrompt.dataset.shown;
  delete cliMintPrompt.dataset.choiceKey;
  clearCliMintChoices();
  setCliMintActionsVisible(true);
  if (cliMintTitle) cliMintTitle.textContent = say("home.allow_this_terminal");
  if (cliMintCopy) {
    // Home writes the summary of a request that covers one change only.
    const change = readText(request.summary);
    elastosSheet.fill(cliMintCopy, change
      ? say.parts("home.terminal_request_code_asks_for_one_change", {
        code, change: { name: say.again(change) },
      })
      : [say("home.terminal_request_code_is_waiting_for", { code })]);
    // Home takes the answer only with the sentence that stands here, in its own words.
    if (change) cliMintPrompt.dataset.shown = request.summary;
  }
  cliMintPrompt.hidden = false;
  cliMintPrompt.setAttribute("aria-hidden", "false");
  cliMintCancel?.focus();
}

function showCliMintPicker(requests) {
  if (!cliMintPrompt) return;
  bindHomeCliMintPrompt();
  clearCliMintChoices();
  const rows = [];
  for (const request of requests) {
    const requestId = readText(request && request.request_id);
    const code = terminalRequestCode(requestId);
    if (!code) continue;
    rows.push({ request, requestId, code });
  }
  cliMintPrompt.dataset.mode = "pick";
  delete cliMintPrompt.dataset.requestId;
  delete cliMintPrompt.dataset.shown;
  cliMintPrompt.dataset.choiceKey = rows.map((row) => row.requestId).join(",");
  if (cliMintTitle) cliMintTitle.textContent = say("home.choose_a_terminal");
  if (cliMintCopy) {
    const codes = rows.map((row) => row.code).join(", ");
    cliMintCopy.textContent = rows.length > 1
      ? say("home.more_than_one_terminal_is_waiting_choose_the", { codes })
      : say("home.choose_this_terminal_only_if_its_code_matches", { codes });
  }
  if (cliMintChoices && document.createElement) {
    for (const row of rows) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "home-prompt-button home-cli-mint-choice";
      button.textContent = row.code;
      button.dataset.requestId = row.requestId;
      button.addEventListener("click", () => {
        showHomeCliMintPrompt(row.request);
      });
      cliMintChoices.appendChild(button);
    }
    cliMintChoices.hidden = rows.length === 0;
  }
  if (cliMintApprove) cliMintApprove.hidden = true;
  if (cliMintCancel) cliMintCancel.hidden = false;
  cliMintPrompt.hidden = false;
  cliMintPrompt.setAttribute("aria-hidden", "false");
  const firstChoice = cliMintChoices?.firstChild;
  if (firstChoice && typeof firstChoice.focus === "function") {
    firstChoice.focus();
  } else {
    cliMintPrompt.focus?.();
  }
}

function showWaitingRequests(pending, preferPicker) {
  if (pending.length > 1 || preferPicker) {
    showCliMintPicker(pending);
    return;
  }
  showHomeCliMintPrompt(pending[0]);
}

function boundRequestId() {
  if (!cliMintPrompt || cliMintPrompt.hidden || cliMintPrompt.dataset.mode === "pick") return "";
  return readText(cliMintPrompt.dataset.requestId);
}

function noteOtherWaitingRequests(bound, pending) {
  if (!pending || pending.length < 2) return;
  if (cliMintStatus && cliMintStatus.dataset.tone === "error") return;
  const others = pending.length - 1;
  const code = terminalRequestCode(bound);
  const lead = say("home.others_other_terminals_are_also_waiting", { others });
  const message = `${lead}. This prompt stays ${code}.`;
  if (cliMintStatus && cliMintStatus.textContent === message) return;
  setCliMintStatus(message, "muted");
}

export function stopHomeCliMintWatch() {
  watchPublisherTrust(false);
  window.clearInterval(cliMintTimer);
  cliMintTimer = 0;
  // Nothing is sent here: the next person must not answer for this one.
  cliMintGeneration += 1;
  cliMintNoteClosed = false;
  cliMintWork.end();
  hideHomeCliMintPrompt();
}

export function startHomeCliMintWatch() {
  watchPublisherTrust(true);
  if (cliMintTimer) return;
  refreshHomeCliMintPrompt().catch(() => {});
  cliMintTimer = window.setInterval(promptLook(() => {
    refreshHomeCliMintPrompt().catch(() => {});
  }, "#home-cli-mint-prompt"), 2000);
}

export async function refreshHomeCliMintPrompt() {
  if (cliMintWork.busy || !cliMintPrompt) return;
  const generation = cliMintGeneration;
  let waiting;
  try {
    waiting = await fetchJson(CLI_MINT_WAITING, {
      method: "POST",
      body: JSON.stringify({ schema: CLI_MINT_WAITING_SCHEMA, shows_changes: true }),
    });
  } catch (error) {
    if (generation === cliMintGeneration && isHomeAuthError(error)) {
      stopHomeCliMintWatch();
    }
    return;
  }
  if (generation !== cliMintGeneration || cliMintWork.busy) return;
  if (waiting?.schema !== CLI_MINT_WAITING_RESULT || !Array.isArray(waiting.requests)) return;
  const signIn = readText(waiting.sign_in);
  if (signIn) {
    showCliMintNote(signIn);
    return;
  }
  cliMintNoteClosed = false;
  const pending = waiting.requests.filter((item) => item
    && item.status === "pending"
    && terminalRequestCode(readText(item.request_id)));
  const bound = boundRequestId();
  if (bound && pending.some((item) => readText(item.request_id) === bound)) {
    noteOtherWaitingRequests(bound, pending);
    return;
  }
  if (bound) {
    hideHomeCliMintPrompt();
    return;
  }
  if (pending.length === 0) {
    hideHomeCliMintPrompt();
    return;
  }
  const picking = cliMintPrompt.dataset.mode === "pick" && !cliMintPrompt.hidden;
  const choiceKey = pending.map((item) => readText(item.request_id)).join(",");
  if (picking && cliMintPrompt.dataset.choiceKey === choiceKey) return;
  showWaitingRequests(pending, picking);
}

function cliMintFailure(error) {
  const name = String(error && error.name || "");
  const message = String(error && error.message || "");
  if (name === "NotAllowedError" || name === "AbortError") {
    return say("home.no_passkey_was_used_the_terminal_was_not");
  }
  if (!Number(error && error.status) && error instanceof TypeError) {
    if (error.cliMintBegun) {
      return say("home.home_is_not_responding_run_the_command_again");
    }
    return HOME_SILENT();
  }
  if (/already waiting for approval/.test(message)) {
    return say("home.this_request_has_already_started_select");
  }
  if (/already decided|was refused|was cancelled/.test(message) || error.cliMintBegun) {
    return say("home.home_did_not_approve_the_terminal_run_the");
  }
  return say("home.home_did_not_approve_the_terminal_select_use");
}

function markCliMintBegun(error) {
  if (error && typeof error === "object") error.cliMintBegun = true;
  return error;
}

async function cancelCliMintRequest(requestId) {
  await fetchJson(CLI_MINT_CANCEL, {
    method: "POST",
    body: JSON.stringify({
      schema: CLI_MINT_CANCEL_SCHEMA,
      request_id: requestId,
    }),
  });
}

async function cancelShownHomeCliMintPicker() {
  const choiceKey = readText(cliMintPrompt && cliMintPrompt.dataset.choiceKey);
  const requestIds = choiceKey.split(",").map((value) => readText(value)).filter(Boolean);
  if (!requestIds.length || !cliMintPrompt || cliMintPrompt.dataset.mode !== "pick") {
    return;
  }
  if (cliMintWork.busy) return;
  const current = cliMintWork.begin();
  try {
    for (const requestId of requestIds) {
      if (!current.live()) return;
      await cancelCliMintRequest(requestId);
    }
    if (!current.live()) return;
    hideHomeCliMintPrompt();
  } catch (error) {
    if (!current.live()) return;
    sayNotCancelled(error);
  } finally {
    current.done();
  }
}

function sayNotCancelled(error) {
  setCliMintStatus(/already decided/.test(String(error && error.message || "")) ? say("home.too_late_to_cancel_if_the_terminal_received")
    : !Number(error && error.status) && error instanceof TypeError ? HOME_SILENT()
    : say("home.home_could_not_cancel_this_terminal_request"), "error");
}

export async function cancelShownHomeCliMint() {
  const requestId = readText(cliMintPrompt && cliMintPrompt.dataset.requestId);
  if (!requestId || (cliMintPrompt && cliMintPrompt.dataset.mode === "pick")) return;
  cliMintGeneration += 1;
  const current = cliMintWork.begin();
  try {
    await cancelCliMintRequest(requestId);
    if (!current.live()) return;
    hideHomeCliMintPrompt();
  } catch (error) {
    if (!current.live()) return;
    sayNotCancelled(error);
  } finally {
    current.done();
  }
}

// Begin the waiting request, then ask for the passkey, then approve.
// Approve is not called unless begin returned a challenge.
export async function approveHomeCliMintRequest() {
  if (!window.PublicKeyCredential) {
    throw new Error(say.english("home.passkeys_are_not_available_in_this_browser"));
  }
  const requestId = readText(cliMintPrompt && cliMintPrompt.dataset.requestId);
  if (!requestId || cliMintWork.busy || (cliMintPrompt && cliMintPrompt.dataset.mode === "pick")) return;
  const shown = cliMintPrompt.dataset.shown;
  throwIfLockAborted(homeLockSignal());
  // Escape sends its own cancel. After a lock or a person switch nothing may be sent.
  const current = cliMintWork.begin();
  if (cliMintApprove) cliMintApprove.disabled = true;
  let begun = false;
  try {
    const begin = await fetchJson(CLI_MINT_BEGIN, {
      method: "POST",
      signal: current.signal,
      body: JSON.stringify({
        schema: CLI_MINT_BEGIN_SCHEMA,
        request_id: requestId,
        shown,
      }),
    });
    if (!current.live()) return;
    if (begin?.schema !== CLI_MINT_BEGIN_RESULT || !begin.options || begin.request_id !== requestId) {
      throw new Error(say.english("home.home_could_not_start_the_terminal_approval"));
    }
    begun = true;
    let credential;
    try {
      credential = await navigator.credentials.get({
        ...toRequestOptions(begin.options),
        signal: current.signal,
      });
    } catch (error) {
      throw markCliMintBegun(error);
    }
    if (!current.live()) return;
    if (!credential) {
      await cancelCliMintRequest(requestId).catch(() => {});
      if (current.live()) hideHomeCliMintPrompt();
      return;
    }
    let approved;
    try {
      approved = await fetchJson(CLI_MINT_APPROVE, {
        method: "POST",
        signal: current.signal,
        body: JSON.stringify({
          schema: CLI_MINT_APPROVE_SCHEMA,
          request_id: requestId,
          response: serializeAssertionCredential(credential),
        }),
      });
    } catch (error) {
      throw markCliMintBegun(error);
    }
    if (!current.live()) return;
    if (approved?.schema !== CLI_MINT_APPROVE_RESULT || approved.status !== "approved" || approved.request_id !== requestId) {
      throw markCliMintBegun(new Error(say.english("home.home_did_not_approve_the_terminal")));
    }
    hideHomeCliMintPrompt();
  } catch (error) {
    if (!current.live()) return;
    if (begun) {
      await cancelCliMintRequest(requestId).catch(() => {});
      if (!current.live()) return;
    }
    setCliMintStatus(cliMintFailure(error), "error");
    throw error;
  } finally {
    current.done();
    if (cliMintApprove) cliMintApprove.disabled = false;
    if (cliMintCancel) cliMintCancel.disabled = false;
  }
}

// Adds another passkey to the signed-in account: a fresh approval with the
// current one (the step-up System updates use), then the new one. Home bound
// both to the System launch that asked; the server accepts only an owner
// (admin) and gives the new one that account. Errors are one plain sentence.
export async function addAccountPasskey(appToken, { signal: given } = {}) {
  if (!window.PublicKeyCredential) {
    throw new Error(say.english("home.passkeys_are_not_available_in_this_browser"));
  }
  let stage = "approve";
  const signal = questionSignal(given);
  try {
    const stepUpToken = await requestPasskeyStepUp(appToken, "auth.passkey.add", {
      schema: "elastos.auth.passkey.add.intent/v1",
    }, { signal });
    stage = "begin";
    const begin = await answeredInTime(fetchJson("/api/auth/passkey/add/begin", {
      method: "POST",
      signal,
      body: JSON.stringify({
        schema: "elastos.auth.passkey.add.begin.request/v1",
        app_token: appToken,
        step_up_token: stepUpToken,
      }),
    }));
    if (
      begin?.schema !== "elastos.auth.passkey.add.begin/v1"
      || !boundedString(begin.ceremony_id, 128)
      || !begin.options?.publicKey?.user
    ) {
      throw new Error(say.english("home.invalid_passkey_add_challenge"));
    }
    stage = "create";
    const credential = await navigator.credentials.create({ ...toCreationOptions(begin.options), signal });
    if (!credential) {
      throw Object.assign(new Error(say.english("home.passkey_creation_was_cancelled")), { name: "NotAllowedError" });
    }
    signal.throwIfAborted();
    stage = "complete";
    const response = await fetchJson("/api/auth/passkey/add/complete", {
      method: "POST",
      signal,
      body: JSON.stringify({
        schema: "elastos.auth.passkey.add.complete.request/v1",
        app_token: appToken,
        ceremony_id: begin.ceremony_id,
        response: serializeCreatedCredential(credential),
      }),
    });
    if (response?.schema !== "elastos.auth.passkey.add.result/v1" || !readText(response.role)) {
      throw new Error(say.english("home.invalid_passkey_add_result"));
    }
    return { role: readText(response.role) };
  } catch (error) {
    throw new Error(passkeyAddFailure(stage, error));
  }
}

function passkeyAddFailure(stage, error) {
  const status = Number(error && error.status) || 0;
  const name = String(error && error.name || "");
  const cancelled = name === "NotAllowedError" || name === "AbortError";
  if (stage === "approve") {
    return cancelled
      ? say("home.your_current_passkey_was_not_confirmed_select")
      : say("home.home_could_not_confirm_your_current_passkey");
  }
  if (stage === "create") {
    if (cancelled) return say("home.no_new_passkey_was_created_select_add_passkey");
    if (name === "InvalidStateError") {
      return say("home.this_device_already_has_this_passkey_use");
    }
    return say("home.this_browser_could_not_create_a_passkey_try");
  }
  if (!status && (error instanceof TypeError || name === "TimeoutError")) {
    return HOME_SILENT();
  }
  return say("home.home_did_not_add_the_passkey_select_add");
}

function renderUnlockChecking() {
  if (unlockTitle) {
    unlockTitle.textContent = say("home.sign_in");
  }
  if (unlockCopy) {
    unlockCopy.textContent = say("home.sign_in_to_your_apps_and_desktop");
  }
  if (unlockPrimary) {
    unlockPrimary.textContent = say("home.sign_in");
    unlockPrimary.disabled = true;
  }
  if (unlockSecondary) {
    unlockSecondary.hidden = true;
  }
  setUnlockNameVisible(false);
  if (unlockFace) {
    unlockFace.hidden = unlockPanel?.dataset.surface !== "lock-face";
  }
  if (unlockCard) {
    unlockCard.hidden = unlockPanel?.dataset.surface === "lock-face";
  }
  if (unlockPanel?.dataset.surface === "lock-face") {
    startUnlockClock();
  } else {
    stopUnlockClock();
  }
  setUnlockStatus(say("home.one_moment"), "muted");
}

function renderUnlockMode({ registered, guestRegistrationEnabled }) {
  const resumingOwner = unlockMode === "resume_owner";
  const resumingRegistration = unlockMode === "resume_registration";
  const retryingRegistration = unlockMode === "retry_registration";
  const invalidSaved = unlockMode === "invalid_saved";
  const recoveringOwner = unlockMode === "recover_owner";
  const creatingGuest = unlockMode === "create_guest" || retryingRegistration;
  const creatingAdmin = unlockMode === "create" || resumingOwner;
  const showFace = registered && !creatingGuest && !resumingOwner && !resumingRegistration && !invalidSaved && !recoveringOwner && unlockMode !== "unsupported";
  if (unlockTitle) {
    unlockTitle.textContent = invalidSaved ? say("home.saved_setup_needs_attention") : recoveringOwner ? say("home.recover_this_home") : resumingOwner || resumingRegistration || retryingRegistration ? say("home.resume_setup") : creatingGuest ? say("home.create_guest_account") : (registered ? say("home.sign_in") : say("home.welcome_to_your_home"));
  }
  if (unlockCopy) {
    if (invalidSaved) {
      unlockCopy.textContent = say("home.dismiss_the_saved_setup_data_then_sign_in_or");
    } else if (recoveringOwner) {
      unlockCopy.textContent = say("home.lost_your_passkey_on_the_computer_running", { ownerRecoveryCommand: ownerRecoveryCommand(location) });
    } else if (resumingOwner) {
      unlockCopy.textContent = say("home.finish_the_passkey_setup_already_verified_by");
    } else if (creatingGuest) {
      unlockCopy.textContent = say("home.use_a_passkey_to_create_your_own_guest");
    } else {
      unlockCopy.textContent = registered
        ? say("home.sign_in_to_your_apps_and_desktop")
        : WELCOME();
    }
  }
  if (unlockPrimary) {
    unlockPrimary.textContent = invalidSaved ? say("home.dismiss") : resumingOwner ? say("home.resume_home_setup") : registered && !creatingGuest ? say("home.sign_in") : say("home.continue");
    unlockPrimary.disabled = unlockMode === "unsupported" && !(signinAvailability.connectors.length);
  }
  if (unlockSecondary) {
    unlockSecondary.hidden = invalidSaved || !registered || !guestRegistrationEnabled && !resumingRegistration && !retryingRegistration && !recoveringOwner;
    unlockSecondary.textContent = creatingGuest || resumingRegistration || retryingRegistration || recoveringOwner ? say("home.back_to_sign_in") : say("home.create_guest_account");
  }
  if (unlockPanel) {
    unlockPanel.dataset.surface = showFace ? "lock-face" : "neutral";
    if (showFace) {
      unlockPanel.dataset.flow = "picker";
      unlockPanel.style.setProperty("--home-unlock-ground", 'url("/apps/home/gui/wallpaper.webp")');
    } else {
      delete unlockPanel.dataset.flow;
      unlockPanel.style.removeProperty("--home-unlock-ground");
    }
  }
  if (unlockFace) {
    unlockFace.hidden = !showFace;
  }
  if (unlockCreate) {
    unlockCreate.hidden = !(showFace && guestRegistrationEnabled);
    unlockCreate.disabled = unlockMode === "unsupported";
  }
  if (unlockCard) {
    unlockCard.hidden = showFace;
  }
  renderUnlockPerson();
  if (unlockPerson) unlockPerson.disabled = unlockMode === "unsupported" && !(signinAvailability.connectors.length);
  if (showFace) {
    startUnlockClock();
    unlockFaceShown?.().catch((error) => console.warn("home could not ask for its passphrase", error));
  } else {
    closeFaceKeys();
    stopUnlockClock();
  }
  // A guest cannot bring an account from another Home here, so only setup offers it.
  if (enrollmentSwitch) enrollmentSwitch.hidden = !creatingAdmin;
  renderEnrollmentChoice();
  const publicOwnerSetup = creatingAdmin && window.location.protocol === "https:";
  if (ownerToken) {
    ownerToken.hidden = !publicOwnerSetup;
    if (!publicOwnerSetup) ownerToken.value = "";
  }
  if (ownerTokenLabel) ownerTokenLabel.hidden = !publicOwnerSetup;
  if (ownerRecoveryCode) {
    ownerRecoveryCode.hidden = !recoveringOwner;
    if (!recoveringOwner) ownerRecoveryCode.value = "";
  }
  if (ownerRecoveryCodeLabel) ownerRecoveryCodeLabel.hidden = !recoveringOwner;
}

function renderUnlockPerson() {
  if (unlockPersonName) {
    unlockPersonName.textContent = unlockPersonLabel;
    unlockPersonName.hidden = !unlockPersonLabel;
  }
  if (unlockGreeting) unlockGreeting.hidden = !unlockPersonLabel;
  if (unlockDaytime) unlockDaytime.textContent = daytime(new Date().getHours());
  if (unlockNotMe) unlockNotMe.hidden = !unlockPersonLabel;
  if (unlockMonogram) {
    // The account's initial; the ElastOS "e" only when no name is known.
    unlockMonogram.textContent = [...unlockPersonLabel.trim()][0]?.toUpperCase() || "e";
  }
  if (unlockPerson) {
    const personLabel = unlockPersonLabel
      ? say("home.sign_in_as_unlock_person_label", { unlockPersonLabel })
      : say("home.sign_in");
    unlockPerson.setAttribute("aria-label", personLabel);
    unlockPerson.title = personLabel;
  }
}

function boundedString(value, max) {
  return typeof value === "string" && value.length > 0 && value.length <= max
    && new TextEncoder().encode(value).length <= max;
}

function exactKeys(value, keys) {
  return value && typeof value === "object" && !Array.isArray(value)
    && Object.keys(value).sort().join(",") === [...keys].sort().join(",");
}

function validatePendingRegistration(pending) {
  const validName = name => boundedString(name, 64)
    && new TextEncoder().encode(name).length <= 64
    && !/[\x00-\x1f\x7f-\x9f/\\]/.test(name) && name === name.trim().replace(/\s+/g, " ");
  const intent = pending?.intent;
  const validIntent = exactKeys(intent, ["purpose"]) && intent.purpose === "recover"
    || exactKeys(intent, ["purpose", "public_name"]) && intent.purpose === "create" && validName(intent.public_name);
  const response = pending?.response;
  const validResponse = response === null || exactKeys(response, ["id", "rawId", "type", "response", ...(Object.hasOwn(response || {}, "authenticatorAttachment") ? ["authenticatorAttachment"] : [])])
    && (response.authenticatorAttachment === undefined || response.authenticatorAttachment === null
      || ["platform", "cross-platform"].includes(response.authenticatorAttachment))
    && response.type === "public-key" && boundedString(response.id, 8192) && boundedString(response.rawId, 8192)
    && exactKeys(response.response, ["clientDataJson", "attestationObject", ...(Object.hasOwn(response.response || {}, "transports") ? ["transports"] : [])])
    && (response.response.transports === undefined || Array.isArray(response.response.transports)
      && response.response.transports.length <= 8 && response.response.transports.every(value => boundedString(value, 64)))
    && boundedString(response.response.clientDataJson, 4096) && boundedString(response.response.attestationObject, 32768);
  if (!exactKeys(pending, ["schema", "created_at", "expires_at", "intent", "ceremony_id", "response", ...(Object.hasOwn(pending || {}, "owner") ? ["owner"] : [])])
    || pending.schema !== PENDING_REGISTRATION_KEY || !validIntent || !validResponse
    || !(pending.owner === undefined || pending.owner === true)
    || !(pending.ceremony_id === null || boundedString(pending.ceremony_id, 128))
    || response !== null && pending.ceremony_id === null
    || !Number.isSafeInteger(pending.created_at) || pending.created_at < 0
    || !Number.isSafeInteger(pending.expires_at) || pending.expires_at - pending.created_at !== PENDING_REGISTRATION_MS) {
    pendingRegistrationInvalid = true;
    throw new Error(say.english("home.saved_home_setup_is_invalid_dismiss_it_then"));
  }
  // This page wrote the attempt earlier, so a later time in it means that the computer's clock was put back
  // meanwhile. The attempt stays, and its time counts from now: it never lasts longer than before.
  const now = Date.now();
  if (pending.created_at > now) {
    pending.created_at = now;
    pending.expires_at = now + PENDING_REGISTRATION_MS;
  }
  if (pending.expires_at <= now) {
    pendingRegistrationInvalid = true;
    throw new Error(say.english("home.saved_home_setup_expired_dismiss_it_then_use"));
  }
  return pending;
}

function readPendingRegistration() {
  let raw;
  try {
    raw = window.sessionStorage.getItem(PENDING_REGISTRATION_KEY);
  } catch (_) {
    throw new Error(say.english("home.home_cannot_read_setup_retry_data_check"));
  }
  if (raw === null) return null;
  if (typeof raw !== "string" || raw.length > MAX_PENDING_REGISTRATION_CHARS) {
    pendingRegistrationInvalid = true;
    throw new Error(say.english("home.saved_home_setup_is_invalid_dismiss_it_before"));
  }
  let pending;
  try { pending = JSON.parse(raw); }
  catch (_) {
    pendingRegistrationInvalid = true;
    throw new Error(say.english("home.saved_home_setup_is_invalid_dismiss_it_before"));
  }
  return validatePendingRegistration(pending);
}

function savePendingRegistration(pending) {
  validatePendingRegistration(pending);
  const raw = JSON.stringify(pending);
  if (raw.length > MAX_PENDING_REGISTRATION_CHARS) throw new Error(say.english("home.home_setup_retry_data_is_too_large"));
  try {
    window.sessionStorage.setItem(PENDING_REGISTRATION_KEY, raw);
  } catch (_) {
    throw new Error(say.english("home.home_cannot_save_setup_retry_data_check"));
  }
}

function dropPendingRegistration() {
  try { window.sessionStorage.removeItem(PENDING_REGISTRATION_KEY); }
  catch (_) { throw new Error(say.english("home.home_cannot_clear_setup_retry_data_check_2")); }
  pendingRegistration = null;
}

function clearPendingRegistration() {
  try {
    window.sessionStorage.removeItem(PENDING_REGISTRATION_KEY);
  } catch (_) {
    setUnlockStatus(say("home.home_cannot_clear_setup_retry_data_check"), "error");
    return false;
  }
  pendingRegistration = null;
  pendingRegistrationInvalid = false;
  return true;
}

function dismissInvalidPendingRegistration() {
  if (busy || unlockMode !== "invalid_saved" || !pendingRegistrationInvalid) return;
  if (clearPendingRegistration()) showHomeUnlock(unlockCallback).catch(reportUnlockError);
}

function dismissPendingSetup() {
  if (busy) return;
  if (unlockMode === "invalid_saved" && pendingRegistrationInvalid) {
    dismissInvalidPendingRegistration();
    return;
  }
  if (!pendingRegistration || pendingRegistration.response) return;
  if (!clearPendingRegistration()) return;
  void showHomeUnlock(unlockCallback).catch(reportUnlockError);
  setUnlockStatus(say("home.you_can_change_your_display_name_and_start"), "muted");
}

const WELCOME = () => say("home.what_should_your_friends_call_you");

function renderEnrollmentChoice() {
  const enrolling = ["create", "create_guest", "resume_owner", "resume_registration", "retry_registration"].includes(unlockMode);
  const purpose = pendingRegistration?.intent.purpose || enrollmentPurpose;
  if (enrollmentSwitch) {
    enrollmentSwitch.textContent = purpose === "create" ? say("home.i_already_have_a_home") : say("home.back");
    enrollmentSwitch.disabled = busy || !!pendingRegistration || !!recoverySession;
  }
  if (unlockNext) unlockNext.hidden = !enrolling || purpose !== "create" || !!pendingRegistration || unlockMode === "resume_owner";
  if (enrollmentDismiss) {
    enrollmentDismiss.hidden = !(pendingRegistration && !pendingRegistration.response && !busy);
    enrollmentDismiss.textContent = say("home.change_name_start_over");
  }
  setUnlockNameVisible(enrolling && purpose === "create");
  if (unlockName) unlockName.disabled = !!(pendingRegistration?.response);
  if (enrolling && unlockCopy) unlockCopy.textContent = purpose === "recover"
    ? say("home.choose_your_recovery_kit_first_home_will_then")
    : WELCOME();
  const recoveringOwner = unlockMode === "recover_owner";
  const recovering = enrolling && purpose === "recover" || recoveringOwner;
  if (recovering && recoveryKitPanel?.hidden) void noteLockedRecovery();
  if (recoveryKitPanel) recoveryKitPanel.hidden = !recovering;
  if (recoveringOwner && unlockPrimary) unlockPrimary.textContent = recoveryKit ? say("home.continue_with_passkey") : say("home.choose_recovery_kit");
  if (recoveryFile) recoveryFile.disabled = busy;
  if (recoveryPassword) recoveryPassword.disabled = busy;
  if (enrolling && purpose === "recover" && unlockPrimary) unlockPrimary.textContent = recoveryKit
    ? (recoverySession ? say("home.recover_account") : say("home.continue_with_passkey")) : say("home.choose_recovery_kit");
  if (enrolling && purpose === "create" && !pendingRegistration && unlockPrimary) unlockPrimary.textContent = unlockMode === "resume_owner"
    ? say("home.resume_home_setup") : say("home.continue");
  if (enrolling && purpose === "create" && pendingRegistration && unlockPrimary) unlockPrimary.textContent = say("home.resume_setup");
  if (enrolling && pendingRegistration && unlockCopy) unlockCopy.textContent = purpose === "recover"
    ? say("home.choose_your_recovery_kit_again_then_resume")
    : say("home.resume_your_saved_create_setup_for_public", { public_name: pendingRegistration.intent.public_name });
}

// On a locked Home a recovery ends with the Home passphrase, after the new passkey
// has replaced the old ones. The person reads that before they start. Only an
// answer that Home is open takes the note away.
let lockedNotes = 0;
async function noteLockedRecovery() {
  const mine = ++lockedNotes;
  const note = locked => {
    // An answer to the look before this one can be about somebody else.
    if (!recoveryLockedNote || mine !== lockedNotes) return;
    recoveryLockedNote.hidden = locked === false;
    recoveryLockedNote.textContent = (locked === true ? say("home.this_home_is_locked_recovery_needs_its_home_2", { a_new_home: A_NEW_HOME() }) : say("home.home_has_not_confirmed_whether_it_is_locked_2", { a_new_home: A_NEW_HOME() }));
  };
  note();
  note((await homeLockStatus().catch(() => null))?.locked);
}

// What was typed about the passphrase on the sign-in page.
const typedKeys = () => ["phrase", "again", "proof", "kit-password"].map(at => document.querySelector(`#home-keys[open] #keys-${at}`))
  .filter(field => unlockPanel?.hidden === false && field?.value);

function forgetRecovery() {
  clearRecoverySelection();
  recoverySession = null;
  recoveryTerminalToken = "";
}

// Every page of Home does this at a lock and a sign-out, wherever that was: what somebody typed or
// chose on the sign-in page goes, and a recovery ends at its next step.
let recoveryEnded = false;
export function dropRecovery() {
  const kit = recoveryKit, code = ownerRecoveryCode?.value;
  homeLockKnown();
  recoveryEnded = Boolean(recoverySession);
  if (busy && (kit || recoveryEnded)) abortHomeLock();
  clearRecoverySelection();
  if (ownerRecoveryCode) ownerRecoveryCode.value = "";
  for (const field of typedKeys()) {
    field.value = "";
    field.dispatchEvent(new Event("input"));
  }
  if (recoveryEnded) return void (busy || signInAfterRecovery());
  if (!kit && !code) return;
  renderEnrollmentChoice();
  setUnlockStatus(kit ? say("home.recovery_kit_selection_expired_choose_the_kit") : say("home.enter_the_code_from_the_terminal"), "muted");
}
onHomeLock(dropRecovery);

// Its session ended, and the new passkey works: the person signs in with that. False when nothing ended.
async function signInAfterRecovery() {
  if (!recoveryEnded) return false;
  recoveryEnded = false;
  forgetRecovery();
  clearHomeAuthorityToken();
  await showHomeUnlock(unlockCallback, { presentation: unlockPresentation, notice: OWNER_WAY, onFace: unlockFaceShown });
  return true;
}

// A lock from another browser, also while this page slept, is in Home's next answer (onHomeLock).
// A refusal names it too. A minute without either empties the form.
async function lookForLock() {
  if (looksForLock) return;
  if (!recoveryKit && !recoverySession && !ownerRecoveryCode?.value && !typedKeys().length) return void (heardAt = 0);
  looksForLock = true;
  heardAt ||= performance.now();
  if (await homeLockStatus().catch((e) => e.sinceLock)) heardAt = performance.now();
  else if (performance.now() - heardAt > 60_000) dropRecovery();
  looksForLock = false;
}

function requireRecoveryKit() {
  if (recoveryKit) return;
  recoveryEnded = Boolean(recoverySession);
  throw new Error(say.english("home.recovery_kit_selection_expired_choose_the_kit"));
}

function clearRecoverySelection() {
  recoverySelectionVersion++;
  recoveryKit = null;
  window.clearTimeout(recoverySelectionTimer);
  recoverySelectionTimer = 0;
  if (recoveryFile) recoveryFile.value = "";
  if (recoveryPassword) { recoveryPassword.value = ""; recoveryPassword.hidden = true; }
  if (recoveryPasswordLabel) recoveryPasswordLabel.hidden = true;
}

async function selectRecoveryKit() {
  const file = recoveryFile?.files?.[0];
  clearRecoverySelection();
  if (!file || busy) { renderEnrollmentChoice(); return; }
  const version = recoverySelectionVersion;
  // What only a recovery needs comes with the kit, before anything is used up.
  try { recovery ||= await import("./home-recovery-kit.js"); }
  catch (_) {
    if (version === recoverySelectionVersion) setUnlockStatus(say("home.home_did_not_respond_reload_this_page_then"), "error");
    return;
  }
  try {
    const { kit: imported, encrypted, staged } = await recovery.readRecoveryKit(file);
    if (version !== recoverySelectionVersion || enrollmentPurpose !== "recover" || busy) return;
    // The owner's own Profile is still on this Home, so there an old kit is enough.
    if (!recovery.kitHasProfile(imported) && unlockMode !== "recover_owner") {
      setUnlockStatus(say("home.this_kit_has_no_signed_profile_or_name_choose"), "error");
      renderEnrollmentChoice();
      return;
    }
    recoveryKit = imported;
    if (recoveryPassword) recoveryPassword.hidden = !encrypted;
    if (recoveryPasswordLabel) recoveryPasswordLabel.hidden = !encrypted;
    const expire = () => {
      // The kit is in use, and goes when that is done.
      if (busy) return void (recoverySelectionTimer = window.setTimeout(expire, 1000));
      clearRecoverySelection();
      renderEnrollmentChoice();
      setUnlockStatus(say("home.recovery_kit_selection_expired_choose_the_kit"), "muted");
    };
    recoverySelectionTimer = window.setTimeout(expire, RECOVERY_SELECTION_MS);
    setUnlockStatus(recovery.recoverySelectedMessage(file.name, encrypted, staged), "muted");
    if (encrypted) recoveryPassword?.focus();
  } catch (error) {
    if (version !== recoverySelectionVersion) return;
    clearRecoverySelection();
    setUnlockStatus(recovery.unreadKitMessage(error), "error");
  }
  renderEnrollmentChoice();
}

// A Home that is set up takes no other owner, and the kit of another account only from an admin. An owner's saved
// attempt and a saved recovery then make no account. Only an owner's passkey answer is still sent.
const endsWithSetup = (pending) => pending?.owner === true || pending?.intent.purpose === "recover";

const OWNER_WAY = say("home.this_home_is_set_up_sign_in_with_your_passkey");

const guestRecoveryWay = (guestsAllowed) => (guestsAllowed ? say("home.to_bring_your_old_account_back_sign_in_if_you") : say("home.to_bring_your_old_account_back_sign_in_if_you_2"));

async function completeEnrollmentRecovery() {
  requireRecoveryKit();
  // The sign-in page itself locked Home. A lock that comes after this press
  // still ends the question about the passkey.
  renewHomeLockAbort();
  setUnlockStatus(say("home.restoring_your_account_and_signed_profile"), "muted");
  const headers = { "x-elastos-home-token": recoverySession.home_token };
  const selectedKit = recoveryKit;
  const password = recoveryPassword?.value || "";
  // Nothing was sent. A look that failed leaves the kit, unless Home was locked meanwhile.
  const unread = (error) => { throw !homeLockSignal().aborted && notLookedAt(error) || error; };
  await openHomeKeysForRecovery(recoverySession.role)
    .catch((error) => ["TimeoutError", "TypeError"].includes(error?.name) ? unread(error) : Promise.reject(error));
  const status = await answeredInTime(fetchJson("/api/auth/recovery/status", { headers })).catch(unread);
  const importBody = recovery.recoveryImportBody(status, selectedKit, password, unlockMode !== "recover_owner");
  setUnlockStatus(say("home.confirm_with_your_passkey_to_bring_in_this"), "muted");
  try {
    headers["x-elastos-step-up-token"] = await requestPasskeyStepUp(
      recoverySession.home_token,
      "auth.full-recovery-bundle.import",
      await recovery.recoveryImportApproval(importBody),
    );
  } catch (error) {
    // Nothing was sent. The chosen kit and its password stay for the next press,
    // unless Home was locked or another person signs in.
    throw error?.name === "AbortError" ? error : Object.assign(new Error(error.message), { keepsRecoveryKit: true });
  }
  setUnlockStatus(say("home.restoring_your_account_and_signed_profile"), "muted");
  headers["content-type"] = "application/json";
  if (recoveryTerminalToken) headers["x-elastos-recovery-terminal"] = recoveryTerminalToken;
  let response;
  try {
    response = await fetchJson("/api/auth/recovery/full-import", {
      method: "POST", headers, body: importBody,
    });
  } catch (error) {
    throw new Error(recovery.recoveryRefusedMessage(error, Boolean(password)));
  } finally {
    clearRecoverySelection();
  }
  await openRecoveredHome(response).catch((error) => {
    throw recovery.withWhatStayed(response, error, waitError);
  });
}

async function openRecoveredHome(response) {
  if (recoveryEnded) throw new Error(OWNER_WAY);
  if (readText(response.home_token)) {
    recoverySession = { ...recoverySession, home_token: response.home_token };
    setHomeAuthorityToken(response.home_token, response);
  }
  recoveryTerminalToken = readText(response.runtime_audit?.retry_token);
  // An old kit holds no Profile. The owner's own one is on this Home, and Home confirms it below.
  const ownProfile = unlockMode === "recover_owner" && response.people_identity_restore?.status === "absent";
  const incomplete = recovery.recoveryImportIncompleteMessage(response, ownProfile);
  if (incomplete) throw new Error(incomplete);
  const refreshed = await refreshHomeSession();
  recoverySession = refreshed;
  const summary = await answeredInTime(fetchJson("/api/apps/home/summary", {
    headers: { "x-elastos-home-token": refreshed.home_token },
  }));
  const unconfirmed = recovery.recoveryUnconfirmedMessage(summary, response, ownProfile);
  if (unconfirmed) throw new Error(unconfirmed);
  recoverySession = null;
  recoveryTerminalToken = "";
  const kept = recovery.recoveryKeptMessage(response);
  if (kept && unlockPrimary) {
    // The person reads this before Home opens. While busy, the button starts nothing else.
    setUnlockStatus(kept, readText(response.left_in_kit) ? "muted" : "success");
    unlockPrimary.textContent = say("home.open_home");
    unlockPrimary.disabled = false;
    await new Promise((resolve) => { unlockPrimary.onclick = resolve; });
    unlockPrimary.onclick = null;
    unlockPrimary.disabled = true;
  }
  await unlockComplete(refreshed, { enrollmentPurpose: "recover" });
}

// Home saves the first owner and ends setup in one step, so it refuses the same
// completion twice. When only the answer was lost, the passkey works. Another
// window can have set up this Home too.
async function endFinishedSetup(pending, error) {
  if (error?.status !== 403 || pending.owner !== true) return;
  const status = await answeredInTime(fetchJson("/api/auth/passkey/status")).catch(() => null);
  if (status?.registered !== true || status.setup_completed !== true) return;
  dropPendingRegistration();
  await showHomeUnlock(unlockCallback, { presentation: unlockPresentation });
  throw Object.assign(new Error(pending.intent.purpose === "recover"
    ? say.english("home.home_is_set_up_sign_in_with_the_passkey_you")
    : say.english("home.home_is_set_up_sign_in_with_the_passkey_you_2")), { signInFailure: true, tone: "muted" });
}

// Home answers a setup it does not take with one fixed sentence of its own.
const setupRefused = (error) => error?.status === 403 && /owner enrollment unavailable/.test(error.message);

// Only the browser that holds this setup can finish it. Without that browser
// the way on is a new Home, and Home says so.
const SETUP_ELSEWHERE = () => say("home.only_the_browser_that_began_this_setup_can", { a_new_home: A_NEW_HOME() });

function setupStartRefused() {
  if (unlockMode === "resume_owner") return new Error(SETUP_ELSEWHERE());
  return new Error(window.location.protocol === "https:"
    ? say.english("home.home_did_not_accept_this_setup_check_the")
    : say.english("home.setup_of_this_home_was_already_started_in"));
}

// While nobody owns this Home, a refused passkey came too late, and every try
// with it would end the same way. It is dropped, so that the next try makes a new one.
async function setupFinishRefused() {
  const status = await answeredInTime(fetchJson("/api/auth/passkey/status")).catch((error) => { throw signInFailure("start", error); });
  if (status.owner_setup_pending === true) return new Error(SETUP_ELSEWHERE());
  const late = status.registered === false;
  if (late) dropPendingRegistration();
  await showHomeUnlock(unlockCallback, { presentation: unlockPresentation });
  // An owner or a guest, and Home may know this passkey or not. A new tab holds no saved setup.
  return new Error(late ? say.english("home.this_took_too_long_create_the_passkey_again")
    : (guestRegistrationAvailable ? say.english("home.home_does_not_take_this_setup_any_more_choose") : say.english("home.home_does_not_take_this_setup_any_more_choose_2")));
}

function startPasskey(recovers) {
  busy = true;
  recoveryEnded = false;
  // A lock from here on ends the question about the passkey.
  if (recovers) renewHomeLockAbort();
  setButtonsDisabled(true);
  renderEnrollmentChoice();
  setUnlockStatus(say("home.creating_passkey"), "muted");
}

const signsIn = (response) => response?.schema === "elastos.auth.passkey.verify/v2"
  && [response.principal_id, response.session_id, response.home_token].every(value => boundedString(value, 32768));

async function runPasskeyCreate() {
  if (busy || !window.PublicKeyCredential) {
    return;
  }
  if ((pendingRegistration?.intent.purpose || enrollmentPurpose) === "recover" && !recoveryKit) {
    recoveryFile?.click();
    return;
  }
  if (recovery?.encryptedKit(recoveryKit) && !recoveryPassword?.value) {
    recoveryPassword?.focus();
    setUnlockStatus(say("home.enter_the_recovery_kit_password_before"), "error");
    return;
  }
  const recovers = Boolean(recoveryKit);
  startPasskey(recovers);
  try {
    if (recoverySession) {
      await completeEnrollmentRecovery();
      return;
    }
    if (pendingRegistrationInvalid) readPendingRegistration();
    if (!pendingRegistration) {
      const savedRegistration = readPendingRegistration();
      if (unlockMode === "resume_registration") pendingRegistration = savedRegistration;
    }
    if (unlockMode !== "resume_registration") pendingRegistration = null;
    const displayName = readUnlockName();
    if (!pendingRegistration && enrollmentPurpose === "create" && !displayName) {
      unlockName?.focus();
      throw new Error(say.english("home.type_your_name_first"));
    }
    if (!pendingRegistration && enrollmentPurpose === "create" && (new TextEncoder().encode(displayName).length > 64
      || /[\x00-\x1f\x7f-\x9f/\\]/.test(displayName))) {
      unlockName?.focus();
      throw new Error(say.english("home.use_a_shorter_name_without_slashes"));
    }
    if (!pendingRegistration) {
      const now = Date.now();
      pendingRegistration = { schema: PENDING_REGISTRATION_KEY, created_at: now,
        expires_at: now + PENDING_REGISTRATION_MS,
        intent: enrollmentPurpose === "recover" ? { purpose: "recover" } : { purpose: "create", public_name: displayName },
        ceremony_id: null, response: null };
    }
    const pending = pendingRegistration;
    // Saved before Home answers, because the answer can get lost. A guest's attempt can be refused on a Home that is set up.
    if (unlockMode === "create" || unlockMode === "resume_owner") pending.owner = true;
    else if (!pending.response) delete pending.owner;
    savePendingRegistration(pending);
    renderEnrollmentChoice();
    if (!pending.response) {
      const enrollmentHeaders = { "content-type": "application/json" };
      if ((unlockMode === "create" || unlockMode === "resume_owner") && ownerToken?.value) {
        enrollmentHeaders["x-elastos-owner-enrollment"] = ownerToken.value.trim();
      }
      const beginPromise = answeredInTime(fetchJson("/api/auth/passkey/register/begin", { method: "POST", headers: enrollmentHeaders, body: JSON.stringify({ intent: pending.intent }) }));
      const typedToken = ownerToken?.value || "";
      if (ownerToken) ownerToken.value = "";
      let begin;
      try {
        begin = await beginPromise;
      } catch (error) {
        // Home names a folder that is in the way of the first account.
        if (error.detail?.startsWith(say.english("home.this_home_has_no_owner_yet"))) throw new Error(error.detail);
        if (error.status === 422) {
          dropPendingRegistration();
          if (pending.intent.purpose === "create") throw new Error(say.english("home.choose_a_different_name"));
        }
        await endFinishedSetup(pending, error);
        if (setupRefused(error) && ["create", "resume_owner"].includes(unlockMode)) throw setupStartRefused();
        const unlooked = notLookedAt(error);
        if (unlooked && ownerToken) ownerToken.value = typedToken;
        throw unlooked || error;
      }
      if (begin?.schema !== "elastos.auth.passkey.register.begin/v1" || !boundedString(begin.ceremony_id, 128)) {
        throw new Error(say.english("home.home_setup_returned_an_invalid_response"));
      }
      pending.ceremony_id = begin.ceremony_id;
      savePendingRegistration(pending);
      if (begin.options !== null) {
        if (!begin.options?.publicKey?.user) throw new Error(say.english("home.home_setup_returned_an_invalid_response"));
        let credential;
        try {
          credential = await navigator.credentials.create({ ...toCreationOptions(begin.options), ...(recovers && { signal: homeLockSignal() }) });
          if (!credential) throw new Error(say.english("home.passkey_creation_was_cancelled"));
        } catch (error) {
          // No attestation or completion was sent; an explicit retry may begin
          // again with the same intent and original retention deadline.
          pending.ceremony_id = null;
          savePendingRegistration(pending);
          if (recovers) requireRecoveryKit();
          const name = String(error && error.name || "");
          if (pending.intent.purpose === "create" && (name === "NotAllowedError" || name === "AbortError")) {
            throw new Error(PASSKEY_NOT_SAVED());
          }
          if (name === "NotAllowedError" || name === "AbortError") {
            throw Object.assign(new Error(say.english("home.passkey_check_was_cancelled_try_again_when")), { keepsRecoveryKit: true });
          }
          throw error;
        }
        pending.response = serializeCreatedCredential(credential);
        if (unlockMode !== "resume_owner") unlockMode = "resume_registration";
        savePendingRegistration(pending);
      } else if (unlockMode !== "resume_owner") {
        throw new Error(say.english("home.home_setup_returned_an_invalid_response"));
      }
    }
    if (recovers) requireRecoveryKit();
    const completion = { ceremony_id: pending.ceremony_id, intent: pending.intent };
    if (pending.response) completion.response = pending.response;
    let response;
    try {
      response = await fetchJson("/api/auth/passkey/register/complete", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(completion),
      });
    } catch (error) {
      await endFinishedSetup(pending, error);
      throw setupRefused(error) ? await setupFinishRefused() : notLookedAt(error) || error;
    }
    if (!signsIn(response)) {
      throw new Error(say.english("home.home_setup_returned_an_invalid_completion"));
    }
    if (!clearPendingRegistration()) {
      throw new Error(say.english("home.home_cannot_clear_setup_retry_data_check_2"));
    }
    setHomeAuthorityToken(response?.home_token, response);
    if (pending.intent.purpose === "recover") {
      recoverySession = response;
      await completeEnrollmentRecovery();
    } else {
      enrolledName = pending.intent.public_name;
      await unlockComplete(response, { enrollmentPurpose: pending.intent.purpose });
    }
  } catch (error) {
    const recovering = enrollmentPurpose === "recover";
    if (recovering && !error?.keepsRecoveryKit) clearRecoverySelection();
    if (await signInAfterRecovery()) return;
    throw error?.status === 429 ? waitError(recovering ? say.english("home.recover_an_account") : say.english("home.add_an_account"), error) : error;
  } finally {
    busy = false;
    setButtonsDisabled(false);
    renderEnrollmentChoice();
  }
}

// Home names the wait in seconds. A full sign-up can take hours to open again.
// Sign-up and recovery share their limits, so the words name no cause.
function waitError(action, error) {
  const seconds = error.retryAfter > 0 ? Math.ceil(error.retryAfter) : 0;
  const wait = !seconds ? "later" : seconds < 120 ? say("home.in_seconds_seconds", { seconds })
    : seconds < 7200 ? say("home.in_ceil_minutes", { ceil: Math.ceil(seconds / 60) }) : say("home.in_about_ceil_hours", { ceil: Math.ceil(seconds / 3600) });
  return new Error(say.english("home.this_home_cannot_action_yet_try_again_wait", { action, wait }));
}

// Why Home did not even look at the code or the kit, or "" when it refused them.
function recoveryNotChecked(error) {
  const status = Number(error?.status) || 0;
  if (!status) return HOME_SILENT();
  return status === 507 ? HOME_NOT_SAVED() : "";
}

// The error to show when Home did not even look, or null. The chosen kit and
// its password then stay for the next press.
function notLookedAt(error) {
  const why = recoveryNotChecked(error);
  if (!why && error?.status !== 429) return null;
  return Object.assign(why ? new Error(why) : error, { keepsRecoveryKit: true });
}

// Owner lost every passkey: an operator code from this computer lets one new
// passkey register, bound in the same step to the owner's Recovery Kit.
async function runOwnerRecovery() {
  if (busy || !window.PublicKeyCredential) {
    return;
  }
  const code = (ownerRecoveryCode?.value || "").trim();
  if (!recoverySession && !code) {
    ownerRecoveryCode?.focus();
    setUnlockStatus(say("home.enter_the_code_from_the_terminal"), "error");
    return;
  }
  if (!recoveryKit) {
    recoveryFile?.click();
    return;
  }
  if (recovery?.encryptedKit(recoveryKit) && !recoveryPassword?.value) {
    recoveryPassword?.focus();
    setUnlockStatus(say("home.enter_the_recovery_kit_password_before"), "error");
    return;
  }
  startPasskey(true);
  // Until Home has looked at the kit, it stays with its password for the next press.
  let looked = Boolean(recoverySession);
  try {
    if (recoverySession) {
      await completeEnrollmentRecovery();
      return;
    }
    const headers = { "content-type": "application/json", "x-elastos-owner-recovery": code };
    let begin;
    try {
      begin = await answeredInTime(fetchJson("/api/auth/owner-recovery/begin", { method: "POST", headers }));
    } catch (error) {
      if (error.status === 429) throw waitError(say.english("home.recover_an_account"), error);
      throw new Error(recoveryNotChecked(error) || say.english("home.this_code_was_not_accepted_run_the_command"));
    }
    if (begin?.schema !== "elastos.auth.passkey.register.begin/v1" || !boundedString(begin.ceremony_id, 128)
      || !begin.options?.publicKey?.user) {
      throw new Error(say.english("home.home_recovery_returned_an_invalid_response"));
    }
    let credential;
    try {
      credential = await navigator.credentials.create({ ...toCreationOptions(begin.options), signal: homeLockSignal() });
      if (!credential) throw new Error(say.english("home.passkey_creation_was_cancelled"));
    } catch (error) {
      requireRecoveryKit();
      const name = String(error && error.name || "");
      if (name === "NotAllowedError" || name === "AbortError") {
        throw new Error(say.english("home.passkey_check_was_cancelled_try_again_when"));
      }
      throw error;
    }
    requireRecoveryKit();
    const body = { ceremony_id: begin.ceremony_id, response: serializeCreatedCredential(credential), require_profile: false };
    if (recovery?.encryptedKit(recoveryKit)) {
      body.package = recoveryKit;
      body.password = recoveryPassword.value;
    } else {
      body.bundle = recoveryKit;
    }
    setUnlockStatus(say("home.checking_your_recovery_kit"), "muted");
    let response;
    try {
      response = await fetchJson("/api/auth/owner-recovery/complete", {
        method: "POST", headers, body: JSON.stringify(body),
      });
      looked = true;
    } catch (error) {
      looked = !notLookedAt(error);
      if (error.status === 429) throw waitError(say.english("home.recover_an_account"), error);
      // Home looked at the kit and says what is the matter with it, not with its password.
      if (error.status === 422) throw new Error(recovery.recoveryRefusedMessage(error, false));
      throw new Error(recoveryNotChecked(error) || say.english("home.recovery_was_not_accepted_use_the_recovery"));
    } finally {
      delete body.password;
    }
    if (!signsIn(response)) {
      throw new Error(say.english("home.home_recovery_returned_an_invalid_completion"));
    }
    if (ownerRecoveryCode) ownerRecoveryCode.value = "";
    setHomeAuthorityToken(response.home_token, response);
    recoverySession = response;
    await completeEnrollmentRecovery();
  } catch (error) {
    if (looked && !error?.keepsRecoveryKit) clearRecoverySelection();
    if (await signInAfterRecovery()) return;
    throw error;
  } finally {
    busy = false;
    setButtonsDisabled(false);
    renderEnrollmentChoice();
  }
}

async function runPasskeySignIn({signal}={}) {
  if (busy || !window.PublicKeyCredential) {
    return;
  }
  busy = true;
  setButtonsDisabled(true);
  setUnlockStatus(say("home.choose_your_passkey"), "muted");
  let stage = "start", ceremonyId = "";
  const browserSecret = Array.from(crypto.getRandomValues(new Uint8Array(32)), byte => byte.toString(16).padStart(2, "0")).join("");
  // Home keeps few places for sign-ins that are not finished.
  const release = (id) => answeredInTime(fetchJson("/api/auth/passkey/authenticate/cancel", {
    method: "POST", body: JSON.stringify({ceremony_id: id, browser_secret: browserSecret}),
  })).catch(() => {});
  try {
    // Keep the begin response observable so a Cancel during begin can release it.
    const begin = await answeredInTime(fetchJson("/api/auth/passkey/authenticate/begin", { method: "POST", headers: {"x-elastos-passkey-secret": browserSecret} }),
      (late) => release(late.ceremony_id));
    ceremonyId = begin.ceremony_id;
    signal?.throwIfAborted();
    const request = toRequestOptions(begin.options);
    stage = "passkey";
    const credential = await navigator.credentials.get({...request,signal});
    if (!credential) {
      throw Object.assign(new Error(say.english("home.passkey_sign_in_was_cancelled")), { name: "NotAllowedError" });
    }
    stage = "verify";
    const response = await fetchJson("/api/auth/passkey/authenticate/complete", {
      method: "POST",
      signal,
      body: JSON.stringify({
        ceremony_id: begin.ceremony_id,
        response: serializeAssertionCredential(credential),
      }),
    });
    ceremonyId = "";
    signal?.throwIfAborted();
    setHomeAuthorityToken(response?.home_token, response);
    stage = "open";
    await unlockComplete(response);
  } catch (error) {
    if (signal?.aborted && stage !== "open") { setUnlockStatus("", "muted"); return; }
    throw signInFailure(stage, error);
  } finally {
    if (ceremonyId) await release(ceremonyId);
    busy = false;
    setButtonsDisabled(false);
  }
}

const PASSKEY_NOT_SAVED = () => say("home.no_passkey_was_saved_save_it_on_this_computer");

const HOME_SILENT = () => say("home.home_is_not_responding_if_it_is_not_running");
// Home answers 507 when its disk is full, whatever it was about to save.
const HOME_NOT_SAVED = () => say("home.home_could_not_save_check_free_disk_space");
const waitSeconds = (error) => Number.isFinite(error.retryAfter) && error.retryAfter > 0 ? Math.ceil(error.retryAfter) : 300;

// One plain reason and one next step per failed sign-in, never a status code or
// server text. Stages: start (begin or status), passkey (the browser), verify
// (Home checks it), open (Home opens after it).
function signInFailure(stage, error) {
  const status = Number(error && error.status) || 0;
  const name = String(error && error.name || "");
  let message;
  let tone = "error";
  if (stage === "open") {
    message = say("home.home_could_not_open_after_sign_in_reload_this");
  } else if (status === 429) {
    message = say("home.sign_in_is_busy_try_again_in_wait_seconds", { waitSeconds: waitSeconds(error) });
  } else if (status === 507) {
    message = HOME_NOT_SAVED();
  } else if (stage === "passkey") {
    if (name === "NotAllowedError" || name === "AbortError") {
      message = say("home.no_passkey_was_used_select_your_account_to_2");
      tone = "muted";
    } else if (name === "SecurityError") {
      message = say("home.passkeys_do_not_work_at_this_address_open");
    } else {
      message = say("home.this_browser_could_not_use_your_passkey_try");
    }
  } else if (!status) {
    message = HOME_SILENT();
  } else if (stage === "verify") {
    message = say("home.home_did_not_accept_this_passkey_use_the");
  } else {
    message = say("home.home_could_not_start_sign_in_try_again_in_a");
  }
  return Object.assign(new Error(message), { signInFailure: true, tone });
}

async function unlockComplete(response, flow = null) {
  // After a sign-in, the next sign-in page does not come back to a setup or recovery that this browser saved.
  try { if (endsWithSetup(readPendingRegistration())) window.sessionStorage.removeItem(PENDING_REGISTRATION_KEY); }
  catch (_) { /* The next sign-in page names what is wrong with it. */ }
  setUnlockStatus(say("home.opening_home"), "success");
  if (unlockCallback) {
    unlockHeld = flow?.enrollmentPurpose === "create";
    try {
      await unlockCallback(response, flow);
    } catch (error) {
      releaseHomeUnlock();
      throw error;
    }
    return;
  }
  hideHomeUnlock();
}

export function profileReadinessActionTarget(response, flow = null) {
  if (flow?.walletSignin === true && response?.profile_readiness == null) return "";
  const readiness = response && typeof response.profile_readiness === "object"
    ? response.profile_readiness
    : null;
  if (readiness?.schema !== "elastos.profile.readiness/v1" || readiness.status !== "ready") {
    return "system";
  }
  return "";
}

function reportUnlockError(error) {
  if (error?.signInFailure) {
    setUnlockStatus(error.message, error.tone);
    return;
  }
  const plain = plainUnlockErrorMessage(error);
  setUnlockStatus(plain.message, plain.tone);
}

function plainUnlockErrorMessage(error) {
  const name = String(error && error.name || "");
  const message = String(error && error.message || error || "");
  if (name === "NotAllowedError" || name === "AbortError" || /not allowed|cancelled|canceled/i.test(message)) {
    if (message.includes("w3.org") || message.includes("webauthn") || name === "NotAllowedError" || name === "AbortError") {
      return { message: say("home.passkey_check_was_cancelled_try_again_when"), tone: "muted" };
    }
  }
  if (message.includes("w3.org/TR/webauthn")) {
    return { message: say("home.passkey_check_was_cancelled_try_again_when"), tone: "muted" };
  }
  if (error?.signInFailure) {
    return { message: error.message, tone: error.tone || "error" };
  }
  return { message, tone: "error" };
}

export { plainUnlockErrorMessage, clearPendingRegistration };

function setButtonsDisabled(disabled) {
  if (unlockPerson) {
    unlockPerson.disabled = disabled || unlockMode === "unsupported" && !(signinAvailability.connectors.length);
  }
  if (unlockPrimary) {
    unlockPrimary.disabled = disabled || unlockMode === "unsupported" && !(signinAvailability.connectors.length);
  }
  if (unlockSecondary) {
    unlockSecondary.disabled = disabled;
  }
  if (enrollmentDismiss) enrollmentDismiss.disabled = disabled;
}

function setUnlockNameVisible(visible) {
  if (!unlockName) {
    return;
  }
  unlockName.hidden = !visible;
  unlockName.disabled = !visible;
  if (visible) {
    unlockName.placeholder = say("home.your_name");
  }
}

function readUnlockName() {
  return String(unlockName?.value || "")
    .split(/\s+/)
    .filter(Boolean)
    .join(" ");
}

function setUnlockStatus(message, tone) {
  // The card and the lock face each show the same one line.
  for (const node of [unlockStatus, unlockFaceStatus]) {
    if (!node) continue;
    node.textContent = say.again(message);
    node.hidden = !message;
    node.dataset.tone = tone || "muted";
  }
  // With large text the line can stand below the edge of the screen.
  if (message) unlockFaceStatus?.scrollIntoView?.({ block: "nearest" });
}

function readUnlockPersonLabel(value) {
  return String(value || "")
    .trim()
    .replace(/\s+/g, " ")
    .slice(0, 64);
}

function cancelUnlockLeave() {
  if (unlockLeaveTimer) {
    window.clearTimeout(unlockLeaveTimer);
    unlockLeaveTimer = 0;
  }
  unlockPanel?.classList.remove("home-unlock-leaving");
}

function prefersReducedMotion() {
  return window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches === true;
}

function startUnlockClock() {
  updateUnlockClock();
  if (unlockClockTimer) {
    return;
  }
  unlockClockTimer = window.setInterval(updateUnlockClock, 30_000);
}

function stopUnlockClock() {
  if (!unlockClockTimer) {
    return;
  }
  window.clearInterval(unlockClockTimer);
  unlockClockTimer = 0;
}

function updateUnlockClock() {
  const now = new Date();
  if (unlockDate) {
    unlockDate.textContent = formatUnlockDate(now);
  }
  if (unlockTime) {
    unlockTime.textContent = formatUnlockTime(now);
  }
}

function formatUnlockDate(value) {
  return new Intl.DateTimeFormat(elastosWords.locale(), {
    weekday: "long",
    month: "long",
    day: "numeric",
  }).format(value);
}

function formatUnlockTime(value) {
  return new Intl.DateTimeFormat(elastosWords.locale(), {
    hour: "numeric",
    minute: "2-digit",
  }).format(value);
}

function toCreationOptions(options) {
  const publicKey = { ...(options && options.publicKey ? options.publicKey : {}) };
  publicKey.challenge = base64UrlToBuffer(publicKey.challenge);
  publicKey.user = {
    ...publicKey.user,
    id: base64UrlToBuffer(publicKey.user && publicKey.user.id),
  };
  publicKey.excludeCredentials = (publicKey.excludeCredentials || []).map((credential) => ({
    ...credential,
    id: base64UrlToBuffer(credential.id),
  }));
  return { publicKey };
}

function toRequestOptions(options) {
  const publicKey = { ...(options && options.publicKey ? options.publicKey : {}) };
  publicKey.challenge = base64UrlToBuffer(publicKey.challenge);
  publicKey.allowCredentials = (publicKey.allowCredentials || []).map((credential) => ({
    ...credential,
    id: base64UrlToBuffer(credential.id),
  }));
  return { publicKey };
}

function serializeCreatedCredential(credential) {
  return {
    id: credential.id,
    rawId: bufferToBase64Url(credential.rawId),
    type: credential.type,
    authenticatorAttachment: credential.authenticatorAttachment ?? null,
    response: {
      transports: credential.response.getTransports?.() ?? [],
      clientDataJson: bufferToBase64Url(credential.response.clientDataJSON),
      attestationObject: bufferToBase64Url(credential.response.attestationObject),
    },
  };
}

function serializeAssertionCredential(credential) {
  return {
    id: credential.id,
    rawId: bufferToBase64Url(credential.rawId),
    type: credential.type,
    response: {
      clientDataJson: bufferToBase64Url(credential.response.clientDataJSON),
      authenticatorData: bufferToBase64Url(credential.response.authenticatorData),
      signature: bufferToBase64Url(credential.response.signature),
      userHandle: credential.response.userHandle
        ? bufferToBase64Url(credential.response.userHandle)
        : null,
    },
  };
}

function base64UrlToBuffer(value) {
  const text = readText(value);
  const padded = `${text.replace(/-/g, "+").replace(/_/g, "/")}${"=".repeat((4 - (text.length % 4)) % 4)}`;
  const binary = window.atob(padded);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes.buffer;
}

function bufferToBase64Url(buffer) {
  const bytes = new Uint8Array(buffer || new ArrayBuffer(0));
  let binary = "";
  for (const byte of bytes) {
    binary += String.fromCharCode(byte);
  }
  return window.btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}

function readText(value) {
  return typeof value === "string" ? value.trim() : "";
}
