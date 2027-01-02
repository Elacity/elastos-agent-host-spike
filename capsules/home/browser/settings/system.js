import "./words.js";
import { inventoryEntryUses, readWalletInventory, requestWalletSigninChange, walletSigninControls, watchWalletSigninMethods } from "/apps/home/wallet-signin-methods.mjs?v=wallet-signin-4";
import { connectorName, walletNetwork, shortWalletAddress } from "/apps/home/wallet-signin-flow.mjs?v=wallet-signin-4";
import { walletConnectorKind } from "/apps/home/wallet-signin-options.mjs?v=wallet-signin-4";
import { createTransferProgress, announceTransferProgress } from "./transfer-progress.js?v=download-progress-20261112";
import {
  gatePreviewAuditView,
  inspectActionRequestValidation,
  provenanceView,
  publicIpfsStatusView,
} from "./esp-projections.mjs";
import { createHomeClipboardClient } from "/apps/home/home-clipboard-client.js?v=home-20261227a";
import { bindWebAccess } from "./www-section.js";
import { bindConnection } from "./connection-section.js";
import { bindStorage } from "./storage-section.js";
import { bindSpeed } from "./speed-section.js";
import { bindMove } from "./move-section.js";
import { bindNumber } from "./number-section.js";
import { bindConnections } from "./connections-section.js";
import { bindSleep } from "./sleep-section.js";
import { bindRights } from "./rights-section.js";
import { bindConnectionAddresses } from "./connection-addresses.js";
import { bindIdentityKey } from "./identity-key-section.js";
import { bindAgents } from "./agents-section.js";
import { bindNotices } from "./notices.mjs";
import { agentReply } from "./agent-screen.js";
import { LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA, readRecoveryKitFile, recoveryKitKind } from "/apps/home/recovery-kit-file.js";

