import { mountGlyph, shellState, targetById, trapTabWithin, saveShellLayoutState } from "./shell-core.js?v=home-20261101d";
import {
  forgetChromeNotification,
  rememberChromeNotification,
  setHomeSetupNotificationHandler,
} from "./shell-notifications.js?v=home-20261101d";
import { registerStageLayer } from "./shell-popovers.js?v=home-20261101d";
import { showHomeReminderToast } from "./shell-surface.js?v=home-20261101d";
import { openTarget, openSystemRecoverySave } from "./shell-windows.js?v=home-20261101d";

// The first desktop of a person asks what they would like to do first. One
// press, or Escape, ends it for good. What setup still lacks, the Recovery Kit
// above all, is a reminder and never lies over an app.
const PROFILE_READINESS_SCHEMA = "elastos.profile.readiness/v1";
const RECOVERY_READINESS_SCHEMA = "elastos.recovery.readiness/v1";
const SETUP_HOLD_TARGETS = new Set(["chat-room"]);
const SETUP_REMINDER_ID = "home-setup:profile-and-recovery";

let sheet = null;
let closeButton = null;
let wishes = [];
let bound = false;
let recoveryActBusy = false;

export function bindSetupSheet() {
  if (bound) {
    return;
  }
  sheet = document.querySelector("#setup-sheet");
  closeButton = document.querySelector("#setup-sheet-close");
  wishes = [...document.querySelectorAll("#setup-sheet [data-setup-wish]")];
  if (!sheet) {
    return;
  }
  bound = true;
  // The window's size is not an answer: this frame can be narrow while it still loads.
  registerStageLayer("setup-sheet", { selector: "#setup-sheet", close: () => endSetupSheet(), staysOnReset: true });
  closeButton?.addEventListener("click", () => endSetupSheet());
  for (const wish of wishes) {
    wish.addEventListener("click", () => {
      endSetupSheet({ restoreFocus: false });
      openTarget(wish.dataset.setupWish);
    });
  }
  setHomeSetupNotificationHandler(() => { void openRecoveryAct(); });
  sheet.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      endSetupSheet();
    } else {
      trapTabWithin(sheet, event);
    }
  });
}

export function homeSetupStatus(summary) {
  if (summary?.authority?.signed_in !== true) {
    return "signed_out";
  }
  return typedReadinessStatus(summary?.identity?.profile_readiness, PROFILE_READINESS_SCHEMA);
}

export function homeRecoveryStatus(summary) {
  if (summary?.authority?.signed_in !== true) {
    return "signed_out";
  }
  return typedReadinessStatus(summary?.identity?.recovery_readiness, RECOVERY_READINESS_SCHEMA);
}

function typedReadinessStatus(readiness, schema) {
  if (!readiness || readiness.schema !== schema) {
    return "unavailable";
  }
  const status = typeof readiness.status === "string" ? readiness.status.trim() : "";
  if (status === "ready" || status === "setup_required" || status === "unavailable") {
    return status;
  }
  return "unavailable";
}

export function homeSetupNeedsAct(summary) {
  const status = homeSetupStatus(summary);
  return status !== "signed_out" && !setupFinished(summary);
}

function setupFinished(summary) {
  return homeSetupStatus(summary) === "ready" && homeRecoveryStatus(summary) === "ready";
}

export function setupSheetOpen() {
  return Boolean(sheet) && !sheet.hidden;
}

// Runs before an app opens. Whatever opens it answers the first question, so
// that nothing lies over the app. Chat waits for the Profile, and System is
// where a Profile is made or brought back.
export function holdHomeSetupAct(targetId) {
  endSetupSheet({ restoreFocus: false });
  if (!SETUP_HOLD_TARGETS.has(targetId)) {
    return false;
  }
  const profileStatus = homeSetupStatus(shellState.currentSummary);
  if (profileStatus === "ready" || profileStatus === "signed_out") {
    return false;
  }
  void openRecoveryAct();
  return true;
}

