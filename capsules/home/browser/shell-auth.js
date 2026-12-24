import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { openHomeKeysForRecovery } from "./home-keys.js";
import { isTopQuestion } from "./home-top-question.js";
import { createHomeWalletSignin } from "./wallet-signin-view.mjs?v=wallet-signin-4";
import {
  clearHomeAuthorityToken,
  homeAuthorityToken,
  fetchJson,
  setHomeAuthorityToken,
} from "./shell-core.js?v=home-wallpaper-20261030b";

export { setHomeAuthorityToken };
import { createPublisherTrustPrompt, publisherTrustPost } from "./home-publisher-trust.js?v=home-publisher-trust-r9";
// The passkey ceremony binds to the Home token presented at step-up begin. A
// session refresh while the prompt is open rotates the current token, so the
// card captures it before the ceremony and presents the captured token on the
// approve request; Home accepts the prior same-session token there.
let publisherTrustStepUpHomeToken = "";
const publisherTrustPostJson = publisherTrustPost(fetchJson);
const publisherTrustPrompt = createPublisherTrustPrompt({
  document,
  post: (action, body) => publisherTrustPostJson(action, body,
    action === "approve" && publisherTrustStepUpHomeToken
      ? { headers: { "x-elastos-home-token": publisherTrustStepUpHomeToken } }
      : {}),
  stepUp: (operation, request, options) => {
    const homeToken = homeAuthorityToken;
    publisherTrustStepUpHomeToken = homeToken;
    return requestPasskeyStepUp(homeToken, operation, request, options);
  },
  schedule: (callback, delay) => window.setInterval(callback, delay),
  unschedule: (timer) => window.clearInterval(timer),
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
const enrollmentChoice = document.querySelector("#home-enrollment-choice");
const enrollmentCreate = document.querySelector("#home-enrollment-create");
const enrollmentRecover = document.querySelector("#home-enrollment-recover");
const enrollmentDismiss = document.querySelector("#home-enrollment-dismiss");
const recoveryKitPanel = document.querySelector("#home-recovery-kit");
const recoveryLockedNote = document.querySelector("#home-recovery-locked");
const recoveryFile = document.querySelector("#home-recovery-file");
const recoveryPassword = document.querySelector("#home-recovery-password");
const recoveryPasswordLabel = document.querySelector("#home-recovery-password-label");
const recoverOwner = document.querySelector("#home-recover-owner");
const ownerRecoveryCode = document.querySelector("#home-owner-recovery-code");
const ownerRecoveryCodeLabel = document.querySelector("#home-owner-recovery-code-label");
const MAX_RECOVERY_KIT_BYTES = 1024 * 1024;
const RECOVERY_SELECTION_MS = 10 * 60 * 1000;
let recoveryKit = null;
let recoverySelectionVersion = 0;
let recoverySelectionTimer = 0;
let recoverySession = null;
let recoveryTerminalToken = "";
const PENDING_REGISTRATION_KEY = "elastos.home.pending-registration/v1";
const PENDING_REGISTRATION_MS = 12 * 60 * 60 * 1000;
const MAX_PENDING_REGISTRATION_CHARS = 65536;
const SESSION_REFRESH_TIMEOUT_MS = 10_000;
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
    const error = new Error("Passkey verification was cancelled.");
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

export function abortHomeSessionRefresh() {
  sessionRefreshAbort?.abort();
}

let unlockClockTimer = 0;
let unlockLeaveTimer = 0;
let unlockPersonLabel = "";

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
  unlockPersonLabel = readUnlockPersonLabel(options && options.personName);
  if (!unlockPanel) {
    throw new Error("Home unlock surface is missing");
  }
  cancelUnlockLeave();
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

  try {
    const status = await fetchJson("/api/auth/passkey/status");
    signinAvailability = {passkey:status.registered === true,walletconnect:status.walletconnect_signin_available === true,connectors:status.wallet_signin_connectors||[],relayNotice:status.wallet_signin_relay_notice||""};
    if (!window.PublicKeyCredential) {
      unlockMode = "unsupported";
      renderUnlockMode({ registered: status.registered === true, guestRegistrationEnabled: false });
      setUnlockStatus("Passkeys are not available in this browser.", "error");
      return;
    }
    const registered = status.registered === true;
    const guestRegistrationEnabled = status.guest_registration_enabled === true;
    guestRegistrationAvailable = guestRegistrationEnabled;
    unlockMode = status.owner_setup_pending === true ? "resume_owner" : registered
      ? (guestRegistrationEnabled ? "signin_guest_enabled" : "signin")
      : "create";
    try {
      pendingRegistration = readPendingRegistration();
      if (pendingRegistration) {
        enrollmentPurpose = pendingRegistration.intent.purpose;
        if (unlockName) unlockName.value = pendingRegistration.intent.public_name || "";
        if (pendingRegistration.response) unlockMode = "resume_registration";
        else if (registered && unlockMode !== "resume_owner") unlockMode = "create_guest";
      }
    } catch (error) {
      if (pendingRegistrationInvalid) unlockMode = registered && status.owner_setup_pending !== true ? "create_guest" : "resume_owner";
      renderUnlockMode({ registered, guestRegistrationEnabled });
      setUnlockStatus(error.message, "error");
      return;
    }
    renderUnlockMode({ registered, guestRegistrationEnabled });
    setUnlockStatus(unlockStatusCopy(registered, guestRegistrationEnabled), "muted");
  } catch (error) {
    unlockMode = "signin";
    renderUnlockMode({ registered: true, guestRegistrationEnabled: false });
    setUnlockStatus(signInFailure("start", error).message, "error");
  }
}

export function hideHomeUnlock() {
  if (!unlockPanel) {
    return;
  }
  if (!unlockPanel.hidden && !walletSignin.managing) {
    void walletSignin.cancel();
  }
  clearRecoverySelection();
  recoverySession = null;
  recoveryTerminalToken = "";
  const finish = () => {
    unlockPanel.hidden = true;
    unlockPanel.setAttribute("aria-hidden", "true");
    unlockPanel.classList.remove("home-unlock-leaving");
    delete unlockPanel.dataset.mode;
    delete unlockPanel.dataset.surface;
    delete unlockPanel.dataset.flow;
    unlockPanel.style.removeProperty("--home-unlock-ground");
    setUnlockNameVisible(false);
    setUnlockStatus("", "muted");
    stopUnlockClock();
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

export function bindHomeUnlock({openTarget}={}) {
  if(openTarget)openSigninRequest=query=>openTarget('inbox',{query});
  recoveryFile?.addEventListener("change", selectRecoveryKit);
  window.addEventListener("pagehide", () => {
    void walletSignin.cancel();
    clearRecoverySelection();
    recoverySession = null;
    recoveryTerminalToken = "";
  });
  for (const [control, purpose] of [[enrollmentCreate, "create"], [enrollmentRecover, "recover"]]) {
    control?.addEventListener("change", () => {
      if (busy || pendingRegistration || recoverySession || !control.checked) return;
      enrollmentPurpose = purpose;
      clearRecoverySelection();
      renderEnrollmentChoice();
      if (purpose === "recover") recoveryFile?.click();
    });
  }
  enrollmentDismiss?.addEventListener("click", () => {
    if (busy || !pendingRegistrationInvalid) return;
    try {
      window.sessionStorage.removeItem(PENDING_REGISTRATION_KEY);
      pendingRegistration = null;
      pendingRegistrationInvalid = false;
      showHomeUnlock(unlockCallback).catch(reportUnlockError);
    } catch (_) {
      setUnlockStatus("Home cannot clear setup retry data. Check browser storage and try again.", "error");
    }
  });
  recoverOwner?.addEventListener("click", () => {
    if (busy || pendingRegistration || recoverySession) return;
    unlockMode = "recover_owner";
    enrollmentPurpose = "recover";
    clearRecoverySelection();
    renderUnlockMode({ registered: true, guestRegistrationEnabled: guestRegistrationAvailable });
    setUnlockStatus("", "muted");
    ownerRecoveryCode?.focus();
  });
  const startUnlock = () => {
    if (unlockMode === "recover_owner") {
      runOwnerRecovery().catch(reportUnlockError);
      return;
    }
    if (["create", "create_guest", "resume_owner", "resume_registration"].includes(unlockMode)) {
      runPasskeyCreate().catch(reportUnlockError);
      return;
    }
    if(signinAvailability.connectors.length)void walletSignin.start({action:"signin",availability:signinAvailability});
    else runPasskeySignIn().catch(reportUnlockError);
  };
  unlockPrimary?.addEventListener("click", startUnlock);
  unlockPerson?.addEventListener("click", startUnlock);
  // First-visit entry on the lock face: the same guest enrollment the card's
  // secondary action opens, reachable without first failing a passkey prompt.
  unlockCreate?.addEventListener("click", () => {
    if (busy || !guestRegistrationAvailable) return;
    clearRecoverySelection();
    recoverySession = null;
    recoveryTerminalToken = "";
    unlockMode = "create_guest";
    renderUnlockMode({ registered: true, guestRegistrationEnabled: true });
  });
  unlockSecondary?.addEventListener("click", () => {
    clearRecoverySelection();
    recoverySession = null;
    recoveryTerminalToken = "";
    if (unlockMode === "resume_registration" || unlockMode === "recover_owner") {
      if (ownerRecoveryCode) ownerRecoveryCode.value = "";
      unlockMode = guestRegistrationAvailable ? "signin_guest_enabled" : "signin";
      renderUnlockMode({ registered: true, guestRegistrationEnabled: guestRegistrationAvailable });
      return;
    }
    if (unlockMode === "signin_guest_enabled") {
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
    const error = new Error("Home session refresh timed out.");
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
        const error = new Error("Home session refresh was cancelled.");
        error.name = "AbortError";
        throw error;
      }
      setHomeAuthorityToken(response?.home_token, response);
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

export async function signOutHome() {
  elastosSheet.retireAll();
  try {
    const response = await fetch("/api/auth/sessions/sign-out", {
      method: "POST",
      headers: { "content-type": "application/json" },
    });
    if (response.ok || response.status === 401 || response.status === 403) {
      return null;
    }
    const detail = await response.text().catch(() => "");
    throw new Error(`request failed: ${response.status} ${response.statusText}${detail ? ` ${detail}` : ""}`);
  } finally {
    clearHomeAuthorityToken();
  }
}

// A caller that owns no sheet still loses its passkey at a lock and a person switch.
export async function requestPasskeyStepUp(appToken, operation, request, { signal } = {}) {
  if (!window.PublicKeyCredential) {
    throw new Error("Passkey verification is unavailable in this browser.");
  }
  const lockSignal = questionSignal(signal);
  throwIfLockAborted(lockSignal);
  let ceremonyId = "";
  try {
    const begin = await fetchJson("/api/auth/passkey-step-up/begin", {
      method: "POST",
      signal: lockSignal,
      body: JSON.stringify({
        schema: "elastos.auth.passkey-step-up.begin.request/v1",
        app_token: appToken,
        operation,
        request,
      }),
    });
    throwIfLockAborted(lockSignal);
    ceremonyId = readText(begin?.ceremony_id);
    if (
      begin?.schema !== "elastos.auth.passkey-step-up.begin.result/v1"
      || !ceremonyId
      || !begin?.options
    ) {
      throw new Error("Passkey verification returned an invalid challenge.");
    }
    const credential = await navigator.credentials.get({
      ...toRequestOptions(begin.options),
      signal: lockSignal,
    });
    throwIfLockAborted(lockSignal);
    if (!credential) {
      throw new Error("Passkey verification was cancelled.");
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
      throw new Error("Passkey verification did not return step-up proof.");
    }
    ceremonyId = "";
    return stepUpToken;
  } catch (error) {
    if (ceremonyId) {
      await fetchJson("/api/auth/passkey-step-up/cancel", {
        method: "POST",
        body: JSON.stringify({
          schema: "elastos.auth.passkey-step-up.cancel.request/v1",
          ceremony_id: ceremonyId,
        }),
      }).catch(() => {});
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
  cliMintCancel.addEventListener("click", () => {
    if (cliMintPrompt?.dataset.mode === "pick") {
      cancelShownHomeCliMintPicker().catch((error) => setCliMintStatus(cliMintFailure(error), "error"));
      return;
    }
    cancelShownHomeCliMint().catch((error) => setCliMintStatus(cliMintFailure(error), "error"));
  });
  window.addEventListener("keydown", (event) => {
    if (!cliMintPrompt || cliMintPrompt.hidden || event?.key !== "Escape" || !isTopQuestion(cliMintPrompt)) {
      return;
    }
    event.preventDefault?.();
    event.stopImmediatePropagation?.();
    if (cliMintPrompt.dataset.mode === "pick") {
      cancelShownHomeCliMintPicker().catch((error) => {
        setCliMintStatus(cliMintFailure(error), "error");
      });
      return;
    }
    cancelShownHomeCliMint().catch((error) => setCliMintStatus(cliMintFailure(error), "error"));
  });
}

function setCliMintStatus(message, tone) {
  if (!cliMintStatus) return;
  cliMintStatus.textContent = message || "";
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
  cliMintPrompt.hidden = true;
  cliMintPrompt.setAttribute("aria-hidden", "true");
  delete cliMintPrompt.dataset.requestId;
  delete cliMintPrompt.dataset.mode;
  delete cliMintPrompt.dataset.choiceKey;
  clearCliMintChoices();
  setCliMintActionsVisible(true);
  if (cliMintTitle) cliMintTitle.textContent = "Allow this terminal";
  setCliMintStatus("", "muted");
}

function showHomeCliMintPrompt(request) {
  if (!cliMintPrompt) return;
  bindHomeCliMintPrompt();
  const requestId = readText(request && request.request_id);
  const code = terminalRequestCode(requestId);
  if (!code) return;
  cliMintPrompt.dataset.mode = "approve";
  cliMintPrompt.dataset.requestId = requestId;
  delete cliMintPrompt.dataset.choiceKey;
  clearCliMintChoices();
  setCliMintActionsVisible(true);
  if (cliMintTitle) cliMintTitle.textContent = "Allow this terminal";
  if (cliMintCopy) {
    // Home writes the summary of a request that covers one change only.
    const change = readText(request.summary);
    elastosSheet.fill(cliMintCopy, change
      ? [`Terminal request ${code} asks for one change: `, { name: change },
        " Use your passkey to allow only this. This permission lasts 5 minutes."]
      : [`Terminal request ${code} is waiting for permission to launch Home apps. Use your passkey to allow it. This permission lasts 5 minutes.`]);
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
  cliMintPrompt.dataset.choiceKey = rows.map((row) => row.requestId).join(",");
  if (cliMintTitle) cliMintTitle.textContent = "Choose a terminal";
  if (cliMintCopy) {
    const codes = rows.map((row) => row.code).join(", ");
    cliMintCopy.textContent = rows.length > 1
      ? `More than one terminal is waiting. Choose the code that matches your terminal: ${codes}.`
      : `Choose this terminal only if its code matches yours: ${codes}.`;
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
  const lead = others === 1
    ? "Another terminal is also waiting"
    : `${others} other terminals are also waiting`;
  const message = `${lead}. This prompt stays ${code}.`;
  if (cliMintStatus && cliMintStatus.textContent === message) return;
  setCliMintStatus(message, "muted");
}

export function stopHomeCliMintWatch() {
  publisherTrustPrompt.stop();
  window.clearInterval(cliMintTimer);
  cliMintTimer = 0;
  // Nothing is sent here: the next person must not answer for this one.
  cliMintGeneration += 1;
  cliMintWork.end();
  hideHomeCliMintPrompt();
}

export function startHomeCliMintWatch() {
  publisherTrustPrompt.start();
  if (cliMintTimer) return;
  refreshHomeCliMintPrompt().catch(() => {});
  cliMintTimer = window.setInterval(() => {
    refreshHomeCliMintPrompt().catch(() => {});
  }, 2000);
}

export async function refreshHomeCliMintPrompt() {
  if (cliMintWork.busy || !cliMintPrompt) return;
  const generation = cliMintGeneration;
  let waiting;
  try {
    waiting = await fetchJson(CLI_MINT_WAITING, {
      method: "POST",
      body: JSON.stringify({ schema: CLI_MINT_WAITING_SCHEMA }),
    });
  } catch (error) {
    if (generation === cliMintGeneration && isHomeAuthError(error)) {
      stopHomeCliMintWatch();
    }
    return;
  }
  if (generation !== cliMintGeneration || cliMintWork.busy) return;
  if (waiting?.schema !== CLI_MINT_WAITING_RESULT || !Array.isArray(waiting.requests)) return;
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
    return "No passkey was used. The terminal was not approved.";
  }
  if (!Number(error && error.status) && error instanceof TypeError) {
    if (error.cliMintBegun) {
      return "Home is not responding. Run the command again to request a new grant.";
    }
    return "Home is not responding. Check that ElastOS is running, then try again.";
  }
  if (/already waiting for approval/.test(message)) {
    return "This request has already started. Select Cancel, then run the command again.";
  }
  if (/already decided|was refused|was cancelled/.test(message) || error.cliMintBegun) {
    return "Home did not approve the terminal. Run the command again to request a new grant.";
  }
  return "Home did not approve the terminal. Select Use passkey to try again.";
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
    const message = String(error && error.message || "");
    if (/already decided/.test(message)) {
      setCliMintStatus(
        "Too late to cancel. If the terminal received the grant, sign out to revoke it.",
        "error",
      );
    } else if (!Number(error && error.status) && error instanceof TypeError) {
      setCliMintStatus("Home is not responding. Check that ElastOS is running, then try again.", "error");
    } else {
      setCliMintStatus("Home could not cancel this terminal request.", "error");
    }
  } finally {
    current.done();
  }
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
    const message = String(error && error.message || "");
    if (/already decided/.test(message)) {
      setCliMintStatus(
        "Too late to cancel. If the terminal received the grant, sign out to revoke it.",
        "error",
      );
    } else if (!Number(error && error.status) && error instanceof TypeError) {
      setCliMintStatus("Home is not responding. Check that ElastOS is running, then try again.", "error");
    } else {
      setCliMintStatus("Home could not cancel this terminal request.", "error");
    }
  } finally {
    current.done();
  }
}

// Begin the waiting request, then ask for the passkey, then approve.
// Approve is not called unless begin returned a challenge.
export async function approveHomeCliMintRequest() {
  if (!window.PublicKeyCredential) {
    throw new Error("Passkeys are not available in this browser.");
  }
  const requestId = readText(cliMintPrompt && cliMintPrompt.dataset.requestId);
  if (!requestId || cliMintWork.busy || (cliMintPrompt && cliMintPrompt.dataset.mode === "pick")) return;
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
      }),
    });
    if (!current.live()) return;
    if (begin?.schema !== CLI_MINT_BEGIN_RESULT || !begin.options || begin.request_id !== requestId) {
      throw new Error("Home could not start the terminal approval.");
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
      throw markCliMintBegun(new Error("Home did not approve the terminal."));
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
// current passkey (the step-up System updates use), then the new passkey.
// Home bound both to the System launch that asked; the server accepts only an
// owner (admin) and gives the new passkey that account. Errors are one plain
// sentence.
export async function addAccountPasskey(appToken, { signal: given } = {}) {
  if (!window.PublicKeyCredential) {
    throw new Error("Passkeys are not available in this browser.");
  }
  let stage = "approve";
  const signal = questionSignal(given);
  try {
    const stepUpToken = await requestPasskeyStepUp(appToken, "auth.passkey.add", {
      schema: "elastos.auth.passkey.add.intent/v1",
    }, { signal });
    stage = "begin";
    const begin = await fetchJson("/api/auth/passkey/add/begin", {
      method: "POST",
      signal,
      body: JSON.stringify({
        schema: "elastos.auth.passkey.add.begin.request/v1",
        app_token: appToken,
        step_up_token: stepUpToken,
      }),
    });
    if (
      begin?.schema !== "elastos.auth.passkey.add.begin/v1"
      || !boundedString(begin.ceremony_id, 128)
      || !begin.options?.publicKey?.user
    ) {
      throw new Error("invalid passkey add challenge");
    }
    stage = "create";
    const credential = await navigator.credentials.create({ ...toCreationOptions(begin.options), signal });
    if (!credential) {
      throw Object.assign(new Error("Passkey creation was cancelled."), { name: "NotAllowedError" });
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
      throw new Error("invalid passkey add result");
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
      ? "Your current passkey was not confirmed. Select Add passkey to try again."
      : "Home could not confirm your current passkey. Select Add passkey to try again.";
  }
  if (stage === "create") {
    if (cancelled) return "No new passkey was created. Select Add passkey to try again.";
    if (name === "InvalidStateError") {
      return "This device already has this passkey. Use another device or security key.";
    }
    return "This browser could not create a passkey. Try another browser or security key.";
  }
  if (!status && error instanceof TypeError) {
    return "Home is not responding. Check that ElastOS is running, then try again.";
  }
  return "Home did not add the passkey. Select Add passkey to try again.";
}

function renderUnlockChecking() {
  if (unlockTitle) {
    unlockTitle.textContent = "Sign in";
  }
  if (unlockCopy) {
    unlockCopy.textContent = "Sign in to your apps and desktop.";
  }
  if (unlockPrimary) {
    unlockPrimary.textContent = "Sign in";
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
  setUnlockStatus("One moment.", "muted");
}

function renderUnlockMode({ registered, guestRegistrationEnabled }) {
  const resumingOwner = unlockMode === "resume_owner";
  const resumingRegistration = unlockMode === "resume_registration";
  const recoveringOwner = unlockMode === "recover_owner";
  const creatingGuest = unlockMode === "create_guest";
  const creatingAdmin = unlockMode === "create" || resumingOwner;
  const canCreate = (creatingAdmin || creatingGuest) && !resumingOwner;
  const showFace = registered && !creatingGuest && !resumingOwner && !resumingRegistration && !recoveringOwner && unlockMode !== "unsupported";
  if (unlockTitle) {
    unlockTitle.textContent = recoveringOwner ? "Recover this Home" : resumingOwner || resumingRegistration ? "Resume setup" : creatingGuest ? "Create guest account" : (registered ? "Sign in" : "Set up Home");
  }
  if (unlockCopy) {
    if (recoveringOwner) {
      unlockCopy.textContent = `Lost your passkey? On the computer running this Home, run: ${ownerRecoveryCommand(location)}. Enter the code it shows, choose your Recovery Kit, then create a new passkey.`;
    } else if (resumingOwner) {
      unlockCopy.textContent = "Finish the passkey setup already verified by this Home.";
    } else if (creatingGuest) {
      unlockCopy.textContent = "Use a passkey to create your own guest account.";
    } else {
      unlockCopy.textContent = registered
        ? "Sign in to your apps and desktop."
        : "Create the admin passkey for this Home.";
    }
  }
  if (unlockPrimary) {
    unlockPrimary.textContent = resumingOwner ? "Resume Home setup" : creatingGuest
      ? "Create guest passkey"
      : (registered ? "Sign in" : "Create admin passkey");
    unlockPrimary.disabled = unlockMode === "unsupported" && !(signinAvailability.connectors.length);
  }
  if (unlockSecondary) {
    unlockSecondary.hidden = !registered || !guestRegistrationEnabled && !resumingRegistration && !recoveringOwner;
    unlockSecondary.textContent = creatingGuest || resumingRegistration || recoveringOwner ? "Back to sign in" : "Create guest account";
  }
  if (unlockPanel) {
    unlockPanel.dataset.surface = showFace ? "lock-face" : "neutral";
    if (showFace) {
      unlockPanel.dataset.flow = "picker";
      unlockPanel.style.setProperty("--home-unlock-ground", 'url("/apps/home-gui/wallpaper.webp")');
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
  if (unlockPersonName) {
    unlockPersonName.textContent = unlockPersonLabel;
    unlockPersonName.hidden = !unlockPersonLabel;
  }
  if (unlockMonogram) {
    // The account's initial; the ElastOS "e" only when no name is known.
    unlockMonogram.textContent = [...unlockPersonLabel.trim()][0]?.toUpperCase() || "e";
  }
  if (unlockPerson) {
    unlockPerson.disabled = unlockMode === "unsupported" && !(signinAvailability.connectors.length);
    const personLabel = unlockPersonLabel
      ? `Sign in as ${unlockPersonLabel}`
      : "Sign in";
    unlockPerson.setAttribute("aria-label", personLabel);
    unlockPerson.title = personLabel;
  }
  if (showFace) {
    startUnlockClock();
  } else {
    stopUnlockClock();
  }
  if (enrollmentChoice) enrollmentChoice.hidden = !(canCreate || resumingOwner || resumingRegistration);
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

function unlockStatusCopy(registered, guestRegistrationEnabled) {
  if (!registered) {
    return "First passkey becomes admin.";
  }
  if (unlockPresentation === "prompt") {
    return "";
  }
  return "";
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
  if (!exactKeys(pending, ["schema", "created_at", "expires_at", "intent", "ceremony_id", "response"])
    || pending.schema !== PENDING_REGISTRATION_KEY || !validIntent || !validResponse
    || !(pending.ceremony_id === null || boundedString(pending.ceremony_id, 128))
    || response !== null && pending.ceremony_id === null
    || !Number.isSafeInteger(pending.created_at) || pending.created_at < 0 || pending.created_at > Date.now()
    || !Number.isSafeInteger(pending.expires_at) || pending.expires_at - pending.created_at !== PENDING_REGISTRATION_MS) {
    pendingRegistrationInvalid = true;
    throw new Error("Saved Home setup is invalid. Dismiss it, then use your existing passkey or start setup.");
  }
  if (pending.expires_at <= Date.now()) {
    pendingRegistrationInvalid = true;
    throw new Error("Saved Home setup expired. Dismiss it, then use your existing passkey or start setup.");
  }
  return pending;
}

function readPendingRegistration() {
  let raw;
  try { raw = window.sessionStorage.getItem(PENDING_REGISTRATION_KEY); }
  catch (_) { throw new Error("Home cannot read setup retry data. Check browser storage and try again."); }
  if (raw === null) return null;
  if (typeof raw !== "string" || raw.length > MAX_PENDING_REGISTRATION_CHARS) {
    pendingRegistrationInvalid = true;
    throw new Error("Saved Home setup is invalid. Dismiss it before starting another attempt.");
  }
  let pending;
  try { pending = JSON.parse(raw); }
  catch (_) {
    pendingRegistrationInvalid = true;
    throw new Error("Saved Home setup is invalid. Dismiss it before starting another attempt.");
  }
  return validatePendingRegistration(pending);
}

function savePendingRegistration(pending) {
  validatePendingRegistration(pending);
  const raw = JSON.stringify(pending);
  if (raw.length > MAX_PENDING_REGISTRATION_CHARS) throw new Error("Home setup retry data is too large.");
  try { window.sessionStorage.setItem(PENDING_REGISTRATION_KEY, raw); }
  catch (_) { throw new Error("Home cannot save setup retry data. Check browser storage and retry this attempt."); }
}

function renderEnrollmentChoice() {
  const enrolling = ["create", "create_guest", "resume_owner", "resume_registration"].includes(unlockMode);
  const purpose = pendingRegistration?.intent.purpose || enrollmentPurpose;
  if (enrollmentCreate) { enrollmentCreate.checked = purpose === "create"; enrollmentCreate.disabled = busy || !!pendingRegistration || !!recoverySession; }
  if (enrollmentRecover) { enrollmentRecover.checked = purpose === "recover"; enrollmentRecover.disabled = busy || !!pendingRegistration || !!recoverySession; }
  if (enrollmentDismiss) enrollmentDismiss.hidden = !pendingRegistrationInvalid;
  setUnlockNameVisible(enrolling && purpose === "create");
  if (unlockName && pendingRegistration) unlockName.disabled = true;
  if (enrolling && unlockCopy) unlockCopy.textContent = purpose === "recover"
    ? "Choose your Recovery Kit first. Home will then use a passkey to restore your signed Profile and its name."
    : "Create a passkey and Profile with the name people will see. The passkey can be saved on this computer, a phone or a security key.";
  const recoveringOwner = unlockMode === "recover_owner";
  const recovering = enrolling && purpose === "recover" || recoveringOwner;
  if (recovering && recoveryKitPanel?.hidden) void noteLockedRecovery();
  if (recoveryKitPanel) recoveryKitPanel.hidden = !recovering;
  if (recoveringOwner && unlockPrimary) unlockPrimary.textContent = recoveryKit ? "Continue with passkey" : "Choose Recovery Kit";
  if (recoveryFile) recoveryFile.disabled = busy;
  if (recoveryPassword) recoveryPassword.disabled = busy;
  if (enrolling && purpose === "recover" && unlockPrimary) unlockPrimary.textContent = recoveryKit
    ? (recoverySession ? "Recover account" : "Continue with passkey") : "Choose Recovery Kit";
  if (enrolling && purpose === "create" && !pendingRegistration && unlockPrimary) unlockPrimary.textContent = unlockMode === "resume_owner"
    ? "Resume Home setup" : unlockMode === "create_guest" ? "Create guest passkey" : "Create admin passkey";
  if (enrolling && purpose === "create" && pendingRegistration && unlockPrimary) unlockPrimary.textContent = "Resume setup";
  if (enrolling && pendingRegistration && unlockCopy) unlockCopy.textContent = purpose === "recover"
    ? "Choose your Recovery Kit again, then resume recovery with your passkey."
    : `Resume your saved Create setup for ${pendingRegistration.intent.public_name}.`;
}

// Recovery ends with the Home passphrase on a locked Home, after the new passkey
// has replaced the old ones. The person reads that before they start, and only
// an answer that Home is open takes the note away.
async function noteLockedRecovery() {
  const note = locked => {
    if (!recoveryLockedNote) return;
    recoveryLockedNote.hidden = locked === false;
    recoveryLockedNote.textContent = (locked === true ? "This Home is locked. Recovery needs its Home passphrase too."
      : "Home has not confirmed whether it is locked. If it is, recovery needs its Home passphrase too.")
      + " If the passphrase is lost, stop here: move this Home's data folder aside, start a new Home and choose Recover account.";
  };
  note();
  note((await fetchJson("/api/auth/home/lock-status", { cache: "no-store" }).catch(() => null))?.locked);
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
  try {
    if (file.size > MAX_RECOVERY_KIT_BYTES) throw new Error("Recovery Kit exceeds the 1 MB limit.");
    const imported = JSON.parse(await file.text());
    if (version !== recoverySelectionVersion || enrollmentPurpose !== "recover" || busy) return;
    const encrypted = imported?.schema === "elastos.full-recovery-bundle.package/v1";
    if (!encrypted && imported?.schema !== "elastos.full-recovery-bundle/v1") {
      throw new Error("Choose a full Recovery Kit JSON file.");
    }
    if (!encrypted && !imported.people_identity?.profile_authority_bundle) {
      setUnlockStatus("This kit has no signed Profile or name. Choose a newer kit that includes your Profile.", "error");
      renderEnrollmentChoice();
      return;
    }
    recoveryKit = imported;
    if (recoveryPassword) recoveryPassword.hidden = !encrypted;
    if (recoveryPasswordLabel) recoveryPasswordLabel.hidden = !encrypted;
    recoverySelectionTimer = window.setTimeout(() => {
      clearRecoverySelection();
      renderEnrollmentChoice();
      setUnlockStatus("Recovery Kit selection expired. Choose the kit again.", "muted");
    }, RECOVERY_SELECTION_MS);
    // The picker is cleared above, so the status names the accepted file.
    const selected = file.name ? `Kit selected: ${file.name}.` : "Kit selected.";
    setUnlockStatus(encrypted ? `${selected} Enter its password, then continue with your passkey.`
      : `${selected} Continue with your passkey to recover this account.`, "muted");
    if (encrypted) recoveryPassword?.focus();
  } catch (_) {
    if (version !== recoverySelectionVersion) return;
    clearRecoverySelection();
    setUnlockStatus("Choose a valid full Recovery Kit JSON file, up to 1 MB.", "error");
  }
  renderEnrollmentChoice();
}

// What a full-import response still lacks, as one plain next step, or "" when
// it completed. Only the Home's own recovery record missing is not a failed
// recovery: the account, Profile and Wallet are back, and the same kit finishes
// the record.
export function recoveryImportIncompleteMessage(response) {
  const people = response?.people_identity_restore?.status;
  if (response?.schema === "elastos.full-recovery-bundle.import.response/v2"
    && response.wallet_restore?.status === "complete"
    && people === "restored") {
    return response.runtime_audit?.status === "complete" ? ""
      : "Your account, Profile and Wallet were recovered. Only this Home's recovery record did not save. Choose the same kit again to finish it.";
  }
  return people === "absent"
    ? "The root was recovered. This kit has no signed Profile or name. Choose a newer kit that includes your Profile."
    : "The root was recovered. Profile or Wallet recovery still needs completion. Choose the same kit again to retry safely.";
}

// What this Home already had, so the kit did not replace it, or "".
export function recoveryKeptMessage(response) {
  const people = response?.people_identity_restore;
  const kept = [people?.profile_kept && "Profile", people?.contact_store_kept && "contacts"].filter(Boolean);
  return kept.length ? `Recovery finished. Home kept the ${kept.join(" and ")} already on it. Only what was missing came from the kit.` : "";
}

async function completeEnrollmentRecovery() {
  setUnlockStatus("Restoring your account and signed Profile.", "muted");
  const headers = { "x-elastos-home-token": recoverySession.home_token };
  const selectedKit = recoveryKit;
  const password = recoveryPassword?.value || "";
  await openHomeKeysForRecovery();
  const status = await fetchJson("/api/auth/recovery/status", { headers });
  const request = {
    schema: "elastos.full-recovery-bundle.import.request/v1",
    principal_id: status.principal_id,
    localhost_root: status.localhost_root,
    reassign_to_current_principal: true,
  };
  if (selectedKit?.schema === "elastos.full-recovery-bundle.package/v1") {
    request.package = selectedKit;
    request.password = password;
  } else {
    request.bundle = selectedKit;
  }
  if (recoveryTerminalToken) headers["x-elastos-recovery-terminal"] = recoveryTerminalToken;
  let response;
  try {
    response = await fetchJson("/api/auth/recovery/full-import", {
      method: "POST", headers, body: JSON.stringify(request),
    });
  } catch (_) {
    throw new Error("Recovery could not finish. Choose your kit again, check its password, and retry.");
  } finally {
    delete request.password;
    clearRecoverySelection();
  }
  if (readText(response.home_token)) {
    recoverySession = { ...recoverySession, home_token: response.home_token };
    setHomeAuthorityToken(response.home_token, response);
  }
  recoveryTerminalToken = readText(response.runtime_audit?.retry_token);
  const incomplete = recoveryImportIncompleteMessage(response);
  if (incomplete) throw new Error(incomplete);
  const refreshed = await refreshHomeSession();
  recoverySession = refreshed;
  const summary = await fetchJson("/api/apps/home/summary", {
    headers: { "x-elastos-home-token": refreshed.home_token },
  });
  const profile = summary?.identity?.profile;
  if (summary?.authority?.signed_in !== true
    || !readText(response.people_identity_restore?.profile_did)
    || summary?.identity?.profile_readiness?.status !== "ready"
    || !readText(profile?.display_name)) {
    throw new Error("Recovery finished, but Home could not confirm your signed Profile and name. Choose the same kit again to retry.");
  }
  recoverySession = null;
  recoveryTerminalToken = "";
  const kept = recoveryKeptMessage(response);
  if (kept && unlockPrimary) {
    // The person reads this before Home opens. While busy, the button starts nothing else.
    setUnlockStatus(kept, "success");
    unlockPrimary.textContent = "Open Home";
    unlockPrimary.disabled = false;
    await new Promise((resolve) => { unlockPrimary.onclick = resolve; });
    unlockPrimary.onclick = null;
    unlockPrimary.disabled = true;
  }
  await unlockComplete(refreshed, { enrollmentPurpose: "recover" });
}

async function runPasskeyCreate() {
  if (busy || !window.PublicKeyCredential) {
    return;
  }
  if ((pendingRegistration?.intent.purpose || enrollmentPurpose) === "recover" && !recoveryKit) {
    recoveryFile?.click();
    return;
  }
  if (recoveryKit?.schema === "elastos.full-recovery-bundle.package/v1" && !recoveryPassword?.value) {
    recoveryPassword?.focus();
    setUnlockStatus("Enter the Recovery Kit password before continuing.", "error");
    return;
  }
  busy = true;
  setButtonsDisabled(true);
  renderEnrollmentChoice();
  setUnlockStatus("Creating passkey", "muted");
  try {
    if (recoverySession) {
      await completeEnrollmentRecovery();
      return;
    }
    if (!pendingRegistration) pendingRegistration = readPendingRegistration();
    const displayName = readUnlockName();
    if (!pendingRegistration && enrollmentPurpose === "create" && !displayName) {
      unlockName?.focus();
      throw new Error("Enter the display name people will see.");
    }
    if (!pendingRegistration && enrollmentPurpose === "create" && (new TextEncoder().encode(displayName).length > 64
      || /[\x00-\x1f\x7f-\x9f/\\]/.test(displayName))) {
      unlockName?.focus();
      throw new Error("Use a shorter display name without slashes or control characters.");
    }
    if (!pendingRegistration) {
      const now = Date.now();
      pendingRegistration = { schema: PENDING_REGISTRATION_KEY, created_at: now,
        expires_at: now + PENDING_REGISTRATION_MS,
        intent: enrollmentPurpose === "recover" ? { purpose: "recover" } : { purpose: "create", public_name: displayName },
        ceremony_id: null, response: null };
    }
    const pending = pendingRegistration;
    savePendingRegistration(pending);
    renderEnrollmentChoice();
    if (!pending.response) {
      const enrollmentHeaders = { "content-type": "application/json" };
      if ((unlockMode === "create" || unlockMode === "resume_owner") && ownerToken?.value) {
        enrollmentHeaders["x-elastos-owner-enrollment"] = ownerToken.value.trim();
      }
      const beginPromise = fetchJson("/api/auth/passkey/register/begin", { method: "POST", headers: enrollmentHeaders, body: JSON.stringify({ intent: pending.intent }) });
      if (ownerToken) ownerToken.value = "";
      let begin;
      try {
        begin = await beginPromise;
      } catch (error) {
        if (error.status === 422) {
          try { window.sessionStorage.removeItem(PENDING_REGISTRATION_KEY); }
          catch (_) { throw new Error("Home cannot clear setup retry data. Check browser storage and retry."); }
          pendingRegistration = null;
          if (pending.intent.purpose === "create") throw new Error("Choose a different display name.");
        }
        throw error;
      }
      if (begin?.schema !== "elastos.auth.passkey.register.begin/v1" || !boundedString(begin.ceremony_id, 128)) {
        throw new Error("Home setup returned an invalid response.");
      }
      pending.ceremony_id = begin.ceremony_id;
      savePendingRegistration(pending);
      if (begin.options !== null) {
        if (!begin.options?.publicKey?.user) throw new Error("Home setup returned an invalid response.");
        let credential;
        try {
          credential = await navigator.credentials.create(toCreationOptions(begin.options));
          if (!credential) throw new Error("Passkey creation was cancelled.");
        } catch (error) {
          // No attestation or completion was sent; an explicit retry may begin
          // again with the same intent and original retention deadline.
          pending.ceremony_id = null;
          savePendingRegistration(pending);
          const name = String(error && error.name || "");
          if (pending.intent.purpose === "create" && (name === "NotAllowedError" || name === "AbortError")) {
            throw new Error(PASSKEY_NOT_SAVED);
          }
          throw error;
        }
        pending.response = serializeCreatedCredential(credential);
        savePendingRegistration(pending);
      } else if (unlockMode !== "resume_owner") {
        throw new Error("Home setup returned an invalid response.");
      }
    }
    const completion = { ceremony_id: pending.ceremony_id, intent: pending.intent };
    if (pending.response) completion.response = pending.response;
    const response = await fetchJson("/api/auth/passkey/register/complete", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(completion),
    });
    if (response?.schema !== "elastos.auth.passkey.verify/v2"
      || ![response.principal_id, response.session_id, response.home_token].every(value => boundedString(value, 32768))) {
      throw new Error("Home setup returned an invalid completion.");
    }
    try { window.sessionStorage.removeItem(PENDING_REGISTRATION_KEY); }
    catch (_) { throw new Error("Home cannot clear setup retry data. Check browser storage and retry."); }
    pendingRegistration = null;
    setHomeAuthorityToken(response?.home_token, response);
    if (pending.intent.purpose === "recover") {
      recoverySession = response;
      await completeEnrollmentRecovery();
    } else {
      await unlockComplete(response, { enrollmentPurpose: pending.intent.purpose });
    }
  } catch (error) {
    if (enrollmentPurpose === "recover") clearRecoverySelection();
    throw error;
  } finally {
    busy = false;
    setButtonsDisabled(false);
    renderEnrollmentChoice();
  }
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
    setUnlockStatus("Enter the code from the terminal.", "error");
    return;
  }
  if (!recoveryKit) {
    recoveryFile?.click();
    return;
  }
  if (recoveryKit.schema === "elastos.full-recovery-bundle.package/v1" && !recoveryPassword?.value) {
    recoveryPassword?.focus();
    setUnlockStatus("Enter the Recovery Kit password before continuing.", "error");
    return;
  }
  busy = true;
  setButtonsDisabled(true);
  renderEnrollmentChoice();
  setUnlockStatus("Creating passkey", "muted");
  try {
    if (recoverySession) {
      await completeEnrollmentRecovery();
      return;
    }
    const headers = { "content-type": "application/json", "x-elastos-owner-recovery": code };
    let begin;
    try {
      begin = await fetchJson("/api/auth/owner-recovery/begin", { method: "POST", headers });
    } catch (_) {
      throw new Error("This code was not accepted. Run the command again and enter the new code.");
    }
    if (begin?.schema !== "elastos.auth.passkey.register.begin/v1" || !boundedString(begin.ceremony_id, 128)
      || !begin.options?.publicKey?.user) {
      throw new Error("Home recovery returned an invalid response.");
    }
    const credential = await navigator.credentials.create(toCreationOptions(begin.options));
    if (!credential) throw new Error("Passkey creation was cancelled.");
    const body = { ceremony_id: begin.ceremony_id, response: serializeCreatedCredential(credential) };
    if (recoveryKit.schema === "elastos.full-recovery-bundle.package/v1") {
      body.package = recoveryKit;
      body.password = recoveryPassword.value;
    } else {
      body.bundle = recoveryKit;
    }
    setUnlockStatus("Checking your Recovery Kit.", "muted");
    let response;
    try {
      response = await fetchJson("/api/auth/owner-recovery/complete", {
        method: "POST", headers, body: JSON.stringify(body),
      });
    } catch (_) {
      throw new Error("Recovery was not accepted. Use the Recovery Kit of this Home's owner and its password, then try again.");
    } finally {
      delete body.password;
    }
    if (response?.schema !== "elastos.auth.passkey.verify/v2"
      || ![response.principal_id, response.session_id, response.home_token].every(value => boundedString(value, 32768))) {
      throw new Error("Home recovery returned an invalid completion.");
    }
    if (ownerRecoveryCode) ownerRecoveryCode.value = "";
    setHomeAuthorityToken(response.home_token, response);
    recoverySession = response;
    await completeEnrollmentRecovery();
  } catch (error) {
    clearRecoverySelection();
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
  setUnlockStatus("Choose your passkey.", "muted");
  let stage = "start", ceremonyId = "";
  const browserSecret = Array.from(crypto.getRandomValues(new Uint8Array(32)), byte => byte.toString(16).padStart(2, "0")).join("");
  try {
    // Keep the begin response observable so a Cancel during begin can release it.
    const begin = await fetchJson("/api/auth/passkey/authenticate/begin", { method: "POST", headers: {"x-elastos-passkey-secret": browserSecret} });
    ceremonyId = begin.ceremony_id;
    signal?.throwIfAborted();
    const request = toRequestOptions(begin.options);
    stage = "passkey";
    const credential = await navigator.credentials.get({...request,signal});
    if (!credential) {
      throw Object.assign(new Error("Passkey sign-in was cancelled."), { name: "NotAllowedError" });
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
    if (ceremonyId) await fetchJson("/api/auth/passkey/authenticate/cancel", {
      method: "POST", body: JSON.stringify({ceremony_id: ceremonyId, browser_secret: browserSecret}),
    }).catch(() => {});
    busy = false;
    setButtonsDisabled(false);
  }
}

const PASSKEY_NOT_SAVED = "No passkey was saved. Save it on this computer (Touch ID, or Windows Hello: set up a PIN in "
  + "Settings → Accounts → Sign-in options), on a phone that can save passkeys, or on a security key. "
  + "Then choose Resume setup.";

// One plain reason and one next step per failed sign-in; never a status code
// or server text. Stages: start (begin or status), passkey (the browser),
// verify (Home checks the passkey), open (Home opens after sign-in).
function signInFailure(stage, error) {
  const status = Number(error && error.status) || 0;
  const name = String(error && error.name || "");
  let message;
  let tone = "error";
  if (stage === "open") {
    message = "Home could not open after sign-in. Reload this page.";
  } else if (status === 429) {
    const seconds = Number.isFinite(error.retryAfter) && error.retryAfter > 0 ? Math.ceil(error.retryAfter) : 300;
    message = `Sign-in is busy. Try again in ${seconds} seconds.`;
  } else if (stage === "passkey") {
    if (name === "NotAllowedError" || name === "AbortError") {
      message = "No passkey was used. Select your account to try again.";
      tone = "muted";
    } else if (name === "SecurityError") {
      message = "Passkeys do not work at this address. Open Home at the address where you created your passkey.";
    } else {
      message = "This browser could not use your passkey. Try again in the browser where you created it.";
    }
  } else if (!status) {
    message = "Home is not responding. Check that ElastOS is running, then try again.";
  } else if (stage === "verify") {
    message = "Home did not accept this passkey. Use the passkey you created for this Home.";
  } else {
    message = "Home could not start sign-in. Try again in a moment.";
  }
  return Object.assign(new Error(message), { signInFailure: true, tone });
}

async function unlockComplete(response, flow = null) {
  setUnlockStatus("Opening Home", "success");
  if (unlockCallback) {
    await unlockCallback(response, flow);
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
  setUnlockStatus(String(error.message || error), "error");
}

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
  for (const id of ["home-unlock-name-label", "home-unlock-name-hint"]) {
    const element = document.getElementById(id);
    if (element) element.hidden = !visible;
  }
  if (visible) {
    unlockName.placeholder = "Your name";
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
    node.textContent = message;
    node.hidden = !message;
    node.dataset.tone = tone || "muted";
  }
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
  return new Intl.DateTimeFormat(undefined, {
    weekday: "long",
    month: "long",
    day: "numeric",
  }).format(value);
}

function formatUnlockTime(value) {
  return new Intl.DateTimeFormat(undefined, {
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