// `document` and `window` are the parts of a page that this one uses. Its own page
// has all of them (at the end). In Home's page they are the panel and what Home
// answers it (here.js). Nothing below reaches past them. `signal` ends all of it
// when the panel closes. It is not indented for this.
export function startSystem({ document, window, fetch, setTimeout, clearTimeout, signal }) {
const errorNode = document.querySelector(".system-error");
const languageChoice = document.querySelector("#language-choice");
const LANGUAGE_VALUES = new Set(["auto", ...elastosWords.languages]);

const settingsSearchInput = document.querySelector("#settings-search");
// The search in System begins once Home has said what it has. What was typed until then is searched at that moment.
const settingsSearchWaits = new Set(["summary", "agents"]);
// Whether a person typed in the search last, and has not chosen or used a section since.
let settingsTypedLast = document.activeElement === settingsSearchInput;
// What this release leaves out, and what Home has not named yet.
const NOT_HERE = "[data-left-out], [data-part]:not([data-known])";
const guestRegistrationInput = document.querySelector("#guest-registration");
const guestRegistrationStatusNode = document.querySelector('[data-field="guest-registration-status"]');
const communitySection = document.querySelector("#community-membership");
const communityButton = document.querySelector("#community-toggle");
let communityMembership = null;
let showLockFacts = () => {};
let communityBusy = false;
// How often a choice of the person has begun or ended. An answer asked for before is out of date.
let choices = 0;
const communityPresenceRow = document.querySelector("#community-presence-row");
const communityPresenceOptions = [...document.querySelectorAll("#community-presence [data-presence-mode]")];
let communityPresenceBusy = false;
let guestRegistrationBusy = false;

const passkeyStatusNode = document.querySelector('[data-field="passkey-status"]');
const accountListNode = document.querySelector("#account-list");
let walletSigninListVersion = 0;
let requestedAccountRefresh = Promise.resolve();
let walletAddPhase = null;
let walletSigninMethods = {principal_id:"", entries:[], apps_available:false, unavailable:false, paymentUnavailable:false};
let walletSigninNotice = "";
let waitForAccountListRelease = async () => {};
const walletAddButton = document.querySelector("#wallet-signin-add");
const passkeyAddButton = document.querySelector("#passkey-add");
const passkeyRemoveDialog = document.querySelector("#passkey-remove-dialog");
const LAST_ACCOUNT_PASSKEY_REMOVAL_MESSAGE = say("system.keep_a_passkey_on_this_account_or_choose");
const LAST_ADMIN_PASSKEY_REMOVAL_MESSAGE = say("system.add_another_admin_passkey_first");
const recoveryDownloadButton = document.querySelector("#recovery-download");
const recoverySaveLocalButton = document.querySelector("#recovery-save-local");
const recoveryProfileSetup = document.querySelector("#recovery-profile-setup");
const recoveryProfileName = document.querySelector("#recovery-profile-name");
let recoveryProfileRequired = false;
let recoveryProfileStatus = "unavailable";
let recoveryProfileDraftInitialized = false;
let recoveryExportBusy = false;
let recoveryStatusSnapshot = null;
const recoveryImportInput = document.querySelector("#recovery-import");
const recoveryPasswordInput = document.querySelector("#recovery-password");
const recoveryPasswordRepeat = document.querySelector("#recovery-password-repeat");
const recoveryStatusNode = document.querySelector('[data-field="recovery-status"]');
const recoveryNoteNode = document.querySelector('[data-field="recovery-note"]');
const recoveryLocalArchivesNode = document.querySelector("#recovery-local-archives");
const recoveryPendingNode = document.querySelector("#recovery-pending");
const recoveryPendingTextNode = document.querySelector('[data-field="recovery-pending-text"]');
const recoveryAttachButton = document.querySelector("#recovery-attach");
const recoveryCancelButton = document.querySelector("#recovery-cancel");
const recoverySavingNode = document.querySelector("#recovery-saving");
const recoverySavingTextNode = document.querySelector('[data-field="recovery-saving-text"]');
const recoveryHaveFileButton = document.querySelector("#recovery-have-file");
const recoverySaveAgainButton = document.querySelector("#recovery-save-again");
// The kit this page gave to the browser, until the person has its file.
let recoveryKitGiven = null;
const chainTableNode = document.querySelector("#chain-table");
const activeShellOptions = document.querySelector("#active-shell-options");
const activeShellStatusNode = document.querySelector('[data-field="active-shell-status"]');
const technicalDetailsNode = document.querySelector("#technical-details");
const technicalInspectListNode = document.querySelector("#technical-inspect-list");
const technicalInspectDetailNode = document.querySelector("#technical-inspect-detail");
const technicalInspectStatusNode = document.querySelector("#technical-inspect-status");
const technicalInspectRefreshButton = document.querySelector("#technical-inspect-refresh");
const deviceDidCopyButton = document.querySelector("#device-did-copy");
const backgroundChoice = document.querySelector("#update-background-choice");
let backgroundBusy = false;
let backgroundSaveError = "";
let backgroundSaveState = "";
let focusUpdateRequested = false;
const runtimeUpdateNode = document.querySelector("#runtime-update");
const runtimeUpdateButton = document.querySelector("#runtime-update-apply");
const runtimeUpdateProgressNode = document.querySelector("#runtime-update-progress");
const runtimeUpdateStatusNode = document.querySelector("#runtime-update-status");
const sourceChannelChoice = document.querySelector("#source-channel-choice");
const sourceChannelStatus = document.querySelector("#source-channel-status");
let frameHomeToken = readLaunchToken();
const models = window.ElastosModelManagement.create({
  root: document.querySelector("[data-model-management]"), capsule: "system", token: frameHomeToken,
  onReadyOpen: ({ cid, offer_id }) => openCapsuleTarget("assistant", { model_cid: cid, offer_id }),
  document, window, fetch,
});
bindNotices(document, fetch);
const homeParentOrigin = readQueryParam("home_origin");
const HOME_HOST_ID = "home";
const HOME_APPEARANCE_SCHEMA = "elastos.home.appearance/v1";
const HOME_APPEARANCE_REVISION_MAX = 9_007_199_254_740_991;
const HOME_APPEARANCE_RESPONSE_KEYS = [
  "schema",
  "revision",
  "theme",
  "accent",
  "accent_custom",
  "dock_auto_hide",
  "sounds",
  "focus_mode",
  "background_image_url",
  "background_overlay_enabled",
  "background_overlay_opacity",
];
const THEME_VALUES = new Set(["auto", "light", "dark"]);
const ACCENT_VALUES = new Set([
  ...(Array.isArray(window.elastosTheme?.accents) ? window.elastosTheme.accents : [
    "blue",
    "purple",
    "pink",
    "red",
    "orange",
    "yellow",
    "green",
    "graphite",
  ]),
  "custom",
]);
const DEFAULT_COPY_LABEL = say("system.copy");
const COPIED_LABEL = say("system.copied");
let apiHomeToken = frameHomeToken;
let initialRecoveryState = null;
const recoveryDocumentNonce = window.crypto.randomUUID();
let chainNetworks = [];
let chainNetworksWaiting = false;
let chainStatusById = new Map();
let chainLifecycleById = new Map();
let technicalInspectEntries = [];
let technicalSelectedId = "";
let registeredProviderSchemes = new Set();
let currentAccess = {};
let currentSource = {};
let sourceChannelBusy = false;
let currentProfileName = "";
let pendingRecoveryImport = null;
let activeShellName = "";
let activeShellBusy = false;
let currentAppearance = null;
let languageWriteQueue = Promise.resolve();
let deviceDidValue = "";
let deviceDidCopyTimer = 0;
let systemSummaryInFlight = null;
let currentProofBindingId = "";
let signedInAccountId = "";
let runtimeUpdate;
let runtimeUpdatePending = null;
let runtimeUpdateBusy = false;
let runtimeUpdateActive = true;
let runtimeUpdateTimer = 0;
let runtimeUpdateReconnects = 0;
// Released requests no longer block the controls, but their ids still let a later controller
// result replace the timeout message without confusing it with an earlier update.
let runtimeUpdateReleasedRequestIds = [];
// Set once this page has seen an update in progress (its own request accepted, or a controller phase
// from staging to restarting). Home may restart between two polls, so not the restart is looked for:
// the update's end, or a refusal of this page's old session, reloads the page, and only once.
let runtimeUpdateInProgressSeen = false;
// Why this page's last Update did not start (cancelled, refused). It stays in place of the offer
// text until the person selects Update again, so a refresh cannot replace it before it is read.
let runtimeUpdateFeedback = "";
let runtimeUpdateSilent = "";
const RUNTIME_UPDATE_RESTART_TEXT = say("system.restarting_to_finish_the_update_home_is");
// Polls are 2 s apart while Home restarts: 150 polls outlast the controller's 120 s restart budget with margin.
const RUNTIME_UPDATE_RESTART_POLLS = 150;
const runtimeUpdateRequests = new Set();

const BACKGROUND_OVERLAY_OPACITY_MAX = 0.8;
const READABLE_CHAIN_KINDS = new Set([
  "evm_json_rpc",
  "mainchain_rest",
  "bitcoin_core_rpc",
  "bitcoin_rest",
]);
// What finds a section, besides its own words: the English list, which many
// people type out of habit, and the one of the person's language.
const SETTINGS_SEARCH_KEYWORDS = Object.freeze({
  account: [say.english("system.account_passkey_accounts_credential_signin"), say("system.account_passkey_accounts_credential_signin")],
  personalization: [say.english("system.appearance_theme_accent_background_wallpaper"), say("system.appearance_theme_accent_background_wallpaper")],
  shell: [say.english("system.shell_desktop_terminal_home_gui_home_cli"), say("system.shell_desktop_terminal_home_gui_home_cli")],
  security: [say.english("system.security_recovery_access_guest_inspection"), say("system.security_recovery_access_guest_inspection")],
  permissions: [say.english("system.permissions_rights_who_may_do_what_allow"), say("system.permissions_rights_who_may_do_what_allow")],
  storage: [say.english("system.storage_find"), say("system.storage_find")],
  models: [say.english("system.models_www_web_access_allowed_hosts_use_keep"), say("system.models_www_web_access_allowed_hosts_use_keep")],
  sharing: [say.english("system.sharing_share_contacts_request_services"), say("system.sharing_share_contacts_request_services")],
  agents: [say.english("system.agent_agents_create"), say("system.agent_agents_create")],
  about: [say.english("system.about_connection_module_device_version_sleep"), say("system.about_connection_module_device_version_sleep")],
});
const ALLOWED_SETTINGS_TABS = new Set(Object.keys(SETTINGS_SEARCH_KEYWORDS));
const requestedSettingsTab = settingsTabChosenWhileLoading() || normalizedRequestedSettingsTab(readQueryParam("settings"));
let requestedSettingsActionFocused = false;
const homeClipboard = createHomeClipboardClient({
  targetId: "system",
  homeOrigin: homeParentOrigin,
  homeToken: frameHomeToken,
  targetWindow: window.top, sourceWindow: window,
});
// A browser can keep a failed look at a module, so each next one has an address
// of its own. While the window is open, the next look is a minute away at most.
async function homeNavigationClient() {
  for (let tries = 0; ; tries += 1) {
    try { return await import(`/apps/home/home-navigation-client.js${tries ? `?try=${tries}` : ""}`); }
    catch (error) {
      console.warn("Home cannot renew this window's access yet", error);
      await new Promise((again) => setTimeout(again, Math.min(1000 * 2 ** tries, 60_000)));
    }
  }
}

// Home renews this window's access before it ends. Whoever removed the passkey
// they are signed in with has none any more, also not after that.
homeNavigationClient().then(({ createHomeNavigationClient }) => createHomeNavigationClient({
  homeToken: frameHomeToken, homeOrigin: homeParentOrigin, target: "system", enabled: false, windowRef: window,
  onHomeToken(token) {
    if (apiHomeToken) apiHomeToken = token;
    frameHomeToken = token;
    models.setToken(token);
    homeClipboard.setHomeToken(token);

  },
})).catch((error) => console.warn("Home cannot renew System's access", error));

const loadWebAccess = bindWebAccess(document, fetchJson, shellHeaders, requestPasskeyStepUp);
const showConnections = bindConnections(document, fetchJson, shellHeaders, requestPasskeyStepUp, { signal });
const loadConnection = bindConnection(document, fetchJson, shellHeaders, requestPasskeyStepUp, showConnections,
  bindConnectionAddresses(document, fetchJson, shellHeaders, (text) => homeClipboard.writeText(text, { purpose: "connection.address" }), { signal }), { signal });
const loadStorage = bindStorage(document, action => {
  const url = "/api/apps/system/storage" + (action === "read" ? "" : "/cache");
  return fetchJson(url, action === "clear"
    ? { method: "POST", headers: shellHeaders({ "content-type": "application/json" }), body: JSON.stringify({ clear: true }) }
    : { headers: shellHeaders() });
}, target => target === "models" ? activateSettingsTab("models") : openCapsuleTarget("library"));
const loadSpeed = bindSpeed(document, fetchJson, shellHeaders, signal);
const loadMove = bindMove(document, fetchJson, shellHeaders, requestPasskeyStepUp, afterRecoveredAccount);
const loadNumber = bindNumber(document, fetchJson, shellHeaders, signal);
const loadSleep = bindSleep(document, fetchJson, shellHeaders, signal);
const loadRights = bindRights(document, fetchJson, shellHeaders, requestPasskeyStepUp);
const loadIdentityKey = bindIdentityKey(document, fetchJson, shellHeaders, requestPasskeyStepUp, downloadJsonFile);
// The list comes when somebody opens Security. A browser can keep a failed look at
// a module until the page loads again, so the next one has an address of its own.
let appRights = null, appRightsTry = 0;
const loadAppRights = async (opened) => {
  try {
    appRights ||= import(`./app-rights-section.js${appRightsTry ? `?try=${appRightsTry}` : ""}`).then(({ bindAppRights }) => bindAppRights(document, fetchJson, shellHeaders));
    await (await appRights)(opened);
  } catch (_) {
    appRights = null;
    appRightsTry += 1;
    document.querySelector("#app-rights").hidden = false;
    document.querySelector("#app-rights-status").textContent = say("system.home_could_not_say_what_your_apps_may_do_open");
  }
};
// An answer in Inbox changes the list while the person looks at it.
const refreshAppRights = () => {
  const shown = document.querySelector('.settings-content[data-settings="security"]').classList.contains("active");
  if (shown && !document.hidden) loadAppRights();
};
document.addEventListener("visibilitychange", refreshAppRights);
window.addEventListener("message", (event) => {
  if (homeRuntimeEventsFrom(event)) refreshAppRights();
});
let agents = null;
configureUpdateNotice();
// System shows both lists in the Sharing section.
for (const view of ["mine", "people"]) {
  const button = document.getElementById(`sharing-${view}`);
  button.addEventListener("click", () => openCapsuleTarget("system", { view: "app", settings: "sharing" }));
  button.disabled = false;
}
boot().catch((error) => {
  console.error("system boot failed", error);
  showError(error);
});

async function boot() {
  if (!hasShellAccess()) {
    document.querySelector(".settings-container").hidden = true;
    document.querySelector("#system-locked").hidden = false;
    return;
  }
  configureSettingsTabs();
  configureSettingsSearch();
  activateSettingsTab(requestedSettingsTab || "account", readQueryParam("focus"));
  agents = bindAgents(document, (path, init = {}) => fetchJson(path, {
    ...init,
    headers: shellHeaders(init.body ? { "content-type": "application/json" } : {}),
  }), requestPasskeyStepUp, { signal, visible: requestedSettingsTab === "agents" });
  // The sidebar starts hidden. This probe shows it when the build has agents
  // and leaves it hidden on a default build. Boot does not wait for the list.
  window.addEventListener("beforeunload", (event) => {
    if (!agents.dirty?.() && !loadWebAccess.dirty()) return;
    event.preventDefault();
    showNotSaved(agents.dirty?.() ? say("system.the_task_of_an_agent_is_not_saved_yet") : say("system.the_list_of_web_addresses_is_not_saved_yet"));
  });
  agents.load(requestedSettingsTab === "agents" ? readQueryParam("focus") : "").then(() => settingsAnswered("agents"));
  configureAppearanceEditor();
  configureLanguageChoice();
  configureGuestAccess();
  configureCommunityMembership();
  configureCommunityPresence();
  configureAiProvider();
  configurePasskeyAccess();
  configureRecoveryAccess();
  configurePassphrase();
  configureChainAccess();
  configureActiveShell();
  configureTechnicalDetails();
  configureDeviceDidCopy();
  configureRuntimeUpdate();
  initialRecoveryState = (async () => {
    try { await refreshSystemSummary(); } catch (error) {
      settingsAnswered("summary");
      await reloadWhenUpdateEnds(error);
    }
    await refreshActiveShell().catch((error) => showActiveShellStatus(String(error.message || error), "error"));
    await refreshAccountList().catch(() => {});
    await refreshRecoveryStatus();
  })();
  configureHomeRecoverySave();
  // Clipboard announces app-ready to top Home; share that same bound-handler
  // readiness with the opaque shell that owns this window.
  if (homeClipboard.start() && window.parent !== window.top) {
    window.parent.postMessage({ type: "home:app-ready", homeToken: frameHomeToken,
      documentNonce: recoveryDocumentNonce }, "*");
  }
  await initialRecoveryState;
  chainNetworksWaiting = true;
  await showChainNetworks();
}

function configureHomeRecoverySave() {
  let lastSequence = 0;
  let busy = false;
  let active = true;
  const reply = (data, ok) => {
    if (active) window.parent.postMessage({ type: "elastos.system.window.result/v1",
      homeToken: frameHomeToken, documentNonce: recoveryDocumentNonce,
      requestId: data.requestId, ok: ok === true }, "*");
  };
  // The opaque Home shell and current token bind this document's requests.
  window.addEventListener("pagehide", () => {
    active = false;
    clearRecoveryPending();
    loadIdentityKey.forget();
    for (const field of document.querySelectorAll("input[type=password], input[type=file]")) field.value = "";
    if (window.parent !== window && window.parent !== window.top) {
      window.parent.postMessage({ type: "home:app-unloading", homeToken: frameHomeToken,
        documentNonce: recoveryDocumentNonce }, "*");
    }
  }, { once: true });
  window.addEventListener("message", async (event) => {
    const data = event.data;
    if (!active || window.parent === window.top || event.source !== window.parent
      || event.origin !== "null" || !frameHomeToken || frameHomeToken !== apiHomeToken
      || !data || data.homeToken !== frameHomeToken
      || typeof data.requestId !== "string" || !/^[a-zA-Z0-9-]{1,64}$/.test(data.requestId)) return;
    if (data.type === "elastos.system.window-ready.request/v1"
      && hasExactKeys(data, ["type", "homeToken", "requestId"])) {
      try { await initialRecoveryState; } catch (_error) { return; }
      if (active && frameHomeToken === apiHomeToken) {
        window.parent.postMessage({ type: "elastos.system.window-ready.result/v1",
          homeToken: frameHomeToken, documentNonce: recoveryDocumentNonce,
          requestId: data.requestId }, "*");
      }
      return;
    }
    if (data.type !== "elastos.system.window.request/v1"
      || !hasExactKeys(data, ["type", "homeToken", "requestId", "documentNonce", "sequence", "action", "query"])
      || data.documentNonce !== recoveryDocumentNonce
      || !Number.isSafeInteger(data.sequence) || data.sequence <= lastSequence) return;
    // A high-water mark rejects replay with constant memory, including busy requests.
    lastSequence = data.sequence;
    if (busy) {
      reply(data, false);
      return;
    }
    busy = true;
    let ok = false;
    try {
      await initialRecoveryState;
      if (active && frameHomeToken === apiHomeToken) {
        const query = data.query;
        if (data.action === "save" && hasExactKeys(query, [])) {
          settingsTypedLast = false;
          activateSettingsTab("security");
          recoveryDownloadButton?.focus();
          ok = await onRecoveryDownload({ isActive: () => active && frameHomeToken === apiHomeToken });
        } else if (data.action === "navigate" && query && typeof query === "object"
          && !Array.isArray(query)
          && Object.keys(query).every(key => key === "settings" || key === "recovery" || key === "focus")
          && typeof query.settings === "string"
          && normalizedRequestedSettingsTab(query.settings) === query.settings
          && query.settings !== ""
          && (query.recovery === undefined || (query.recovery === "import" && query.settings === "security"))) {
          settingsTypedLast = false;
          activateSettingsTab(query.settings, query.focus);
          focusUpdateRequested = false;
          if (query.focus === "update" && query.settings === "about") focusUpdateCard();
          if (query.settings === "security") {
            (query.recovery === "import" ? recoveryImportInput
              : (recoveryProfileRequired ? recoveryProfileName : recoveryDownloadButton))?.focus();
          }
          ok = true;
        }
      }
    } catch (_error) {
      showRecoveryNote(say("system.system_could_not_complete_the_request_refresh"), "error");
    } finally {
      busy = false;
    }
    reply(data, ok);
  });
}

function configureSettingsTabs() {
  const settingsShell = document.querySelector(".settings");
  if (!settingsShell) {
    return;
  }
  settingsShell.addEventListener("click", (event) => {
    const item = event.target.closest(".settings-sidebar-item");
    if (!item || !settingsShell.contains(item)) {
      return;
    }
    activateSettingsTab(item.dataset.settings);
    document.querySelector(".settings-sidebar")?.classList.remove("active");
  });
  document.querySelector(".sidebar-toggle")?.addEventListener("click", () => {
    // On the phone stage the shared push drawer (elastos-drawer.js) owns it.
    if (document.documentElement.getAttribute("data-el-form-factor") === "phone") {
      return;
    }
    document.querySelector(".settings-sidebar")?.classList.toggle("active");
  });
}

function activateSettingsTab(settings, focus) {
  const tab = readText(settings);
  if (!tab) {
    return;
  }
  if (tab !== "about" || focus !== "licences") document.querySelector("#notices")?.close();
  models.setVisible(tab === "models");
  for (const item of document.querySelectorAll(".settings-sidebar-item")) {
    item.classList.toggle("active", item.dataset.settings === tab);
    if (item.dataset.settings === tab) item.setAttribute("aria-current", "page");
    else item.removeAttribute("aria-current");
  }
  const container = document.querySelector(".settings-content-container");
  for (const content of document.querySelectorAll(".settings-content")) {
    content.classList.toggle("active", content.dataset.settings === tab);
  }
  if (container) {
    container.scrollTop = 0;
  }
  if (tab === "models" && focus === "www") loadWebAccess(true);
  else document.querySelector("#www").hidden = true;
  agents?.navigate({ section: tab, focus });
  if (tab === "personalization" && focus === "language") languageChoice?.focus();
  if (tab === "about") {
    if (focus === "licences") document.querySelector("#open-notices").click();
    const before = document.activeElement;
    const loaded = loadConnection();
    if (focus === "connection") loaded.then(() => {
      if (document.activeElement === before) document.querySelector("#connection-choice")?.focus();
    });
  }
  if (tab === "about") loadSleep();
  if (tab === "about") loadSpeed();
  if (tab === "storage") loadStorage();
  showChainNetworks();
  if (tab === "security") {
    loadAppRights(true);
    showLockFacts();
  }
  if (tab === "account") loadMove();
  if (tab === "about") {
    const before = document.activeElement;
    const loaded = loadNumber(focus === "number");
    if (focus === "number") loaded.then(() => {
      if (document.activeElement !== before) return;
      // The owner's switch stands first. Everybody else starts at their own number.
      const first = ["#number-switch", "[data-number=take]", "[data-number=give-back]", "#number-typed"]
        .map((name) => document.querySelector(name)).find((node) => node?.offsetParent);
      first?.scrollIntoView({ block: "center" });
      first?.focus();
    });
  }
  if (tab === "permissions") loadRights();
  if (tab === "security") loadIdentityKey();
  syncSearchHit(tab);
}

function normalizedRequestedSettingsTab(settings) {
  const tab = readText(settings);
  return ALLOWED_SETTINGS_TABS.has(tab) ? tab : "";
}

// system-tabs.js lets a person choose a section while this file still loads.
// The page itself starts with Accounts, so any other one is their choice.
function settingsTabChosenWhileLoading() {
  const tab = document.querySelector(".settings-sidebar-item.active")?.dataset.settings;
  return tab === "account" ? "" : normalizedRequestedSettingsTab(tab);
}

function focusRequestedSettingsAction() {
  const activeElement = document.activeElement;
  if (
    activeElement
    && activeElement !== document.body
    && activeElement !== document.documentElement
  ) {
    requestedSettingsActionFocused = true;
    return;
  }
  const action = readQueryParam("recovery") === "import"
    ? recoveryImportInput
    : (recoveryProfileRequired ? recoveryProfileName : recoveryDownloadButton);
  if (
    requestedSettingsActionFocused
    || requestedSettingsTab !== "security"
    || !action
    || action.disabled
  ) {
    return;
  }
  const activeTab = readText(
    document.querySelector(".settings-sidebar-item.active")?.dataset.settings,
  );
  if (activeTab !== "security") {
    return;
  }
  requestedSettingsActionFocused = true;
  action.focus();
}

function hasShellAccess() {
  return apiHomeToken.length > 0;
}

async function refreshSystemSummary() {
  if (systemSummaryInFlight) return systemSummaryInFlight;
  systemSummaryInFlight = (async () => {
    let systemSummary;
    const before = choices;
    const shown = currentAppearance;
    try {
      systemSummary = await fetchRuntimeUpdateJson({ headers: shellHeaders() });
      if (before !== choices && systemSummary?.access) {
        systemSummary.access.guest_registration_enabled = currentAccess.guest_registration_enabled;
      }
      // Saved while Home was read: this answer can be from before it.
      if (shown !== currentAppearance && systemSummary) systemSummary.appearance = currentAppearance;
    } catch (error) {
      if (runtimeUpdateActive && !homeEndsUpdate(error)) showCommunityUnavailable(error);
      throw error;
    }
    if (runtimeUpdateActive) {
      renderSystemSummary(systemSummary);
      await refreshCommunityMembership();
      await refreshCommunityPresence();
    }
  })();
  try { await systemSummaryInFlight; }
  finally { systemSummaryInFlight = null; }
}

async function fetchJson(url, init) {
  const response = await fetch(url, init);
  if (!response.ok) {
    if ([401,403].includes(response.status) && apiHomeToken && homeParentOrigin) {
      window.top.postMessage({type:"home:session-check",homeToken:apiHomeToken},homeParentOrigin);
    }
    const detail = await response.text().catch(() => "");
    const suffix = detail.trim() ? ` ${detail.trim()}` : ` ${response.statusText}`;
    const error = new Error(say.english("system.request_failed_status_suffix", { status: response.status, suffix }));
    error.status = response.status;
    error.detail = detail.trim();
    throw error;
  }
  return response.json();
}

function renderRecoveryProfileSetup(identity) {
  const readiness = identity.profile_readiness;
  recoveryProfileStatus = readiness?.schema === "elastos.profile.readiness/v1"
    && ["ready", "setup_required"].includes(readiness.status) ? readiness.status : "unavailable";
  if (recoveryProfileStatus === "setup_required" && recoveryProfileName && !recoveryProfileDraftInitialized) {
    recoveryProfileName.value = readText(identity.profile_setup_display_name);
    recoveryProfileDraftInitialized = true;
  }
  showRecoveryProfileSetup(recoveryStatusSnapshot ? recoveryUnfinished(recoveryStatusSnapshot)
    : identity.recovery_readiness?.reason === "recovery_unfinished");
}

function recoveryUnfinished(status) {
  return status?.required_actions?.includes("finish_recovery_import") === true;
}

// A recovery that is not finished is no first setup, so nothing asks for a new Profile.
function showRecoveryProfileSetup(unfinished) {
  recoveryProfileRequired = recoveryProfileStatus === "setup_required" && !unfinished;
  if (recoveryProfileSetup) recoveryProfileSetup.hidden = !recoveryProfileRequired;
}

// A release can leave parts of Home out. No way here leads to them, also not before Home has said which.
function leaveOut(parts) {
  for (const node of document.querySelectorAll("[data-part]")) {
    node.dataset.known = "";
    node.toggleAttribute("data-left-out", parts.includes(node.dataset.part));
  }
  if (document.querySelector(".settings-sidebar-item.active[data-left-out]")) {
    activateSettingsTab("account");
  }
}

function renderSystemSummary(systemSummary) {
  const leftOut = Array.isArray(systemSummary.left_out) ? systemSummary.left_out : [];
  leaveOut(leftOut);
  const identity = systemSummary.identity || {};
  currentProfileName = identity.profile?.schema === "elastos.profile-summary/v1"
    ? readText(identity.profile.display_name) : "";
  renderRecoveryProfileSetup(identity);
  const appearance = parseAppearance(systemSummary.appearance);
  const authority = systemSummary.authority || {};
  const access = systemSummary.access || {};
  const runtime = systemSummary.runtime || {};
  const source = systemSummary.source || {};

  setField("device-did", shortDid(identity.device_did), "", readText(identity.device_did).replace(/^did:key:/, ""));
  syncDeviceDidCopy(identity.device_did);
  setAccessPolicy(access);
  setPasskeyAuthority(authority);
  acceptAppearance(appearance);
  setRuntimeState(runtime);
  const automatic = runtime.start_with_computer;
  const icon = document.querySelector('[data-field="icon-start"]');
  if (icon) {
    for (const line of icon.parentElement.querySelectorAll("p[data-say]")) line.hidden = typeof automatic === "boolean";
    icon.hidden = typeof automatic !== "boolean";
    icon.textContent = icon.hidden ? "" : automatic ? say("system.home_auto_on") : say("system.home_auto_off");
  }
  setSourceState({ ...source, no_updates: leftOut.includes("updates") });
  const publicIpfsView = publicIpfsStatusView(systemSummary.public_ipfs);
  setField("public-ipfs-status", publicIpfsView.text, say("system.off"), publicIpfsView.detail || publicIpfsView.text);
  // A full setting snapshot owns feedback invalidation before either status draws.
  if (backgroundSettingState(systemSummary.runtime_update?.background_checks) !== backgroundSaveState) backgroundSaveError = "";
  renderRuntimeUpdate(systemSummary.runtime_update);
  renderUpdateNotice();
  settingsAnswered("summary");
}

function setField(field, value, emptyText, titleValue) {
  const hasValue = typeof value === "string" && value.trim().length > 0;
  for (const node of document.querySelectorAll(`[data-field="${field}"]`)) {
    node.textContent = hasValue ? value : emptyText;
    node.dataset.missing = hasValue ? "false" : "true";
    if (hasValue) {
      node.title = readText(titleValue) || value;
      continue;
    }
    node.removeAttribute("title");
  }
}

function setTextFields(field, value) {
  for (const node of document.querySelectorAll(`[data-field="${field}"]`)) {
    node.textContent = value;
  }
}

// Draws update notes as lists under any headings, as text only.
function setUpdateNotes(items) {
  for (const node of document.querySelectorAll('[data-field="update-changes"]')) {
    if (!items.length) {
      node.textContent = say("system.publisher_has_not_supplied_change_notes");
      continue;
    }
    node.replaceChildren();
    let list = null;
    for (const item of items) {
      if (item.heading) {
        const heading = document.createElement("h4");
        heading.className = "runtime-update-changes-heading";
        heading.textContent = item.text;
        node.append(heading);
        list = null;
        continue;
      }
      if (!list) {
        list = document.createElement("ul");
        node.append(list);
      }
      const entry = document.createElement("li");
      entry.textContent = item.text;
      list.append(entry);
    }
  }
}

function setHiddenFields(field, hidden) {
  for (const node of document.querySelectorAll(`[data-field="${field}"]`)) {
    node.hidden = hidden;
  }
}

function configureSettingsSearch() {
  if (!settingsSearchInput) {
    return;
  }
  for (const type of ["click", "input"]) {
    document.querySelector(".settings").addEventListener(type, ({ target }) => {
      settingsTypedLast = target === settingsSearchInput && (type === "input" || settingsTypedLast);
    }, true);
  }
  setTimeout(settingsAnswered, 3000, "summary", "agents");
  settingsSearchInput.addEventListener("input", () => {
    if (settingsSearchWaits.size) return;
    const query = readText(settingsSearchInput.value).toLowerCase();
    let firstVisible = "";
    for (const item of document.querySelectorAll(".settings-sidebar-item")) {
      const section = readText(item.dataset.settings);
      const visible = settingsSectionMatches(section, query);
      item.classList.toggle("search-hidden", !visible);
      if (!firstVisible && visible) {
        firstVisible = section;
      }
    }
    const active = readText(document.querySelector(".settings-sidebar-item.active")?.dataset.settings);
    if (query && active && !settingsSectionMatches(active, query) && firstVisible) {
      activateSettingsTab(firstVisible);
      return;
    }
    syncSearchHit(active || firstVisible);
  });
}

function settingsAnswered(...parts) {
  const waited = settingsSearchWaits.size > 0;
  for (const part of parts) settingsSearchWaits.delete(part);
  if (settingsSearchWaits.size) return;
  if (waited && settingsTypedLast) {
    settingsSearchInput.dispatchEvent(new Event("input"));
    return;
  }
  // Whoever has chosen a section since stays there, and a late answer moves nobody. Only the list follows.
  const query = readText(settingsSearchInput?.value).toLowerCase();
  for (const item of document.querySelectorAll(".settings-sidebar-item")) {
    item.classList.toggle("search-hidden", !settingsSectionMatches(item.dataset.settings, query));
  }
  syncSearchHit(document.querySelector(".settings-sidebar-item.active")?.dataset.settings);
}

function settingsSectionMatches(section, query) {
  if (!section) {
    return false;
  }
  const hidden = document.querySelector(`.settings-sidebar-item[data-settings="${section}"]`);
  if (hidden && (hidden.hidden || hidden.matches(NOT_HERE))) {
    return false;
  }
  if (!query) {
    return true;
  }
  const item = document.querySelector(`.settings-sidebar-item[data-settings="${section}"]`);
  const content = document.querySelector(`.settings-content[data-settings="${section}"]`);
  const keywords = SETTINGS_SEARCH_KEYWORDS[section] || [];
  const haystack = [
    readText(item?.textContent),
    ...[...(content?.children || [])].filter((part) => !part.matches(NOT_HERE)).map((part) => readText(part.textContent)),
    ...keywords,
  ].join(" ").toLowerCase();
  return haystack.includes(query);
}

function syncSearchHit(section) {
  for (const content of document.querySelectorAll(".settings-content")) {
    content.classList.remove("settings-search-hit");
  }
  const query = readText(settingsSearchInput?.value).toLowerCase();
  if (!query || settingsSearchWaits.size || !settingsSectionMatches(section, query)) {
    return;
  }
  document.querySelector(`.settings-content[data-settings="${section}"]`)?.classList.add("settings-search-hit");
}

function configureAppearanceEditor() {
  const button = document.getElementById("open-appearance");
  button.addEventListener("click", () => openCapsuleTarget("system", { view: "app", settings: "personalization" }));
  button.disabled = false;
}

function configureLanguageChoice() {
  if (languageChoice) languageChoice.disabled = true;
  if (!languageChoice || !hasShellAccess()) {
    return;
  }
  languageChoice.addEventListener("change", () => {
    const language = languageChoice.value;
    if (LANGUAGE_VALUES.has(language) && language !== currentAppearance?.language) {
      saveLanguage(language);
    }
  });
}

function configureGuestAccess() {
  if (!guestRegistrationInput) {
    return;
  }
  // Nobody knows yet how it stands. Home's first answer opens it.
  guestRegistrationInput.disabled = true;
  if (hasShellAccess()) {
    guestRegistrationInput.addEventListener("change", onGuestRegistrationChange);
  }
}

function configureCommunityMembership() {
  if (communityButton) communityButton.addEventListener("click", updateCommunityMembership);
}

function renderCommunityMembership(membership) {
  if (!membership || membership.schema !== "elastos.community-membership/v1"
      || typeof membership.configured !== "boolean" || typeof membership.joined !== "boolean") {
    throw new Error(say.english("system.community_setting_is_unavailable"));
  }
  communityMembership = membership;
  if (communitySection) communitySection.hidden = !membership.configured;
  setTextFields("community-detail", readText(membership.detail));
  if (communityButton) {
    communityButton.textContent = membership.joined ? say("system.leave_community") : say("system.rejoin_community");
    communityButton.disabled = communityBusy || !membership.configured
      || currentAccess.role !== "admin" || !hasShellAccess();
  }
}

async function refreshCommunityMembership() {
  if (communityBusy) return;
  const before = choices;
  try {
    const membership = await fetchRuntimeUpdateJson({ headers: shellHeaders() }, "/api/apps/system/community");
    if (before !== choices) return;
    renderCommunityMembership(membership);
    setHiddenFields("community-status", true);
  } catch (error) {
    if (before === choices) showCommunityUnavailable(error);
  }
}

// A failed read is shown, not hidden: only a Home last confirmed without
// Community keeps it hidden.
function showCommunityUnavailable(error) {
  if (communityMembership?.configured === false) return;
  if (communityButton) communityButton.disabled = true;
  if (communitySection) communitySection.hidden = false;
  setTextFields("community-status", publicSystemError(error, say("system.community_setting_is_unavailable")));
  setHiddenFields("community-status", false);
}

async function updateCommunityMembership() {
  if (communityBusy || !communityMembership?.configured || currentAccess.role !== "admin" || !hasShellAccess()) return;
  communityBusy = true;
  choices += 1;
  renderCommunityMembership(communityMembership);
  setHiddenFields("community-status", true);
  try {
    const membership = await fetchRuntimeUpdateJson({
      method: "POST",
      headers: shellHeaders({ "content-type": "application/json" }),
      body: JSON.stringify({ joined: !communityMembership.joined }),
    }, "/api/apps/system/community");
    renderCommunityMembership(membership);
    setTextFields("community-status", membership.joined ? say("system.community_rejoined_public_keeps_its_saved") : say("system.community_and_public_stopped_on_this_home_2"));
    setHiddenFields("community-status", false);
  } catch (error) {
    setTextFields("community-status", publicSystemError(error, say("system.community_setting_could_not_be_changed")));
    setHiddenFields("community-status", false);
  } finally {
    communityBusy = false;
    choices += 1;
    renderCommunityMembership(communityMembership);
  }
}

async function onGuestRegistrationChange() {
  if (!guestRegistrationInput || !hasShellAccess()) {
    return;
  }
  clearGuestRegistrationStatus();
  guestRegistrationBusy = true;
  choices += 1;
  guestRegistrationInput.disabled = true;
  try {
    const intent = { enabled: guestRegistrationInput.checked };
    // Letting more people in takes a fresh passkey in every session.
    const stepUpToken = intent.enabled || currentProofBindingId.startsWith("proof:signin-wallet:")
      ? await requestPasskeyStepUp("auth.account.guest-registration", intent) : "";
    const access = await fetchJson("/api/apps/system/access/guest-registration", {
      method: "POST",
      headers: shellHeaders({ "content-type": "application/json", ...(stepUpToken ? { "x-elastos-step-up-token": stepUpToken } : {}) }),
      body: JSON.stringify(intent),
    });
    setAccessPolicy(access);
    showGuestRegistrationStatus(access.guest_registration_enabled ? say("system.guest_creation_on") : say("system.guest_creation_off"), "success");
  } catch (error) {
    showGuestRegistrationStatus(String(error.message || error), "error");
  } finally {
    guestRegistrationBusy = false;
    choices += 1;
    setGuestRegistrationControlState();
  }
}

function configureCommunityPresence() {
  for (const option of communityPresenceOptions) {
    option.addEventListener("click", () => updateCommunityPresence(option.dataset.presenceMode));
  }
}

// Never shows as Hidden; requested, Later or no answer yet shows no choice.
function communityPresenceMode(state) {
  return state === "refused" ? "hidden" : state;
}

function setCommunityPresenceOptions(mode, disabled) {
  for (const option of communityPresenceOptions) {
    const current = option.dataset.presenceMode === mode;
    option.classList.toggle("active", current);
    option.setAttribute("aria-checked", current ? "true" : "false");
    option.disabled = disabled;
  }
}

// The calling person's own choice; nobody can set it for someone else.
// Runtime returns the mode only, never the grant behind it.
function renderCommunityPresence(presence) {
  if (!presence || presence.schema !== "elastos.community-presence/v1"
      || typeof presence.configured !== "boolean" || typeof presence.joined !== "boolean") {
    throw new Error(say.english("system.community_setting_is_unavailable"));
  }
  if (communityPresenceRow) communityPresenceRow.hidden = !presence.configured;
  setCommunityPresenceOptions(
    communityPresenceMode(presence.community_presence),
    communityPresenceBusy || !presence.joined || !hasShellAccess(),
  );
}

async function refreshCommunityPresence() {
  if (communityPresenceBusy || communityPresenceOptions.length === 0) return;
  if (communityMembership?.configured === false) return;
  const before = choices;
  try {
    const presence = await fetchRuntimeUpdateJson({ headers: shellHeaders() }, "/api/apps/system/community/presence");
    if (before !== choices) return;
    renderCommunityPresence(presence);
    setHiddenFields("community-presence-status", true);
  } catch (error) {
    if (before !== choices) return;
    setCommunityPresenceOptions(null, true);
    if (communitySection) communitySection.hidden = false;
    if (communityPresenceRow) communityPresenceRow.hidden = false;
    setTextFields("community-presence-status", publicSystemError(error, say("system.community_setting_is_unavailable")));
    setHiddenFields("community-presence-status", false);
  }
}

async function updateCommunityPresence(mode) {
  if (communityPresenceBusy || !hasShellAccess()) return;
  const previous = communityPresenceOptions.find((option) => option.getAttribute("aria-checked") === "true");
  communityPresenceBusy = true;
  choices += 1;
  setCommunityPresenceOptions(mode, true);
  setHiddenFields("community-presence-status", true);
  try {
    const intent = { mode };
    const stepUpToken = mode !== "hidden" && currentProofBindingId.startsWith("proof:signin-wallet:")
      ? await requestPasskeyStepUp("community.presence.grant", intent) : "";
    const presence = await fetchRuntimeUpdateJson({
      method: "POST",
      headers: shellHeaders({ "content-type": "application/json", ...(stepUpToken ? { "x-elastos-step-up-token": stepUpToken } : {}) }),
      body: JSON.stringify(intent),
    }, "/api/apps/system/community/presence");
    communityPresenceBusy = false;
    choices += 1;
    renderCommunityPresence(presence);
  } catch (error) {
    communityPresenceBusy = false;
    choices += 1;
    setCommunityPresenceOptions(previous?.dataset.presenceMode ?? null, !hasShellAccess());
    setTextFields("community-presence-status", publicSystemError(error, say("system.community_setting_could_not_be_changed")));
    setHiddenFields("community-presence-status", false);
  }
}

function configureAiProvider() {
  const confirmStopSharing = () => {
    const dialog = document.querySelector("#stop-sharing-dialog");
    if (!dialog || typeof dialog.showModal !== "function") return Promise.resolve(false);
    dialog.returnValue = "cancel";
    return new Promise((resolve) => {
      dialog.addEventListener("close", () => {
        resolve(dialog.returnValue === "stop");
      }, { once: true });
      dialog.showModal();
      dialog.querySelector?.('button[value="cancel"]')?.focus({ preventScroll: true });
    });
  };
  const instancesNode = document.querySelector("#ai-provider-instances");
  const agentModels = document.querySelector("#agent-models");
  const sharedSection = document.querySelector("#shared-models-section");
  const sharedModelsNode = document.querySelector("#shared-models");
  const addButton = document.querySelector("#ai-provider-add");
  const webAccessButton = document.querySelector("#www-open");
  const formNode = document.querySelector("#ai-provider-form");
  const nameInput = document.querySelector("#ai-provider-name");
  const providerSelect = document.querySelector("#ai-provider-kind");
  const keyInput = document.querySelector("#ai-provider-key");
  const modelSelect = document.querySelector("#ai-provider-model");
  const dailySelect = document.querySelector("#ai-provider-daily");
  const validateButton = document.querySelector("#ai-provider-validate");
  const saveButton = document.querySelector("#ai-provider-save");
  const cancelButton = document.querySelector("#ai-provider-cancel");
  if (!instancesNode || !addButton || !formNode || !nameInput || !providerSelect || !keyInput || !modelSelect || !dailySelect || !validateButton || !saveButton || !cancelButton) {
    return;
  }
  const validationEndButton = document.createElement("button");
  validationEndButton.className = "pc2-btn pc2-btn-secondary";
  validationEndButton.type = "button";
  validationEndButton.textContent = say("system.end_key_check_access");
  validationEndButton.hidden = true;
  validateButton.after(validationEndButton);
  const selectedProvider = () => (providerSelect.value === "venice" ? "venice" : "openrouter");
  let editingId = "";
  let editingSaved = null;
  let latestStatus = null;
  let canChangeHosted = false;
  const readOnlyMessage = say("system.sign_in_with_a_passkey_to_change_hosted_ai");
  // Inbox and Web access can change a card while System is open.
  // Wait for the person to finish editing and for pending requests to end.
  let hostedRequests = 0;
  let statusReads = 0;
  let liveRefreshWanted = false;
  let liveRefreshTimer = 0;
  const hostedFetch = async (url, init) => {
    hostedRequests += 1;
    try {
      return await fetchJson(url, init);
    } finally {
      hostedRequests -= 1;
      if (!hostedRequests && liveRefreshWanted) scheduleLiveRefresh();
    }
  };
  const updateValidationEnd = () => {
    const state = latestStatus?.validation_egress_approval_state?.[selectedProvider()];
    validationEndButton.hidden = !canChangeHosted || (state !== "pending" && state !== "approved");
  };
  const setBusy = (busy) => {
    addButton.disabled = busy || !hasShellAccess() || !canChangeHosted;
    nameInput.disabled = busy || !hasShellAccess() || !canChangeHosted;
    providerSelect.disabled = busy || !hasShellAccess() || !canChangeHosted || Boolean(editingId);
    keyInput.disabled = busy || !hasShellAccess() || !canChangeHosted;
    modelSelect.disabled = busy || !hasShellAccess() || !canChangeHosted;
    dailySelect.disabled = busy || !hasShellAccess() || !canChangeHosted;
    validateButton.disabled = busy || !hasShellAccess() || !canChangeHosted;
    validationEndButton.disabled = busy || !hasShellAccess() || !canChangeHosted;
    saveButton.disabled = busy || !hasShellAccess() || !canChangeHosted;
    cancelButton.disabled = busy;
    cancelButton.textContent = latestStatus?.staged_connections?.some((entry) => entry.id === editingId)
      ? say("system.close") : say("system.cancel");
    instancesNode.querySelectorAll("button").forEach((button) => {
      button.disabled = busy || !hasShellAccess() || button.dataset.egressPaused === "true";
    });
    sharedModelsNode?.querySelectorAll("button").forEach((button) => {
      button.disabled = busy || !hasShellAccess();
    });
  };
  let stateTone = "";
  const showState = (message, tone) => {
    stateTone = message ? tone || "" : "";
    setTextFields("ai-provider-state", message);
    for (const node of document.querySelectorAll('[data-field="ai-provider-state"]')) {
      node.hidden = !message;
      node.dataset.tone = tone || "";
    }
  };
  const showPrivacy = (privacy) => {
    const text = readText(privacy);
    setTextFields("ai-provider-privacy", text ? say("system.discovered_privacy_text", { text }) : "");
    for (const node of document.querySelectorAll('[data-field="ai-provider-privacy"]')) {
      node.hidden = !text;
    }
  };
  const fillModels = (models, selected) => {
    const values = [];
    const privacyById = new Map();
    for (const model of models) {
      const id = typeof model === "string" ? readText(model) : readText(model && model.id);
      if (!id || values.includes(id)) continue;
      values.push(id);
      const privacy = model && typeof model === "object" ? readText(model.privacy) : "";
      if (privacy) privacyById.set(id, privacy);
    }
    const current = readText(selected);
    if (current && !values.includes(current)) values.unshift(current);
    modelSelect.replaceChildren();
    for (const id of values) {
      const option = document.createElement("option");
      option.value = id;
      option.textContent = id;
      option.dataset.privacy = privacyById.get(id) || "";
      modelSelect.append(option);
    }
    if (current) modelSelect.value = current;
    const selectedOption = modelSelect.selectedOptions[0];
    showPrivacy(selectedOption ? selectedOption.dataset.privacy : "");
  };
  // The form's choices and any other number that was saved. 0 is no daily limit.
  const showDailyLimit = (limit) => {
    const value = String(limit);
    if (![...dailySelect.options].some((option) => option.value === value)) {
      const option = document.createElement("option");
      option.value = value;
      dailySelect.append(option);
    }
    for (const option of dailySelect.options) {
      if (option.value !== "0") option.textContent = Number(option.value).toLocaleString(elastosWords.locale());
    }
    dailySelect.value = value;
  };
  const hideForm = () => {
    editingId = "";
    editingSaved = null;
    formNode.hidden = true;
    instancesNode.hidden = false;
    document.querySelector("#local-models").hidden = false;
    addButton.hidden = !canChangeHosted;
    nameInput.value = "";
    keyInput.value = "";
    providerSelect.value = "openrouter";
    fillModels([], "");
    updateValidationEnd();
    setBusy(false);
    if (liveRefreshWanted) scheduleLiveRefresh();
  };
  const showForm = (instance) => {
    if (!canChangeHosted) return;
    formNode.hidden = false;
    instancesNode.hidden = true;
    document.querySelector("#local-models").hidden = true;
    addButton.hidden = true;
    editingId = instance && instance.id ? String(instance.id) : "";
    editingSaved = instance && instance.connected === true ? instance : null;
    showDailyLimit(Number.isInteger(editingSaved?.daily_requests) ? editingSaved.daily_requests : USUAL_DAILY_REQUESTS);
    nameInput.value = instance && instance.name ? String(instance.name) : "";
    providerSelect.value = instance && instance.provider === "venice" ? "venice" : "openrouter";
    keyInput.value = "";
    fillModels([], instance && instance.selected_model ? instance.selected_model : "");
    updateValidationEnd();
    keyInput.placeholder = editingId ? say("system.leave_blank_to_keep_the_stored_key") : "";
    showState("", "");
    document.querySelector("#ai-provider-form-title").textContent = editingId ? say("system.edit_hosted_model") : say("system.add_hosted_model");
    saveButton.textContent = say("system.save");
    keyInput.focus();
    setBusy(false);
  };
  // Rebuilding the list keeps the control the person focused.
  const controlKey = (node) => [node.closest(".ai-provider-instance")?.dataset.offerId, node.tagName, node.textContent].join("\n");
  const renderInstances = (status) => {
    const connections = status && Array.isArray(status.connections) ? status.connections : [];
    const focused = instancesNode.contains(document.activeElement) ? controlKey(document.activeElement) : "";
    instancesNode.replaceChildren();
    agentModels.replaceChildren();
    for (const connection of connections) {
      if (!connection || connection.connected !== true) continue;
      const card = document.createElement("div");
      card.className = "ai-provider-instance";
      card.dataset.offerId = connection.id;
      const title = document.createElement("p");
      title.className = "pc2-card-label";
      title.textContent = readText(connection.name) || say("system.hosted_model");
      const detail = document.createElement("p");
      detail.className = "pc2-card-sublabel";
      detail.textContent = `${readText(connection.processor_label) || say("system.hosted")} · ${readText(connection.selected_model)}`;
      if (connection.daily_requests > 0) {
        detail.textContent += ` ${say("system.requests_today_of_daily_requests_requests", { requests_today: connection.requests_today || 0, daily_requests: connection.daily_requests })}`;
      }
      const actions = document.createElement("div");
      actions.className = "system-inline-row";
      const useButton = document.createElement("button");
      useButton.className = "pc2-btn";
      useButton.type = "button";
      useButton.textContent = say("system.use_in_assistant");
      useButton.dataset.egressPaused = connection.egress_state === "paused" ? "true" : "false";
      useButton.disabled = connection.egress_state === "paused";
      const choose = () => openCapsuleTarget("assistant", { offer_id: connection.id });
      useButton.addEventListener("click", choose);
      if (connection.operation === "text.generate" && connection.id && !useButton.disabled) {
        const choice = document.createElement("button");
        choice.className = "pc2-btn pc2-btn-secondary";
        choice.type = "button";
        choice.textContent = say("system.choose_agent_model", { name: title.textContent, model: readText(connection.selected_model) });
        choice.addEventListener("click", choose);
        agentModels.append(choice);
      }
      const replaceButton = document.createElement("button");
      replaceButton.className = "pc2-btn pc2-btn-secondary";
      replaceButton.type = "button";
      replaceButton.textContent = say("system.edit");
      replaceButton.addEventListener("click", () => {
        showForm(connection);
      });
      const disconnectButton = document.createElement("button");
      disconnectButton.className = "pc2-btn pc2-btn-secondary";
      disconnectButton.type = "button";
      disconnectButton.textContent = say("system.disconnect");
      disconnectButton.addEventListener("click", async () => {
        if (!hasShellAccess() || !canChangeHosted) return;
        setBusy(true);
        showState("", "");
        try {
          applyReply(await hostedFetch("/api/apps/system/ai-provider", {
            method: "DELETE",
            headers: shellHeaders({ "content-type": "application/json" }),
            body: JSON.stringify({ id: connection.id }),
          }), connection.id);
          hideForm();
          await refreshStatus().catch(() => {});
          showState(say("system.name_is_disconnected", { name: readText(connection.name) }), "");
        } catch (error) {
          showState(publicSystemError(error, say("system.this_home_could_not_disconnect_that_hosted")), "error");
        } finally {
          setBusy(false);
        }
      });
      const state = document.createElement("span");
      state.className = "ai-provider-state";
      state.textContent = connection.egress_approval_state === "ended" ? say("system.hosted_approval_ended")
        : connection.egress_state === "consent_required" || connection.egress_approval_state === "pending" ? say("system.needs_inbox_review")
        : connection.egress_state === "paused" ? say("system.does_not_work_here_yet")
        : connection.egress_state === "web_access_required" ? say("system.needs_web_access")
        : connection.daily_limit_unreadable === true ? say("system.choose_the_daily_limit_again")
        : connection.daily_limit_reached === true ? say("system.daily_limit_reached")
        : "";
      if (state.textContent) title.append(state);
      const more = document.createElement("div");
      more.className = "ai-provider-details";
      const summary = document.createElement("p");
      summary.textContent = say("system.details_and_access");
      const secondary = document.createElement("div");
      secondary.className = "system-inline-row";
      if (canChangeHosted && (connection.approval_state === "approved" || ["pending", "approved"].includes(connection.egress_approval_state))) {
        const endApproval = document.createElement("button");
        endApproval.className = "pc2-btn pc2-btn-secondary";
        endApproval.type = "button";
        endApproval.textContent = say("system.end_hosted_approval");
        endApproval.addEventListener("click", async () => {
          if (!hasShellAccess() || !canChangeHosted) return;
          endApproval.disabled = true;
          try {
            await hostedFetch("/api/apps/system/approval-lens/revoke", {
              method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
              body: JSON.stringify({ id: connection.id }),
            });
            await refreshStatus();
            showState(say("system.hosted_approval_ended_a_later_request_needs"), "");
          } catch (error) {
            showState(publicSystemError(error, say("system.approval_could_not_be_ended")), "error");
            endApproval.disabled = false;
          }
        });
        secondary.append(endApproval);
      }
      if (canChangeHosted) secondary.append(disconnectButton);
      more.append(summary, secondary);
      // A decision model saved by an earlier release cannot run Assistant
      // prompts; it stays listed so it can be disconnected.
      if (connection.operation !== "decision.evaluate") actions.append(useButton);
      if (canChangeHosted) actions.append(replaceButton);
      card.append(title, detail, actions);
      if (canChangeHosted) card.append(more);
      instancesNode.append(card);
    }
    document.querySelector("#agent-model-setup").hidden = !agentModels.children.length;
    for (const staged of Array.isArray(status?.staged_connections) ? status.staged_connections : []) {
      if (!staged || !/^model:hosted-[0-9a-f]{32}$/i.test(staged.id || "")) continue;
      const card = document.createElement("div");
      card.className = "ai-provider-instance";
      card.dataset.offerId = staged.id;
      const detail = document.createElement("p");
      detail.className = "pc2-card-sublabel";
      detail.textContent = `${staged.provider} · ${staged.has_saved_model ? say("system.staged_key_change") : say("system.key_check_needed")}`;
      const resume = document.createElement("button");
      resume.className = "pc2-btn pc2-btn-secondary";
      resume.type = "button";
      resume.textContent = say("system.continue_setup");
      resume.addEventListener("click", () => {
        const saved = connections.find((entry) => entry.id === staged.id);
        showForm(saved || { id: staged.id, provider: String(staged.provider).toLowerCase() });
      });
      const discard = document.createElement("button");
      discard.className = "pc2-btn pc2-btn-secondary";
      discard.type = "button";
      discard.textContent = say("system.discard_staged_key");
      discard.addEventListener("click", async () => {
        if (!hasShellAccess() || !canChangeHosted) return;
        discard.disabled = true;
        showState(say("system.finishing_any_current_key_check_then_removing"), "");
        try {
          await hostedFetch("/api/apps/system/ai-provider/staged", {
            method: "DELETE", headers: shellHeaders({ "content-type": "application/json" }),
            body: JSON.stringify({ id: staged.id }),
          });
          await refreshStatus();
          showState(say("system.staged_key_removed"), "success");
        } catch (error) {
          showState(publicSystemError(error, say("system.this_home_could_not_discard_the_staged_key")), "error");
          discard.disabled = false;
        }
      });
      card.append(detail);
      if (canChangeHosted) card.append(resume, discard);
      instancesNode.append(card);
    }
    if (focused) {
      [...instancesNode.querySelectorAll("button")].find((node) => controlKey(node) === focused)?.focus({ preventScroll: true });
    }
  };
  const renderSharedModels = (status) => {
    if (!sharedSection || !sharedModelsNode) return;
    const unreadable = readText(status?.shared_models_error);
    if (unreadable) {
      sharedModelsNode.replaceChildren();
      sharedSection.hidden = false;
      const card = document.createElement("div");
      card.className = "ai-provider-instance";
      const title = document.createElement("p");
      title.className = "pc2-card-label";
      title.textContent = unreadable;
      card.append(title);
      sharedModelsNode.append(card);
      return;
    }
    const lines = Array.isArray(status?.shared_models) ? status.shared_models : [];
    sharedModelsNode.replaceChildren();
    sharedSection.hidden = lines.length === 0;
    for (const line of lines) {
      if (!line || typeof line.id !== "string" || !line.id) continue;
      const card = document.createElement("div");
      card.className = "ai-provider-instance";
      card.dataset.offerId = line.id;
      const title = document.createElement("p");
      title.className = "pc2-card-label";
      const people = Number.isFinite(line.people) ? line.people : 0;
      const count = say("system.people_people", { people });
      title.textContent = say("system.name_is_shared_with_count", { name: readText(line.name) || say("system.ai_model_2"), count });
      card.append(title);
      if (line.can_stop === true) {
        const actions = document.createElement("div");
        actions.className = "system-inline-row";
        const stopButton = document.createElement("button");
        stopButton.className = "pc2-btn pc2-btn-secondary";
        stopButton.type = "button";
        stopButton.textContent = say("system.stop_sharing");
        stopButton.addEventListener("click", async () => {
          if (!hasShellAccess() || line.can_stop !== true) return;
          if (!await confirmStopSharing()) return;
          setBusy(true);
          showState("", "");
          try {
            await hostedFetch("/api/apps/system/ai-provider/share", {
              method: "POST",
              headers: shellHeaders({ "content-type": "application/json" }),
              body: JSON.stringify({ id: line.id, enabled: false }),
            });
            await refreshStatus();
            showState(say("system.sharing_stopped"), "success");
          } catch (error) {
            showState(publicSystemError(error, say("system.this_home_could_not_stop_sharing_that_model")), "error");
          } finally {
            setBusy(false);
          }
        });
        actions.append(stopButton);
        card.append(actions);
      }
      sharedModelsNode.append(card);
    }
  };
  const applyStatus = (status) => {
    const wasReadOnly = !canChangeHosted;
    latestStatus = status;
    canChangeHosted = status?.can_change === true;
    addButton.hidden = !canChangeHosted;
    webAccessButton.hidden = !canChangeHosted;
    document.querySelector("#www-sign-in").hidden = canChangeHosted;
    if (!canChangeHosted) {
      document.querySelector("#www").hidden = true;
      hideForm();
      showState(readOnlyMessage, "");
    } else if (wasReadOnly) {
      showState("", "");
    }
    const egressNote = document.querySelector("#ai-provider-egress-note");
    egressNote.hidden = latestStatus.hosted_external_https !== "paused";
    egressNote.textContent = egressNote.hidden ? ""
      : hostedSetupRefusal(latestStatus.hosted_external_https_reason) || say("system.online_ai_models_do_not_work_on_this_home_yet");
    renderInstances(latestStatus);
    renderSharedModels(latestStatus);
    updateValidationEnd();
  };
  const readStatus = () => {
    statusReads += 1;
    return hostedFetch("/api/apps/system/ai-provider", { headers: shellHeaders() });
  };
  const refreshStatus = async () => {
    applyStatus(await readStatus());
    return latestStatus;
  };
  // Home's reply to a change lists every connection as it is now, so the cards are right
  // without another read; so is the changed connection's line under Shared. What only a read
  // adds, as the access, stays as last read.
  const applyReply = (reply, id) => applyStatus({
    ...latestStatus,
    connections: reply.connections.map((entry) => ({
      ...latestStatus.connections?.find((known) => known.id === entry.id), ...entry,
    })),
    staged_connections: latestStatus.staged_connections?.filter((entry) => entry.id !== id),
    shared_models: latestStatus.shared_models?.flatMap((line) => line.id !== id ? [line]
      : reply.connections.filter((entry) => entry.id === id).map(({ name }) => ({ ...line, name }))),
  });
  const liveRefreshBlocked = () => document.hidden || hostedRequests > 0 || !formNode.hidden;
  const runLiveRefresh = async () => {
    liveRefreshTimer = 0;
    if (!liveRefreshWanted || !latestStatus || liveRefreshBlocked()) return;
    liveRefreshWanted = false;
    const read = statusReads + 1;
    const status = await readStatus().catch(() => null);
    // A read the page started since then is newer; it renders instead.
    if (!status || read !== statusReads) return;
    if (liveRefreshBlocked() || instancesNode.querySelectorAll("button:active").length) {
      scheduleLiveRefresh();
      return;
    }
    const cardsChanged = JSON.stringify(status) !== JSON.stringify(latestStatus);
    applyStatus(status);
    // An earlier action's success no longer describes cards a decision elsewhere changed.
    if (cardsChanged && stateTone === "success") showState("", "");
    setBusy(false);
  };
  const scheduleLiveRefresh = () => {
    liveRefreshWanted = true;
    if (!liveRefreshTimer) liveRefreshTimer = window.setTimeout(runLiveRefresh, 250);
  };
  validationEndButton.addEventListener("click", async () => {
    if (!hasShellAccess() || !canChangeHosted) return;
    setBusy(true);
    try {
      await hostedFetch("/api/apps/system/approval-lens/revoke", {
        method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ id: `validation:${selectedProvider()}` }),
      });
      await refreshStatus();
      showState(say("system.hosted_https_ended_for_this_home"), "");
    } catch (error) {
      showState(publicSystemError(error, say("system.key_check_access_could_not_be_ended")), "error");
    } finally {
      setBusy(false);
    }
  });
  addButton.addEventListener("click", () => {
    showForm(null);
  });
  webAccessButton.addEventListener("click", () => loadWebAccess(true));
  cancelButton.addEventListener("click", () => {
    hideForm();
    addButton.focus();
    showState("", "");
  });
  providerSelect.addEventListener("change", updateValidationEnd);
  modelSelect.addEventListener("change", () => {
    const selectedOption = modelSelect.selectedOptions[0];
    showPrivacy(selectedOption ? selectedOption.dataset.privacy : "");
  });
  validateButton.addEventListener("click", async () => {
    if (!hasShellAccess() || !canChangeHosted) return;
    setBusy(true);
    showState("", "");
    // The check sends the typed key, or with a blank field a key staged by an earlier check.
    const checksStagedKey = Boolean(keyInput.value.trim())
      || Boolean(latestStatus?.staged_connections?.some((entry) => entry.id === editingId));
    let removalFailed = false;
    try {
      // Validation and Save use the same Runtime connection identity.
      if (!editingId) editingId = `model:hosted-${crypto.randomUUID().replaceAll("-", "")}`;
      const result = await hostedFetch("/api/apps/system/ai-provider/validate", {
        method: "POST",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ provider: selectedProvider(), api_key: keyInput.value, id: editingId }),
      });
      fillModels(Array.isArray(result.models) ? result.models : [], modelSelect.value);
    } catch (error) {
      const message = hostedProviderValidationError(error);
      showState(message, message === HOSTED_KEY_CHECK_PENDING ? "" : "error");
      // Runtime stages the checked key before the provider answers. Remove a refused key
      // the way Discard does, so a later Save with a blank field cannot send it; this also
      // ends the connection's approval, so a saved connection needs Inbox review again.
      if (message === HOSTED_KEY_REJECTED && checksStagedKey) {
        try {
          await hostedFetch("/api/apps/system/ai-provider/staged", {
            method: "DELETE", headers: shellHeaders({ "content-type": "application/json" }),
            body: JSON.stringify({ id: editingId }),
          });
          // An unsaved connection starts its next check as a new one.
          if (!latestStatus?.connections?.some((entry) => entry.id === editingId)) editingId = "";
        } catch {
          removalFailed = true;
        }
      }
    } finally {
      const refreshed = await refreshStatus().then(() => true, () => false);
      // The form's button reads Close and the list has the key's Discard card exactly when
      // the shown status stages this connection; otherwise only a fresh status can show it.
      if (removalFailed && latestStatus?.staged_connections?.some((entry) => entry.id === editingId)) {
        showState(say("system.the_rejected_key_could_not_be_removed_select"), "error");
      } else if (removalFailed && !refreshed) {
        showState(say("system.the_rejected_key_could_not_be_removed_reload"), "error");
      }
      setBusy(false);
    }
  });
  // A new limit alone needs no key check: it also works while the service is down.
  const onlyLimitChanged = () => Boolean(editingSaved) && !keyInput.value.trim()
    && nameInput.value === String(editingSaved.name || "")
    && modelSelect.value === readText(editingSaved.selected_model)
    && (editingSaved.daily_limit_unreadable === true || (Number.isInteger(editingSaved.daily_requests)
      && Number(dailySelect.value) !== editingSaved.daily_requests))
    && !latestStatus?.staged_connections?.some((entry) => entry.id === editingId);
  saveButton.addEventListener("click", async () => {
    if (!hasShellAccess() || !canChangeHosted) return;
    setBusy(true);
    showState("", "");
    if (onlyLimitChanged()) {
      try {
        await hostedFetch("/api/apps/system/ai-provider/limit", {
          method: "POST",
          headers: shellHeaders({ "content-type": "application/json" }),
          body: JSON.stringify({ id: editingId, daily_requests: Number(dailySelect.value) }),
        });
        hideForm();
        await refreshStatus();
        showState(say("system.the_daily_limit_is_saved"), "success");
      } catch (error) {
        showState(publicSystemError(error, say("system.this_home_could_not_save_the_daily_limit")), "error");
      } finally {
        setBusy(false);
      }
      return;
    }
    try {
      // Keep this instance identity when activation fails after persistence.
      // Retrying Save updates the same connection instead of creating another.
      if (!editingId) editingId = `model:hosted-${crypto.randomUUID().replaceAll("-", "")}`;
      const body = {
        id: editingId,
        provider: selectedProvider(),
        name: nameInput.value,
        api_key: keyInput.value,
        model: modelSelect.value,
        daily_requests: Number(dailySelect.value),
      };
      applyReply(await hostedFetch("/api/apps/system/ai-provider", {
        method: "POST",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify(body),
      }), body.id);
      hideForm();
      await refreshStatus().catch(() => {});
      showState(say("system.this_hosted_model_is_saved_on_this_home"), "success");
    } catch (error) {
      const read = await refreshStatus().then(() => true, () => false);
      if (!read) liveRefreshWanted = true; // Closing the form reads the list again.
      // Home takes the checked key out of its place apart only when the change stays.
      const putBack = latestStatus?.staged_connections?.some((entry) => entry.id === editingId);
      const activationPending = /selection_unavailable|model activation pending|model retirement pending/.test(String(error.message || error));
      const consentPending = String(error.message || error).includes("Approve this hosted connection in Inbox");
      showState(activationPending && !read
        ? say("system.this_home_could_not_confirm_whether_the")
        : activationPending && putBack
        ? say("system.not_saved_yet_this_home_is_still_at_work_with")
        : activationPending
        ? say("system.this_model_is_saved_activation_is_waiting_for")
        : consentPending ? say("system.approve_this_connection_in_inbox_then_select")
        : hostedSetupRefusal(error.message) || publicSystemError(error, say("system.this_home_could_not_save_that_hosted_model")), consentPending ? "" : "error");
    } finally {
      setBusy(false);
    }
  });
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) scheduleLiveRefresh();
  });
  document.querySelector("#www").addEventListener("web-access-saved", scheduleLiveRefresh);
  window.addEventListener("message", (event) => {
    const events = homeRuntimeEventsFrom(event);
    const webChanged = events?.some(item => item?.scope === "web-access" || item?.kind === "web-access.changed");
    if (webChanged && !document.querySelector("#www").hidden) loadWebAccess();
    if (webChanged || events?.some(item => item?.scope === "inbox" || item?.kind === "inbox.changed")) {
      scheduleLiveRefresh();
    }
  });
  hideForm();
  setBusy(false);
  const readFirst = () => {
    addButton.disabled = true;
    refreshStatus().then(() => setBusy(false)).catch((error) => {
      if (/^request failed: 403 admin passkey required$/i.test(String(error.message || error))) {
        keyInput.value = "";
        formNode.hidden = true;
        addButton.hidden = true;
        if (sharedSection) sharedSection.hidden = true;
        if (sharedModelsNode) sharedModelsNode.replaceChildren();
        showState(say("system.hosted_model_setup_is_not_available_for_this"), "error");
        return;
      }
      // No list came back; that is not an empty list. Without access nothing is said.
      if (!/^request failed: 40[13]\b/.test(String(error.message || error))) {
        renderSharedModels({ shared_models_error: say("system.home_cannot_read_which_models_are_shared") });
      }
      showState(publicSystemError(error, say("system.hosted_model_status_is_unavailable")), "error");
      offerRetry(document.querySelector('[data-field="ai-provider-state"]'), () => {
        showState("", "");
        readFirst();
      });
    });
  };
  if (hasShellAccess()) readFirst();
}