export function syncSetupSheet(previous, summary) {
  if (summary?.authority?.signed_in !== true) {
    hideSetupSheet({ restoreFocus: false });
    return;
  }
  // The passphrase comes first: without it a new Home has no Profile yet.
  if (homeSetupStatus(summary) === "ready" && shellState.shellLayoutState.firstWishDue === true) showSetupSheet();
  if (!homeSetupNeedsAct(summary)) {
    forgetChromeNotification(SETUP_REMINDER_ID);
    return;
  }
  rememberSetupReminder();
  // Whoever has no kit at all reads it once each time their desktop opens.
  if (previous?.authority?.signed_in !== true && !setupSheetOpen() && homeSetupStatus(summary) === "ready"
    && summary.identity.recovery_readiness?.reason === "recovery_kit_missing") {
    showHomeReminderToast("Save your Recovery Kit", "It brings back your name, your people and your Wallet.", "Save", () => { void openRecoveryAct(); });
  }
}

function rememberSetupReminder() {
  if (!homeSetupNeedsAct(shellState.currentSummary)) return;
  const profileReady = homeSetupStatus(shellState.currentSummary) === "ready";
  const unavailable = homeSetupStatus(shellState.currentSummary) === "unavailable" ||
    homeRecoveryStatus(shellState.currentSummary) === "unavailable";
  const outdated = shellState.currentSummary?.identity?.recovery_readiness?.reason === "recovery_kit_outdated";
  // Only the kit that the person used has the Wallet accounts that are not here yet.
  const unfinished = !unavailable && shellState.currentSummary?.identity?.recovery_readiness?.reason === "recovery_unfinished";
  rememberChromeNotification({
    id: SETUP_REMINDER_ID, kind: "home_setup",
    title: unfinished ? "Recovery is not finished" : unavailable ? "Check Home setup" : profileReady ? outdated ? "Save a new Recovery Kit" : "Save your Recovery Kit" : "Continue recovery",
    body: unavailable ? "Open System to check setup."
      : unfinished ? "Import the same Recovery Kit again in System, and keep that file."
      : profileReady
      ? outdated ? "Your last Recovery Kit does not have everything on this Home. Download a new one in System and keep it off the computer that runs Home."
      : "Download your Recovery Kit in System and keep it off the computer that runs Home. It restores your identity and wallet keys if you lose that computer. Your files need their own backup: in Library, select your folders and choose Download."
      : "Open System to finish setup or restore your Profile from a Recovery Kit.",
  });
}

// The first press ends the question for good.
function endSetupSheet(options) {
  if (!setupSheetOpen()) return;
  shellState.shellLayoutState.firstWishDue = false;
  // An earlier Home reads this one, and then does not bring its own list back.
  shellState.shellLayoutState.setupReminderDismissed = true;
  saveShellLayoutState();
  hideSetupSheet(options);
}

export function hideSetupSheet({ restoreFocus = true } = {}) {
  if (!sheet || sheet.hidden) {
    return;
  }
  sheet.hidden = true;
  sheet.inert = true;
  sheet.setAttribute("aria-hidden", "true");
  if (restoreFocus) {
    document.querySelector("#toolbar-home")?.focus();
  }
}

function showSetupSheet() {
  if (!sheet) return;
  for (const wish of wishes) {
    const targetId = wish.dataset.setupWish;
    // Nobody can be invited from a Home that has no way to other Homes.
    wish.hidden = !targetById(shellState.currentSummary, targetId)
      || (targetId === "people" && shellState.currentSummary?.other_homes === false);
    // Without models of its own, this Home sends what is written to a model of somebody else.
    if (targetId === "assistant" && shellState.currentSummary?.capsule_catalog?.model_catalog_state === "unconfigured") {
      wish.querySelector("small").textContent = "With an online model and a key of your own";
    }
    const icon = wish.querySelector(".setup-wish-icon");
    if (!wish.hidden && !icon.firstChild) mountGlyph(icon, targetId);
  }
  const first = wishes.find((wish) => !wish.hidden);
  if (setupSheetOpen() || !first) return;
  sheet.hidden = false;
  sheet.inert = false;
  sheet.setAttribute("aria-hidden", "false");
  first.focus();
}

async function openRecoveryAct() {
  if (recoveryActBusy || !targetById(shellState.currentSummary, "system")) return;
  const unfinished = shellState.currentSummary?.identity?.recovery_readiness?.reason === "recovery_unfinished";
  if (homeSetupStatus(shellState.currentSummary) !== "ready" || homeRecoveryStatus(shellState.currentSummary) === "unavailable" || unfinished) {
    openTarget("system", { query: { settings: "security" } });
    return;
  }
  recoveryActBusy = true;
  try {
    await openSystemRecoverySave();
  } finally {
    recoveryActBusy = false;
  }
}