// Beside words that say what did not work. The next words in that place take it away.
function offerRetry(node, act) {
  const retry = document.createElement("button");
  retry.type = "button";
  retry.className = "pc2-btn pc2-btn-secondary";
  retry.textContent = say("system.retry");
  retry.onclick = act;
  node?.append(" ", retry);
}

function configurePasskeyAccess() {
  if (!window.PublicKeyCredential) {
    setPasskeyButtonsDisabled(true);
    showPasskeyStatus(say("system.not_supported"), "muted");
    return;
  }
  if (accountListNode) {
    configureAccountListPresses();
    watchWalletSigninMethods(requestId => refreshAccountList(requestId).catch(error => showError(error)), homeParentOrigin, window);
    walletAddButton?.addEventListener("click", () => changeWalletSignin("add"));
    accountListNode.addEventListener("click", onAccountListClick);
  }
  passkeyAddButton?.addEventListener("click", onPasskeyAdd);
}

function configureAccountListPresses() {
  const accountControls = accountListNode.parentElement;
  const pointers = new Map(), keys = new Set(), waiters = new Set();
  let releasePending = false, cancelClick = false;
  function finishPress() {
    // Defer pending renders past this release event's listeners.
    releasePending = true;
    setTimeout(() => {
      releasePending = false; cancelClick = false;
      dropStalePresses();
      if (pointers.size || keys.size) return;
      for (const resolve of waiters) resolve();
      waiters.clear();
    }, 0);
  }
  function releasePointer(id, event) {
    const press = pointers.get(id);
    if (!press) return;
    if (event?.type === "pointerup") {
      cancelClick = !press.control.contains(document.elementFromPoint(event.clientX, event.clientY));
    }
    press.stop?.();
    pointers.delete(id);
    finishPress();
  }
  function dropStalePresses() {
    const stale = [];
    for (const [id, press] of pointers) {
      const disconnected = !press.control.isConnected;
      const captureLost = !disconnected && press.captured && !press.control.hasPointerCapture(id);
      if (disconnected || captureLost) stale.push(id);
    }
    for (const id of stale) releasePointer(id);
  }
  function watchPress(id, control) {
    const release = (event) => {
      if (event.pointerId !== id) return;
      releasePointer(id, event);
    };
    control.addEventListener("pointerup", release, true);
    control.addEventListener("pointercancel", release, true);
    control.addEventListener("lostpointercapture", release, true);
    const root = control.closest("#account-list") || control.parentElement;
    const observer = root ? new MutationObserver(() => {
      if (!control.isConnected) releasePointer(id);
    }) : null;
    observer?.observe(root, { childList: true, subtree: true });
    return () => {
      control.removeEventListener("pointerup", release, true);
      control.removeEventListener("pointercancel", release, true);
      control.removeEventListener("lostpointercapture", release, true);
      observer?.disconnect();
    };
  }
  waitForAccountListRelease = () => {
    dropStalePresses();
    return pointers.size || keys.size || releasePending
      ? new Promise(resolve => waiters.add(resolve)) : Promise.resolve();
  };
  accountControls.addEventListener('pointerdown', event => {
    const control = event.target.closest('button, a') || event.target;
    const press = { control, captured: false, stop: () => {} };
    pointers.get(event.pointerId)?.stop();
    press.stop = watchPress(event.pointerId, control);
    pointers.set(event.pointerId, press);
    try {
      control.setPointerCapture(event.pointerId);
      press.captured = true;
    } catch {
      press.captured = false;
    }
  }, true);
  for (const type of ['pointerup', 'pointercancel', 'lostpointercapture']) document.addEventListener(type, event => {
    releasePointer(event.pointerId, event);
  }, true);
  accountControls.addEventListener('click', event => {
    if (cancelClick && event.detail) {event.preventDefault(); event.stopImmediatePropagation();}
  }, true);
  accountControls.addEventListener('keydown', event => {if (event.key === ' ' || event.key === 'Enter') keys.add(event.key);}, true);
  document.addEventListener('keyup', event => {if (keys.delete(event.key)) finishPress();}, true);
  window.addEventListener('blur', () => {
    for (const id of [...pointers.keys()]) releasePointer(id);
    keys.clear();
    finishPress();
  });
  accountControls.addEventListener('focusout', event => {
    if (keys.size && !accountControls.contains(event.relatedTarget)) {keys.clear(); finishPress();}
  });
}

function configureRecoveryAccess() {
  if (recoveryDownloadButton) {
    recoveryDownloadButton.disabled = true;
  }
  if (hasShellAccess()) {
    if (recoveryDownloadButton) {
      recoveryDownloadButton.addEventListener("click", onRecoveryDownload);
      recoverySaveLocalButton?.addEventListener("click", () => onRecoveryDownload({ saveToHome: true }));
    }
    if (recoveryImportInput) {
      recoveryImportInput.addEventListener("change", onRecoveryImport);
    }
    if (recoveryAttachButton) {
      recoveryAttachButton.addEventListener("click", onRecoveryAttach);
    }
    if (recoveryCancelButton) {
      recoveryCancelButton.addEventListener("click", onRecoveryCancel);
    }
    recoveryHaveFileButton?.addEventListener("click", onRecoveryKitSaved);
    recoverySaveAgainButton?.addEventListener("click", () => onRecoveryDownload({ again: true }));
    if (recoveryLocalArchivesNode) {
      recoveryLocalArchivesNode.addEventListener("click", (event) => {
        const button = event.target?.closest?.("[data-remove-local-archive]");
        const sha256 = readText(button?.dataset?.removeLocalArchive);
        if (sha256) {
          onRemoveLocalArchive(sha256);
        }
      });
    }
  }
}

function configureChainAccess() {
  if (chainTableNode) {
    chainTableNode.addEventListener("click", onChainRowClick);
    chainTableNode.addEventListener("keydown", onChainRowKeydown);
  }
}

function configureActiveShell() {
  activeShellOptions?.addEventListener("click", (event) => {
    const button = event.target.closest("[data-shell-name]");
    if (!button || !activeShellOptions.contains(button) || activeShellBusy) {
      return;
    }
    const next = shellName(button.dataset.shellName);
    if (!next || next === activeShellName) {
      return;
    }
    applyActiveShell(next).catch((error) => {
      setActiveShellBusy(false);
      showActiveShellStatus(String(error.message || error), "error");
    });
  });
}

function configureTechnicalDetails() {
  if (!technicalDetailsNode) {
    return;
  }
  technicalInspectRefreshButton.disabled = !hasShellAccess();
  if (technicalInspectEntries.length === 0) {
    showTechnicalInspectStatus(say("system.select_refresh_to_load_component_details"), "");
  }
  technicalInspectRefreshButton?.addEventListener("click", () => {
    refreshTechnicalDetails().catch(onTechnicalDetailsError);
  });
  technicalInspectListNode?.addEventListener("click", (event) => {
    const row = event.target.closest("[data-technical-inspect-id]");
    if (!row || !hasShellAccess()) {
      return;
    }
    showTechnicalObject(readText(row.dataset.technicalInspectId)).catch(onTechnicalDetailsError);
  });
  technicalInspectDetailNode?.addEventListener("change", onTechnicalOperationChange);
  technicalInspectDetailNode?.addEventListener("click", onTechnicalDetailClick);
}

function onTechnicalDetailsError(error) {
  console.error("technical details failed", error);
  showTechnicalInspectStatus(say("system.technical_details_could_not_be_loaded"), "error");
}

function parseAppearance(appearance) {
  const record = appearance && typeof appearance === "object" && !Array.isArray(appearance)
    ? appearance
    : null;
  // Home names a language only when the person chose one.
  const { language = "auto", ...rest } = record || {};
  if (!record || !hasExactKeys(rest, HOME_APPEARANCE_RESPONSE_KEYS) || record.schema !== HOME_APPEARANCE_SCHEMA) {
    throw new Error(say.english("system.invalid_appearance_preference_schema"));
  }
  const revision = record.revision;
  if (
    typeof revision !== "number"
    || Number.isNaN(revision)
    || !Number.isSafeInteger(revision)
    || revision < 0
    || revision > HOME_APPEARANCE_REVISION_MAX
  ) {
    throw new Error(say.english("system.invalid_appearance_preference_revision"));
  }
  const theme = record.theme;
  const accent = record.accent;
  const accentCustom = normalizeAppearanceHex(record.accent_custom);
  const backgroundImageUrl = record.background_image_url;
  const backgroundOverlayOpacity = record.background_overlay_opacity;
  const backgroundImageValid = backgroundImageUrl === null || (
    typeof backgroundImageUrl === "string"
    && backgroundImageUrl.trim().length > 0
    && backgroundImageUrl.length <= 16_384
  );
  if (!THEME_VALUES.has(theme)) {
    throw new Error(say.english("system.invalid_appearance_preference_theme"));
  }
  if (!ACCENT_VALUES.has(accent)) {
    throw new Error(say.english("system.invalid_appearance_preference_accent"));
  }
  if (!accentCustom || accentCustom !== record.accent_custom) {
    throw new Error(say.english("system.invalid_appearance_preference_accent_custom"));
  }
  if (
    typeof record.dock_auto_hide !== "boolean"
    || typeof record.sounds !== "boolean"
    || typeof record.focus_mode !== "boolean"
    || typeof record.background_overlay_enabled !== "boolean"
  ) {
    throw new Error(say.english("system.invalid_appearance_preference_boolean"));
  }
  if (!backgroundImageValid) {
    throw new Error(say.english("system.invalid_appearance_background_image_url"));
  }
  if (
    typeof backgroundOverlayOpacity !== "number"
    || !Number.isFinite(backgroundOverlayOpacity)
    || backgroundOverlayOpacity < 0
    || backgroundOverlayOpacity > BACKGROUND_OVERLAY_OPACITY_MAX
  ) {
    throw new Error(say.english("system.invalid_appearance_background_overlay_opacity"));
  }
  return {
    schema: HOME_APPEARANCE_SCHEMA,
    revision,
    theme,
    accent,
    accent_custom: accentCustom,
    dock_auto_hide: record.dock_auto_hide,
    sounds: record.sounds,
    focus_mode: record.focus_mode,
    language: LANGUAGE_VALUES.has(language) ? language : "auto",
    background_image_url: backgroundImageUrl,
    background_overlay_enabled: record.background_overlay_enabled,
    background_overlay_opacity: backgroundOverlayOpacity,
  };
}

function acceptAppearance(appearance) {
  if (currentAppearance && appearance.revision < currentAppearance.revision) {
    applyAppearance(currentAppearance);
    return false;
  }
  const first = !currentAppearance;
  currentAppearance = appearance;
  applyAppearance(appearance);
  if (first) setLanguageDisabled(false);
  return true;
}

function applyAppearance(appearance) {
  if (!appearance) {
    return;
  }
  elastosWords.set(appearance.language);
  window.elastosTheme?.set?.(appearance.theme);
  window.elastosTheme?.setAccentCustom?.(appearance.accent_custom);
  window.elastosTheme?.setAccent?.(appearance.accent);
  if (languageChoice) languageChoice.value = appearance.language;
}

function setLanguageDisabled(disabled) {
  if (languageChoice) languageChoice.disabled = disabled || !hasShellAccess();
}

function saveLanguage(language) {
  languageWriteQueue = languageWriteQueue
    .catch(() => {})
    .then(async () => {
      setLanguageDisabled(true);
      clearError();
      try {
        const next = parseAppearance(await fetchJson("/api/apps/system/appearance/preferences", {
          method: "POST",
          headers: shellHeaders({ "content-type": "application/json" }),
          body: JSON.stringify({ language }),
        }));
        if (acceptAppearance(next)) {
          notifyHomeSummaryChanged();
        }
      } catch (error) {
        applyAppearance(currentAppearance);
        showError(error);
      } finally {
        setLanguageDisabled(false);
      }
    });
  return languageWriteQueue;
}

function configureDeviceDidCopy() {
  if (!deviceDidCopyButton) {
    return;
  }
  deviceDidCopyButton.addEventListener("click", async () => {
    if (!deviceDidValue) {
      return;
    }
    clearError();
    try {
      await homeClipboard.writeText(deviceDidValue, { purpose: "identity.did" });
      pulseDeviceDidCopyButton();
    } catch (error) {
      showError(error);
      syncDeviceDidCopy(deviceDidValue);
    }
  });
}

function syncDeviceDidCopy(value) {
  deviceDidValue = readText(value);
  if (!deviceDidCopyButton) {
    return;
  }
  if (deviceDidCopyTimer) {
    window.clearTimeout(deviceDidCopyTimer);
    deviceDidCopyTimer = 0;
  }
  deviceDidCopyButton.dataset.copied = "false";
  deviceDidCopyButton.querySelector(".el-copy-icon")?.removeAttribute("hidden");
  deviceDidCopyButton.querySelector(".el-copy-check")?.setAttribute("hidden", "");
  deviceDidCopyButton.disabled = deviceDidValue.length === 0;
  deviceDidCopyButton.title = deviceDidValue.length > 0 ? DEFAULT_COPY_LABEL : "";
  deviceDidCopyButton.setAttribute("aria-label", deviceDidValue.length > 0 ? say("system.copy_device_identity") : say("system.device_identity_unavailable"));
}

function pulseDeviceDidCopyButton() {
  if (!deviceDidCopyButton) {
    return;
  }
  if (deviceDidCopyTimer) {
    window.clearTimeout(deviceDidCopyTimer);
  }
  deviceDidCopyButton.dataset.copied = "true";
  deviceDidCopyButton.querySelector(".el-copy-icon")?.setAttribute("hidden", "");
  deviceDidCopyButton.querySelector(".el-copy-check")?.removeAttribute("hidden");
  deviceDidCopyButton.title = COPIED_LABEL;
  deviceDidCopyButton.setAttribute("aria-label", say("system.copied_device_identity"));
  deviceDidCopyTimer = window.setTimeout(() => {
    deviceDidCopyTimer = 0;
    syncDeviceDidCopy(deviceDidValue);
  }, 1200);
}

// Home asks for the passphrases on its own page, never in this window.
function configurePassphrase() {
  const part = (id) => document.querySelector(id), status = part("#passphrase-status");
  let again = 0;
  // The newest question of each kind. An answer to an earlier one changes nothing.
  const asked = new Map();
  const ask = (type) => {
    asked.set(type, window.crypto.randomUUID());
    window.top.postMessage({ type, requestId: asked.get(type), homeToken: apiHomeToken }, homeParentOrigin);
  };
  const buttons = new Map([["home:change-passphrase", part("#passphrase-change")], ["home:choose-opening", part("#opening-change")]]);
  for (const [type, button] of buttons) button.addEventListener("click", () => { status.textContent = ""; ask(type); });
  // Without an answer what is known stays there.
  showLockFacts = () => { if (!part("#passphrase").hidden && homeParentOrigin && window.top !== window) ask("home:lock-facts"); };
  window.addEventListener("message", ({ source, origin, data }) => {
    if (source !== window.top || origin !== homeParentOrigin || data?.type !== "home:shell-response") return;
    const [type] = [...asked].find(([, id]) => id === data.requestId) || [];
    if (!type) return;
    asked.delete(type);
    if (type === "home:lock-facts") {
      if (data.error || !data.result) return;
      const { passphrase, opensByItself, notCovered } = data.result;
      part("#opening").hidden = !passphrase;
      part("#opening-state").textContent = opensByItself ? say("system.on_after_a_restart_home_opens_without_your")
        : say("system.off_after_a_restart_home_waits_for_your");
      part("#opening-change").textContent = opensByItself ? say("system.turn_off") : say("system.turn_on");
      part("#lock-gap").hidden = !notCovered;
      part("#lock-gap-text").textContent = readText(notCovered);
      // Home may be at work on it, so what stands here does not stay for long.
      clearTimeout(again);
      if (notCovered) again = setTimeout(showLockFacts, 5000);
      return;
    }
    if (data.error) status.textContent = say("system.home_could_not_open_this_try_again");
    buttons.get(type).focus();
    showLockFacts();
  });
}

function openCapsuleTarget(target, query = {}) {
  const id = readText(target);
  if (!id || !homeParentOrigin || !window.top || window.top === window) {
    return;
  }
  window.top.postMessage({
    type: "home:open-target",
    target: id,
    query,
    homeToken: apiHomeToken,
  }, homeParentOrigin);
}

async function refreshActiveShell() {
  if (!activeShellOptions || !hasShellAccess()) {
    return;
  }
  showActiveShellStatus(say("system.loading"), "muted");
  const summary = await fetchJson("/api/apps/home/active-shell", {
    headers: shellHeaders(),
  });
  renderActiveShell(summary);
  showActiveShellStatus("", "muted");
}

function renderActiveShell(summary) {
  if (!activeShellOptions) {
    return;
  }
  const active = shellName(readText(summary?.active) || "home-gui");
  activeShellName = active;
  const candidates = Array.isArray(summary?.candidates) ? summary.candidates : [];
  activeShellOptions.replaceChildren();
  for (const candidate of candidates) {
    const name = shellName(readText(candidate.name));
    if (!name || name === HOME_HOST_ID) {
      continue;
    }
    activeShellOptions.append(createShellChoice(name, candidate, name === active));
  }
  if (activeShellOptions.children.length === 0) {
    activeShellOptions.append(createShellChoice(active, {}, true));
  }
  setActiveShellBusy(false);
}

function createShellChoice(name, candidate, current) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "shell-choice";
  button.dataset.shellName = name;
  button.dataset.current = current ? "true" : "false";
  button.setAttribute("aria-pressed", current ? "true" : "false");
  button.disabled = candidate?.launchable === false;

  const preview = document.createElement("span");
  preview.className = `shell-choice-preview shell-choice-preview-${shellPreviewKind(name)}`;
  preview.setAttribute("aria-hidden", "true");

  const copy = document.createElement("span");
  copy.className = "shell-choice-copy";
  const title = document.createElement("strong");
  title.textContent = formatShellLabel(name, readText(candidate?.title));
  const description = document.createElement("small");
  description.textContent = shellChoiceDescription(name, readText(candidate?.description));
  copy.append(title, description);

  const state = document.createElement("span");
  state.className = "shell-choice-state";
  state.textContent = current ? say("system.current") : "";
  button.append(preview, copy, state);
  return button;
}

function shellPreviewKind(name) {
  return name === "home-cli" ? "terminal" : "desktop";
}

function shellChoiceDescription(name, fallback = "") {
  if (name === "home-gui" || name === "home-desk") {
    return say("system.apps_windows_and_taskbar");
  }
  if (name === "home-cli") {
    return say("system.commands_and_lists_without_windows");
  }
  return fallback || say("system.home_shell");
}

async function applyActiveShell(active) {
  active = shellName(active);
  if (!active) {
    return;
  }
  setActiveShellBusy(true);
  showActiveShellStatus(say("system.switching"), "muted");
  const summary = await fetchJson("/api/apps/home/active-shell", {
    method: "POST",
    headers: shellHeaders({ "content-type": "application/json" }),
    body: JSON.stringify({ active }),
  });
  renderActiveShell(summary);
  notifyHomeActiveShellApplied(readText(summary?.active) || active);
  notifyHomeSummaryChanged();
  showActiveShellStatus("", "ok");
}

function setActiveShellBusy(busy) {
  activeShellBusy = busy;
  for (const button of activeShellOptions?.querySelectorAll("[data-shell-name]") || []) {
    button.disabled = busy;
  }
}

function notifyHomeSummaryChanged() {
  if (!homeParentOrigin || !window.top || window.top === window) {
    return;
  }
  window.top.postMessage({
    type: "home:refresh-summary",
    homeToken: apiHomeToken,
  }, homeParentOrigin);
}

function notifyHomeActiveShellApplied(active) {
  const activeShell = readText(active);
  if (!activeShell || !apiHomeToken || !homeParentOrigin || !window.top || window.top === window) {
    return;
  }
  window.top.postMessage({
    type: "home:active-shell-applied",
    activeShell,
    homeToken: apiHomeToken,
  }, homeParentOrigin);
}

function showActiveShellStatus(message, tone = "muted") {
  if (!activeShellStatusNode) {
    return;
  }
  const text = tone === "error"
    ? publicSystemError(message, say("system.home_view_could_not_be_updated"))
    : say.again(readText(message));
  activeShellStatusNode.textContent = text;
  activeShellStatusNode.dataset.tone = tone;
  activeShellStatusNode.hidden = !text;
}

function formatShellLabel(name, title = "") {
  if (name === "home-gui" || name === "home-desk") {
    return say("system.desktop");
  }
  if (name === "home-cli") {
    return say("system.terminal");
  }
  const label = readText(title);
  if (label) {
    return label;
  }
  return formatShellName(name);
}

function formatShellName(value) {
  const name = shellName(value);
  return name || "unknown";
}

function shellName(value) {
  return readText(value);
}

async function refreshTechnicalDetails() {
  if (!technicalInspectListNode || !hasShellAccess()) {
    return;
  }
  setTechnicalInspectBusy(true);
  showTechnicalInspectStatus(say("system.loading"), "muted");
  try {
    const result = await inspectProvider("capsules", {});
    technicalInspectEntries = (Array.isArray(result.capsules) ? result.capsules : [])
      .filter((entry) => entry && readText(entry.id))
      .sort((left, right) => {
        const kindOrder = technicalKindLabel(left).localeCompare(technicalKindLabel(right));
        return kindOrder || technicalDisplayName(left).localeCompare(technicalDisplayName(right));
      });
    registeredProviderSchemes = new Set(
      technicalInspectEntries
        .filter((entry) => readText(entry.kind) === "provider" && readText(entry.state) === "running")
        .map((entry) => readText(entry.id).replace(/^provider:/, ""))
        .filter(Boolean),
    );
    renderTechnicalInspectList(technicalInspectEntries);
    showTechnicalInspectStatus(say("system.count_objects", { count: technicalInspectEntries.length }), "muted");
    const selected = technicalInspectEntries.find((entry) => readText(entry.id) === technicalSelectedId)
      || technicalInspectEntries.find((entry) => readText(entry.kind) === "capsule")
      || technicalInspectEntries[0];
    if (selected) {
      await showTechnicalObject(readText(selected.id));
    } else {
      technicalInspectDetailNode?.replaceChildren(technicalEmpty(say("system.no_technical_details_are_available")));
    }
  } finally {
    setTechnicalInspectBusy(false);
  }
}

function renderTechnicalInspectList(entries) {
  if (!technicalInspectListNode) {
    return;
  }
  technicalInspectListNode.replaceChildren();
  if (entries.length === 0) {
    technicalInspectListNode.append(technicalEmpty(say("system.no_technical_details_are_available")));
    return;
  }
  for (const entry of entries) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "technical-inspect-row";
    button.dataset.technicalInspectId = readText(entry.id);
    button.setAttribute("aria-label", say("system.view_technical_details_for_technical_display", { technicalDisplayName: technicalDisplayName(entry) }));

    const body = document.createElement("span");
    body.className = "technical-inspect-row-body";
    const name = document.createElement("strong");
    name.textContent = technicalDisplayName(entry);
    const kind = document.createElement("small");
    kind.textContent = technicalKindLabel(entry);
    body.append(name, kind);

    const state = document.createElement("span");
    state.className = "technical-inspect-state";
    state.textContent = technicalStateText(entry.state);
    button.append(body, state);
    technicalInspectListNode.append(button);
  }
}

async function showTechnicalObject(id) {
  const inspectId = readText(id);
  if (!technicalInspectDetailNode || !inspectId) {
    return;
  }
  technicalSelectedId = inspectId;
  setTechnicalSelection(inspectId);
  technicalInspectDetailNode.replaceChildren(technicalEmpty(say("system.loading")));
  const object = await inspectProvider("capsule", { id: inspectId });
  renderTechnicalObject(object);
}

function renderTechnicalObject(object) {
  if (!technicalInspectDetailNode) {
    return;
  }
  technicalInspectDetailNode.replaceChildren();
  const header = document.createElement("header");
  header.className = "technical-detail-header";
  const title = document.createElement("h3");
  title.textContent = technicalDisplayName(object);
  const meta = document.createElement("span");
  meta.textContent = technicalKindLabel(object);
  header.append(title, meta);
  technicalInspectDetailNode.append(header);

  const manifest = object && object.manifest && typeof object.manifest === "object" ? object.manifest : {};
  const provenance = provenanceView(object);
  const trust = object && object.trust_evidence && typeof object.trust_evidence === "object"
    ? object.trust_evidence
    : {};
  appendTechnicalSection(technicalInspectDetailNode, say("system.identity"), [
    [say("system.identifier"), readText(object && object.id)],
    [say("system.author"), readText(provenance.author)],
    [say("system.state"), technicalStateText(object && object.state)],
    [say("system.type"), humanizeName(readText(object && object.type))],
    [say("system.role"), humanizeName(readText(manifest.role))],
    [say("system.version"), readText(manifest.version)],
  ]);

  const permissionRows = technicalPermissionRows(object);
  appendTechnicalSection(technicalInspectDetailNode, say("system.permissions"), permissionRows);

  const hasVerificationEvidence = Boolean(
    Object.prototype.hasOwnProperty.call(trust, "verified")
      || provenance.cid
      || provenance.signature_fingerprint
      || readText(trust.verified_by),
  );
  if (hasVerificationEvidence) {
    appendTechnicalSection(technicalInspectDetailNode, say("system.verification"), [
      [say("system.status"), trust.verified === true ? say("system.verified") : say("system.unverified")],
      [say("system.author"), readText(provenance.author)],
      [say("system.content_id"), readText(provenance.cid)],
      [say("system.signature"), readText(provenance.signature_fingerprint)],
      [say("system.verified_by"), readText(trust.verified_by)],
    ]);
  }

  const operations = providerOperations(object);
  if (operations.length > 0) {
    technicalInspectDetailNode.append(technicalApprovalSection(object, operations));
  }
}

function technicalPermissionRows(object) {
  const rows = [];
  const required = Array.isArray(object && object.required_capabilities)
    ? object.required_capabilities.map(readText).filter(Boolean)
    : [];
  if (required.length > 0) {
    rows.push([say("system.required"), joinWords(required)]);
  }
  const authority = object && object.authority && typeof object.authority === "object" ? object.authority : {};
  for (const capability of Array.isArray(authority.capabilities) ? authority.capabilities : []) {
    const resource = readText(capability && capability.resource);
    const actions = Array.isArray(capability && capability.actions)
      ? capability.actions.map(readText).filter(Boolean)
      : [];
    if (resource) {
      rows.push([say("system.allows"), actions.length > 0 ? `${resource} — ${joinWords(actions)}` : resource]);
    }
  }
  const storage = Array.isArray(object && object.storage_namespaces)
    ? object.storage_namespaces.map(readText).filter(Boolean)
    : [];
  if (storage.length > 0) {
    rows.push([say("system.storage"), joinWords(storage)]);
  }
  return rows;
}

function providerOperations(object) {
  if (readText(object.manifest && object.manifest.role) !== "provider") {
    return [];
  }
  const scheme = providerScheme(object);
  if (!scheme || !registeredProviderSchemes.has(scheme)) {
    return [];
  }
  const authority = object && object.authority && typeof object.authority === "object" ? object.authority : {};
  return [...new Set(
    (Array.isArray(authority.capabilities) ? authority.capabilities : [])
      .flatMap((capability) => Array.isArray(capability && capability.operations) ? capability.operations : [])
      .map(readText)
      .filter(Boolean),
  )].sort();
}

function providerScheme(object) {
  const provides = readText(object && object.manifest && object.manifest.provides);
  const match = provides.match(/^elastos:\/\/([^/]+)\//);
  if (match) {
    return match[1];
  }
  return readText(object && object.name).replace(/-(provider|adapter)$/, "");
}

function technicalApprovalSection(object, operations) {
  const section = document.createElement("section");
  section.className = "technical-section technical-approval";
  section.dataset.technicalInspectId = readText(object.id);
  const title = document.createElement("h3");
  title.className = "technical-section-title";
  title.textContent = say("system.approval");

  const controls = document.createElement("div");
  controls.className = "technical-approval-controls";
  const label = document.createElement("label");
  label.textContent = say("system.operation");
  const select = document.createElement("select");
  select.className = "pc2-input technical-operation";
  select.setAttribute("aria-label", say("system.provider_operation"));
  const placeholder = document.createElement("option");
  placeholder.value = "";
  placeholder.textContent = say("system.choose_an_operation");
  placeholder.selected = true;
  select.append(placeholder);
  for (const operation of operations) {
    const option = document.createElement("option");
    option.value = operation;
    option.textContent = humanizeName(operation);
    select.append(option);
  }
  label.append(select);
  const previewButton = document.createElement("button");
  previewButton.type = "button";
  previewButton.className = "pc2-btn pc2-btn-secondary";
  previewButton.dataset.technicalPreview = "";
  previewButton.disabled = true;
  previewButton.textContent = say("system.preview");
  controls.append(label, previewButton);

  const preview = document.createElement("div");
  preview.className = "technical-approval-preview";
  preview.hidden = true;
  const requestButton = document.createElement("button");
  requestButton.type = "button";
  requestButton.className = "pc2-btn";
  requestButton.dataset.technicalRequest = "";
  requestButton.hidden = true;
  requestButton.textContent = say("system.request_approval");
  const status = document.createElement("p");
  status.className = "system-status technical-approval-status";
  status.hidden = true;
  section.append(title, controls, preview, requestButton, status);
  return section;
}

function onTechnicalOperationChange(event) {
  const select = event.target.closest(".technical-operation");
  if (!select) {
    return;
  }
  const section = select.closest(".technical-approval");
  const previewButton = section?.querySelector("[data-technical-preview]");
  const preview = section?.querySelector(".technical-approval-preview");
  const requestButton = section?.querySelector("[data-technical-request]");
  if (previewButton) {
    previewButton.disabled = !readText(select.value);
  }
  if (preview) {
    preview.hidden = true;
    preview.replaceChildren();
  }
  if (requestButton) {
    requestButton.hidden = true;
  }
  showTechnicalApprovalStatus(section, "", "muted");
}

function onTechnicalDetailClick(event) {
  const previewButton = event.target.closest("[data-technical-preview]");
  if (previewButton) {
    previewTechnicalOperation(previewButton.closest(".technical-approval")).catch(onTechnicalDetailsError);
    return;
  }
  const requestButton = event.target.closest("[data-technical-request]");
  if (requestButton) {
    requestTechnicalApproval(requestButton.closest(".technical-approval")).catch(onTechnicalDetailsError);
  }
}

async function previewTechnicalOperation(section) {
  const id = readText(section && section.dataset.technicalInspectId);
  const operation = readText(section?.querySelector(".technical-operation")?.value);
  if (!id || !operation) {
    return;
  }
  showTechnicalApprovalStatus(section, say("system.loading"), "muted");
  const result = await inspectProvider("plan", { id, operation });
  const view = gatePreviewAuditView(result);
  if (view.state !== "preview") {
    throw new Error(say.english("system.approval_preview_is_not_fail_closed"));
  }
  const rows = [[say("system.operation"), humanizeName(operation)]];
  for (const capability of Array.isArray(result.capabilities) ? result.capabilities : []) {
    const resource = readText(capability && capability.resource);
    const actions = Array.isArray(capability && capability.actions)
      ? capability.actions.map(readText).filter(Boolean)
      : [];
    if (resource) {
      rows.push([say("system.permission"), actions.length > 0 ? `${resource} — ${joinWords(actions)}` : resource]);
    }
  }
  const audit = Array.isArray(result.audit_events) ? result.audit_events.map(readText).filter(Boolean) : [];
  if (audit.length > 0) {
    rows.push([say("system.audit"), joinWords(audit)]);
  }
  const preview = section.querySelector(".technical-approval-preview");
  preview.replaceChildren(technicalFactList(rows));
  preview.hidden = false;
  const requestButton = section.querySelector("[data-technical-request]");
  requestButton.dataset.technicalOperation = operation;
  requestButton.hidden = false;
  showTechnicalApprovalStatus(section, "", "muted");
}

async function requestTechnicalApproval(section) {
  const id = readText(section && section.dataset.technicalInspectId);
  const requestButton = section?.querySelector("[data-technical-request]");
  const operation = readText(requestButton && requestButton.dataset.technicalOperation);
  if (!id || !operation) {
    return;
  }
  requestButton.disabled = true;
  showTechnicalApprovalStatus(section, say("system.sending_to_inbox"), "muted");
  try {
    const result = await inspectProvider("request_act", { id, operation, request: {} });
    const validation = inspectActionRequestValidation(result, {});
    if (!validation.ok) {
      throw new Error(say.english("system.approval_request_did_not_include_a_valid"));
    }
    requestButton.hidden = true;
    showTechnicalApprovalStatus(section, say("system.sent_to_inbox_for_approval"), "ok");
    notifyHomeSummaryChanged();
  } finally {
    requestButton.disabled = false;
  }
}

async function inspectProvider(operation, body) {
  const response = await fetchJson(`/api/provider/inspect/${encodeURIComponent(operation)}`, {
    method: "POST",
    headers: shellHeaders({ "content-type": "application/json" }),
    body: JSON.stringify(body || {}),
  });
  if (response.status === "ok") {
    return response.data || {};
  }
  if (
    operation === "request_act"
      && response.schema === "elastos.inspect.action-request/v1"
      && response.status === "pending"
  ) {
    return response;
  }
  throw new Error(readText(response.message) || readText(response.code) || say.english("system.inspection_failed"));
}

function appendTechnicalSection(parent, title, rows) {
  const values = rows.filter(([, value]) => readText(value));
  if (values.length === 0) {
    return;
  }
  const section = document.createElement("section");
  section.className = "technical-section";
  const heading = document.createElement("h3");
  heading.className = "technical-section-title";
  heading.textContent = title;
  section.append(heading, technicalFactList(values));
  parent.append(section);
}

function technicalFactList(rows) {
  const list = document.createElement("dl");
  list.className = "technical-facts";
  for (const [label, value] of rows) {
    const item = document.createElement("div");
    const key = document.createElement("dt");
    key.textContent = label;
    const text = document.createElement("dd");
    text.textContent = readText(value);
    item.append(key, text);
    list.append(item);
  }
  return list;
}

function technicalDisplayName(entry) {
  const name = readText(entry && entry.name);
  return humanizeName(name.replace(/-(provider|adapter)$/, "")) || say("system.object");
}

function technicalKindLabel(entry) {
  return readText(entry && entry.kind) === "provider" ? say("system.runtime_service") : say("system.component");
}

function technicalEmpty(message) {
  const empty = document.createElement("div");
  empty.className = "technical-empty";
  empty.textContent = message;
  return empty;
}

function setTechnicalSelection(id) {
  for (const row of document.querySelectorAll("[data-technical-inspect-id]")) {
    row.classList.toggle("active", row.dataset.technicalInspectId === id);
  }
}

function setTechnicalInspectBusy(busy) {
  if (technicalInspectRefreshButton) {
    technicalInspectRefreshButton.disabled = busy || !hasShellAccess();
  }
}

function showTechnicalInspectStatus(message, tone) {
  if (!technicalInspectStatusNode) {
    return;
  }
  technicalInspectStatusNode.textContent = say.again(readText(message));
  technicalInspectStatusNode.dataset.tone = tone;
}

function showTechnicalApprovalStatus(section, message, tone) {
  const status = section?.querySelector(".technical-approval-status");
  if (!status) {
    return;
  }
  const text = say.again(readText(message));
  status.textContent = text;
  status.dataset.tone = tone;
  status.hidden = !text;
}

function technicalStateText(state) {
  const text = readText(state);
  return text.endsWith(".") || text.includes(". ") ? text : humanizeName(text);
}

function humanizeName(value) {
  const acronyms = new Map([
    ["did", say("system.identity")],
    ["gba", "GBA"],
    ["ipfs", "IPFS"],
    ["cli", "CLI"],
    ["gui", "GUI"],
    ["wasm", "WASM"],
    ["microvm", "microVM"],
    ["ucity", "uCity"],
    ["metamask", "MetaMask"],
    ["unisat", "UniSat"],
    ["walletconnect", "WalletConnect"],
  ]);
  return readText(value)
    .split(/[\s_-]+/)
    .filter(Boolean)
    .map((part) => acronyms.get(part.toLowerCase()) || `${part.charAt(0).toUpperCase()}${part.slice(1)}`)
    .join(" ");
}

function joinWords(values) {
  const words = [...new Set(values.map(readText).filter(Boolean))];
  if (words.length < 2) {
    return words[0] || "";
  }
  return say("system.words_and_at", { words: words.slice(0, -1).join(", "), at: words.at(-1) });
}

function walletSigninEntries() {
  return Array.isArray(walletSigninMethods.entries) ? walletSigninMethods.entries : [];
}

function emptyWalletSignin(principal = "") {
  return {principal_id: principal, entries: [], apps_available: false, unavailable: false, paymentUnavailable: false};
}

function mergePaymentUnknownEntries(previous, incoming) {
  const incomingList = Array.isArray(incoming) ? incoming : [];
  const previousById = new Map();
  for (const entry of previous) {
    if (entry?.inventory_id) previousById.set(entry.inventory_id, entry);
  }
  const merged = incomingList.map((entry) => {
    const prior = previousById.get(entry.inventory_id);
    if (prior) previousById.delete(entry.inventory_id);
    const priorUses = prior ? inventoryEntryUses(prior) : {payments: false, builtIn: false};
    if (prior && (priorUses.payments || priorUses.builtIn) && !(entry.accounts || []).length) {
      return {
        ...entry,
        accounts: prior.accounts,
        wallet_display_name: entry.wallet_display_name || prior.wallet_display_name,
        payment_unavailable: true,
      };
    }
    return {...entry, payment_unavailable: true};
  });
  for (const prior of previousById.values()) {
    const uses = inventoryEntryUses(prior);
    if (uses.payments || uses.builtIn) merged.push({...prior, payment_unavailable: true});
  }
  return merged;
}

async function changeWalletSignin(action, methodId = "") {
  const button = action === "add" ? walletAddButton : null;
  const request = {action, methodId, token:apiHomeToken, origin:homeParentOrigin};
  if (button && walletAddPhase) {
    // Home refocuses matching Add requests. Only the original Add owns the
    // account refresh and notice, even when both requests receive the result.
    if (walletAddPhase === "requesting") {
      await requestWalletSigninChange(request, window).catch(() => {});
    }
    return;
  }
  const previousMethods = new Set(walletSigninEntries().map(entry => entry.sign_in?.proof_binding_id).filter(Boolean));
  setWalletSigninNotice("");
  if (button) {
    walletAddPhase = "requesting";
    button.setAttribute("aria-busy", "true");
  }
  try {
    const result = await requestWalletSigninChange(request, window);
    if (button) {
      walletAddPhase = "refreshing";
      button.disabled = true;
    }
    await refreshAccountList();
    if (result?.status === "complete") {
      const added = walletSigninEntries().find(entry => entry.sign_in && !previousMethods.has(entry.sign_in.proof_binding_id));
      const addedName = added?.wallet_display_name || added?.accounts?.[0]?.wallet_display_name
        || (added ? connectorName(added.sign_in?.connector || added.accounts?.[0]?.connector_id) : say("system.wallet"));
      setWalletSigninNotice(action === "add" ? say("system.added_name_added_for_sign_in", { addedName }) : say("system.wallet_removed_from_sign_in"));
    }
    if(result?.status === "unknown") showSigninListFailure(say("system.home_has_not_confirmed_this_change"),()=>changeWalletSignin(action,methodId),say("system.check_again"));
    if(result?.status === "busy") showSigninListFailure(say("system.finish_the_open_wallet_request_before_you"),()=>changeWalletSignin(action,methodId));
    if (["failed", "changed"].includes(result?.status)) showSigninListFailure(say("system.home_could_not_change_this_wallet"),()=>changeWalletSignin(action,methodId));
  } catch (error) { showSigninListFailure(say("system.home_could_not_change_this_wallet"),()=>changeWalletSignin(action,methodId)); }
  finally {
    if (button) {
      walletAddPhase = null;
      button.disabled = false;
      button.removeAttribute("aria-busy");
    }
  }
}

function walletSigninNoticeNode() {
  const notice = document.createElement('p'); notice.dataset.walletSigninNotice = '';
  notice.className = 'wallet-signin-result'; notice.setAttribute('role', 'status');
  notice.textContent = walletSigninNotice; return notice;
}

function setWalletSigninNotice(message) {
  walletSigninNotice = message;
  const wallets = accountListNode?.querySelector('.system-signin-wallets');
  wallets?.querySelector('[data-wallet-signin-notice]')?.remove();
  if (message) wallets?.querySelector('h3')?.after(walletSigninNoticeNode());
}

function showSigninListFailure(message, retryAction = () => refreshAccountList().catch(error => showError(error)), retryLabel = say("system.try_again")) {
  const retry = document.createElement("button");
  retry.type = "button"; retry.className = "system-button system-button-secondary";
  retry.textContent = retryLabel; retry.onclick = retryAction;
  const error = document.createElement("p"); error.textContent = say.again(message);
  accountListNode.prepend(error, retry);
}

function refreshAccountList(requestId) {
  if (!requestId) return performAccountRefresh();
  const refresh = requestedAccountRefresh.then(() => performAccountRefresh(requestId));
  requestedAccountRefresh = refresh.catch(() => {});
  return refresh;
}

async function performAccountRefresh(requestId) {
  // Give an overtaken named request one retry without holding the queue indefinitely.
  for (let attempt = 0; attempt < (requestId ? 2 : 1); attempt++) {
    if (!accountListNode || !hasShellAccess()) return;
    const generation = ++walletSigninListVersion;
    await loadAccountList(generation);
    if (generation === walletSigninListVersion) {
      document.dispatchEvent(new CustomEvent("elastos-system-accounts-settled", {
        detail: { requestId, generation },
      }));
      return;
    }
  }
}

async function loadAccountList(version) {
  let data;
  try { data = await fetchJson("/api/auth/passkeys", {headers:shellHeaders()}); }
  catch {
    await waitForAccountListRelease();
    if (version !== walletSigninListVersion) return;
    accountListNode.replaceChildren();
    showSigninListFailure(say("system.home_could_not_load_sign_in_methods"));
    return;
  }
  const passkeys = Array.isArray(data.passkeys) ? data.passkeys : [];
  // Who signed in with a wallet has no current passkey.
  const currentPrincipal = readText(passkeys.find((account) => account.current)?.principal_id) || signedInAccountId;
  let inventory = null;
  let inventoryUnavailable = false;
  try {
    inventory = await readWalletInventory(apiHomeToken, fetch);
  } catch {
    inventoryUnavailable = true;
  }
  try {
    await waitForAccountListRelease();
    if (version !== walletSigninListVersion) return;
    if (inventory && currentPrincipal && inventory.principal_id !== currentPrincipal) {
      if (walletSigninMethods.principal_id !== currentPrincipal) {
        walletSigninNotice = "";
        walletSigninMethods = emptyWalletSignin(currentPrincipal);
      }
      renderAccounts(passkeys);
      return;
    }
    if (inventory) {
      if (walletSigninMethods.principal_id !== inventory.principal_id) {
        walletSigninNotice = "";
        walletSigninMethods = emptyWalletSignin(inventory.principal_id);
      }
      const incoming = Array.isArray(inventory.entries) ? inventory.entries : [];
      const appsAvailable = inventory.apps_available !== false;
      walletSigninMethods = {
        principal_id: inventory.principal_id,
        entries: appsAvailable ? incoming : mergePaymentUnknownEntries(walletSigninEntries(), incoming),
        apps_available: appsAvailable,
        unavailable: false,
        paymentUnavailable: !appsAvailable,
      };
    } else {
      if (currentPrincipal && walletSigninMethods.principal_id !== currentPrincipal) {
        walletSigninNotice = "";
        walletSigninMethods = emptyWalletSignin(currentPrincipal);
      }
      walletSigninMethods = {
        principal_id: currentPrincipal || walletSigninMethods.principal_id,
        entries: [],
        apps_available: false,
        unavailable: inventoryUnavailable,
        paymentUnavailable: false,
      };
    }
    renderAccounts(passkeys);
    if (walletSigninMethods.unavailable) {
      showSigninListFailure(say("system.home_could_not_load_your_wallets"));
    } else if (walletSigninMethods.paymentUnavailable) {
      showSigninListFailure(say("system.home_could_not_load_payment_wallets"));
    }
  } catch {
    await waitForAccountListRelease();
    if (version !== walletSigninListVersion) return;
    walletSigninMethods = {principal_id: currentPrincipal, entries: [], apps_available: false, unavailable: true, paymentUnavailable: false};
    renderAccounts(passkeys);
    showSigninListFailure(say("system.home_could_not_load_your_wallets"));
  }
}

function renderAccounts(accounts) {
  if (!accountListNode) {
    return;
  }
  const focusedPasskey = accountListNode.contains(document.activeElement)
    ? document.activeElement.dataset.passkeyRevoke : "";
  accountListNode.replaceChildren();
  const activeAccounts = accounts.filter((account) => !account.revoked_at);
  if (activeAccounts.length === 0) {
    const empty = document.createElement("div");
    empty.className = "account-empty";
    empty.textContent = say("system.no_accounts_yet");
    accountListNode.append(empty);
    return;
  }
  // Roles belong to accounts; one account may have several passkeys.
  const adminPasskeyCount = activeAccounts.filter((account) => readText(account.role) === "admin").length;
  const adminAccountCount = new Set(activeAccounts
    .filter((account) => readText(account.role) === "admin")
    .map((account) => readText(account.principal_id))).size;
  const currentPrincipalId = walletSigninMethods.principal_id || readText(activeAccounts.find((account) => account.current)?.principal_id);
  const groups = new Map();
  for (const passkey of activeAccounts) {
    const id = readText(passkey.principal_id);
    if (!groups.has(id)) groups.set(id, []);
    groups.get(id).push(passkey);
  }
  for (const [id, passkeys] of groups) {
    const account = passkeys[0];
    const block = document.createElement("section");
    block.className = "account-block";
    const header = document.createElement("div");
    header.className = "account-header";
    const identity = document.createElement("div");
    identity.className = "account-identity";
    const name = document.createElement("h2");
    name.textContent = readText(account.display_name)
      || (id === currentPrincipalId ? currentProfileName || say("system.current_account") : say("system.account"));
    const role = document.createElement("span");
    role.className = "account-role";
    role.dataset.role = readText(account.role) || "guest";
    role.textContent = passkeyRoleLabel(account.role) + (id === currentPrincipalId ? ` ${say("system.you")}` : "");
    identity.append(name, role);
    const accountActions = document.createElement("div");
    accountActions.className = "account-header-actions";
    header.append(identity, accountActions);
    const table = document.createElement("table");
    table.className = "account-table";
    table.setAttribute("aria-label", `${name.textContent}: sign-in methods`);
    table.innerHTML = `<thead><tr><th scope="col">${say("system.passkey")}</th><th scope="col">${say("system.last_used")}</th><th scope="col"><span class="visually-hidden">${say("system.actions")}</span></th></tr></thead>`;
    const body = document.createElement("tbody");
    const labels = passkeys.map(passkey => readText(passkey.added_from).split(" (added from ")[0] || say("system.passkey"));
    for (const [index, passkey] of passkeys.entries()) {
      const label = labels[index];
      const repeated = labels.filter(value => value === label).length > 1;
      body.append(accountRow(passkey, {
        adminPasskeyCount, adminAccountCount, currentPrincipalId,
        accountPasskeyCount: passkeys.length,
        accountActions: index === 0 ? accountActions : null,
        methodName: repeated ? `${label} ${labels.slice(0, index + 1).filter(value => value === label).length}` : label,
      }));
    }
    table.append(body);
    block.append(header, table);
    if (id === walletSigninMethods.principal_id) {
      const wallets = document.createElement('section'); wallets.className = 'system-signin-wallets';
      const heading = document.createElement('h3'); heading.textContent = say("system.wallets_for_sign_in"); wallets.append(heading);
      if (walletSigninNotice) wallets.append(walletSigninNoticeNode());
      for (const entry of walletSigninEntries()) wallets.append(walletAccountRow(entry));
      if (walletAddButton) {walletAddButton.className='el-button el-button-primary';wallets.append(walletAddButton);}
      block.append(wallets);
    }
    accountListNode.append(block);
  }
  if (focusedPasskey) [...accountListNode.querySelectorAll('[data-passkey-revoke]')]
    .find(control => control.dataset.passkeyRevoke === focusedPasskey)?.focus({preventScroll:true});
}

function accountRow(passkey, listState = {}) {
  const row = document.createElement("tr");
  row.className = "account-row";
  const nameCell = accountCell(say("system.passkey"), "account-name");
  const nameWrap = document.createElement("div");
  nameWrap.className = "account-name-wrap";
  const title = document.createElement("strong");
  title.className = "passkey-name";
  title.textContent = listState.methodName;
  nameWrap.append(title);
  const added = document.createElement("small");
  added.className = "passkey-added";
  added.textContent = say("system.added_created_at", { created_at: formatAccountDate(passkey.created_at) });
  nameWrap.title = say("system.added_from_added_created_at", { added_from: readText(passkey.added_from) || say("system.passkey"), created_at: formatAccountDate(passkey.created_at) });
  nameWrap.append(added);
  if (passkey.current) {
    const current = document.createElement("small");
    current.className = "passkey-current";
    current.textContent = say("system.current_passkey");
    nameWrap.append(current);
  }
  nameCell.append(nameWrap);
  const usedCell = accountCell(say("system.last_used"), "account-used");
  usedCell.textContent = passkey.last_used_at ? formatAccountDate(passkey.last_used_at) : say("system.not_used_yet");
  const actions = document.createElement("div");
  actions.className = "account-actions";
  const passkeyRole = readText(passkey.role);
  const canManagePasskeyRoles = currentAccess.role === "admin";
  const adminAccountCount = Number(listState.adminAccountCount);
  const ownAccount = Boolean(listState.currentPrincipalId)
    && readText(passkey.principal_id) === listState.currentPrincipalId;
  if (listState.accountActions && canManagePasskeyRoles && passkeyRole === "guest") {
    const promote = document.createElement("button");
    promote.className = "el-button passkey-promote";
    promote.type = "button";
    promote.textContent = say("system.make_admin");
    promote.dataset.passkeyPromote = passkey.proof_binding_id || "";
    promote.disabled = !promote.dataset.passkeyPromote || !hasShellAccess();
    listState.accountActions.append(promote);
  }
  if (listState.accountActions && canManagePasskeyRoles && passkeyRole === "admin" && !passkey.current && !ownAccount) {
    const demote = document.createElement("button");
    demote.className = "el-button passkey-demote";
    demote.type = "button";
    demote.textContent = say("system.make_guest");
    demote.dataset.passkeyDemote = passkey.proof_binding_id || "";
    demote.disabled = !demote.dataset.passkeyDemote || !hasShellAccess() || adminAccountCount <= 1;
    if (adminAccountCount <= 1) demote.title = say("system.at_least_one_admin_must_remain");
    listState.accountActions.append(demote);
  }
  const remove = document.createElement("button");
  remove.className = "el-button account-remove-action passkey-remove";
  remove.type = "button";
  remove.textContent = say("system.remove_passkey_2");
  remove.dataset.passkeyRevoke = passkey.proof_binding_id || "";
  remove.dataset.current = passkey.current ? "true" : "false";
  remove.dataset.accountName = readText(passkey.display_name);
  remove.dataset.accountId = readText(passkey.principal_id);
  remove.dataset.ownAccount = passkey.current || ownAccount ? "true" : "false";
  const protectsLastAdmin = readText(passkey.role) === "admin"
    && Number(listState.adminPasskeyCount) <= 1;
  remove.disabled = !remove.dataset.passkeyRevoke || !hasShellAccess() || protectsLastAdmin;
  const protectsLastPasskey = Number(listState.accountPasskeyCount) <= 1;
  if (protectsLastPasskey) remove.disabled = true;
  actions.append(remove);
  if (protectsLastAdmin || protectsLastPasskey) {
    const explanation = document.createElement("p");
    explanation.className = "passkey-removal-note";
    explanation.id = `passkey-removal-${passkey.proof_binding_id}`;
    explanation.textContent = protectsLastAdmin ? LAST_ADMIN_PASSKEY_REMOVAL_MESSAGE : say("system.keep_one_passkey_or_remove_the_account");
    actions.append(explanation);
    remove.title = explanation.textContent;
    remove.setAttribute("aria-describedby", explanation.id);
  }
  if (protectsLastPasskey && (ownAccount || canManagePasskeyRoles)) {
    const removeAccount = document.createElement("button");
    removeAccount.className = "el-button account-remove-action account-remove";
    removeAccount.type = "button";
    removeAccount.textContent = say("system.remove_account");
    Object.assign(removeAccount.dataset, remove.dataset, { passkeyAccountRemove: remove.dataset.passkeyRevoke });
    delete removeAccount.dataset.passkeyRevoke;
    removeAccount.disabled = !removeAccount.dataset.passkeyAccountRemove || !hasShellAccess() || protectsLastAdmin;
    const accountAction = document.createElement("div");
    accountAction.className = "account-actions";
    accountAction.append(removeAccount);
    if (protectsLastAdmin) {
      const reason = document.createElement("p");
      reason.className = "passkey-removal-note";
      reason.id = `account-removal-${passkey.proof_binding_id}`;
      reason.textContent = say("system.add_another_admin_account_first");
      removeAccount.title = reason.textContent;
      removeAccount.setAttribute("aria-describedby", reason.id);
      accountAction.append(reason);
    }
    listState.accountActions.append(accountAction);
  }
  const actionsCell = accountCell(say("system.actions"), "account-actions-cell");
  actionsCell.append(actions);
  row.append(nameCell, usedCell, actionsCell);
  return row;
}

function walletAccountRow(entry) {
  const uses = inventoryEntryUses(entry);
  const signIn = entry.sign_in;
  const account = Array.isArray(entry.accounts) ? entry.accounts[0] : null;
  const connector = walletConnectorKind(signIn?.connector || account?.connector_id || '');
  const address = entry.address || signIn?.address || account?.address || '';
  const row = document.createElement('div'); row.className = 'system-signin-wallet';
  if (signIn?.proof_binding_id) row.dataset.walletMethod = signIn.proof_binding_id;
  if (entry.inventory_id) row.dataset.walletInventoryId = entry.inventory_id;
  const identity = document.createElement('div'); identity.className = 'system-wallet-identity';
  const icon = document.createElement('img'); icon.alt = '';
  icon.src = uses.builtIn ? '/apps/home/connection-wallet.png' : `/apps/home/connection-${connector || 'wallet'}.png`;
  const copy = document.createElement('div'), title = document.createElement('strong'), addressNode = document.createElement('div');
  const displayName = entry.wallet_display_name || account?.wallet_display_name
    || (uses.builtIn ? say("system.built_in_address") : connectorName(connector));
  title.textContent = displayName; title.dir = 'auto'; title.style.unicodeBidi = 'isolate';
  addressNode.className = 'system-wallet-meta';
  const code = document.createElement('code');
  code.textContent = connector === 'unisat' || String(entry.chain_namespace || '').startsWith('bip122:')
    ? `${address.slice(0,8)}…${address.slice(-6)}` : shortWalletAddress(address);
  code.title = address;
  const network = document.createElement('span');
  network.textContent = inventoryNetworkLabel(entry, connector, signIn);
  addressNode.append(code, network);
  const useLine = document.createElement('div'); useLine.className = 'system-wallet-meta';
  if (uses.builtIn) useLine.textContent = say("system.payment_address_with_passkey_ownership");
  else if (!uses.signIn) useLine.textContent = say("system.sign_in_can_be_added_through_add_wallet");
  copy.append(title, addressNode); if (useLine.textContent) copy.append(useLine);
  identity.append(icon, copy);
  const actions = document.createElement('div'); actions.className = 'system-wallet-actions';
  if (entry.inventory_id) {
    const open = document.createElement('a'); open.href = '#wallet'; open.className = 'wallet-inventory-link'; open.textContent = say("system.open_wallet");
    open.onclick = event => {
      event.preventDefault(); window.top.postMessage({type:'home:open-target', target:'wallet', homeToken:apiHomeToken,
        query:{wallet_entry:entry.inventory_id}}, homeParentOrigin);
    };
    actions.append(open);
  }
  if (uses.signIn && signIn?.proof_binding_id) {
    actions.append(walletSigninControls(signIn, {onAction:changeWalletSignin, buttonClass:'el-button'}));
  }
  row.append(identity, actions); return row;
}

function inventoryNetworkLabel(entry, connector, signIn) {
  if (signIn) {
    return (signIn.chain_id === 20 ? 'ESC' : walletNetwork(signIn)) + (connector === 'walletconnect' ? ` ${say("system.walletconnect")}` : '');
  }
  const namespace = entry.chain_namespace || '';
  if (namespace === 'eip155:20') return 'ESC';
  if (namespace === 'eip155:8453') return 'Base';
  if (namespace.startsWith('bip122:')) return 'Bitcoin';
  if (connector === 'walletconnect') return 'WalletConnect';
  return connectorName(connector);
}

function accountCell(label, className) {
  const cell = document.createElement("td");
  cell.dataset.label = label;
  cell.className = className;
  return cell;
}

function formatAccountDate(timestamp) {
  const seconds = Number(timestamp);
  return Number.isFinite(seconds) && seconds > 0
    ? new Date(seconds * 1000).toLocaleDateString(elastosWords.locale(), { month: "short", day: "numeric", year: "numeric" })
    : "recently";
}

async function onAccountListClick(event) {
  const button = event.target.closest([
    "[data-passkey-promote]",
    "[data-passkey-demote]",
    "[data-passkey-revoke]",
    "[data-passkey-account-remove]",
  ].join(", "));
  if (!button || button.disabled || !hasShellAccess() || passkeyRemoveDialog.open) {
    return;
  }
  const promote = Boolean(button.dataset.passkeyPromote);
  const demote = Boolean(button.dataset.passkeyDemote);
  const removeAccount = Boolean(button.dataset.passkeyAccountRemove);
  let action = "revoke";
  let proofBindingId = readText(button.dataset.passkeyRevoke || button.dataset.passkeyAccountRemove);
  if (promote) {
    action = "promote-admin";
    proofBindingId = readText(button.dataset.passkeyPromote);
  } else if (demote) {
    action = "demote-guest";
    proofBindingId = readText(button.dataset.passkeyDemote);
  }
  if (!proofBindingId) {
    return;
  }
  const revokingCurrent = button.dataset.current === "true" || removeAccount && button.dataset.ownAccount === "true";
  try {
    if (!promote && !demote && !await confirmPasskeyRemoval(button)) {
      // A summary refresh can replace the opener while its dialog is open.
      const key = removeAccount ? "passkeyAccountRemove" : "passkeyRevoke";
      [...accountListNode.querySelectorAll("button")]
        .find(control => control.dataset[key] === proofBindingId)?.focus({preventScroll:true});
      return;
    }
    button.disabled = true;
    // One more Admin takes a fresh passkey in every session.
    const asksPasskey = promote || removeAccount || !currentProofBindingId.startsWith("proof:passkey:");
    if (asksPasskey) showPasskeyStatus(say("system.confirm_with_your_passkey"), "muted");
    const request = removeAccount
      ? { proof_binding_id: proofBindingId, account_id: button.dataset.accountId, remove_account: true }
      : { proof_binding_id: proofBindingId };
    const operation = promote ? "auth.account.promote" : demote ? "auth.account.demote"
      : removeAccount ? "auth.account.remove" : "auth.passkey.remove";
    const stepUpToken = asksPasskey ? await requestPasskeyStepUp(operation, request) : "";
    showPasskeyStatus(promote || demote ? say("system.updating") : say("system.removing"), "muted");
    await fetchJson(`/api/auth/passkeys/${encodeURIComponent(proofBindingId)}/${action}`, {
      method: "POST",
      headers: shellHeaders({ "content-type": "application/json", ...(stepUpToken ? { "x-elastos-step-up-token": stepUpToken } : {}) }),
      body: JSON.stringify(removeAccount ? { account_id: request.account_id, remove_account: true } : {}),
    });
    if (!promote && revokingCurrent) {
      apiHomeToken = "";
      // Nobody is signed in here any more, so who has an account is not known.
      accountListNode?.replaceChildren();
      showPasskeyStatus(say("system.removed_open_home_to_sign_in"), "muted");
      // Home looks at the sign-in at once and closes the other windows. This window has no other token left.
      if (homeParentOrigin) window.top.postMessage({ type: "home:session-check", homeToken: frameHomeToken }, homeParentOrigin);
    } else {
      await refreshAccountList();
      showPasskeyStatus(promote || demote ? say("system.updated_2") : say("system.removed"), "success");
      notifyHomeSummaryChanged();
    }
  } catch (error) {
    const removalRefusal = !promote && !demote && error.status === 409
      && [LAST_ADMIN_PASSKEY_REMOVAL_MESSAGE, LAST_ACCOUNT_PASSKEY_REMOVAL_MESSAGE].includes(error.detail);
    showPasskeyStatus(String(removalRefusal ? error.detail : error.message || error), "error");
    button.disabled = false;
    if (error.status === 409) {
      try {
        await refreshAccountList();
      } catch (refreshError) {
        showPasskeyStatus(refreshError, "error");
      }
    }
  }
}

function confirmPasskeyRemoval(button) {
  const ownAccount = button.dataset.ownAccount === "true";
  const removeAccount = Boolean(button.dataset.passkeyAccountRemove);
  const accountName = readText(button.dataset.accountName);
  passkeyRemoveDialog.querySelector('#passkey-remove-title').textContent = removeAccount ? say("system.remove_account_2") : say("system.remove_passkey");
  passkeyRemoveDialog.querySelector('button[value="remove"]').textContent = removeAccount ? say("system.remove_account") : say("system.remove_passkey_2");
  const personLine = passkeyRemoveDialog.querySelector('[data-field="passkey-remove-person"]');
  if (ownAccount) {
    personLine.textContent = removeAccount ? say("system.remove_your_account_from_this_home") : say("system.remove_your_passkey_from_this_home");
  } else if (accountName) {
    const name = { name: accountName };
    elastosSheet.fill(personLine, removeAccount
      ? say.parts("system.remove_the_account_for_name_from_this_home", { name })
      : say.parts("system.remove_the_passkey_for_name_from_this_home", { name }));
  } else {
    personLine.textContent = removeAccount ? say("system.remove_this_account_from_this_home") : say("system.remove_this_passkey_from_this_home");
  }
  const walletNote = passkeyRemoveDialog.querySelector('[data-field="passkey-remove-wallets"]');
  walletNote.hidden = !removeAccount;
  walletNote.textContent = say("system.home_will_remove_this_accounts_passkeys_and");
  const kitNote = passkeyRemoveDialog.querySelector('[data-field="passkey-remove-kit"]');
  kitNote.hidden = !removeAccount;
  kitNote.textContent = (ownAccount ? say("system.without_a_recovery_kit_this_accounts_private_3") : say("system.without_a_recovery_kit_this_accounts_private_2"));
  const currentNote = passkeyRemoveDialog.querySelector('[data-field="passkey-remove-current"]');
  currentNote.hidden = removeAccount || button.dataset.current !== "true";
  passkeyRemoveDialog.querySelector('[data-field="passkey-remove-sessions"]').hidden = removeAccount;
  passkeyRemoveDialog.querySelector('[data-field="passkey-remove-copy"]').textContent =
    ownAccount
      ? say("system.if_a_copy_remains_on_your_device_security_key")
      : say("system.if_a_copy_remains_on_their_device_security");
  passkeyRemoveDialog.returnValue = "cancel";
  return new Promise((resolve) => {
    passkeyRemoveDialog.addEventListener("close", () => {
      resolve(passkeyRemoveDialog.returnValue === "remove");
    }, { once: true });
    passkeyRemoveDialog.showModal();
    passkeyRemoveDialog.querySelector('button[value="cancel"]').focus({ preventScroll: true });
  });
}

async function onPasskeyAdd() {
  if (!passkeyAddButton || !hasShellAccess()) {
    return;
  }
  passkeyAddButton.disabled = true;
  showPasskeyStatus(say("system.confirm_with_your_current_passkey_then_create"), "muted");
  try {
    await requestHomePasskeyAdd(apiHomeToken, homeParentOrigin);
    await refreshAccountList();
    showPasskeyStatus(say("system.passkey_added_you_can_sign_in_with_it_now"), "success");
    notifyHomeSummaryChanged();
  } catch (error) {
    showPasskeyStatus(error, "error");
  } finally {
    passkeyAddButton.disabled = false;
  }
}

// Passkeys can only be created by Home itself, never inside this frame.
function requestHomePasskeyAdd(homeToken, parentOrigin) {
  if (!homeToken || window.top === window || !parentOrigin) {
    return Promise.reject(new Error(say.english("system.open_system_from_home_to_add_a_passkey")));
  }
  const requestId = window.crypto?.randomUUID?.()
    || `passkey-add-${Date.now()}-${Math.random().toString(16).slice(2)}`;
  return new Promise((resolve, reject) => {
    // Two passkey prompts, each up to two minutes.
    const timeout = window.setTimeout(() => {
      window.removeEventListener("message", onResult);
      reject(new Error(say.english("system.adding_the_passkey_timed_out_select_add")));
    }, 300_000);
    const onResult = (event) => {
      if (event.source !== window.top || event.origin !== parentOrigin) {
        return;
      }
      const result = event.data && typeof event.data === "object" ? event.data : null;
      if (result?.type !== "elastos.home.passkey-add.result/v1" || result.requestId !== requestId) {
        return;
      }
      window.clearTimeout(timeout);
      window.removeEventListener("message", onResult);
      const role = readText(result.role);
      if (!hasExactKeys(result, role ? ["type", "requestId", "role"] : ["type", "requestId", "error"])) {
        reject(new Error(say.english("system.home_did_not_add_the_passkey_select_add")));
        return;
      }
      if (role) {
        resolve(role);
        return;
      }
      reject(new Error(readText(result.error) || say.english("system.home_did_not_add_the_passkey_select_add")));
    };
    window.addEventListener("message", onResult);
    window.top.postMessage({
      type: "elastos.home.passkey-add.request/v1",
      requestId,
      homeToken,
    }, parentOrigin);
  });
}

async function refreshRecoveryStatus() {
  if (!recoveryStatusNode || !hasShellAccess()) {
    return null;
  }
  try {
    const status = await fetchJson("/api/auth/recovery/status?include_local_archive=true", {
      headers: shellHeaders(),
    });
    setRecoveryStatus(status);
    focusRequestedSettingsAction();
    return status;
  } catch (error) {
    showRecoveryStatus(say("system.unavailable"), "error");
    showRecoveryNote(String(error.message || error), "error");
    if (recoverySaveLocalButton) recoverySaveLocalButton.hidden = true;
    setRecoveryButton(say("system.download_recovery_kit"), true);
    return null;
  }
}

const RECOVERY_ROOT_CHECKED_SENTENCE = say("system.no_unencrypted_file_was_found_in_your");

function recoveryAttentionNote(status) {
  const notes = [];
  if (status?.required_actions?.includes("finish_interrupted_principal_root_migration")) {
    notes.push(say("system.an_earlier_encryption_step_did_not_finish_2"));
  }
  if (status?.required_actions?.includes("migrate_declared_plaintext_objects")) {
    const notStarting = status.protection_configured === true ? say("system.until_they_are_home_will_not_start_again") : "";
    notes.push(say("system.some_files_in_your_protected_home_folders_are", { notStarting }));
  }
  if (status?.required_actions?.includes("check_wallet_keys")) {
    notes.push(say("system.home_cannot_read_its_list_of_wallet_keys_so"));
  }
  const count = Number(status?.objects_needing_attention_count) || 0;
  const first = Array.isArray(status?.objects_needing_attention) ? status.objects_needing_attention[0] : null;
  if (count > 0 && first) {
    // The action already starts with the file's path.
    const more = count > 1 ? ` ${say("system.and_count_more", { count: count - 1 })}` : "";
    notes.push(say("system.count_file_s_in_your_protected_home_folders", { count, action: readText(first.action), more }));
  }
  const creator = status?.creator_kit_coverage;
  if (creator?.status === "outdated") {
    const items = say("system.missing_count_minted_items", { missing_count: creator.missing_count });
    notes.push(say("system.recovery_records_for_items_are_missing_from", { items }));
  } else if (creator?.status === "unknown" && creator.finalized_count > 0) {
    notes.push(say("system.home_cannot_verify_which_creator_recovery"));
  } else if (creator?.status === "unavailable") {
    if (creator.unavailable_count > 0) {
      const items = say("system.unavailable_count_minted_items", { unavailable_count: creator.unavailable_count });
      notes.push(say("system.recovery_records_for_items_are_unavailable_on", { items }));
    } else {
      notes.push(say("system.home_could_not_check_creator_recovery_kit"));
    }
  }
  return notes.join(" ");
}

function formatLocalArchiveBytes(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n <= 0) return "";
  if (n >= 1024 * 1024) return say("system.n_mib", { n: (n / (1024 * 1024)).toFixed(1) });
  if (n >= 1024) return say("system.round_kib", { round: Math.round(n / 1024) });
  return `${n} B`;
}

function localArchiveSummaryText(archive) {
  const size = formatLocalArchiveBytes(archive?.bytes);
  const sizePart = size ? ` (${size})` : "";
  const folder = readText(archive?.folder) || "recovery-kit-transfer";
  const filename = readText(archive?.filename);
  const pathText = filename ? `${folder}/${filename}` : folder;
  const security = archive?.encrypted === true
    ? say("system.password_protected_stays_on_this_home")
    : say("system.plain_text_not_encrypted_no_password_was_set");
  return { pathText, metaText: `${sizePart ? `Size${sizePart}. ` : ""}${security}` };
}

function renderLocalRecoveryArchives(archives) {
  // An answer without the list says nothing about it: what is known stays.
  if (!Array.isArray(archives)) return;
  const list = archives.filter((item) => item && typeof item === "object" && /^[0-9a-f]{64}$/.test(readText(item.sha256)));
  if (typeof recoveryLocalArchivesNode !== "object" || recoveryLocalArchivesNode === null) return;
  recoveryLocalArchivesNode.hidden = list.length === 0;
  if (typeof recoveryLocalArchivesNode.replaceChildren !== "function" || typeof document?.createElement !== "function") {
    return;
  }
  recoveryLocalArchivesNode.replaceChildren();
  if (list.length === 0) return;
  const heading = document.createElement("div");
  heading.className = "recovery-local-archives-title";
  heading.textContent = say("system.saved_recovery_kits_on_this_home_computer");
  recoveryLocalArchivesNode.append(heading);
  for (const item of list) {
    const row = document.createElement("div");
    row.className = "recovery-local-archive-row";
    const info = document.createElement("div");
    info.className = "recovery-local-archive-info";
    const pathLine = document.createElement("div");
    pathLine.className = "recovery-local-archive-path";
    const summary = localArchiveSummaryText(item);
    pathLine.textContent = summary.pathText;
    const meta = document.createElement("div");
    meta.className = "pc2-card-sublabel recovery-local-archive-meta";
    meta.textContent = summary.metaText;
    info.append(pathLine, meta);
    const removeButton = document.createElement("button");
    removeButton.className = "pc2-btn pc2-btn-secondary";
    removeButton.type = "button";
    removeButton.dataset.removeLocalArchive = readText(item.sha256);
    removeButton.textContent = say("system.remove_from_home_computer");
    row.append(info, removeButton);
    recoveryLocalArchivesNode.append(row);
  }
}

function setRecoveryStatus(status) {
  if (recoverySaveLocalButton) recoverySaveLocalButton.hidden = status?.local_archive_export_available !== true;
  if (typeof renderLocalRecoveryArchives === "function") {
    renderLocalRecoveryArchives(status?.local_saved_archives);
  }
  if (status && typeof status === "object") {
    recoveryStatusSnapshot = status;
  }
  const unfinished = recoveryUnfinished(status);
  showRecoveryProfileSetup(unfinished);
  // What an import answered comes first: no later look says it again.
  if (status?.tell && !recoveryProfileRequired) {
    status.tell(false);
    setRecoveryButton(say("system.download_recovery_kit"), recoveryProfileStatus === "unavailable");
    return;
  }
  if (recoveryProfileStatus === "unavailable") {
    showRecoveryStatus(say("system.unavailable"), "error");
    showRecoveryNote(say("system.profile_setup_could_not_be_checked_refresh"), "error");
    setRecoveryButton(say("system.download_recovery_kit"), true);
    return;
  }
  const lost = status?.required_actions?.includes("recover_profile_from_kit");
  if (recoveryProfileRequired) {
    showRecoveryStatus(lost ? say("system.profile_is_missing") : say("system.finish_setup"), "muted");
    showRecoveryNote(lost ? say("system.your_profile_did_not_come_back_from_your")
      : say("system.if_you_have_a_recovery_kit_import_it_with_a"), "muted");
    setRecoveryButton(say("system.create_profile_and_save_kit"), false, { creates: true });
    return;
  }
  const attention = recoveryAttentionNote(status);
  if (unfinished) {
    showRecoveryStatus(say("system.not_finished"), "muted");
    const note = (lost ? say("system.recovery_is_not_finished_import_the_same_2") : say("system.recovery_is_not_finished_import_the_same_3"));
    showRecoveryNote(attention ? `${note} ${attention}` : note, "muted");
    setRecoveryButton(say("system.download_recovery_kit"), false);
    return;
  }
  const profileNeedsKit = status?.required_actions?.includes("download_recovery_kit_with_profile");
  const partLeftOut = status?.required_actions?.includes("download_complete_recovery_kit");
  if (profileNeedsKit || partLeftOut || status?.required_actions?.includes("download_recovery_kit_with_wallet_keys")) {
    // Nothing is wrong with the last kit: Home asks once, because an earlier Home did not note what is in it.
    const unlisted = !partLeftOut && !profileNeedsKit && status.required_actions.includes("name_wallet_keys_of_recovery_kit");
    showRecoveryStatus(unlisted ? say("system.save_a_new_kit") : profileNeedsKit && !partLeftOut ? say("system.profile_needs_backup")
      : say("system.kit_is_out_of_date"), "muted");
    const note = partLeftOut ? say("system.your_last_recovery_kit_was_saved_without_a")
      : profileNeedsKit ? say("system.save_a_new_kit_that_includes_your_profile")
      : unlisted ? say("system.save_a_new_recovery_kit_once_from_now_on_home")
      : say("system.save_a_new_kit_a_wallet_address_was_made_or");
    showRecoveryNote(attention ? `${note} ${attention}` : note, "muted");
    setRecoveryButton(say("system.save_complete_recovery_kit"), false);
    return;
  }
  if (attention) {
    showRecoveryStatus(say("system.needs_attention"), "muted");
    showRecoveryNote(attention, "muted");
    const exportReady = status.recovery_configured === true && status.recovery_download_available === true;
    setRecoveryButton(exportReady ? say("system.download_recovery_kit") : say("system.create_recovery_kit"), false);
    return;
  }
  const configured = status && status.recovery_configured === true;
  const downloadAvailable = status && status.recovery_download_available === true;
  const protectedRoot = status && status.protection_configured === true;
  if (configured && downloadAvailable) {
    showRecoveryStatus("", "success");
    const checked = status.root_encrypted === true ? `${RECOVERY_ROOT_CHECKED_SENTENCE} ` : "";
    showRecoveryNote(say("system.checked_saves_your_profile_home_recovery", { checked }), "muted");
    setRecoveryButton(say("system.download_recovery_kit"), false);
    return;
  }
  if (configured) {
    showRecoveryStatus(say("system.needs_download"), "muted");
    showRecoveryNote(say("system.create_a_fresh_recovery_kit_to_enable_future"), "muted");
    setRecoveryButton(say("system.create_recovery_kit"), false);
    return;
  }
  if (protectedRoot) {
    showRecoveryStatus(say("system.verify_kit"), "muted");
    showRecoveryNote(say("system.create_or_import_a_verified_recovery_kit"), "muted");
  } else {
    showRecoveryStatus(say("system.not_set"), "muted");
    showRecoveryNote(say("system.create_a_recovery_kit_before_you_keep_funds_2"), "muted");
  }
  setRecoveryButton(say("system.create_recovery_kit"), false);
}

async function onRecoveryDownload(options = {}) {
  const isActive = typeof options?.isActive === "function" ? options.isActive : () => true;
  if (!hasShellAccess() || recoveryProfileStatus === "unavailable" || !recoveryDownloadButton || recoveryDownloadButton.disabled || recoveryExportBusy) {
    return false;
  }
  const passwordProblem = recoveryPasswordProblem();
  if (passwordProblem) {
    showRecoveryNote(passwordProblem, "error");
    recoveryPasswordRepeat?.focus();
    return false;
  }
  if (recoveryImportBusy) {
    showRecoveryNote(say("system.home_is_still_busy_with_the_kit_you_chose"), "muted");
    return false;
  }
  clearRecoveryPending();
  recoveryExportBusy = true;
  // Its buttons do nothing until this is done, so the question waits.
  if (recoverySavingNode) recoverySavingNode.hidden = true;
  // The person agrees to what the button that they pressed says, and to nothing else. "Save again"
  // names neither a Profile nor a part to leave out. Home's own setup starts a save too, and it
  // always asks for the whole kit.
  const setup = typeof options?.isActive === "function";
  const agreed = setup || options?.again ? {} : setRecoveryButton.agreed || {};
  const leaveOut = agreed.leavesOut || [];
  const newProfile = setup ? recoveryProfileRequired : agreed.creates === true;
  setRecoveryButton(recoveryDownloadButton?.textContent, true, setRecoveryButton.agreed);
  if (recoveryProfileName) recoveryProfileName.readOnly = true;
  showRecoveryStatus(say("system.preparing"), "muted");
  showRecoveryNote("", "muted");
  try {
    const status = await fetchJson("/api/auth/recovery/status?include_local_archive=true", {
      headers: shellHeaders(),
    });
    if (!isActive()) return false;
    // It may say something else by now, and an unfinished recovery is no first setup.
    if (recoveryProfileRequired !== newProfile || newProfile && recoveryUnfinished(status)) {
      setRecoveryStatus(status);
      return false;
    }
    const saveToHome = options?.saveToHome === true;
    if (saveToHome && status.local_archive_export_available !== true) setRecoveryStatus(status);
    const bundle = await exportFullRecoveryBundle(status, isActive, saveToHome, leaveOut);
    if (!isActive()) return false;
    if (saveToHome) {
      if (bundle?.schema !== LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA || !recoveryKitKind(bundle)
        || bundle.filename !== `${bundle.sha256}.json` || bundle.principal_id !== status.principal_id
        || bundle.localhost_root !== status.localhost_root) throw new Error(say.english("system.home_could_not_confirm_the_saved_archive"));
      clearRecoveryPassword();
      await refreshSystemSummary().catch(() => {});
      if (bundle.has_profile) {
        renderRecoveryProfileSetup({ profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" } });
      }
      const freshStatus = await freshRecoveryStatus();
      if (!isActive()) return true;
      setRecoveryStatus(freshStatus || status);
      const protectionNote = bundle.kind === "bundle"
        ? ` ${say("system.this_saved_file_is_plain_text_not_encrypted", { sha256: bundle.sha256 })}`
        : ` ${say("system.after_copying_it_offline_choose_remove_from", { sha256: bundle.sha256 })}`;
      const missing = leaveOut.length > 0 ? ` ${say("system.it_does_not_have_your_recovery_parts_in_words", { recoveryPartsInWords: recoveryPartsInWords(leaveOut) })}` : "";
      showRecoveryNote(`${say("system.copy_recovery_kit_transfer_filename_from_this", { filename: bundle.filename, protectionNote })} <path> ${say("system.with_the_archives_path_choose_the_new", { missing })}`, missing ? "muted" : "success");
      notifyHomeSummaryChanged();
      return true;
    }
    if (bundle?.schema === LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA) throw new Error(say.english("system.home_returned_a_reference_instead_of_the"));
    const fileName = downloadRecoveryKit(bundle);
    const peopleIdentity = bundle?.included?.people_identity === true;
    // A page never learns if the browser kept the file, so it asks. The
    // password stays until then: "Save again" needs it.
    const without = bundle?.included?.left_out ? recoveryPartsInWords(bundle.included.left_out) : "";
    const keep = without ? ` ${say("system.it_does_not_have_your_without_keep_the_kits", { without })}`
      : recoveryUnfinished(status)
        ? ` ${say("system.recovery_is_not_finished_keep_the_kit_you")}` : "";
    askForRecoveryKitFile({ id: readText(bundle?.bundle_id), fileName, peopleIdentity, without, keep });
    showRecoveryStatus(say("system.not_saved_yet_2"), "muted");
    await refreshSystemSummary().catch(() => {});
    if (peopleIdentity) {
      renderRecoveryProfileSetup({ profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" } });
    }
    setRecoveryButton(say("system.download_recovery_kit"), false);
    notifyHomeSummaryChanged();
    return true;
  } catch (error) {
    const unread = /Home cannot read your (.+) now, so this Recovery Kit would not have them\./.exec(String(error?.message || ""));
    if (unread) {
      const parts = recoveryPartsNamed(unread[1]);
      const words = recoveryPartsInWords(parts);
      showRecoveryStatus(say("system.not_saved_yet_2"), "muted");
      showRecoveryNote(say("system.home_cannot_read_your_words_now_so_a_recovery", { words }), "muted");
      setRecoveryButton(newProfile ? say("system.create_profile_and_save_kit_without_words", { words }) : say("system.save_kit_without_words", { words }),
        false, { leavesOut: parts, creates: newProfile });
      return false;
    }
    const cancelled = error?.name === "NotAllowedError" || error?.name === "AbortError";
    // The kit of before is still what Home says about it, or what it said when
    // it does not answer now. The note is this try's.
    const known = recoveryStatusSnapshot;
    if (await refreshRecoveryStatus() === null) {
      if (known) setRecoveryStatus(known);
      else showRecoveryStatus(say("system.error"), "error");
    }
    if (cancelled) showRecoveryNote(recoveryRefusal(error) || say("system.recovery_kit_save_was_cancelled"), "muted");
    else showRecoveryNote(recoveryKitTooLarge(error, options?.saveToHome === true) || recoveryRefusal(error), "error");
    return false;
  } finally {
    recoveryExportBusy = false;
    if (recoverySavingNode) recoverySavingNode.hidden = !recoveryKitGiven;
    if (recoveryProfileName) recoveryProfileName.readOnly = false;
    setRecoveryButton(recoveryDownloadButton?.textContent, recoveryProfileStatus === "unavailable", setRecoveryButton.agreed);
  }
}

// What Home says now, with the kits that stay on this computer, or null.
function freshRecoveryStatus() {
  return fetchJson("/api/auth/recovery/status?include_local_archive=true", {
    headers: shellHeaders(),
  }).catch(() => null);
}

// What to do with a kit that does not fit, or "" for any other refusal.
function recoveryKitTooLarge(error, saveToHome) {
  if (!`${error?.detail || ""} ${error?.message || ""}`.includes(say.english("system.recovery_kit_exceeds_the_available_file_size"))) return "";
  if (saveToHome) return say("system.home_needs_more_available_memory_to_save_this");
  return recoverySaveLocalButton?.hidden === false
    ? say("system.this_kit_is_too_large_to_download_here_choose", { button: readText(recoverySaveLocalButton.textContent) || say("system.save_kit_on_home_computer") })
    : say("system.this_kit_is_too_large_to_download_here_ask");
}

function askForRecoveryKitFile(kit) {
  recoveryKitGiven = kit;
  if (recoverySavingNode) recoverySavingNode.hidden = !kit || recoveryExportBusy;
  if (recoverySavingTextNode) {
    recoverySavingTextNode.textContent = kit
      ? say("system.home_asked_your_browser_to_save_file_name_do", { fileName: kit.fileName })
      : "";
  }
}

async function onRecoveryKitSaved() {
  const kit = recoveryKitGiven;
  if (!kit || recoveryExportBusy || !hasShellAccess()) {
    return;
  }
  recoveryHaveFileButton.disabled = true;
  try {
    await fetchJson("/api/auth/recovery/kit-saved", {
      method: "POST",
      headers: shellHeaders({ "content-type": "application/json" }),
      body: JSON.stringify({ schema: "elastos.full-recovery-bundle.saved.request/v1", bundle_id: kit.id }),
    });
    if (recoveryKitGiven !== kit) return;
    askForRecoveryKitFile(null);
    clearRecoveryPassword();
    await refreshSystemSummary().catch(() => {});
    const status = await freshRecoveryStatus();
    if (recoveryKitGiven) return;
    if (status) setRecoveryStatus(status);
    // A key that was made after this file, perhaps in another window, is not in it.
    if (!kit.keep && (status?.creator_kit_coverage?.status === "outdated"
      || status?.required_actions?.some((action) => /^download_.*recovery_kit/.test(action)))) {
      showRecoveryNote(say("system.recovery_kit_saved_as_file_name_keep_it_text", { fileName: kit.fileName, textContent: readText(recoveryNoteNode?.textContent) }), "muted");
    } else {
      showRecoveryStatus(kit.without ? say("system.kit_is_out_of_date") : "", kit.without ? "muted" : "success");
      showRecoveryNote(
        (kit.peopleIdentity ? say("system.recovery_kit_saved_as_file_name_store_it", { fileName: kit.fileName, keep: kit.keep }) : say("system.recovery_kit_saved_as_file_name_store_it_2", { fileName: kit.fileName, keep: kit.keep })),
        kit.keep ? "muted" : "success"
      );
    }
    notifyHomeSummaryChanged();
  } catch (error) {
    showRecoveryNote(error?.status === 409
      ? say("system.home_does_not_know_this_recovery_kit_file_any")
      : say("system.home_could_not_note_that_you_have_the_file"), "error");
  } finally {
    recoveryHaveFileButton.disabled = false;
  }
}

// Parts of a kit that Home may not be able to read: the name in Home's answer, and the one for a person.
const RECOVERY_PARTS = [["wallet_keys", say.english("system.wallet_keys"), say("system.wallet_keys")],
  ["contacts", "contacts", say("system.contacts_of_a_kit")]];

function recoveryPartsInWords(parts) {
  return RECOVERY_PARTS.filter(([part]) => parts.includes(part)).map(([, , words]) => words)
    .reduce((words, at) => words ? say("system.words_and_at", { words, at }) : at, "");
}

function recoveryPartsNamed(words) {
  const named = words.split(" and ");
  return RECOVERY_PARTS.filter(([, name]) => named.includes(name)).map(([part]) => part);
}

async function onRemoveLocalArchive(sha256) {
  if (!hasShellAccess() || !/^[0-9a-f]{64}$/.test(readText(sha256)) || recoveryExportBusy) {
    return false;
  }
  recoveryExportBusy = true;
  setRecoveryButton(recoveryDownloadButton?.textContent, true, setRecoveryButton.agreed);
  try {
    const stepUpToken = await requestPasskeyStepUp(
      "auth.full-recovery-bundle.local-remove",
      { sha256 },
    );
    await fetchJson("/api/auth/recovery/local-archives/remove", {
      method: "POST",
      headers: shellHeaders({ "content-type": "application/json" }),
      body: JSON.stringify({ sha256, step_up_token: stepUpToken }),
    });
    const freshStatus = await freshRecoveryStatus();
    if (freshStatus) {
      setRecoveryStatus(freshStatus);
    } else {
      const known = recoveryStatusSnapshot?.local_saved_archives || [];
      renderLocalRecoveryArchives(known.filter((item) => item?.sha256 !== sha256));
      setRecoveryButton(say("system.download_recovery_kit"), false);
    }
    showRecoveryNote(say("system.saved_recovery_kit_removed_from_this_home"), "success");
    notifyHomeSummaryChanged();
    return true;
  } catch (error) {
    const cancelled = error?.name === "NotAllowedError" || error?.name === "AbortError"
      || /cancelled|canceled|not allowed/i.test(readText(error?.message));
    if (cancelled) {
      if (recoveryStatusSnapshot) setRecoveryStatus(recoveryStatusSnapshot);
      showRecoveryNote(say("system.removing_saved_recovery_kit_was_cancelled"), "muted");
    } else {
      showRecoveryNote(publicSystemError(error, say("system.could_not_remove_saved_recovery_kit")), "error");
    }
    return false;
  } finally {
    recoveryExportBusy = false;
    setRecoveryButton(recoveryDownloadButton?.textContent, recoveryProfileStatus === "unavailable", setRecoveryButton.agreed);
  }
}

async function onRecoveryImport(event) {
  if (!hasShellAccess()) {
    return;
  }
  if (recoveryImportBusy || recoveryExportBusy) {
    // The passkey answers for the first kit.
    if (recoveryImportInput) recoveryImportInput.value = "";
    showRecoveryNote(say("system.home_is_still_busy_with_the_first_kit_confirm"), "muted");
    return;
  }
  clearRecoveryPending();
  const file = event && event.target && event.target.files && event.target.files[0];
  if (!file) {
    return;
  }
  showRecoveryStatus(say("system.importing"), "muted");
  showRecoveryNote("", "muted");
  const turn = recoveryImportBusy = {};
  try {
    const imported = await readRecoveryKitFile(file);
    // Asked before the passkey is: its yes counts for one try.
    if (recoveryKitKind(imported) === "package" && !recoveryDownloadPassword()) {
      recoveryPasswordInput?.focus();
      throw new Error(say.english("system.enter_the_recovery_kit_password_then_choose"));
    }
    const status = await lookBeforeRecovery("/api/auth/recovery/status");
    const plan = recoveryImportPlan(status, imported, { allowReassign: false });
    if (plan.reassign) {
      // An admin can change this role while System is open.
      setAccessPolicy((await lookBeforeRecovery("/api/apps/system/summary")).access);
      if (currentAccess.role === "guest") throw new Error(RECOVERY_NEEDS_ADMIN);
      pendingRecoveryImport = { imported };
      showRecoveryStatus(say("system.review"), "muted");
      showRecoveryPending(plan, status.agents_built === true);
      return;
    }
    pendingRecoveryImport = { imported };
    await submitRecoveryImport(plan.request);
  } catch (error) {
    showRecoveryStatus(say("system.import_failed"), "error");
    showRecoveryNote(recoveryRefusal(error), "error");
  } finally {
    if (recoveryImportBusy === turn) recoveryImportBusy = false;
    if (recoveryImportInput) {
      recoveryImportInput.value = "";
    }
  }
}

let recoveryImportBusy = false;
let recoveryLook = null;

/** What Home says before a kit is sent. Cancel or a silent Home ends it. */
async function lookBeforeRecovery(url) {
  const look = recoveryLook = new AbortController();
  const limit = setTimeout(() => look.abort(), 15_000);
  try {
    return await fetchJson(url, { headers: shellHeaders(), signal: look.signal });
  } catch (error) {
    throw look.signal.aborted ? new Error(say.english("system.home_did_not_answer_so_nothing_was_changed")) : error;
  } finally {
    clearTimeout(limit);
  }
}

// The question and its buttons go. The rest is about this Home again.
function onRecoveryCancel() {
  // Not while Home asks for the passkey or works with the kit.
  if (recoveryCancelButton?.disabled) return;
  const unfinished = pendingRecoveryImport?.unfinished;
  clearRecoveryPending();
  showRecoveryStatus("", "muted");
  if (recoveryStatusSnapshot) setRecoveryStatus(recoveryStatusSnapshot);
  // What Home's status does not know of is said here: also contacts that are missing while Wallet waits.
  const actions = recoveryStatusSnapshot?.required_actions || [];
  if (unfinished && (recoveryProfileStatus === "unavailable" || !actions.includes("finish_recovery_import")
    || unfinished.people_identity_restore?.status === "incomplete" && !actions.includes("recover_profile_from_kit"))) {
    showRecoveryStatus(say("system.not_finished"), "muted");
    showRecoveryNote(recoveryImportIncompleteMessage(unfinished, true), "muted");
  }
}

async function onRecoveryAttach() {
  if (!hasShellAccess() || !pendingRecoveryImport || recoveryImportBusy) {
    return;
  }
  if (recoveryKitKind(pendingRecoveryImport.imported) === "package" && !recoveryDownloadPassword()) {
    recoveryPasswordInput?.focus();
    showRecoveryNote(say("system.enter_the_recovery_kit_password_then_go_on"), "error");
    return;
  }
  if (recoveryAttachButton) {
    recoveryAttachButton.disabled = true;
  }
  const asked = pendingRecoveryImport;
  showRecoveryStatus(say("system.attaching"), "muted");
  showRecoveryNote("", "muted");
  const turn = recoveryImportBusy = {};
  try {
    const status = await lookBeforeRecovery("/api/auth/recovery/status");
    if (pendingRecoveryImport !== asked) return;
    // From here on Home's passkey question is the place to say no.
    if (recoveryCancelButton) recoveryCancelButton.disabled = true;
    const plan = recoveryImportPlan(status, asked.imported, { allowReassign: true });
    await submitRecoveryImport(plan.request, asked.terminalRetryToken);
  } catch (error) {
    if (pendingRecoveryImport !== asked) return;
    showRecoveryStatus(say("system.attach_failed"), "error");
    showRecoveryNote(recoveryRefusal(error), "error");
    if (recoveryAttachButton) {
      recoveryAttachButton.disabled = false;
    }
  } finally {
    if (recoveryImportBusy === turn) recoveryImportBusy = false;
    if (recoveryCancelButton) recoveryCancelButton.disabled = false;
  }
}

// The passkey may open another account now, and System goes on as that one.
async function afterRecoveredAccount(response) {
  if (readText(response.system_token)) {
    apiHomeToken = readText(response.system_token);
  } else if (readText(response.home_token)) {
    apiHomeToken = readText(response.home_token);
  }
  const status = await refreshRecoveryStatus();
  await refreshSystemSummary();
  await refreshAccountList();
  notifyHomeSummaryChanged();
  return status;
}

async function submitRecoveryImport(body, terminalRetryToken = "") {
  const headers = shellHeaders({ "content-type": "application/json" });
  if (readText(terminalRetryToken)) {
    headers["x-elastos-recovery-terminal"] = readText(terminalRetryToken);
  }
  const approvalRequest = {
    schema: body.schema,
    principal_id: body.principal_id,
    localhost_root: body.localhost_root,
    bundle: body.bundle ?? null,
    package: body.package ?? null,
    password: body.password ?? null,
    reassign_to_current_principal: body.reassign_to_current_principal === true,
    did_recovery_proof: body.did_recovery_proof ?? null,
  };
  const importBody = JSON.stringify(approvalRequest);
  const stepUpToken = await requestFullRecoveryImportApproval(
    await fullRecoveryImportApprovalIntent(importBody),
  );
  headers["x-elastos-step-up-token"] = stepUpToken;
  const response = await fetchJson("/api/auth/recovery/full-import", {
    method: "POST",
    headers,
    body: importBody,
  });
  if (readText(response.system_token)) {
    apiHomeToken = readText(response.system_token);
  } else if (readText(response.home_token)) {
    apiHomeToken = readText(response.home_token);
  }
  notifyHomeSummaryChanged();
  const complete = recoveryImportIsComplete(response);
  const spent = !complete && recoveryKitIsSpent(response);
  const tell = (agentsBuilt) => {
    const cancelled = !complete && !spent && pendingRecoveryImport?.unfinished !== response;
    const left = readText(response.left_in_kit);
    const tone = complete && !left ? "success" : "muted";
    showRecoveryStatus(cancelled ? say("system.not_finished") : (!complete || left) && say("system.account_recovered"), tone);
    showRecoveryNote(!complete ? recoveryImportIncompleteMessage(response, cancelled)
      : `${response.status === "reassigned" ? `${say("system.recovered_root_attached")} ` : ""}${recoveryImportSuccessMessage(response, agentsBuilt)}`, tone);
  };
  if (complete) clearRecoveryPassword();
  // Until Home is read again only this is known, and the kits of the same account.
  const { local_saved_archives, local_archive_export_available } = recoveryStatusSnapshot || {};
  const known = recoveryStatusSnapshot = { local_saved_archives: response.status === "reassigned" ? [] : local_saved_archives, local_archive_export_available,
    tell, ...(complete || spent ? {} : { required_actions: ["finish_recovery_import"] }) };
  if (complete || spent) clearRecoveryPending();
  else showWalletRestorePending(response);
  renderLocalRecoveryArchives(known.local_saved_archives);
  // Home's next summary says if a Profile is here now.
  recoveryProfileStatus = "";
  setRecoveryStatus(known);
  tell(false);
  // The kit is in. Cancel, the next kit and a silent Home end this look, and what is said of the kit stays.
  recoveryImportBusy = false;
  const look = recoveryLook = new AbortController();
  if (recoveryCancelButton) recoveryCancelButton.disabled = false;
  const limit = setTimeout(() => look.abort(), 15_000);
  const status = await Promise.race([
    new Promise((done) => look.signal.addEventListener("abort", () => done(null))),
    (async () => {
      refreshAccountList().catch(() => {});
      // The status comes last: it needs to know whether a Profile is here.
      await systemSummaryInFlight?.catch(() => {});
      await refreshSystemSummary().catch(() => {});
      const status = await freshRecoveryStatus();
      // Only the list of kits is still open.
      if (look.signal.aborted && recoveryStatusSnapshot === known && status) {
        renderLocalRecoveryArchives(known.local_saved_archives = status.local_saved_archives);
      }
      return status;
    })(),
  ]);
  clearTimeout(limit);
  if (recoveryAttachButton) recoveryAttachButton.disabled = false;
  if (look.signal.aborted) return response;
  setRecoveryStatus(status || recoveryStatusSnapshot);
  tell(status?.agents_built === true);
  return response;
}

async function fullRecoveryImportApprovalIntent(body) {
  const subtle = globalThis.crypto?.subtle;
  if (!subtle) throw new Error(say.english("system.this_browser_cannot_verify_the_recovery_kit"));
  const bytes = new TextEncoder().encode(body);
  const digest = await subtle.digest("SHA-256", bytes);
  const requestSha256 = [...new Uint8Array(digest)]
    .map((byte) => byte.toString(16).padStart(2, "0"))
    .join("");
  return {
    schema: "elastos.full-recovery-bundle.import.step-up-intent/v1",
    request_sha256: `sha256:${requestSha256}`,
  };
}

function requestFullRecoveryImportApproval(request) {
  return requestPasskeyStepUp("auth.full-recovery-bundle.import", request);
}

function recoveryImportPlan(status, imported, options = {}) {
  const principalId = readText(status && status.principal_id);
  const localhostRoot = readText(status && status.localhost_root);
  const kind = recoveryKitKind(imported);
  const kitPrincipal = readText(imported && imported.principal_id);
  const kitRoot = readText(imported && imported.localhost_root);
  const reassign = kitPrincipal !== principalId || kitRoot !== localhostRoot;
  const allowReassign = options.allowReassign === true;
  if (kind === "bundle") {
    return {
      request: fullRecoveryImportRequest(principalId, localhostRoot, imported, null, reassign, allowReassign),
      reassign,
      kitPrincipal,
      kitRoot,
    };
  }
  if (kind === "package") {
    return {
      request: fullRecoveryImportRequest(principalId, localhostRoot, null, imported, reassign, allowReassign),
      reassign,
      kitPrincipal,
      kitRoot,
    };
  }
  throw new Error(say.english("system.unsupported_recovery_kit_file"));
}

async function exportFullRecoveryBundle(status, isActive = () => true, saveToHome = false, leaveOut = []) {
  if (recoveryProfileStatus === "unavailable") {
    throw new Error(say.english("system.profile_setup_could_not_be_checked_refresh"));
  }
  if (saveToHome && status.local_archive_export_available !== true) {
    throw new Error(say.english("system.saving_on_the_home_computer_is_unavailable"));
  }
  const downloadPassword = recoveryDownloadPassword();
  const intent = {
    principal_id: readText(status.principal_id),
    localhost_root: readText(status.localhost_root),
    label: say("system.recovery_kit"),
    download_password: downloadPassword || null,
    ...(saveToHome ? { save_to_home: true } : {}),
  };
  if (recoveryProfileRequired) {
    const name = recoveryProfileName?.value.trim() || "";
    if (!name) {
      recoveryProfileName?.focus();
      throw new Error(say.english("system.enter_a_profile_name"));
    }
    intent.profile_display_name = name;
  }
  if (leaveOut.length > 0) intent.leave_out = leaveOut;
  const stepUpToken = await requestPasskeyStepUp(
    "auth.full-recovery-bundle.export",
    intent,
  );
  if (!isActive()) throw new Error(say.english("system.recovery_kit_save_was_cancelled"));
  return fetchJson("/api/auth/recovery/full-export", {
    method: "POST",
    headers: shellHeaders({ "content-type": "application/json" }),
    body: JSON.stringify({
      schema: "elastos.full-recovery-bundle.export.request/v1",
      principal_id: intent.principal_id,
      localhost_root: intent.localhost_root,
      label: intent.label,
      step_up_token: stepUpToken,
      ...(intent.profile_display_name ? { profile_display_name: intent.profile_display_name } : {}),
      ...(downloadPassword ? { download_password: downloadPassword } : {}),
      ...(leaveOut.length > 0 ? { leave_out: leaveOut } : {}),
      ...(saveToHome ? { save_to_home: true } : {}),
    }),
  });
}

function fullRecoveryImportRequest(principalId, localhostRoot, bundle, recoveryPackage, reassign, allowReassign) {
  const request = {
    schema: "elastos.full-recovery-bundle.import.request/v1",
    principal_id: principalId,
    localhost_root: localhostRoot,
    reassign_to_current_principal: Boolean(reassign && allowReassign),
  };
  if (bundle) {
    request.bundle = bundle;
  }
  if (recoveryPackage) {
    request.package = recoveryPackage;
    const password = recoveryDownloadPassword();
    if (password) {
      request.password = password;
    }
  }
  return request;
}

const AGENTS_STAY_ON_THIS_HOME = say("system.agents_and_their_data_stay_on_the_home_where");

const RECOVERY_NEEDS_ADMIN = say("system.only_an_admin_of_this_home_can_bring_another");

function recoveryRefusal(error) {
  // Home makes its key with the passphrase. Before that it has none to give.
  if (error?.detail === "home_locked") {
    return say("system.set_a_home_passphrase_first_choose_home_keys");
  }
  const message = String((error && error.message) || error || "");
  if (/admin passkey required for full recovery bundle/.test(message)) return RECOVERY_NEEDS_ADMIN;
  if (/invalid full recovery bundle password/.test(message)) return say("system.this_password_does_not_open_the_recovery_kit");
  const patterns = [
    // Names a file, and a file can have any name.
    /(Home could not prepare your Recovery Kit: [^]+)$/,
    /(\d+ agent on this Home would stop opening, so nothing was changed\. Use this Recovery Kit on another Home instead\.|\d+ agents on this Home would stop opening, so nothing was changed\. Use this Recovery Kit on another Home instead\.)/,
    /(\d+ agent on this Home uses a key this Home can't put in a Recovery Kit yet, so nothing was changed\.|\d+ agents on this Home use a key this Home can't put in a Recovery Kit yet, so nothing was changed\.)/,
    /(\d+ agents? on this Home would belong to nobody\. This recovery changes the owner id (?:its record names|their records name)\.)/,
    /(This Home has an agents file this build cannot read, so a root-key change is refused\.)/,
    /(This Home cannot open the key that wraps an agent's data, so a root-key change is refused\.)/,
    /(This passkey no longer names the account this recovery started with, so the recovery is refused\.)/,
    /(A later version of Home made this Recovery Kit, and this version cannot check its keys safely\. Update Home first\.)/,
    /(Save this account's Recovery Kit first\. Without it you cannot come back to its files and Wallet\.)/,
    /(The agents lock changed while this Home was taking it, so the write is refused\.)/,
    /(agents are unavailable: (?:agent file path is not a regular file|agent file mode is wider than 0600|agent file cannot be read|agent file does not parse|agent file holds a field or value this Runtime does not write|agent file schema is unknown|agent file sequence is invalid|agent record version is unknown|agent file holds a record that is not an agent|agent record carries a role an agent never has|agent id is repeated|agent root is repeated|agent id, root or binding is held by a record in the sign-in file|agent storage protection is invalid|agent file custody is unsupported on Windows|agent kind binding mismatch|agent admission kind invalid|agent admission id invalid|agent admission subject mismatch|agent admission root mismatch|agent admission owner missing|agent admission request id missing|agent admission package name missing|agent admission package cid missing|agent admission binding id mismatch))/,
  ];
  for (const pattern of patterns) {
    const found = message.match(pattern);
    if (found) {
      return found[1];
    }
  }
  return message;
}

function recoveryImportSuccessMessage(response, agentsBuilt) {
  // Of the kit's accounts, also those that were here before.
  const count = Number(response?.wallet_restore?.imported_count || 0);
  const parts = [];
  if (count > 0) {
    parts.push(say("system.all_count_built_in_wallet_accounts_of_the_kit", { count }));
  }
  const people = response && response.people_identity_restore;
  if (people && readText(people.status) === "restored") {
    // Why something stayed, in Home's words; without them what stayed and what came.
    const why = readText(people.reason);
    if (why) parts.push(why);
    const contactsRestored = people.contact_store_restored && !people.contact_store_kept;
    if (!why && (people.profile_kept || people.contact_store_kept)) {
      parts.push(people.profile_kept && people.contact_store_kept ? say("system.kept_the_profile_and_contacts_already_on_this")
        : people.profile_kept ? say("system.kept_the_profile_already_on_this_home") : say("system.kept_the_contacts_already_on_this_home"));
    }
    if (!why && (!people.profile_kept || contactsRestored)) {
      parts.push(!people.profile_kept && contactsRestored ? say("system.restored_your_profile_and_contacts")
        : contactsRestored ? say("system.restored_your_contacts") : say("system.restored_your_profile"));
    }
    if (people.rebound_device === true) {
      parts.push(say("system.this_home_is_now_authorized_for_your_profile"));
    }
  }
  // Home's own words for a kit of a newer version: then this import is not all of it.
  const lead = readText(response && response.left_in_kit) || say("system.recovery_kit_imported");
  if (agentsBuilt) parts.push(AGENTS_STAY_ON_THIS_HOME);
  return [lead, ...parts].join(" ");
}

function recoveryImportIsComplete(response) {
  const people = response && response.people_identity_restore;
  return readText(response && response.schema) === "elastos.full-recovery-bundle.import.response/v2"
    && readText(response && response.wallet_restore && response.wallet_restore.status) === "complete"
    && readText(response && response.runtime_audit && response.runtime_audit.status) === "complete"
    && (!people || readText(people.status) !== "incomplete");
}

// What is not back yet, and what this version could not take from the kit.
// After Cancel its button is gone.
function recoveryImportIncompleteMessage(response, cancelled) {
  const later = cancelled ? say("system.to_go_on_later_import_the_same_recovery_kit") : "";
  return [recoveryImportMissing(response, later), readText(response && response.left_in_kit)].filter(Boolean).join(" ");
}

// The kit's own Profile or contacts are of no use here, so the same kit again changes nothing.
function recoveryPeopleRefused(response) {
  const reason = readText(response?.people_identity_restore?.reason);
  return readText(response?.people_identity_restore?.status) === "incomplete"
    && /^the (Profile|contacts) in this Recovery Kit cannot be used/.test(reason) ? reason : "";
}

// Everything else is back, so there is nothing left to do with this kit.
function recoveryKitIsSpent(response) {
  return Boolean(recoveryPeopleRefused(response)) && response.wallet_restore?.status === "complete" && response.runtime_audit?.status === "complete";
}

function recoveryImportMissing(response, later) {
  const walletComplete = readText(
    response && response.wallet_restore && response.wallet_restore.status,
  ) === "complete";
  const auditComplete = readText(
    response && response.runtime_audit && response.runtime_audit.status,
  ) === "complete";
  const people = response && response.people_identity_restore;
  const refused = recoveryPeopleRefused(response);
  let lacks = "";
  if (people && readText(people.status) === "incomplete") {
    const detail = readText(people.reason);
    lacks = (refused ? say("system.your_account_was_recovered_but_refused_keep", { refused }) : say("system.your_account_was_recovered_but_your_profile_2", { value: detail ? ` (${detail})` : "" }));
  }
  if (lacks && walletComplete) {
    // The same kit brings nothing more when Home refused what it holds.
    if (auditComplete) return refused || !later ? lacks : `${lacks} ${later}`;
    return later ? `${lacks} ${say("system.this_homes_recovery_record_did_not_save")} ${later}`
      : say("system.lacks_this_homes_recovery_record_did_not_save", { lacks });
  }
  if (walletComplete && !auditComplete) {
    const only = readText(response.left_in_kit) ? say("system.this") : say("system.only_this");
    return later ? say("system.your_account_and_wallet_were_recovered_only", { only, later })
      : say("system.your_account_and_wallet_were_recovered_only_2", { only });
  }
  const expected = Number(response && response.wallet_restore && response.wallet_restore.expected_count
    ? response.wallet_restore.expected_count
    : 0);
  const here = Number(response?.wallet_restore?.imported_count || 0);
  const back = lacks ? say("system.lacks_wallet_is_not_finished_either", { lacks })
    : response?.wallet_restore?.count_unknown === true
    ? say("system.your_account_was_recovered_home_could_not_see", { expected })
    : here > 0 ? say("system.your_account_was_recovered_of_its_expected", { here, expected })
      : say("system.your_account_was_recovered_but_none_of_its_2", { expected });
  const reason = readText(response && response.wallet_restore && response.wallet_restore.reason_code);
  const reasonText = reason === "wallet_provider_unavailable"
    ? say("system.wallet_did_not_respond")
    : reason === "wallet_provider_invalid_response"
      ? say("system.wallet_gave_no_usable_answer")
      : reason === "wallet_locked"
        ? say("system.wallet_is_closed_open_home_keys_to_see_why")
      : reason === "wallet_authority_invalid"
        ? say("system.wallet_could_not_check_that_the_new_passkey")
        : here > 0 ? say("system.wallet_did_not_take_the_others")
          : say("system.wallet_did_not_take_the_keys");
  const auditText = auditComplete ? "" : ` ${say("system.this_homes_recovery_record_did_not_save")}`;
  return later ? `${back} ${reasonText}${auditText} ${later}` : say("system.back_reason_text_audit_text_choose_retry", { back, reasonText, auditText });
}

function recoveryDownloadPassword() {
  return readText(recoveryPasswordInput && recoveryPasswordInput.value);
}

// Nobody can check this password later, so a kit is made only when it was
// typed twice, and exactly as recovery will ask for it.
function recoveryPasswordProblem() {
  const typed = recoveryPasswordInput?.value || "";
  // Home takes the same letters as one password, however a keyboard writes them.
  if (typed.normalize("NFC") !== (recoveryPasswordRepeat?.value || "").normalize("NFC")) {
    return say("system.the_two_passwords_are_not_the_same_so_no_kit");
  }
  return typed === recoveryDownloadPassword() ? "" : say("system.no_kit_was_made_the_password_cannot_begin_or");
}

function clearRecoveryPassword() {
  for (const field of [recoveryPasswordInput, recoveryPasswordRepeat]) {
    if (field) field.value = "";
  }
}

// The whole principal goes into the file name (no ellipsis), with characters
// some file systems refuse replaced; the name is returned so System shows it.
function recoveryKitFileName(kit) {
  const principal = readText(kit && kit.principal_id)
    .replace(/[^A-Za-z0-9._-]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 128) || "principal";
  return `elastos-recovery-${principal}.json`;
}

function downloadRecoveryKit(kit) {
  return downloadJsonFile(recoveryKitFileName(kit), JSON.stringify(kit, null, 2));
}

function downloadJsonFile(fileName, text) {
  const blob = new Blob([text], { type: "application/json" });
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = fileName;
  document.body.append(anchor);
  anchor.click();
  anchor.remove();
  URL.revokeObjectURL(url);
  return fileName;
}

// `agreed` is what the buttons say apart from the words of any language: `leavesOut`, the parts that the
// kit will not have, and `creates`, a new Profile. It goes with the buttons.
function setRecoveryButton(label, disabled, agreed = {}) {
  if (recoveryDownloadButton) {
    setRecoveryButton.agreed = agreed;
    recoveryDownloadButton.textContent = readText(label) || say("system.download_recovery_kit");
    recoveryDownloadButton.disabled = disabled || recoveryExportBusy || !hasShellAccess();
    if (recoverySaveLocalButton) {
      const parts = agreed.leavesOut || [];
      const value = parts.length ? ` ${say("system.without_words", { words: recoveryPartsInWords(parts) })}` : "";
      recoverySaveLocalButton.textContent = agreed.creates
        ? say("system.create_profile_and_save_kit_on_home_computer", { value }) : say("system.save_kit_on_home_computer_value", { value });
      recoverySaveLocalButton.disabled = recoveryDownloadButton.disabled;
    }
  }
}

function showRecoveryPending(plan, agentsBuilt) {
  if (!recoveryPendingNode || !recoveryPendingTextNode) {
    return;
  }
  const root = shortText(readText(plan && plan.kitRoot), 14) || say("system.this_root");
  const stay = agentsBuilt ? ` ${AGENTS_STAY_ON_THIS_HOME}` : "";
  recoveryPendingTextNode.textContent = say("system.this_kit_belongs_to_another_home_account_root", { root, stay });
  recoveryPendingNode.hidden = false;
  showRecoveryNote("", "muted");
  if (recoveryAttachButton) {
    recoveryAttachButton.textContent = say("system.recover_account");
    recoveryAttachButton.disabled = !hasShellAccess();
  }
}

function showWalletRestorePending(response) {
  if (!recoveryPendingNode || !recoveryPendingTextNode) {
    return;
  }
  recoveryPendingTextNode.textContent = recoveryImportIncompleteMessage(response);
  recoveryPendingNode.hidden = false;
  if (pendingRecoveryImport) {
    pendingRecoveryImport.unfinished = response;
    pendingRecoveryImport.terminalRetryToken = readText(
      response && response.runtime_audit && response.runtime_audit.retry_token,
    );
  }
  if (recoveryAttachButton) {
    recoveryAttachButton.textContent = say("system.retry_recovery_completion");
    recoveryAttachButton.disabled = recoveryImportBusy || !hasShellAccess();
  }
}

function clearRecoveryPending() {
  pendingRecoveryImport = null;
  recoveryLook?.abort();
  if (recoveryPendingNode) {
    recoveryPendingNode.hidden = true;
  }
  if (recoveryPendingTextNode) {
    recoveryPendingTextNode.textContent = "";
  }
  if (recoveryAttachButton) {
    recoveryAttachButton.textContent = say("system.recover_account");
    recoveryAttachButton.disabled = false;
  }
}

function showRecoveryStatus(message, tone) {
  if (!recoveryStatusNode) {
    return;
  }
  const text = tone === "error"
    ? publicSystemError(message, say("system.recovery_could_not_be_updated"))
    : say.again(readText(message));
  recoveryStatusNode.hidden = text.length === 0;
  recoveryStatusNode.textContent = text;
  recoveryStatusNode.dataset.tone = tone;
  recoveryStatusNode.classList.toggle("system-value-muted", tone !== "success");
}

function showRecoveryNote(message, tone) {
  if (!recoveryNoteNode) {
    return;
  }
  const text = tone === "error"
    ? publicSystemError(message, say("system.recovery_action_could_not_be_completed"))
    : say.again(readText(message));
  recoveryNoteNode.hidden = text.length === 0;
  recoveryNoteNode.textContent = text;
  recoveryNoteNode.dataset.tone = tone;
}

// The state of a network is asked outside this Home. So System asks for it when
// the person looks at the section that shows it, and not whenever System opens.
async function showChainNetworks() {
  if (!chainNetworksWaiting || !chainTableNode?.closest(".settings-content.active")) {
    return;
  }
  chainNetworksWaiting = false;
  await refreshChainNetworks();
}

async function refreshChainNetworks() {
  if (!chainTableNode || !hasShellAccess()) {
    return;
  }
  try {
    const data = await fetchProviderJson("/api/provider/chain/networks", {});
    chainNetworks = Array.isArray(data.networks) ? data.networks : [];
    chainStatusById = new Map();
    chainLifecycleById = new Map();
    renderChainTable();
    await refreshChainStatuses();
  } catch (error) {
    chainNetworks = [];
    chainStatusById = new Map();
    chainLifecycleById = new Map();
    renderChainTable();
  }
}

async function refreshChainStatuses() {
  if (!chainTableNode || !hasShellAccess()) {
    return;
  }
  if (chainNetworks.length === 0) {
    return;
  }
  const next = new Map();
  for (const network of chainNetworks) {
    const networkId = readText(network.id);
    if (!READABLE_CHAIN_KINDS.has(network.kind)) {
      next.set(networkId, { tone: "muted", text: say("system.listed"), detail: say("system.status_unavailable") });
      continue;
    }
    try {
      const data = await fetchProviderJson("/api/provider/chain/status", { network: networkId });
      next.set(networkId, chainStatusView(network, data));
    } catch (error) {
      next.set(networkId, {
        tone: "error",
        text: say("system.unavailable"),
        detail: publicSystemError(error, chainFailureNote(network)),
      });
    }
    await refreshChainLifecycle(networkId, false);
  }
  chainStatusById = next;
  renderChainTable();
}

async function onChainRowClick(event) {
  const actionButton = event.target && event.target.closest("[data-chain-action]");
  if (actionButton) {
    await onChainLifecycleAction(actionButton);
    return;
  }
  const row = event.target && event.target.closest("[data-chain-id]");
  if (!row || !hasShellAccess()) {
    return;
  }
  const chainId = readText(row.dataset.chainId);
  const network = chainNetworks.find((candidate) => readText(candidate.id) === chainId);
  if (!network) {
    return;
  }
  chainStatusById.set(chainId, { tone: "muted", text: say("system.refreshing"), detail: say("system.checking_status") });
  renderChainTable();
  try {
    if (!READABLE_CHAIN_KINDS.has(network.kind)) {
      chainStatusById.set(chainId, { tone: "muted", text: say("system.listed"), detail: say("system.status_unavailable") });
      return;
    }
    const data = await fetchProviderJson("/api/provider/chain/status", { network: chainId });
    chainStatusById.set(chainId, chainStatusView(network, data));
    await refreshChainLifecycle(chainId, false);
  } catch (error) {
    chainStatusById.set(chainId, {
      tone: "error",
      text: say("system.unavailable"),
      detail: publicSystemError(error, chainFailureNote(network)),
    });
    await refreshChainLifecycle(chainId, false);
  } finally {
    renderChainTable();
  }
}

async function onChainRowKeydown(event) {
  if (event.key !== "Enter" && event.key !== " ") {
    return;
  }
  const row = event.target && event.target.closest("[data-chain-id]");
  if (!row || event.target.closest("[data-chain-action]")) {
    return;
  }
  event.preventDefault();
  await onChainRowClick({ target: row });
}

async function refreshChainLifecycle(chainId, renderWhenDone) {
  try {
    const lifecycle = await fetchProviderJson("/api/provider/chain/node_lifecycle", {
      network: chainId,
      action: "status",
    });
    chainLifecycleById.set(chainId, chainLifecycleView(lifecycle));
  } catch (error) {
    chainLifecycleById.set(chainId, {
      tone: "muted",
      text: say("system.controls_unavailable"),
      detail: say("system.this_chain_cannot_be_controlled_from_here"),
      control_available: false,
      busy: false,
    });
  }
  if (renderWhenDone) {
    renderChainTable();
  }
}

async function onChainLifecycleAction(button) {
  if (!hasShellAccess()) {
    return;
  }
  const chainId = readText(button.dataset.chainId);
  const action = readText(button.dataset.chainAction);
  if (!chainId || !["start", "stop", "restart"].includes(action)) {
    return;
  }
  const current = chainLifecycleById.get(chainId) || {};
  if (current.control_available !== true) {
    return;
  }
  chainLifecycleById.set(chainId, {
    ...current,
    tone: "muted",
    text: actionLabel(action),
    detail: say("system.applying_change"),
    busy: true,
  });
  renderChainTable();
  try {
    const lifecycle = await fetchProviderJson("/api/provider/chain/node_lifecycle", {
      network: chainId,
      action,
    });
    chainLifecycleById.set(chainId, chainLifecycleView(lifecycle));
    const network = chainNetworks.find((candidate) => readText(candidate.id) === chainId);
    if (network && READABLE_CHAIN_KINDS.has(network.kind)) {
      const data = await fetchProviderJson("/api/provider/chain/status", { network: chainId });
      chainStatusById.set(chainId, chainStatusView(network, data));
    }
  } catch (error) {
    chainLifecycleById.set(chainId, {
      tone: "error",
      text: say("system.could_not_update"),
      detail: publicSystemError(error, say("system.the_chain_control_could_not_be_updated")),
      control_available: current.control_available === true,
      busy: false,
    });
  } finally {
    renderChainTable();
  }
}

function chainLifecycleView(data) {
  const controlAvailable = data && data.control_available === true;
  const state = readText(data && data.state);
  const action = readText(data && data.action);
  return {
    tone: controlAvailable ? "success" : "muted",
    text: lifecycleLabel(state),
    detail: controlAvailable ? say("system.controls_available") : say("system.controls_unavailable"),
    action,
    state,
    control_available: controlAvailable,
    busy: false,
  };
}

function lifecycleLabel(state) {
  switch (readText(state)) {
    case "managed_local":
      return say("system.on_this_home");
    case "external_loopback":
      return say("system.local_node");
    case "remote_backend":
      return say("system.remote");
    case "not_configured":
      return say("system.not_configured");
    default:
      return say("system.unavailable");
  }
}

function actionLabel(action) {
  switch (readText(action)) {
    case "start":
      return say("system.starting");
    case "stop":
      return say("system.stopping");
    case "restart":
      return say("system.restarting");
    default:
      return say("system.updating");
  }
}

function chainStatusView(network, data) {
  if (
    network.kind === "bitcoin_core_rpc"
    || network.kind === "bitcoin_rest"
    || network.kind === "mainchain_rest"
  ) {
    const height = Number(data.block_height);
    const heightText = Number.isFinite(height) ? height.toLocaleString(elastosWords.locale()) : "unknown";
    return { tone: "success", text: say("system.online"), detail: say("system.height_height_text", { heightText }) };
  }
  const blockNumber = Number(data.block_number);
  const blockText = Number.isFinite(blockNumber) ? blockNumber.toLocaleString(elastosWords.locale()) : readText(data.block_number_hex);
  return { tone: "success", text: say("system.online"), detail: say("system.block_block_text", { blockText: blockText || say("system.unknown") }) };
}

function chainFailureNote(network) {
  if (network.kind === "bitcoin_core_rpc") {
    return say("system.bitcoin_status_is_unavailable");
  }
  return "";
}

async function fetchProviderJson(url, body) {
  const payload = await fetchJson(url, {
    method: "POST",
    headers: shellHeaders({ "content-type": "application/json" }),
    body: JSON.stringify(body || {}),
  });
  if (payload && payload.status === "error") {
    throw new Error(readText(payload.message) || readText(payload.code) || say.english("system.provider_error"));
  }
  return payload && payload.data ? payload.data : {};
}

function renderChainTable() {
  if (!chainTableNode) {
    return;
  }
  chainTableNode.replaceChildren();
  if (chainNetworks.length === 0) {
    const empty = document.createElement("div");
    empty.className = "network-row network-row-empty";
    empty.textContent = say("system.no_chains_available");
    chainTableNode.append(empty);
    return;
  }
  for (const network of chainNetworks) {
    const id = readText(network.id);
    const status = chainStatusById.get(id) || { tone: "muted", text: say("system.pending"), detail: say("system.not_checked_yet") };
    const lifecycle = chainLifecycleById.get(id);
    const row = document.createElement("div");
    row.className = "network-row";
    row.role = "button";
    row.tabIndex = 0;
    row.title = say("system.refresh_network_label", { networkLabel: networkLabel(network) });
    row.dataset.chainId = id;
    row.dataset.tone = status.tone;
    if (status.text === say("system.refreshing") || (lifecycle && lifecycle.busy)) {
      row.dataset.busy = "true";
    }

    const icon = document.createElement("span");
    icon.className = "network-icon";
    icon.textContent = chainIconLabel(network);

    const main = document.createElement("span");
    main.className = "network-main";
    const name = document.createElement("strong");
    name.textContent = networkLabel(network);
    const address = document.createElement("small");
    address.textContent = `elastos://chain/${id}/status`;
    main.append(name, address);

    const state = document.createElement("span");
    state.className = "network-state";
    const stateText = document.createElement("strong");
    stateText.textContent = status.text;
    const detail = document.createElement("small");
    detail.textContent = lifecycle ? `${status.detail} · ${lifecycle.text}` : status.detail;
    state.append(stateText, detail);

    row.append(icon, main, state);
    if (lifecycle && lifecycle.control_available === true) {
      row.append(renderLifecycleActions(id, lifecycle));
    }
    chainTableNode.append(row);
  }
}

function renderLifecycleActions(chainId, lifecycle) {
  const actions = document.createElement("span");
  actions.className = "network-actions";
  for (const action of ["start", "stop", "restart"]) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "network-action";
    button.dataset.chainId = chainId;
    button.dataset.chainAction = action;
    button.disabled = lifecycle.busy === true;
    button.textContent = action === "restart" ? say("system.restart") : action === "start" ? say("system.start") : say("system.stop");
    actions.append(button);
  }
  return actions;
}

function networkLabel(network) {
  const name = readText(network.display_name) || readText(network.id) || say("system.unknown_chain");
  const symbol = readText(network.native_symbol);
  return symbol ? `${name} (${symbol})` : name;
}

function chainIconLabel(network) {
  const id = readText(network.id).toLowerCase();
  const symbol = readText(network.native_symbol).toUpperCase();
  if (id.includes("btc") || symbol === "BTC") {
    return "BTC";
  }
  if (id.includes("esc")) {
    return "ESC";
  }
  if (id.includes("base")) {
    return "BAS";
  }
  return symbol || "ELA";
}

function setPasskeyButtonsDisabled(disabled) {
  if (accountListNode) {
    accountListNode.dataset.busy = disabled ? "true" : "false";
  }
}

function showPasskeyStatus(message, tone) {
  if (!passkeyStatusNode) {
    return;
  }
  const text = tone === "error"
    ? publicSystemError(message, say("system.account_action_could_not_be_completed"))
    : say.again(readText(message));
  passkeyStatusNode.hidden = text.length === 0;
  passkeyStatusNode.textContent = text;
  passkeyStatusNode.dataset.tone = tone;
  passkeyStatusNode.classList.toggle("system-value-muted", tone !== "success");
}

function setAccessPolicy(access) {
  currentAccess = {
    role: readText(access && access.role),
    localhost_root: readText(access && access.localhost_root),
    guest_registration_enabled: access && access.guest_registration_enabled === true,
  };
  setGuestRegistrationControlState();
  document.querySelector("#passphrase").hidden = !hasShellAccess() || currentAccess.role !== "admin";
  showLockFacts();
  if (walletAddButton) walletAddButton.hidden = !hasShellAccess() || currentAccess.role !== "admin";
  // Only an owner (admin) adds passkeys; the server refuses anyone else.
  if (passkeyAddButton) {
    passkeyAddButton.hidden = !hasShellAccess() || currentAccess.role !== "admin";
  }
}

function setGuestRegistrationControlState() {
  if (!guestRegistrationInput) {
    setPasskeyButtonsDisabled(false);
    return;
  }
  const isAdmin = currentAccess.role === "admin";
  // While Home works on the person's change, the switch stands as they left it.
  if (!guestRegistrationBusy) guestRegistrationInput.checked = currentAccess.guest_registration_enabled === true;
  guestRegistrationInput.disabled = guestRegistrationBusy || !hasShellAccess() || !isAdmin;
  setPasskeyButtonsDisabled(false);
}

function showGuestRegistrationStatus(message, tone) {
  if (!guestRegistrationStatusNode) {
    return;
  }
  const text = tone === "error"
    ? publicSystemError(message, say("system.access_setting_could_not_be_updated"))
    : say.again(readText(message));
  guestRegistrationStatusNode.hidden = text.length === 0;
  guestRegistrationStatusNode.textContent = text;
  guestRegistrationStatusNode.dataset.tone = tone;
}

function clearGuestRegistrationStatus() {
  showGuestRegistrationStatus("", "muted");
}

function passkeyRoleLabel(role) {
  return readText(role) === "admin" ? say("system.admin") : say("system.guest");
}

function setPasskeyAuthority(authority) {
  const proofBinding = readText(authority && authority.proof_binding_id);
  currentProofBindingId = proofBinding;
  signedInAccountId = readText(authority?.principal_id);
  if (!proofBinding || !proofBinding.startsWith("proof:passkey:")) {
    return;
  }
  showPasskeyStatus("", "muted");
}

function shortText(value, size) {
  const text = readText(value);
  const limit = Number(size);
  if (!Number.isFinite(limit) || text.length <= limit) {
    return text;
  }
  const side = Math.max(3, Math.floor(limit / 2));
  return `${text.slice(0, side)}…${text.slice(-side)}`;
}

function shortDid(did) {
  const body = readText(did).replace(/^did:key:/, "");
  return body.length <= 34 ? body : `${body.slice(0, 10)}…${body.slice(-8)}`;
}

function setRuntimeState(runtime) {
  const version = readText(runtime && runtime.version);
  setTextFields("runtime-status", version);
  setHiddenFields("runtime-status", version.length === 0);
}

const TEST_CHANNEL_LABEL = say("system.test_versions");
const SOURCE_CHANNEL_NAMES = { canary: TEST_CHANNEL_LABEL, stable: say("system.stable"), "jetson-test": say("system.retired_test_channel") };
const HELP_ASK_TEXT = say("system.ask_at_https_github_com_elastos_elastos");
const SOURCE_SIGNED_TEXT = say("system.home_installs_only_updates_signed_by_its");

function setSourceState(source) {
  currentSource = source || {};
  const configured = Boolean(source && source.configured);
  const channelId = readText(source && source.channel);
  const channel = SOURCE_CHANNEL_NAMES[channelId] || channelId;
  const checksAllowed = Boolean(source && source.update_checks_allowed);
  setTextFields("source-status", configured ? channel || say("system.unknown_2") : say("system.off"));
  setHiddenFields("source-status", false);
  setTextFields("source-policy", !configured
    ? say("system.home_has_no_update_source_so_it_does_not")
    : readText(source.mode) === "development"
      ? say("system.this_is_a_development_build_so_system_does")
      : !checksAllowed
        ? say("system.home_cannot_check_for_updates_because_its")
        : source.no_updates ? say("system.this_version_of_home_does_not_look_for_new")
        : channelId === "canary"
          ? say("system.test_versions_arrive_here_before_they_become", { source_signed_text: SOURCE_SIGNED_TEXT })
          : SOURCE_SIGNED_TEXT);
  setTextFields("help-ask", configured && !SOURCE_CHANNEL_NAMES[channelId]
    ? say("system.this_is_not_an_official_version_of_elastos") : HELP_ASK_TEXT);
  setTextFields("source-channel", configured ? channel : say("system.none"));
  setTextFields("source-installed-version", readText(source && source.installed_version) || "unknown");
  if (sourceChannelChoice) {
    sourceChannelChoice.querySelector('[value="canary"]').textContent = TEST_CHANNEL_LABEL;
    // A Home of a channel that is not in the list stays with it.
    sourceChannelChoice.hidden = !configured || !SOURCE_CHANNEL_NAMES[channelId] || !hasShellAccess() || currentAccess.role !== "admin";
    refreshSourceChannelChoiceDisabled();
    if (!sourceChannelBusy) sourceChannelChoice.value = channelId;
    setHiddenFields("source-status", !sourceChannelChoice.hidden && ["stable", "canary"].includes(channelId));
    if (channelId === "jetson-test" && !sourceChannelChoice.hidden && !sourceChannelBusy && !sourceChannelStatus.textContent) {
      sourceChannelStatus.textContent = say("system.this_channel_has_ended_choose_stable_or_test", { test_channel_label: TEST_CHANNEL_LABEL });
    }
  }
}

async function onSourceChannelChange() {
  const channel = sourceChannelChoice.value;
  if (sourceChannelBusy || runtimeUpdateBusy || runtimeUpdatePending || runtimeUpdateControllerBusy() || currentAccess.role !== "admin"
    || !hasShellAccess() || !currentSource.configured || !["stable", "canary"].includes(channel)
    || channel === currentSource.channel) {
    sourceChannelChoice.value = currentSource.channel;
    return;
  }
  const intent = { source_name: currentSource.name, channel };
  sourceChannelBusy = true;
  sourceChannelChoice.disabled = true;
  renderRuntimeUpdate(runtimeUpdate);
  sourceChannelStatus.textContent = say("system.verify_your_passkey_to_choose_source_channel", { source_channel_names: SOURCE_CHANNEL_NAMES[channel] });
  let saved = false;
  try {
    const stepUpToken = await requestPasskeyStepUp("system.source.switch-channel", intent);
    if (!runtimeUpdateActive) return;
    await fetchRuntimeUpdateJson({ method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
      body: JSON.stringify({ ...intent, step_up_token: stepUpToken }) }, "/api/apps/system/update-channel");
    saved = true;
    // Drain a summary captured before the change, then read the new policy.
    await systemSummaryInFlight?.catch(() => {});
    currentSource = { ...currentSource, channel };
    runtimeUpdateFeedback = "";
    renderRuntimeUpdate(null);
    await refreshSystemSummary();
    sourceChannelStatus.textContent = channel === "stable"
      ? say("system.stable_selected_home_keeps_its_installed")
      : say("system.test_channel_label_selected_home_receives", { test_channel_label: TEST_CHANNEL_LABEL });
  } catch {
    sourceChannelStatus.textContent = saved
      ? say("system.channel_saved_update_status_is_unavailable")
      : say("system.the_update_channel_could_not_be_confirmed");
  } finally {
    sourceChannelBusy = false;
    if (runtimeUpdateActive) {
      setSourceState(currentSource);
      renderRuntimeUpdate(runtimeUpdate);
      scheduleRuntimeUpdateRefresh(0);
    }
  }
}

function focusUpdateCard() {
  focusUpdateRequested = true;
  if (runtimeUpdateNode && !runtimeUpdateNode.hidden) {
    runtimeUpdateNode.scrollIntoView({ block: "center" });
    runtimeUpdateNode.focus({ preventScroll: true });
    focusUpdateRequested = false;
  }
}

function backgroundSettingState(background) {
  return JSON.stringify({ enabled: background?.enabled, readable: background?.readable, message: background?.message });
}

async function onBackgroundChange() {
  if (backgroundBusy || !backgroundChoice || !runtimeUpdate?.background_checks) return;
  const stateAtSave = backgroundSettingState(runtimeUpdate.background_checks);
  backgroundBusy = true;
  backgroundChoice.disabled = true;
  try {
    const settings = await fetchRuntimeUpdateJson({
      method: "POST", headers: shellHeaders({ "content-type": "application/json" }), body: JSON.stringify({ enabled: backgroundChoice.checked }),
    }, "/api/apps/system/update-background");
    backgroundSaveError = "";
    renderRuntimeUpdate({ ...runtimeUpdate, background_checks: settings });
    renderUpdateNotice();
  } catch (error) {
    backgroundChoice.checked = runtimeUpdate.background_checks.enabled === true;
    backgroundSaveState = stateAtSave;
    backgroundSaveError = error.status === 401 || error.status === 403
      ? publicSystemError(error, say("system.sign_in_as_an_admin_of_this_home_then_open"))
      : error.status === 409
        ? runtimeUpdate.background_checks.save_error
        : say("system.home_could_not_confirm_your_change_try_again");
    renderRuntimeUpdate(runtimeUpdate);
    renderUpdateNotice();
  } finally {
    backgroundBusy = false;
    backgroundChoice.disabled = false;
  }
}

function configureUpdateNotice() {
  backgroundChoice?.addEventListener("change", onBackgroundChange);
  if (requestedSettingsTab === "about" && readQueryParam("focus") === "update") focusUpdateRequested = true;
}

function renderUpdateNotice() {
  const background = runtimeUpdate?.background_checks;
  const backgroundNode = document.querySelector("#update-background");
  if (backgroundNode) backgroundNode.hidden = runtimeUpdateNode.hidden || !background;
  if (background && backgroundChoice) {
    backgroundChoice.checked = background.enabled === true;
    backgroundChoice.disabled = backgroundBusy;
    document.querySelector("#update-background-label").textContent = background.label;
    document.querySelector("#update-background-message").textContent = say.again(backgroundSaveError || background.message);
  }
  if (focusUpdateRequested && !runtimeUpdateNode.hidden) focusUpdateCard();
}

function configureRuntimeUpdate() {
  sourceChannelChoice?.addEventListener("change", onSourceChannelChange);
  runtimeUpdateButton?.addEventListener("click", onRuntimeUpdateApply);
  window.addEventListener("pagehide", () => {
    runtimeUpdateActive = false;
    window.clearTimeout(runtimeUpdateTimer);
    for (const request of runtimeUpdateRequests) request.abort();
  }, { once: true });
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) scheduleRuntimeUpdateRefresh(0);
  });
  window.addEventListener("message", (event) => {
    if (homeRuntimeEventsFrom(event)) scheduleRuntimeUpdateRefresh(0);
  });
  scheduleRuntimeUpdateRefresh();
}

function runtimeUpdatePhaseIs(phase, group) {
  const groups = runtimeUpdatePhaseIs.groups || (runtimeUpdatePhaseIs.groups = Object.freeze({
    transfer: Object.freeze(["staging", "downloading", "verifying"]),
    active: Object.freeze(["staging", "downloading", "verifying", "restarting"]),
    successful: Object.freeze(["updated", "restored"]),
    finished: Object.freeze(["updated", "restored", "failed"]),
    polling: Object.freeze(["queued", "staging", "downloading", "verifying"]),
    offer: Object.freeze(["ready", "updated", "restored", "failed"]),
  }));
  return groups[group].includes(readText(phase));
}

function rememberReleasedRuntimeUpdateRequest(requestId) {
  const id = readText(requestId);
  if (!id || runtimeUpdateReleasedRequestIds.includes(id)) return;
  runtimeUpdateReleasedRequestIds = [...runtimeUpdateReleasedRequestIds, id].slice(-4);
}

// Events Home forwards from its Runtime event stream; null for any other message.
function homeRuntimeEventsFrom(event) {
  const message = event.data;
  return event.source === window.top && event.origin === homeParentOrigin
    && message?.type === "elastos:runtime-events"
    && message?.schema === "elastos.home.runtime-events/v1"
    && Array.isArray(message.events) ? message.events : null;
}

// Signed release notes as plain items: a "#" line is a heading, and Markdown marks are dropped.
function updateNoteItems(notes) {
  if (!Array.isArray(notes)) return [];
  return notes.filter((note) => typeof note === "string").slice(0, 32).map((note) => {
    const line = readText(note);
    return {
      heading: /^#{1,6}(?:\s|$)/.test(line),
      text: line.replace(/^(?:#{1,6}|[-*])(?:\s+|$)/, "")
        .replace(/\[([^\]]*)\]\((?:[^()]|\([^()]*\))*\)/g, "$1")
        .replace(/\*\*|__|`/g, "")
        .replace(/(^|[^\w*])\*(?=\S)([^*]*?\S)\*(?![\w*])/g, "$1$2")
        .replace(/(^|[^\w])_(?=\S)([^_]*?\S)_(?!\w)/g, "$1$2")
        .trim(),
    };
  }).filter((item) => item.text);
}

function refreshSourceChannelChoiceDisabled() {
  if (sourceChannelChoice) {
    sourceChannelChoice.disabled = sourceChannelBusy || sourceChannelChoice.hidden || runtimeUpdateBusy
      || Boolean(runtimeUpdatePending) || runtimeUpdateControllerBusy();
  }
}

function runtimeUpdateControllerBusy() {
  const phase = readText(runtimeUpdate?.controller?.phase);
  return Boolean(phase) && !runtimeUpdatePhaseIs(phase, "offer");
}

function renderRuntimeUpdate(update) {
  const previous = runtimeUpdate?.controller;
  runtimeUpdate = update && typeof update === "object" ? update : null;
  const current = runtimeUpdate?.controller;
  // An atomic advisory-file replacement can leave one poll without counters.
  // Keep this update's received count; the latest poll owns its total.
  if (previous?.id && current?.id === previous.id
    && runtimeUpdatePhaseIs(previous.phase, "transfer")
    && runtimeUpdatePhaseIs(current.phase, "transfer")) {
    runtimeUpdate = { ...runtimeUpdate, controller: { ...current,
      completed_bytes: Math.max(previous.completed_bytes || 0, current.completed_bytes || 0),
    } };
  }
  if (!runtimeUpdateNode || !runtimeUpdateButton) return;
  const configured = runtimeUpdate?.configured === true;
  runtimeUpdateNode.hidden = !configured && !runtimeUpdatePending;
  const controller = runtimeUpdate?.controller;
  const phase = readText(controller?.phase);
  const pendingRequestId = readText(runtimeUpdatePending?.intent?.request_id);
  const controllerRequestId = readText(controller?.id);
  const matchesPendingRequest = Boolean(pendingRequestId) && controllerRequestId === pendingRequestId;
  const matchesReleasedRequest = runtimeUpdateReleasedRequestIds.includes(controllerRequestId);
  const tracksRequests = Boolean(pendingRequestId) || runtimeUpdateReleasedRequestIds.length > 0;
  // With a request of its own pending, only that request's result is this page's update finishing;
  // a result left from an earlier update can still be on display before the controller takes it.
  // Released requests keep only their ids, so they do not disable a new attempt.
  const finishes = runtimeUpdatePhaseIs(phase, "successful")
    && (!tracksRequests || matchesPendingRequest || matchesReleasedRequest);
  if (runtimeUpdatePending && (controller?.id === runtimeUpdatePending.intent.request_id
    && runtimeUpdatePhaseIs(phase, "finished"))) {
    runtimeUpdatePending = null;
    runtimeUpdateReconnects = 0;
  }
  if (matchesReleasedRequest && runtimeUpdatePhaseIs(phase, "finished")) {
    runtimeUpdateReleasedRequestIds = runtimeUpdateReleasedRequestIds
      .filter((requestId) => requestId !== controllerRequestId);
    runtimeUpdateFeedback = "";
    if (runtimeUpdatePhaseIs(phase, "successful")) runtimeUpdateInProgressSeen = true;
  }
  refreshSourceChannelChoiceDisabled();
  if (runtimeUpdatePhaseIs(phase, "active")) {
    // An update running now (from any page) replaces this page's older result.
    runtimeUpdateFeedback = "";
    if (matchesPendingRequest || (!runtimeUpdatePending && controllerRequestId && !matchesReleasedRequest)) {
      runtimeUpdateReleasedRequestIds = [];
    }
    markRuntimeUpdateInProgress();
  }
  // A failed update keeps the current Home and its assets: never reload for it.
  if (phase === "failed" && (!tracksRequests || matchesPendingRequest || matchesReleasedRequest)) {
    runtimeUpdateInProgressSeen = false;
  }
  if (runtimeUpdateInProgressSeen && finishes) {
    // The new (or restored) Home serves different assets; load them instead of running stale code.
    showRuntimeUpdateStatus(readText(controller.message) || say("system.home_is_back_reloading_system"));
    reloadForRuntimeUpdate();
    return;
  }
  if (runtimeUpdateProgressNode) {
    const show = runtimeUpdatePhaseIs(phase, "transfer");
    runtimeUpdateProgressNode.hidden = !show;
    announceTransferProgress(runtimeUpdateProgressNode.parentElement, show ? controller?.completed_bytes ?? 0 : null, controller?.total_bytes, say("system.update_download"));
    runtimeUpdateProgressNode.replaceChildren(...(show ? [createTransferProgress(controller?.completed_bytes, controller?.total_bytes, say("system.update_download_progress"))] : []));
  }
  const choice = runtimeUpdatePending?.intent || runtimeUpdate;
  const inProgress = runtimeUpdatePending ? Boolean(runtimeUpdatePending.stepUpToken)
    : runtimeUpdatePhaseIs(phase, "active");
  const newVersion = runtimeUpdatePending ? readText(choice?.new_version)
    : inProgress ? readText(controller?.new_version) || readText(choice?.new_version)
      : readText(choice?.new_version);
  setTextFields("update-heading", newVersion && (inProgress || runtimeUpdatePending || runtimeUpdate?.available === true)
    ? (inProgress ? say("system.updating_to_elastos_new_version", { newVersion }) : say("system.update_to_elastos_new_version", { newVersion })) : say("system.elastos_update"));
  const publisher = readText(runtimeUpdatePending?.publisher || runtimeUpdate?.publisher);
  setTextFields("update-publisher", publisher);
  setHiddenFields("update-publisher-row", !publisher);
  const hideOffer = runtimeUpdate?.available !== true && !inProgress && !runtimeUpdatePending;
  setHiddenFields("update-offer", hideOffer);
  const changes = updateNoteItems(runtimeUpdatePending?.changes || runtimeUpdate?.changes);
  const hideNotes = hideOffer || (inProgress && !changes.length && runtimeUpdate?.available !== true);
  setHiddenFields("update-notes", hideNotes);
  setHiddenFields("update-changes", hideNotes);
  setUpdateNotes(changes);
  const actionable = runtimeUpdateCanApply();
  runtimeUpdateButton.hidden = !actionable && !runtimeUpdatePending;
  runtimeUpdateButton.disabled = !actionable || sourceChannelBusy || runtimeUpdateBusy || Boolean(runtimeUpdatePending);
  const progress = runtimeUpdateProgressPhase();
  runtimeUpdateButton.textContent = runtimeUpdatePending
    ? runtimeUpdatePending.dispatched ? say("system.update_in_progress") : say("system.waiting_for_update_status")
    : say("system.update_and_restart_home");
  if (runtimeUpdatePending) {
    showRuntimeUpdateStatus(runtimeUpdateBusy && !runtimeUpdatePending.stepUpToken
      ? say("system.verify_your_passkey_to_start_the_update")
      : progress === "restarting" ? RUNTIME_UPDATE_RESTART_TEXT
        : ["downloading", "verifying"].includes(progress) ? readText(controller?.message)
          || say("system.checking_the_update_home_restarts_when_the")
        : progress === "staging" ? say("system.checking_the_signed_update_keep_home_open")
          : progress === "queued" ? say("system.the_update_is_queued_keep_home_open")
            : say("system.checking_the_update_with_home_keep_home_open"));
  } else if (runtimeUpdatePhaseIs(phase, "active")) {
    showRuntimeUpdateStatus(phase === "restarting"
      ? RUNTIME_UPDATE_RESTART_TEXT : readText(controller?.message) || say("system.checking_the_signed_update_keep_home_open"));
  } else if (readText(runtimeUpdate?.start_needed)) {
    showRuntimeUpdateStatus(readText(runtimeUpdate.start_needed));
  } else if (runtimeUpdateFeedback) {
    showRuntimeUpdateStatus(runtimeUpdateFeedback);
  } else if (phase === "updated" && systemReloadedForUpdate() && readText(controller.new_version)) {
    showRuntimeUpdateStatus(say("system.updated_to_new_version_reload_home_to_finish", { new_version: readText(controller.new_version) }));
  } else if (runtimeUpdatePhaseIs(phase, "finished") && phase !== "updated" && !runtimeUpdateOffersAnother()) {
    showRuntimeUpdateStatus(readText(controller.message) || say("system.check_the_update_status_again"));
  } else {
    // After an update that worked, what Home finds when it looks again is news, and not how that update ended.
    showRuntimeUpdateStatus(readText(runtimeUpdate?.message) || (runtimeUpdate?.available === true
      ? say("system.an_update_is_available_home_will_restart")
      : say("system.update_checks_are_unavailable_on_this_home")));
  }
  scheduleRuntimeUpdateRefresh();
}

// Why an update did not work belongs to its own release: nothing has gone wrong with another one that is offered, also
// one of the same version. It is over too when the owner has approved an update after that one.
function runtimeUpdateOffersAnother() {
  if (runtimeUpdate?.available !== true) return false;
  const ended = runtimeUpdate.controller, approved = runtimeUpdate.last_approved, version = readText(ended?.new_version);
  if (version && version !== readText(runtimeUpdate.new_version)) return true;
  return Boolean(readText(ended?.id) && readText(approved?.id) && readText(approved.release_cid))
    && (approved.id !== ended.id || approved.release_cid !== readText(runtimeUpdate.release_cid));
}

function runtimeUpdateProgressPhase() {
  const phase = readText(runtimeUpdate?.controller?.phase);
  if (!runtimeUpdatePending) return phase;
  if (runtimeUpdate?.controller?.id === runtimeUpdatePending.intent.request_id
    && runtimeUpdatePhaseIs(phase, "active")) {
    runtimeUpdatePending.dispatched = true;
    runtimeUpdatePending.phase = phase;
  }
  return runtimeUpdatePending.phase || "checking";
}

function markRuntimeUpdateInProgress() {
  if (runtimeUpdateInProgressSeen) return;
  // From here a lost Home is most likely its restart: it gets the full restart budget.
  runtimeUpdateInProgressSeen = true;
  runtimeUpdateReconnects = 0;
  if (runtimeUpdatePending) runtimeUpdatePending.polls = 0;
}

// Only an update reloads this frame (reloadForRuntimeUpdate), so a reloaded System has just loaded
// the updated code; opening System again is a new navigation. The Home page and the windows above
// still run the code from before the update, and System cannot reload them: the sandbox of the Home
// shell frame around it allows no top navigation. So System asks the person to reload Home.
function systemReloadedForUpdate() {
  return window.performance?.getEntriesByType?.("navigation")?.[0]?.type === "reload";
}

function reloadForRuntimeUpdate() {
  runtimeUpdateInProgressSeen = false;
  runtimeUpdateActive = false;
  window.clearTimeout(runtimeUpdateTimer);
  window.location.reload();
}

function homeEndsUpdate(error) {
  return error.status === 503 && error.detail === "Home is finishing the update.";
}

// Home can start once more to end an update, and until then it has no summary for System.
// Other reads of this page can meet that start too, so load the page whole afterwards.
async function reloadWhenUpdateEnds(error) {
  if (!homeEndsUpdate(error)) throw error;
  runtimeUpdateActive = false;
  if (errorNode) {
    errorNode.hidden = false;
    errorNode.textContent = say("system.home_is_finishing_the_update_system_opens");
  }
  let failure = error;
  // A refused session reads like a Home that is down, but then Home still serves this page's files.
  for (let ask = 0, refused = 0; ask < RUNTIME_UPDATE_RESTART_POLLS && refused < 3; ask += 1) {
    await new Promise((resolve) => { window.setTimeout(resolve, 2_000); });
    try {
      await fetchRuntimeUpdateJson({ headers: shellHeaders() });
      reloadForRuntimeUpdate();
      await new Promise(() => {});
    } catch (later) {
      failure = later;
      if (later.status >= 400 && later.status < 500) break;
      refused = !later.status && await fetch("./system-load.mjs", { cache: "no-store", signal: AbortSignal.timeout(10_000) })
        .then((file) => file.ok, () => false) ? refused + 1 : 0;
    }
  }
  throw failure;
}

function runtimeUpdatePollLimit() {
  return runtimeUpdateInProgressSeen ? RUNTIME_UPDATE_RESTART_POLLS : 90;
}

function giveUpRuntimeUpdatePending(message) {
  rememberReleasedRuntimeUpdateRequest(runtimeUpdatePending?.intent?.request_id);
  runtimeUpdateInProgressSeen = false;
  runtimeUpdatePending = null;
  runtimeUpdateReconnects = 0;
  runtimeUpdateFeedback = message;
  renderRuntimeUpdate(runtimeUpdate);
}

function runtimeUpdateCanApply() {
  return runtimeUpdate?.configured === true && runtimeUpdate.available === true
    && runtimeUpdate.can_apply === true
    && runtimeUpdatePhaseIs(runtimeUpdate.controller?.phase, "offer")
    && ["source_name", "channel", "publisher_did", "current_version", "new_version", "head_cid", "release_cid"]
      .every((field) => readText(runtimeUpdate[field]).length > 0);
}

function showRuntimeUpdateStatus(message) {
  if (runtimeUpdateStatusNode) runtimeUpdateStatusNode.textContent =
    message === runtimeUpdate?.background_checks?.message && !backgroundSaveError ? "" : say.again(message);
  // Home was asked long enough. Whoever still stands here can ask it once more.
  if (message && message === runtimeUpdateSilent) offerRetry(runtimeUpdateStatusNode, () => {
    if (runtimeUpdateFeedback === runtimeUpdateSilent) runtimeUpdateFeedback = "";
    runtimeUpdateSilent = "";
    runtimeUpdateReconnects = 0;
    showRuntimeUpdateStatus(say("system.waiting_for_home_to_report_update_progress"));
    void pollRuntimeUpdate();
  });
}

function scheduleRuntimeUpdateRefresh(delay) {
  window.clearTimeout(runtimeUpdateTimer);
  if (!runtimeUpdateActive || (runtimeUpdate !== undefined && runtimeUpdate?.configured !== true
    && !runtimeUpdatePending && runtimeUpdateReleasedRequestIds.length === 0)) return;
  const phase = runtimeUpdateProgressPhase();
  const downloading = runtimeUpdatePhaseIs(phase, "polling");
  runtimeUpdateTimer = window.setTimeout(pollRuntimeUpdate,
    document.hidden ? 30_000 : delay ?? (phase === "restarting"
      || (runtimeUpdateInProgressSeen && runtimeUpdateReconnects > 0) ? 2_000 : downloading ? 1_000 : 5_000));
}

async function pollRuntimeUpdate() {
  if (!runtimeUpdateActive) return;
  if (systemSummaryInFlight) {
    scheduleRuntimeUpdateRefresh();
    return;
  }
  if (runtimeUpdatePending && ++runtimeUpdatePending.polls >= runtimeUpdatePollLimit()) {
    const message = runtimeUpdatePending.dispatched
      ? say("system.home_has_not_completed_the_update_open_system")
      : say("system.home_has_not_confirmed_the_update_open_system");
    runtimeUpdateSilent = message;
    giveUpRuntimeUpdatePending(message);
    return;
  }
  try {
    await refreshSystemSummary();
    runtimeUpdateReconnects = 0;
    const controller = runtimeUpdate?.controller;
    if (runtimeUpdatePending && controller?.id === runtimeUpdatePending.intent.request_id
      && runtimeUpdatePhaseIs(controller.phase, "transfer")) {
      runtimeUpdatePending.polls = 0;
    }
  } catch (error) {
    if (!runtimeUpdateActive) return;
    if ((error.status === 401 || error.status === 403)
      && (runtimeUpdateInProgressSeen || runtimeUpdateReleasedRequestIds.length > 0)) {
      // The restarted Home no longer accepts this page's session token. A reload asks Home for a
      // fresh session or its sign-in, and replays no update request. A second refusal stops below.
      reloadForRuntimeUpdate();
      return;
    }
    if (error.status === 401 || error.status === 403) {
      runtimeUpdateButton.hidden = true;
      runtimeUpdateButton.disabled = true;
      showRuntimeUpdateStatus(say("system.home_access_has_changed_open_system_from_home"));
      return;
    }
    if (++runtimeUpdateReconnects >= runtimeUpdatePollLimit()) {
      const message = runtimeUpdateSilent = say("system.home_has_not_reconnected_the_window_where_you");
      if (runtimeUpdatePending) giveUpRuntimeUpdatePending(message);
      else {
        runtimeUpdateButton.disabled = true;
        showRuntimeUpdateStatus(message);
      }
      return;
    }
    showRuntimeUpdateStatus(runtimeUpdateInProgressSeen || runtimeUpdateProgressPhase() === "restarting"
      ? RUNTIME_UPDATE_RESTART_TEXT
      : runtimeUpdatePending?.dispatched ? say("system.waiting_for_home_to_report_update_progress")
        : runtimeUpdatePending ? say("system.waiting_for_home_to_confirm_the_update")
        : say("system.update_status_is_unavailable_reconnecting"));
  }
  scheduleRuntimeUpdateRefresh();
}

async function fetchRuntimeUpdateJson(init, url = "/api/apps/system/summary") {
  const abort = new AbortController();
  runtimeUpdateRequests.add(abort);
  // Carrier admission includes connection, signed metadata checks and transport drain.
  const timeout = window.setTimeout(() => abort.abort(), url === "/api/apps/system/summary" && init.method === "POST" ? 60_000 : 10_000);
  try { return await fetchJson(url, { ...init, signal: abort.signal }); }
  finally {
    window.clearTimeout(timeout);
    runtimeUpdateRequests.delete(abort);
  }
}

async function onRuntimeUpdateApply() {
  if (sourceChannelBusy || runtimeUpdateBusy || runtimeUpdatePending || !runtimeUpdateCanApply()) return;
  runtimeUpdateFeedback = "";
  const intent = { action: "apply", request_id: window.crypto.randomUUID().replaceAll("-", "") };
  for (const field of ["source_name", "channel", "publisher_did", "current_version", "new_version", "head_cid", "release_cid"]) {
    intent[field] = runtimeUpdate[field];
  }
  const pending = { intent, stepUpToken: null, polls: 0, dispatched: false, phase: "checking",
    publisher: runtimeUpdate.publisher, changes: runtimeUpdate.changes };
  runtimeUpdatePending = pending;
  runtimeUpdateBusy = true;
  renderRuntimeUpdate(runtimeUpdate);
  let feedback = "";
  try {
    pending.stepUpToken = await requestPasskeyStepUp("system.update.apply", intent);
    if (!runtimeUpdateActive || runtimeUpdatePending !== pending) return;
    renderRuntimeUpdate(runtimeUpdate);
    const body = JSON.stringify({ ...intent, step_up_token: pending.stepUpToken });
    for (let attempt = 0; attempt < 2; attempt += 1) {
      try {
        const reply = await fetchRuntimeUpdateJson({ method: "POST", headers: shellHeaders({ "content-type": "application/json" }), body });
        if (runtimeUpdatePending !== pending || !runtimeUpdateActive) return;
        if (reply?.id !== intent.request_id || reply?.phase !== "queued") throw new Error(say.english("system.update_queue_confirmation_is_unavailable"));
        pending.dispatched = true;
        runtimeUpdateReleasedRequestIds = [];
        markRuntimeUpdateInProgress();
        if (pending.phase === "checking") pending.phase = "queued";
        break;
      } catch (error) {
        if (!runtimeUpdateActive || (error.status >= 400 && error.status < 500) || attempt === 1) throw error;
      }
    }
  } catch (error) {
    if (runtimeUpdatePending !== pending) return;
    if (!pending.stepUpToken || (error.status >= 400 && error.status < 500)) {
      runtimeUpdatePending = null;
      feedback = !pending.stepUpToken && (error.name === "NotAllowedError"
        || /cancelled|canceled|did not confirm|timed out or was not allowed/i.test(readText(error.message)))
        ? say("system.you_cancelled_the_update_home_is_unchanged")
        : error.status === 424
          ? say("system.home_could_not_reach_the_update_source_your")
        : error.status === 423
          ? say("system.another_update_was_started_on_this_home_wait")
        : error.status === 412
          ? say("system.home_has_a_passphrase_now_so_its_updater")
        : error.status === 410
          ? say("system.this_approval_is_no_longer_valid_check_for")
        : error.status === 401 || error.status === 403
          ? say("system.sign_in_as_an_admin_of_this_home_to_start_the")
        : error.status === 422
          ? say("system.the_update_could_not_start_the_release_was")
          : say("system.home_could_not_start_the_update_your_current");
      runtimeUpdateFeedback = feedback;
    } else if (!pending.dispatched) {
      rememberReleasedRuntimeUpdateRequest(pending.intent.request_id);
      runtimeUpdateInProgressSeen = false;
      runtimeUpdatePending = null;
      runtimeUpdateReconnects = 0;
      feedback = say("system.home_did_not_confirm_the_update_select_update");
      runtimeUpdateFeedback = feedback;
    } else {
      feedback = runtimeUpdateProgressPhase() === "restarting"
        ? RUNTIME_UPDATE_RESTART_TEXT
        : pending.dispatched ? say("system.waiting_for_home_to_report_update_progress_2")
          : say("system.waiting_for_home_to_confirm_the_update_keep");
    }
  } finally {
    runtimeUpdateBusy = false;
    if (runtimeUpdateActive) {
      renderRuntimeUpdate(runtimeUpdate);
      if (feedback) showRuntimeUpdateStatus(feedback);
      scheduleRuntimeUpdateRefresh(0);
    }
  }
}

function readQueryParam(key) {
  const url = new URL(window.location.href);
  return (url.searchParams.get(key) || "").trim();
}

function readLaunchToken() {
  return new URLSearchParams(window.location.hash.replace(/^#/, "")).get("home_token") || "";
}

async function requestPasskeyStepUp(operation, request) {
  return requestHomePasskeyStepUp(apiHomeToken, homeParentOrigin, operation, request);
}

function requestHomePasskeyStepUp(homeToken, parentOrigin, operation, request) {
  if (!homeToken || window.top === window || !parentOrigin) {
    return Promise.reject(new Error(say.english("system.open_system_from_home_to_verify_your_passkey")));
  }
  const requestId = window.crypto?.randomUUID?.()
    || `passkey-${Date.now()}-${Math.random().toString(16).slice(2)}`;
  return new Promise((resolve, reject) => {
    const timeout = window.setTimeout(() => {
      window.removeEventListener("message", onResult);
      reject(new Error(say.english("system.passkey_verification_timed_out")));
    }, 120_000);
    const onResult = (event) => {
      if (event.source !== window.top || event.origin !== parentOrigin) {
        return;
      }
      const result = event.data && typeof event.data === "object" ? event.data : null;
      if (
        result?.type !== "elastos.home.passkey-step-up.result/v1"
        || result.requestId !== requestId
      ) {
        return;
      }
      window.clearTimeout(timeout);
      window.removeEventListener("message", onResult);
      const stepUpToken = readText(result.stepUpToken);
      const expectedKeys = stepUpToken
        ? ["type", "requestId", "stepUpToken"]
        : ["type", "requestId", "error"];
      if (!hasExactKeys(result, expectedKeys)) {
        reject(new Error(say.english("system.passkey_verification_returned_an_invalid")));
        return;
      }
      if (stepUpToken) {
        resolve(stepUpToken);
        return;
      }
      const error = new Error(readText(result.error) || say.english("system.passkey_verification_failed"));
      if (/Passkey verification was cancelled/i.test(error.message)) {
        error.name = "AbortError";
      }
      reject(error);
    };
    window.addEventListener("message", onResult);
    window.top.postMessage({
      type: "elastos.home.passkey-step-up.request/v1",
      requestId,
      homeToken,
      operation,
      request,
    }, parentOrigin);
  });
}

function shellHeaders(extra) {
  return Object.assign(
    apiHomeToken.length > 0 ? { "x-elastos-home-token": apiHomeToken } : {},
    extra || {},
  );
}

function normalizeAppearanceHex(value) {
  return typeof window.elastosTheme?.normalizeHex === "function"
    ? window.elastosTheme.normalizeHex(value)
    : "";
}

function hasExactKeys(value, expectedKeys) {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const actual = Object.keys(value).sort();
  const expected = [...expectedKeys].sort();
  return actual.length === expected.length
    && actual.every((key, index) => key === expected[index]);
}

function readText(value) {
  return typeof value === "string" ? value.trim() : "";
}

/**
 * Home's own sentence without the number in front of it. A code, a page or a
 * helper's bare words are no sentence for a person, so they stay as they are.
 */
function homeSentence(message) {
  const answer = agentReply({ message });
  const whole = /^[A-Z][^{}<>]*[.!?]$/.test(answer);
  return whole && !/\b(?:internet|networks?|carrier|DID|RPC)\b/i.test(answer) ? answer : message;
}

function publicSystemError(value, fallback) {
  const answer = readText(value && value.message ? value.message : value);
  // Home says this to an owner who signed in with a wallet.
  if (answer.includes(say.english("system.sign_in_with_your_passkey_to_do_this"))) return say("system.sign_in_with_your_passkey_to_do_this");
  const message = homeSentence(answer);
  if (/recovery kit password|wrong password|password required|incorrect password/i.test(message)) return message;
  const named = recoveryRefusal(message);
  if (named && (named !== message || recoveryRefusal(say.english("system.request_failed_409_message", { message })) === message)) {
    return say.again(named);
  }
  if (!message || /\b(schema|projection|provider|adapter|capability|affordance|runtime-owned|launch token|hostcall|request failed|failed to fetch|unauthorized|forbidden|[45]\d\d)\b|engine_[a-z_]+/i.test(message)) {
    return fallback;
  }
  return say.again(message);
}

const HOSTED_KEY_CHECK_PENDING = say("system.approve_this_connection_in_inbox_then_check");
const HOSTED_KEY_REJECTED = say("system.the_provider_rejected_this_key");
// What a new online model may send in a day until its owner chooses. Runtime copy: api/hosted_limits.rs.
const USUAL_DAILY_REQUESTS = 500;
const HOSTED_SETUP_REFUSALS = [
  say.english("system.online_ai_models_are_off_because_their"),
  say.english("system.online_ai_models_are_off_on_this_computer_its"),
];

function hostedSetupRefusal(detail) {
  return say.again(HOSTED_SETUP_REFUSALS.find(text => detail === text || detail === say.english("system.request_failed_400_text", { text })));
}

const HOSTED_KEY_CHECK_OUTCOMES = [
  // Runtime copy: api/gateway_home_system_ai_provider.rs and gateway.rs system_error_response.
  [/www is off\./, say("system.www_is_off_open_system_models_web_access")],
  [/This host is not allowed\./, say("system.this_host_is_not_allowed_open_system_models")],
  [/The www policy is unavailable\./, say("system.the_www_policy_is_unavailable_open_system")],
  [/Approve this hosted connection in Inbox/, HOSTED_KEY_CHECK_PENDING],
  [/The hosted connection request was denied\./, say("system.this_connection_was_denied_in_inbox_try_again")],
  [/Hosted access was denied or ended\./, say("system.this_connection_was_denied_or_ended_review")],
  [/Hosted HTTPS was ended on this Home\./, say("system.hosted_access_was_ended_check_the_key_again")],
  [/Runtime blocked this hosted route\./, say("system.this_home_blocked_the_route_to_the_host")],
  [/Hosted HTTPS could not reach the host\./, say("system.could_not_reach_the_host_check_this_computers")],
  [/Hosted external HTTPS is paused/, say("system.online_ai_models_do_not_work_on_this_home_yet")],
  [/^request failed: 400 invalid (OpenRouter|Venice) key$/i, HOSTED_KEY_REJECTED],
  [/^request failed: 500 (OpenRouter|Venice) validation unavailable$/i, say("system.the_provider_sent_an_unexpected_response_try")],
  [/^request failed: 403 (admin passkey required|proof-bound passkey session required|.*fresh passkey|.*passkey step-up)/i, say("system.sign_in_with_an_admin_passkey_to_check_keys")],
];

function hostedProviderValidationError(value) {
  const message = readText(value && value.message ? value.message : value);
  const refusal = hostedSetupRefusal(message);
  if (refusal) return refusal;
  for (const [pattern, text] of HOSTED_KEY_CHECK_OUTCOMES) {
    if (pattern.test(message)) return text;
  }
  return say("system.this_home_could_not_check_the_key_try_again");
}

function showError(error) {
  if (!errorNode) {
    return;
  }
  errorNode.hidden = false;
  errorNode.textContent = publicSystemError(error, say("system.system_could_not_be_loaded"));
}

function showNotSaved(words) {
  if (!errorNode) return;
  errorNode.hidden = false;
  errorNode.textContent = words;
  errorNode.scrollIntoView?.({ block: "nearest" });
}

function clearError() {
  if (!errorNode) {
    return;
  }
  errorNode.hidden = true;
  errorNode.textContent = "";
}
}

// The page that the tests open by itself has this mark. Home's page has not.
if (globalThis.document?.body?.dataset.system === "alone") {
  startSystem({ document, window, fetch: (...asked) => fetch(...asked), setTimeout: (...asked) => setTimeout(...asked),
    clearTimeout: (timer) => clearTimeout(timer) });
}
