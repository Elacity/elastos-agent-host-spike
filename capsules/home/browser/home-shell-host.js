import "./words.js";
import { homeKeysChanging, homeKeysWanted, homeLockStatus, manageHomeKeys } from "./home-keys.js";
import { topQuestion } from "./home-top-question.js";
import {openWalletSigninEntry} from './wallet-signin-window.mjs?v=wallet-signin-4';
import {selectConnectedWalletConnect} from './wallet-signin-connector.mjs?v=wallet-signin-4';
import { handleWalletSigninRequest } from "./wallet-signin-host.mjs?v=wallet-signin-4";
import { walletSigninApi } from "./wallet-signin-view.mjs?v=wallet-signin-4";
import {
  activeShellRoot,
  activeShellFrame,
  homeShellBootMask,
  shellHostRecovery,
  shellHostRecoveryTitle,
  shellHostRecoveryCopy,
  shellHostRecoveryDetail,
  shellHostRecoveryHomeButton,
  shellHostRecoveryReloadButton,
  shellHostRecoverySignOutButton,
  shellHostRecoveryTerminalButton,
  shellHostRecoverySystemButton,
  HOME_GUI_SHELL_ID,
  HOME_SHELL_HOST_ID,
  SYSTEM_APP_ID,
  homeActiveShellName,
  homeAuthorityToken,
  hasHomeAuthorityToken,
  getHomeAuthorityToken,
  clearHomeAuthorityToken,
  shellState,
  fetchJson,
  createHomeBackgroundImageReader,
  createHomeAuthorityCheck,
  targetById,
} from "./shell-core.js?v=home-wallpaper-20261030b";
import { refusal, startHomeFrame } from "./home-frame.js?v=home-31-2";
import { createHomeView, homeViewFacts } from "./home-view-frame.js?v=home-31-1";
import { HOME_DESK_SHELL_ID, createHomeDesk } from "./home-desk-host.js?v=home-31-1";
import { deskRoute } from "./home-desk-stage.js";
import {
  abortHomeLock,
  abortHomeSessionRefresh,
  addAccountPasskey,
  bindHomeUnlock,
  hideHomeUnlock,
  newOwnerName,
  clearUnlockStatus,
  lockedHere,
  recall,
  rememberLockedHere,
  rememberPerson,
  signInOnFace,
  unlockFaceVisible,
  releaseHomeUnlock,
  homeLockSignal,
  homeSignInIsIdle,
  homeSignInRanOut,
  homeSignsOut,
  isHomeAuthError,
  refreshHomeSession,
  renewHomeLockAbort,
  canRequestAppPasskeyStepUp,
  requestPasskeyStepUp,
  profileReadinessActionTarget,
  showHomeUnlock,
  manageWalletSignin,
  closeWalletSignin,
  dropRecovery,
  signOutHome,
  startHomeCliMintWatch,
  stopHomeCliMintWatch,
  takeBackCopies,
} from "./shell-auth.js?v=home-sixth-1";
import {
  notifyOpenWallets,
  walletEffectForHome,
} from "./home-wallet-connector-host.js?v=home-sync202-1";
import {
  copyHomeRecoveryKey,
  createHomeClipboardFrameState,
  createHomeClipboardHost,
  createHomeClipboardPrompt,
  COPIED_KEY,
  copyShownText,
  homeClipboardTargetSupported,
} from "./home-clipboard-host.js?v=home-31-1";
import { loadOrCreateHomeBrowserContextId } from "./home-browser-context.js?v=home-20260805a";
import {
  FORM_FACTOR_MESSAGE,
  applyPhoneViewport,
  bindKeyboardInsetRelay,
} from "./home-keyboard-inset.js?v=home-20261231a";
import {
  clearOlderWorkers,
  createHomeAway,
  createHomeLinkStatus,
  isGatewayUnreachable,
  keepAwayPage,
  lookForHome,
  LINK_RETRY_MS,
} from "./home-link-status.js?v=home-away-2";
import {
  createHomeExternalLinkPrompt,
  requestHomeSharedContent,
  openHomeSharedFile,
  EXTERNAL_LINK_REQUEST_SCHEMA,
  HOME_OPEN_EXTERNAL_TYPE,
  MAX_EXTERNAL_LINK_LENGTH,
} from "./home-external-link.js?v=home-person-switch-5";
import { homesOwnPageQuery } from "./home-own-page.js?v=home-20261227a";
import {
  SCREEN_MESSAGE,
  createScreenFrames,
  fileTarget,
  asWindow,
  isScreenRoute,
  pageQuery,
  pageStart,
  readScreenMessage,
} from "./home-screen-frames.js?v=home-20261227b";
import { createLaterPart, lateFile, styleSheet } from "./home-later-part.js";

// Home binds the permission return to the verified Browser frame that asked.
let browserInternetRequester = null;

const SUMMARY_REFRESH_DEBOUNCE_MS = 150;
const SUMMARY_REFRESH_RETRY_MS = 700;
const DESKTOP_ASK_AGAIN_MS = 5_000;
const HOME_EVENTS_WAIT_MS = 25_000;
const HOME_EVENTS_RETRY_MS = 2_000;
const HOME_EVENTS_MAX_RETRY_MS = 30_000;
const HOME_EVENTS_RECONNECT_TIMEOUT_MS = 10_000;
// A page that nobody sees needs no news. It asks for everything when it is shown again.
const HOME_EVENTS_HIDDEN_MS = 60_000;
const HOME_EVENTS_POLL_TIMEOUT_MS = HOME_EVENTS_WAIT_MS + HOME_EVENTS_RECONNECT_TIMEOUT_MS;
const HOME_EVENTS_STREAM_URL = "/api/apps/home/events/stream";
const SESSION_REFRESH_MS = 10 * 60 * 1000;
const SESSION_CHECK_MS = 10_000;
let sessionCheckInFlight = null;
let sessionCheckStartedAt = 0;
// Another tab or System ended the sign-in, and Home has not answered a question from after that yet.
let signInEndedElsewhere = false;
const ACTIVE_SHELL_HINT_KEY = "elastos.home.active-shell-hint";
const ACTIVE_SHELL_READY_TIMEOUT_MS = 5_000;
const HOME_CLI_SHELL_ID = "home-cli";
const OPAQUE_CAPSULE_ORIGIN = "null";
const OPAQUE_FRAME_TARGET = "*";
const MAX_LAUNCHED_APP_CONTEXTS = 128;
const BROWSER_AUTHORITY_RENEWAL_GUI_TIMEOUT_MS = 30_000;
const BROWSER_AUTHORITY_RENEWAL_TIMEOUT_MS = 35_000;
const BROWSER_AUTHORITY_RENEWAL_REQUEST_TYPE =
  "elastos.home.browser-authority-renew.request/v1";
const BROWSER_AUTHORITY_RENEWAL_RESULT_TYPE =
  "elastos.home.browser-authority-renew.result/v1";
const HOME_GUI_AUTHORIZED_ATTACHMENT_SCHEMA =
  "elastos.home.authorized-target-attachment/v1";
// The one for wallets on a phone has a window. Home itself speaks with a wallet
// of this browser, after its own question (home-wallet-question.js).
const WALLET_CONNECTOR = "wallet-walletconnect";
const WALLET_CONNECTIONS = new Set(["wallet-metamask", "wallet-unisat", WALLET_CONNECTOR]);
// Made when Home first asks for the wallet, and so is its file.
let walletQuestion = null;
const walletQuestionFile = lateFile((_, alone) => import(`./home-wallet-question.js${alone}`));
// Each question of the sealed Wallet with the window that it is for, from the
// moment it is asked. One that ends while it is still on its way never opens.
const walletQuestions = new Map();
function endWalletQuestions(ends) {
  for (const { owner, controller } of walletQuestions.values()) if (ends(owner)) controller.abort();
}
const homeWalletQuestion = ({ createWalletQuestion }) => walletQuestion ||= createWalletQuestion({
  document,
  passkey: requestPasskeyStepUp,
  confirm: ({ id, ...shown }) => fetchJson(
    `/api/apps/home/wallet-connector/approvals/${encodeURIComponent(id)}/confirm`,
    { method: "POST", body: JSON.stringify(shown) },
  ),
  wallets: (connector, token, action, options) => walletEffectForHome(connector, token, action,
    { ...options, broadcast: broadcastHomeRuntimeEvents }),
  copy: copyHomeRecoveryKey,
});
// Wallet opens it, and Inbox leads back to it after its question.
const opensWalletConnector = (from, target) => target === WALLET_CONNECTOR && ["wallet", "inbox"].includes(from);
// Home leaves these out of its list of apps (`is_home_visible_target`). Each
// opens a window of its own.
const UNLISTED_WINDOW_TARGETS = new Set([WALLET_CONNECTOR, "home-agent"]);
const SHELL_MESSAGE_OPEN_TARGET_SOURCES = Object.freeze({
  assistant: new Set(["marketplace", "system", "inbox"]),
  "home-agent": new Set(["marketplace", "system", "inbox"]),
  browser: new Set(["library", "inbox"]),
  "wallet-walletconnect": new Set(["inbox"]),
  "chat-room": new Set(["library", "people", "inbox"]),
  "gba-emulator": new Set(["library"]),
  "media-viewer": new Set(["library"]),
  "home-cli": "visible-target",
  "home-gui": "visible-target",
  inbox: "visible-target",
  library: new Set(["archive-manager", "creator", "documents", "elacity-player", "elacity-reader", "file-viewer", "gba-emulator", "library", "system"]),
  marketplace: "runtime-target",
  people: new Set(["chat-room", "inbox", "system"]),
  system: "visible-target",
  "wallet": new Set(["wallet-walletconnect", "system"]),
});
// An app that is a part of another one: it is in no list, and only its owner
// app opens it, with one of these queries.
const PARTS_OF_AN_APP = Object.freeze({
  system: Object.freeze({ services: Object.freeze({ view: ["mine", "people"] }) }),
});
const SHELL_MESSAGE_DELIVER_TARGET_SOURCES = Object.freeze({
  "chat-room": new Set(["documents"]),
  library: new Set(["browser", "chat-room"]),
});
const launchedAppContexts = new Map();
// Archive, Sharing and the viewers are launchable but not in the Home summary,
// so the GUI may launch one only for the exact open its owner app just asked for.
const ownerLaunchGrants = [];
const OWNER_LAUNCH_GRANT_MS = 15000;
const OWNER_LAUNCH_GRANT_LIMIT = 8;
const pendingBrowserAuthorityRenewals = new Map();
let homeEventsReconnectAttempts = 0;
let homeEventsReconnectInFlight = null;
let homeEventsReconnectController = null;
let homeEventsChannelActive = true;
let homeEventsChannelGeneration = 0;
let homeEventsPollController = null;
const pendingActiveShellReady = {
  target: "",
  route: "",
  timer: 0,
};
const stalledActiveShellReady = {
  target: "",
  route: "",
};
// The apps that may ask Home for the second way to open a file.
// Its page comes with the first question of this kind.
const outsideCopyFile = lateFile((again) => import(`./home-outside-copy.js?v=file-viewer-1${again}`));
const homeOutsideCopy = createLaterPart(async () => (await outsideCopyFile()).createHomeOutsideCopy({
  otherSheetShown: () => homeShareDialog?.open || !homeLinkPromptRoot.hidden || !homeClipboardPromptRoot.hidden,
}));
const homeClipboardPromptRoot = document.querySelector("#home-clipboard-prompt");
const homeLinkPromptRoot = document.querySelector("#home-link-prompt");
const homeShareDialog = document.querySelector("#home-share");
const homeClipboardPrompt = createHomeClipboardPrompt({
  root: homeClipboardPromptRoot,
  title: document.querySelector("#home-clipboard-title"),
  copy: document.querySelector("#home-clipboard-copy"),
  allowButton: document.querySelector("#home-clipboard-allow"),
  cancelButton: document.querySelector("#home-clipboard-cancel"),
  otherSheetShown: () => homeShareDialog?.open || !homeLinkPromptRoot.hidden || homeOutsideCopy.shown,
});
const homeClipboardHost = createHomeClipboardHost({
  prompt: homeClipboardPrompt,
});
const homeExternalLinkPrompt = createHomeExternalLinkPrompt({
  root: homeLinkPromptRoot,
  appName: document.querySelector("#home-link-app"),
  host: document.querySelector("#home-link-host"),
  address: document.querySelector("#home-link-address"),
  openButton: document.querySelector("#home-link-open"),
  cancelButton: document.querySelector("#home-link-cancel"),
  eyebrow: document.querySelector("#home-link-kind"),
  title: document.querySelector("#home-link-title"),
  asker: document.querySelector("#home-link-copy"),
  size: document.querySelector("#home-link-size"),
  status: document.querySelector("#home-link-status"),
  openSharedFile: (file, signal) => openHomeSharedFile(file, { openTarget: openTargetFromHomeGui, signal }),
  // The same source the Assistant face uses: the Browser target is in this
  // Home's summary. Home GUI opens it as the Assistant does, reusing the one
  // Browser window; the command carries only the confirmed address.
  browserAvailable: homeGuiCanOpenBrowser,
  openInBrowser: (url) => {
    openTargetFromHomeGui("browser", { query: { url } }).catch((error) => {
      console.error("home could not open the link in Browser", error);
    });
  },
  isLive: externalLinkSenderIsLive,
  otherSheetShown: () => homeShareDialog?.open || !homeClipboardPromptRoot.hidden || homeOutsideCopy.shown,
});
const webAccessFile = lateFile((_, alone) => import(`./web-access-confirm.js${alone}`));
// "Share" in an app of Home: the app names the file, this sheet does the rest.
const shareFile = lateFile((again) => import(`./home-share-file.js?v=share-one-person-1${again}`));
const homeShareSheet = createLaterPart(async () => {
  const [part] = await Promise.all([shareFile(), styleSheet("./home-share-file.css")]);
  return Object.assign(part.createHomeShareSheet({
  dialog: homeShareDialog,
  fetchJson,
  openPeople: () => {
    openTargetFromHomeGui("people").catch((error) => console.error("home could not open People", error));
  },
  openChat: (conversation) => {
    openTargetFromHomeGui("chat-room", { query: { conversation_id: conversation } })
      .catch((error) => console.error("home could not open Chat", error));
  },
  otherSheetShown: () => !homeClipboardPromptRoot.hidden || !homeLinkPromptRoot.hidden || homeOutsideCopy.shown,
  }), { requestedShare: part.requestedShare, asksForSharedFiles: part.asksForSharedFiles });
});
const homeUpdateBar = document.querySelector("#home-update-bar");
const homeUpdateText = document.querySelector("#home-update-bar p");

function hideHostBootMask() {
  if (!homeShellBootMask) {
    return;
  }
  homeShellBootMask.hidden = true;
  homeShellBootMask.setAttribute("aria-hidden", "true");
}

function clearActiveShellFrameSource() {
  homeView.hide();
  homeDesk.hide();
  if (!activeShellFrame) {
    return;
  }
  activeShellFrame.hidden = true;
  // An empty place is not made empty again.
  const source = activeShellFrame.getAttribute("src");
  if (source && source !== "about:blank") activeShellFrame.src = "about:blank";
  activeShellFrame.dataset.route = "";
}

function showHostBootMask() {
  if (!homeShellBootMask) {
    return;
  }
  homeShellBootMask.hidden = false;
  homeShellBootMask.setAttribute("aria-hidden", "true");
}

async function switchToHomeGuiAndOpenTarget(context, target, options = {}) {
  await activateDesktopShell();
  await openTargetFromHomeGui(target, options);
}

// `start`: the person pressed "Connect" for this wallet, so its window begins with
// it. A window that opens in any other way waits for a press of its own.
const connectorStarts = new Map();
async function launchWalletConnectorFromTrustedSource(context, target, start = false, requestId = "") {
  if (
    context.kind !== "app-frame" ||
    !opensWalletConnector(context.targetId, target)
  ) {
    throw new Error(say.english("home.home_denied_the_wallet_connector_launch"));
  }
  if (!start && !requestId) return openSigninConnector(target);
  // Share the opening window, but still deliver a newer request to it.
  let opening = connectorStarts.get(target);
  if (opening && !requestId) return opening;
  if (!opening) {
    opening = signinConnectorWindow().finally(() => connectorStarts.delete(target));
    connectorStarts.set(target, opening);
  }
  const opened = await opening;
  if (opened.tell && currentSigninConnector(opened)) {
    await opened.tell(requestId ? { request_id: requestId } : { start: "1" });
    return opened;
  }
  if (currentSigninConnector(opened)) {
    opened.source.postMessage({ type: "home:wallet-connector-event", connectorId: target,
      event: requestId ? "select-request" : "start", value: requestId || null }, OPAQUE_FRAME_TARGET);
  }
  return opened;
}

async function openSigninConnector(target) {
  if(target==='wallet') {
    requireHomeGuiActive(say("home.open_wallet"));
    return openWalletSigninEntry({post:postToActiveShell,source:()=>activeShellFrame?.contentWindow,
      desktopToken:()=>homeLaunchTokenFromRoute(activeShellFrame?.dataset.route||activeShellFrame?.getAttribute('src')||''),
      context:token=>{const c=launchedAppContexts.get(token);return c?.expiresAt>Date.now()?c:null;}});
  }
  if(target!==WALLET_CONNECTOR)throw new Error(say.english("home.unknown_wallet_connector"));
  requireHomeGuiActive(say("home.launch_wallet_connector"));
  const prior=[...launchedAppContexts.entries()].find(([,c])=>c.targetId===target&&c.source&&!c.source.closed&&c.expiresAt>Date.now());
  if(prior) {
    const [homeToken,context]=prior;
    const focus=()=>postToActiveShell({type:'home:gui-command',command:'focus-window',homeToken});focus();
    return {homeToken,source:context.source,isOpen:()=>currentSigninConnector({homeToken,source:context.source}),focus,close:()=>closeHomeGuiWindow(homeToken)};
  }
  const launched = await launchHomeTarget(target);
  const descriptor = walletConnectorAttachmentDescriptor(target, launched);
  requireHomeGuiActive(say("home.attach_wallet_connector"));
  if (!postToActiveShell({
    type: "home:gui-command",
    command: "attach-authorized-target",
    descriptor,
  })) {
    throw new Error(say.english("home.home_gui_did_not_accept_the_wallet_connector"));
  }
  const token=homeLaunchTokenFromRoute(launched.route);return {close:()=>closeHomeGuiWindow(token),isOpen:()=>launchedAppContexts.has(token),focus:()=>postToActiveShell({type:'home:gui-command',command:'focus-window',homeToken:token})};
}

async function signinConnectorWindow() {
  const target=WALLET_CONNECTOR;
  const existing=()=>[...launchedAppContexts.entries()].find(([,c])=>c.targetId===target&&c.source&&!c.source.closed&&c.expiresAt>Date.now());
  const prior=existing();
  if(prior)postToActiveShell({type:'home:gui-command',command:'focus-window',homeToken:prior[0]});
  const opened=!prior?await openSigninConnector(target):null;
  const deadline=Date.now()+15000;
  while(!existing()) {if(opened?.isOpen()===false)throw new Error(say.english("home.wallet_window_closed"));if(Date.now()>deadline)throw new Error(say.english("home.wallet_window_did_not_open"));await new Promise(resolve=>setTimeout(resolve,50));}
  const [homeToken,context]=existing();
  const tell=context.screens?value=>tellDrawnConnector(target,homeToken,context.capsuleId,value):null;
  return {homeToken,source:context.source,tell,created:!prior,close:()=>opened?.close(),focus:()=>postToActiveShell({type:'home:gui-command',command:'focus-window',homeToken})};
}
// The run of a connector that Home draws hears its start value from Home.
async function tellDrawnConnector(target,homeToken,run,value) {
  const told=await launchHomeTarget(target,{start:JSON.stringify(value),open_run:run});
  const unused=homeLaunchTokenFromRoute(told.route);
  if(unused&&unused!==homeToken&&!launchedAppContexts.get(unused)?.source)retireLaunchedAppContext(unused);
}
function currentSigninConnector(context) {
  const active=launchedAppContexts.get(context.homeToken);return active?.source===context.source&&active.expiresAt>Date.now()&&!context.source.closed;
}

const frameTimers = {
  setInterval: (callback, delay) => window.setInterval(callback, delay),
  setTimeout: (callback, delay) => window.setTimeout(callback, delay),
  clearTimeout: (timer) => window.clearTimeout(timer),
};

// Terminal and any later view that is a sealed app is drawn here.
const homeView = createHomeView(
  document.getElementById("home-view-frame"),
  document.getElementById("home-view-frame-status"),
  {
    // The view is never the app that the panel shows.
    read: async (app, signal, after) => {
      const frame = await readHomeFrame(app, signal, after);
      // Home is open when there is something to see.
      if (frame?.nodes?.length) globalThis.homeArrival?.end();
      return frame;
    },
    press: (sent) => pressHomeV2Frame(sent, sent.app),
    submit: (body) => sendFrameInput("submit", body),
    change: (body) => sendFrameInput("change", body),
    checkAuthority: createHomeAuthorityCheck,
    timers: frameTimers,
    act: actForHomeView,
    again: () => requestShellSummaryRefresh({ reason: "home-view-ended", delay: 0 }),
    failed: (target) => {
      homeView.hide();
      showActiveShellError(target, say("home.the_view_ended"));
    },
  },
);

// The Desktop: a sealed view that decides, and a part of this page that draws it.
const homeDesk = createHomeDesk({
  launch: (target, query) => launchHomeTarget(target, query),
  // The part of this page that draws it. Its name is known here alone, and no door
  // of Home takes it.
  desktop: () => {
    const launched = { target: HOME_GUI_SHELL_ID, attach_kind: "iframe", expires_at: Infinity,
      route: deskRoute(window.location.origin, `desk-${window.crypto.randomUUID()}`) };
    rememberLaunchedAppContext(launched, createHomeBackgroundImageReader(), createHomeAuthorityCheck());
    return launched;
  },
  fetch: (url, init) => fetch(url, init),
  token: getHomeAuthorityToken,
  post: postToActiveShell,
  // The app in a window of the desktop is not the one that the panel shows.
  read: (app, ...how) => {
    watchAppQuestions();
    return readHomeFrame(app, ...how);
  },
  press: pressHomeV2Frame,
  send: sendFrameInput,
  copy: (text) => copyShownText(text),
  choose: (choice) => chooseForWindow(choice),
  timers: frameTimers,
  document,
  failed: (error) => {
    clearLaunchedAppContexts();
    shellState.activeShellRootRoute = "";
    clearActiveShellFrameSource();
    showActiveShellError(HOME_GUI_SHELL_ID, error);
  },
});

// What a person opened while the desktop was not there, until it can take it.
let openOnDesktop = null;
// The desktop that has said that it is there: before that it hears nothing.
let readyDesktop = "";

// Home's own page for System on the screen that says that the desktop did not open.
const settingsFile = lateFile((_, alone) => import(`./home-settings.js${alone}`));
let homeSettingsComing = null;
let homeSettings = null;
function openSettingsHere(query = {}, opener = null) {
  homeSettingsComing ??= settingsFile().then(({ createHomeSettings }) => (homeSettings = createHomeSettings({
    place: document.querySelector("#home-settings"),
    launch: async (asked) => {
      const launched = await launchHomeTarget(SYSTEM_APP_ID, { ...asked, view: "page" }, { inWindow: true });
      if (launched?.attach_kind !== "iframe" || !isSettingsRoute(launched.route)) throw new Error(say.english("home.the_view_did_not_start"));
      return launched.route;
    },
    ended: (route) => {
      const appToken = homeLaunchTokenFromRoute(route);
      const launched = launchedAppContexts.get(appToken);
      if (launched?.targetId === SYSTEM_APP_ID && !launched.screens) {
        void finishScreenClose(launched, { appToken, window: 0 }, false);
      }
      retireLaunchedAppContext(appToken);
    },
  })));
  homeSettingsComing.catch(() => { homeSettingsComing = null; });
  return homeSettingsComing.then((settings) => settings.open(query, opener));
}
const isSettingsRoute = (route) => new URL(route, window.location.href).pathname === "/apps/system/";

// An address of Home can name a section of System, as the ones of its former page do.
async function openAskedSettings() {
  if (!new URLSearchParams(window.location.search).has("settings")) return;
  const { settingsAskedBy } = await settingsFile();
  const query = settingsAskedBy(window.location.href);
  window.history.replaceState(window.history.state, "", window.location.pathname);
  if (!query) return;
  if (activeShellRecoveryVisible(HOME_GUI_SHELL_ID)) return void await openSettingsHere(query);
  await openThroughDesktop(SYSTEM_APP_ID, { query }).catch((error) => {
    console.warn("System opens without the desktop", error);
    return openSettingsHere(query);
  });
}

// The desktop can take it, or did not open.
function settleOpenOnDesktop(error) {
  const open = openOnDesktop;
  openOnDesktop = null;
  open?.(error);
}

// Terminal and the view have no windows for it. The desktop comes, and then the app.
function openThroughDesktop(target, options = {}) {
  const comes = homeGuiActive();
  if (comes && readyDesktop && readyDesktop === shellState.activeShellRootRoute) return openTargetFromHomeGui(target, options);
  return new Promise((resolve, reject) => {
    settleOpenOnDesktop(new Error(say.english("home.home_denied_this_open_target")));
    const mine = openOnDesktop = (error) => (error ? reject(error) : openTargetFromHomeGui(target, options).then(resolve, reject));
    // One that did not open is tried once more.
    const failed = activeShellRecoveryVisible(HOME_GUI_SHELL_ID);
    if (!comes || failed) activateDesktopShell({ again: failed }).catch((error) => { if (openOnDesktop === mine) settleOpenOnDesktop(error); });
  });
}

// The person pressed a button of the view, and the Runtime took the press.
async function actForHomeView({ kind, target }) {
  if (kind === "sign-out") return signOutFromRootShell();
  if (kind === "desktop") return activateDesktopShell();
  const context = { kind: "shell-frame", targetId: shellState.activeShellRootTarget };
  if (!canOpenTargetFromHomeMessage(context, target)) throw new Error(say.english("home.home_has_no_such_app"));
  if (OPENS_IN_TAB.has(target)) return void await openInTab(target, {}, context);
  await openThroughDesktop(target);
}

let shownV2App = "";
// What the app in the panel was opened with, such as a file in Documents.
let shownV2Query = {};
let refreshV2Frame = null;
const homeV2Frame = document.getElementById("home-v2-frame");
const homeV2FrameStatus = document.getElementById("home-v2-frame-status");

// The page counts what a person opens and closes in the panel. A launch answer
// counts only while neither happened after it. Home gets one launch after the
// other, so the last one asked for is the last one it starts. Each has the time
// the desktop waits, from the click on: Home's own 300 s and 15 s for the
// answer. One that still waits when the panel closes is not sent.
let v2Openings = 0;
let v2Newest = 0;
let v2Closings = 0;
let v2StepsBack = 0;
let v2LaunchTurn = Promise.resolve();
const V2_LAUNCH_DEADLINE_MS = 315_000;

// `opening` is the id of the running app that this launch opened; the panel shows
// only its frame. Of an installed app `id` is that same run, and `target` the app
// that a person opens.
function showV2App(id, opening = "", title = "", target = id) {
  const next = typeof id === "string" ? id : "";
  const changed = next !== shownV2App ||
    (next !== "" && opening !== (homeV2Frame?.dataset.opening || ""));
  shownV2App = next;
  if (!next) v2Closings += 1;
  if (!homeV2Frame) return;
  if (shownV2App) {
    homeV2Frame.dataset.app = shownV2App;
    homeV2Frame.dataset.title = typeof title === "string" ? title : "";
    homeV2Frame.dataset.openedAs = target;
    if (opening) homeV2Frame.dataset.opening = opening;
    else delete homeV2Frame.dataset.opening;
  } else {
    delete homeV2Frame.dataset.app;
    delete homeV2Frame.dataset.title;
    delete homeV2Frame.dataset.openedAs;
    delete homeV2Frame.dataset.opening;
  }
  if (changed) {
    homeV2Frame.dataset.frameEpoch = String(Number(homeV2Frame.dataset.frameEpoch || 0) + 1);
    if (homeV2FrameStatus) homeV2FrameStatus.textContent = "";
  }
  const back = homeV2Frame.dataset.behind === "true";
  delete homeV2Frame.dataset.behind;
  if (shownV2App) {
    // The refresh clears and hides what was shown before. The empty panel is
    // shown after it, because a hidden Close button cannot take the focus.
    if (typeof refreshV2Frame === "function") refreshV2Frame();
    homeV2Frame.hidden = false;
    const close = homeV2CloseButton(homeV2Frame);
    if ((changed || back) && close && typeof close.focus === "function") close.focus();
  } else {
    if (changed && typeof refreshV2Frame === "function") refreshV2Frame();
    homeV2Frame.hidden = true;
    if (homeV2FrameStatus) homeV2FrameStatus.textContent = "";
    if (typeof homeV2Frame.removeAttribute === "function") {
      homeV2Frame.removeAttribute("aria-labelledby");
    }
    clearHomeV2FrameDocument(homeV2Frame);
  }
  tellDesktopOfPanel();
}

// A frame that is still empty, or could not be read, is in front all the same.
function v2FrameInFront() {
  return Boolean(shownV2App && homeV2Frame && homeV2Frame.dataset.behind !== "true");
}

function tellDesktopOfPanel() {
  if (homeGuiActive()) postToActiveShell({ type: "home:gui-command", command: "covered", covered: v2FrameInFront() });
}

// The person brought something else forward on the desktop. The app goes on
// behind it with all that was typed, and its icon brings the panel back.
function stepHomeV2FrameBack() {
  v2StepsBack += 1;
  if (!v2FrameInFront()) return;
  homeV2Frame.dataset.behind = "true";
  tellDesktopOfPanel();
}

// Keep the panel and its drafts only if the same run still answers when this
// opening gets its turn. The app name alone could select a different run.
function bringHomeV2FrameBack(target, query) {
  if (target !== shownV2App || homeV2Frame?.dataset.behind !== "true" || homeV2Frame.hidden ||
      Object.keys(query).length > 0) return null;
  const { opening = "", title = "" } = homeV2Frame.dataset;
  if (!opening) return null;
  return { target, title, attach_kind: "component", capsule_id: target, opening, launch_status: "launched" };
}

function acceptStepInFront(context, data) {
  if (data?.type !== "home:step-in-front") return false;
  if (context?.kind !== "shell-frame" || context.targetId !== HOME_GUI_SHELL_ID ||
      !hasExactMessageKeys(data, ["type", "homeToken"])) return false;
  stepHomeV2FrameBack();
  return true;
}

function revokeHomeV2FrameUrls(node) {
  if (!node) return;
  const src = (typeof node.getAttribute === "function" && node.getAttribute("src")) || node.src;
  if (
    typeof src === "string" &&
    src.startsWith("blob:") &&
    typeof URL !== "undefined" &&
    typeof URL.revokeObjectURL === "function"
  ) {
    URL.revokeObjectURL(src);
  }
  if (!node.children) return;
  for (const child of Array.from(node.children)) revokeHomeV2FrameUrls(child);
}

function clearHomeV2FrameDocument(frame) {
  if (!frame || !frame.children) return;
  const kept = [];
  for (const child of Array.from(frame.children)) {
    if (child && child.dataset && child.dataset.framePart === "close") {
      kept.push(child);
      continue;
    }
    revokeHomeV2FrameUrls(child);
  }
  if (typeof frame.replaceChildren === "function") {
    frame.replaceChildren(...kept);
    return;
  }
  while (frame.firstChild && typeof frame.removeChild === "function") {
    frame.removeChild(frame.firstChild);
  }
  if (typeof frame.appendChild === "function") {
    for (const child of kept) frame.appendChild(child);
  }
}

function homeV2CloseButton(frame) {
  if (!frame || !frame.children) return null;
  for (const child of frame.children) {
    if (child && child.dataset && child.dataset.framePart === "close") return child;
  }
  return null;
}

function dismissHomeV2Frame() {
  showV2App("");
}

function acceptDesktopEscape(context, data) {
  if (!data || data.type !== "home:dismiss-v2-frame") return false;
  if (!context || context.kind !== "shell-frame" || context.targetId !== "home-gui") {
    return false;
  }
  const keys = Object.keys(data).sort().join(",");
  if (keys !== "homeToken,type") return false;
  // A question over the panel keeps it out of sight, and the press is not for it.
  if (!topQuestion() && homeV2Frame?.dataset.behind !== "true") dismissHomeV2Frame();
  return true;
}

function onHomeV2FrameEscape(event) {
  if (!v2FrameInFront() || homeV2Frame.hidden) return;
  if (!event || event.key !== "Escape") return;
  // The open question, picker or confirmation gets this press, with its native cancel event.
  if (topQuestion()) return;
  if (typeof event.preventDefault === "function") event.preventDefault();
  dismissHomeV2Frame();
}

function bindHomeV2FrameDismiss() {
  if (!homeV2Frame || homeV2Frame.dataset.v2Dismiss === "bound") return;
  homeV2Frame.dataset.v2Dismiss = "bound";
  const close = homeV2CloseButton(homeV2Frame);
  if (close && typeof close.addEventListener === "function") {
    close.addEventListener("click", () => {
      dismissHomeV2Frame();
    });
  }
  if (typeof homeV2Frame.addEventListener === "function") {
    homeV2Frame.addEventListener("keydown", onHomeV2FrameEscape);
  }
  if (typeof window !== "undefined" && typeof window.addEventListener === "function") {
    window.addEventListener("keydown", onHomeV2FrameEscape);
  }
}

bindHomeV2FrameDismiss();

// What a person wrote in Chat and did not send. A window that closes takes its
// page away, so this page remembers it until the sign-in ends, and gives it to
// the Chat that opens next. It is written nowhere else.
let chatDrafts = { person: "", pages: new Map() };
const MAX_CHAT_DRAFTS_LENGTH = 1024 * 1024;

function keepChatDrafts(person, page, drafts) {
  if (!person) return;
  if (chatDrafts.person !== person) chatDrafts = { person, pages: new Map() };
  const { pages } = chatDrafts;
  if (drafts !== null) {
    const known = Array.isArray(drafts) && drafts.every((draft) => Array.isArray(draft) && draft.length === 2
      && (draft[0] === null || typeof draft[0] === "string") && typeof draft[1] === "string");
    if (known && JSON.stringify(drafts).length <= MAX_CHAT_DRAFTS_LENGTH) pages.set(page, drafts);
    return;
  }
  // A page that has just opened asks. What other open windows hold stays theirs.
  const left = [...pages].filter(([other]) => other === page || other.closed);
  for (const [other] of left) pages.delete(other);
  const kept = left.flatMap(([, written]) => written);
  pages.set(page, kept);
  page.postMessage({ type: "home:chat-drafts", drafts: kept }, OPAQUE_FRAME_TARGET);
}

function chatTextLeft() {
  return [...chatDrafts.pages.values()].some((written) => written.length > 0);
}

function retireLaunchedAppContext(homeToken) {
  const context = launchedAppContexts.get(homeToken);
  if (!context) {
    return false;
  }
  cancelBrowserAuthorityRenewalsForToken(homeToken);
  if (context.capsuleId && context.capsuleId === shownV2App) showV2App("");
  cancelFrameRenewal(context);
  cancelLibraryPicker(context);
  homeClipboardHost.retireFrame(context.clipboardState);
  homeExternalLinkPrompt.retire(homeToken);
  homeOutsideCopy.retire(homeToken);
  homeShareSheet.retire(homeToken);
  endWalletQuestions((owner) => owner === context);
  launchedAppContexts.delete(homeToken);
  return true;
}

function clearLaunchedAppContexts() {
  clearPendingBrowserAuthorityRenewals();
  for (const context of launchedAppContexts.values()) {
    cancelFrameRenewal(context);
    cancelLibraryPicker(context);
    homeClipboardHost.retireFrame(context.clipboardState);
  }
  launchedAppContexts.clear();
  homeExternalLinkPrompt.clear();
  homeOutsideCopy.close();
  homeShareSheet.close();
  endWalletQuestions(() => true);
  homeSettings?.close({ quiet: true });
  showV2App("");
  homeDesk.hide();
  // Another person or shell does not wait behind these.
  v2LaunchTurn = Promise.resolve();
}

function cancelFrameRenewal(context) {
  const record = context.frameRenewalPending;
  if (!record) return;
  context.frameRenewalPending = null;
  window.clearTimeout(record.timeout);
  if (record.freshToken) retireLaunchedAppContext(record.freshToken);
}

function transferFrameAssociations(old, fresh, freshToken) {
  const oldToken = [...launchedAppContexts].find(([, context]) => context === old)?.[0];
  if (old.pickerRequest) {
    const record = old.pickerRequest;
    record.opener = fresh;
    record.openerToken = freshToken;
    fresh.pickerRequest = record;
    old.pickerRequest = null;
  }
  if (old.pickerOwner) {
    fresh.pickerOwner = old.pickerOwner;
    fresh.pickerOwner.pickerToken = freshToken;
    old.pickerOwner = null;
  }
  if (old.clipboardState) {
    fresh.clipboardState = old.clipboardState;
    fresh.clipboardState.homeToken = freshToken;
    if (fresh.clipboardState.inFlight) fresh.clipboardState.inFlight.homeToken = freshToken;
    old.clipboardState = null;
  }
  for (const record of pendingBrowserAuthorityRenewals.values()) {
    // Keep the original wire token to correlate the GUI's outstanding reply.
    if (record.frameToken === oldToken) record.frameToken = freshToken;
  }
  if (old.screens) fresh.screens = old.screens;
  for (const question of walletQuestions.values()) if (question.owner === old) question.owner = fresh;
  homeExternalLinkPrompt.transfer(oldToken, freshToken);
  homeOutsideCopy.transfer(oldToken, freshToken);
  homeShareSheet.transfer(oldToken, freshToken);
}

function settleFrameRenewal(old, record, error = null) {
  if (old.frameRenewalPending !== record) return false;
  old.frameRenewalPending = null;
  window.clearTimeout(record.timeout);
  if (error) {
    if (record.freshToken) retireLaunchedAppContext(record.freshToken);
  } else {
    const fresh = launchedAppContexts.get(record.freshToken);
    if (!homeSummarySignedIn(shellState.currentSummary)
      || record.principal !== shellState.currentSummary?.authority?.principal_id
      || record.proofBinding !== shellState.currentSummary?.authority?.proof_binding_id
      || launchedAppContexts.get(record.oldToken) !== old || old.source !== record.event.source
      || fresh?.targetId !== old.targetId || fresh.source || record.expiresAt <= Date.now()) {
      if (record.freshToken) retireLaunchedAppContext(record.freshToken);
      error = new Error(say.english("home.home_could_not_reopen_this_app_window"));
    } else {
      try {
        requireHomeGuiActive(say("home.reconnect_this_app"));
        fresh.frameRenewalCommit = { requestId: record.requestId, oldToken: record.oldToken };
        if (!postToActiveShell({ type: "home:gui-command", command: "renew-frame-authority",
          phase: "commit", requestId: record.requestId, homeToken: record.oldToken,
          launched: record.launched, expiresAt: record.expiresAt })) {
          throw new Error(say.english("home.home_gui_could_not_reopen_this_app"));
        }
        fresh.source = record.event.source;
        transferFrameAssociations(old, fresh, record.freshToken);
        for (const source of fresh.screens?.sources() || []) {
          if (source !== fresh.source) {
            source.postMessage({ type: "home:screen-token", homeToken: record.freshToken }, OPAQUE_FRAME_TARGET);
          }
        }
        retireLaunchedAppContext(record.oldToken);
      } catch (failure) {
        retireLaunchedAppContext(record.freshToken);
        error = failure;
      }
    }
  }
  replyToShellRequest(record.event, record.requestId, error ? null : record.launched, error);
  return true;
}

function retireSignedInHostPrompts() {
  stopHomeCliMintWatch();
  const webAccess = document.querySelector("#home-web-access");
  if (webAccess?.open) {
    webAccess.close("");
  }
  shellState.pendingAppliedShellTarget = "";
}

// Each closes without an answer, and what the person typed there goes with it.
function closeOpenDialogs() {
  for (const dialog of document.querySelectorAll("dialog")) {
    if (dialog.open) dialog.close();
  }
}

let homeHostLocked = false;
// What this page showed before the lock, so the next sign-in retires the
// windows of the person before it.
let summaryBeforeLock = null;
let ranOutNotice = "";
// Whether an owner or a guest is signed in. A locked Home tells them different things.
let signedInRole = "";

function enterHostAuthGate() {
  homeHostLocked = true;
  // Whoever signs in next, nothing from before comes back.
  chatDrafts = { person: "", pages: new Map() };
  // A look at Home that was about to be taken belongs to the session that ends.
  window.clearTimeout(shellState.summaryRefreshDebounceTimer);
  globalThis.homeArrival?.end();
  abortHomeLock();
  abortHomeSessionRefresh();
  clearHomeAuthorityToken();
  // Every open question ends, the wallet's too.
  closeWalletSignin();
  dropRecovery();
  retireSignedInHostPrompts();
  summaryBeforeLock = shellState.currentSummary ?? summaryBeforeLock;
  shellState.currentSummary = null;
  signedInRole = "";
  for (const prompt of document.querySelectorAll(".home-prompt")) {
    prompt.hidden = true;
    prompt.setAttribute("aria-hidden", "true");
  }
  closeOpenDialogs();
  document.body.dataset.homeAuthority = "unsigned";
  shellState.activeShellRootLaunchSeq += 1;
  resetActiveShellReadyState();
  shellState.activeShellRootTarget = "";
  shellState.activeShellRootRoute = "";
  shellState.activeShellRootHomeToken = "";
  rememberActiveShellHint(HOME_GUI_SHELL_ID);
  document.body.dataset.homeShell = "resolving";
  document.body.dataset.homeGui = "dormant";
  clearLaunchedAppContexts();
  if (activeShellRoot) {
    activeShellRoot.hidden = true;
    activeShellRoot.dataset.target = "";
  }
  clearActiveShellFrameSource();
  if (activeShellFrame) {
    activeShellFrame.title = say("home.active_home_shell");
  }
  hideShellHostRecovery();
  stopHomeEventChannel();
}

function currentSignedProfileDisplayName() {
  if (shellState.currentSummary?.authority?.signed_in !== true) {
    return "";
  }
  const displayName = shellState.currentSummary?.identity?.profile?.display_name;
  return typeof displayName === "string" ? displayName.trim() : "";
}

const HOME_UI_PREFERENCE_KEYS = Object.freeze({
  theme: new Set(["auto", "light", "dark"]),
  accent: new Set(["blue", "purple", "pink", "red", "orange", "yellow", "green", "graphite", "custom"]),
  dockAutoHide: new Set(["on", "off"]),
  sounds: new Set(["on", "off"]),
  focusMode: new Set(["on", "off"]),
  language: new Set(["auto", ...elastosWords.languages]),
});
const HOME_UI_PREFERENCE_DEFAULTS = Object.freeze({
  revision: 0,
  theme: "dark",
  accent: "blue",
  accentCustom: "#4f7fff",
  dockAutoHide: "off",
  sounds: "off",
  focusMode: "off",
  language: "auto",
});

function normalizeHomeUiAccentCustom(value) {
  const trimmed = typeof value === "string" ? value.trim() : "";
  if (!/^#[0-9a-f]{6}$/i.test(trimmed)) {
    return "";
  }
  return trimmed.toLowerCase();
}

// A Home from before languages says nothing; the browser's language then stays.
function homeSummaryLanguage(summary) {
  const language = summary?.appearance?.language;
  return HOME_UI_PREFERENCE_KEYS.language.has(language) ? language : HOME_UI_PREFERENCE_DEFAULTS.language;
}

function canonicalHomeUiPreferences(summary) {
  if (summary?.authority?.signed_in !== true) {
    return { ...HOME_UI_PREFERENCE_DEFAULTS };
  }
  const appearance = summary?.appearance;
  const revision = appearance?.revision;
  const theme = typeof appearance?.theme === "string" ? appearance.theme.trim() : "";
  const accent = typeof appearance?.accent === "string" ? appearance.accent.trim() : "";
  const accentCustom = normalizeHomeUiAccentCustom(appearance?.accent_custom);
  if (
    appearance?.schema !== "elastos.home.appearance/v1" ||
    !Number.isSafeInteger(revision) ||
    revision < 0 ||
    !HOME_UI_PREFERENCE_KEYS.theme.has(theme) ||
    !HOME_UI_PREFERENCE_KEYS.accent.has(accent) ||
    !accentCustom ||
    typeof appearance?.dock_auto_hide !== "boolean" ||
    typeof appearance?.sounds !== "boolean" ||
    typeof appearance?.focus_mode !== "boolean"
  ) {
    throw new Error(say.english("home.home_rejected_the_appearance_summary"));
  }
  return {
    revision,
    theme,
    accent,
    accentCustom,
    dockAutoHide: appearance?.dock_auto_hide === true ? "on" : "off",
    sounds: appearance?.sounds === true ? "on" : "off",
    focusMode: appearance?.focus_mode === true ? "on" : "off",
    language: homeSummaryLanguage(summary),
  };
}

function currentHomeUiPreferences() {
  return canonicalHomeUiPreferences(shellState.currentSummary);
}

function syncHomeUiPreferencesToActiveShell() {
  if (!shellState.currentSummary || activeShellRoot?.dataset?.target !== HOME_GUI_SHELL_ID) {
    return false;
  }
  return postToActiveShell({
    type: "home:shell-summary",
    summary: shellState.currentSummary,
  });
}

async function writeHomeUiPreference(key, value) {
  if (shellState.currentSummary?.authority?.signed_in !== true) {
    throw new Error(say.english("home.home_denied_the_appearance_preference"));
  }
  let payload = null;
  if (key === "theme" && HOME_UI_PREFERENCE_KEYS.theme.has(value)) {
    payload = { theme: value };
  } else if (key === "accent" && HOME_UI_PREFERENCE_KEYS.accent.has(value)) {
    payload = { accent: value };
  } else if (key === "accentCustom") {
    const accentCustom = normalizeHomeUiAccentCustom(value);
    if (accentCustom) {
      payload = { accent_custom: accentCustom };
    }
  } else if (key === "dockAutoHide" && HOME_UI_PREFERENCE_KEYS.dockAutoHide.has(value)) {
    payload = { dock_auto_hide: value === "on" };
  } else if (key === "sounds" && HOME_UI_PREFERENCE_KEYS.sounds.has(value)) {
    payload = { sounds: value === "on" };
  } else if (key === "focusMode" && HOME_UI_PREFERENCE_KEYS.focusMode.has(value)) {
    payload = { focus_mode: value === "on" };
  }
  if (!payload) {
    throw new Error(say.english("home.home_rejected_the_appearance_preference"));
  }
  const appearance = await fetchJson("/api/apps/home/appearance/preferences", {
    method: "POST",
    body: JSON.stringify(payload),
  });
  const currentPreferences = currentHomeUiPreferences();
  const nextPreferences = canonicalHomeUiPreferences({
    ...shellState.currentSummary,
    appearance,
  });
  if (shellState.currentSummary) {
    if (nextPreferences.revision >= currentPreferences.revision) {
      shellState.currentSummary = {
        ...shellState.currentSummary,
        appearance,
      };
      syncHomeUiPreferencesToActiveShell();
      return nextPreferences;
    }
    syncHomeUiPreferencesToActiveShell();
    return currentPreferences;
  }
  return nextPreferences;
}

function handleHomeUiPreferenceMessage(event, context, data) {
  const requestId = typeof data.requestId === "string" ? data.requestId.trim() : "";
  const action = typeof data.action === "string" ? data.action.trim() : "";
  const refuse = (words) => replyToShellRequest(event, requestId, null, new Error(words));
  if (
    context.kind !== "shell-frame" ||
    context.targetId !== HOME_GUI_SHELL_ID ||
    !requestId ||
    requestId.length > 128
  ) {
    refuse(say.english("home.home_denied_the_appearance_preference"));
    return;
  }
  if (action === "read") {
    if (!hasExactMessageKeys(data, ["type", "requestId", "homeToken", "action"])) {
      refuse(say.english("home.home_rejected_the_appearance_preference"));
      return;
    }
    try {
      replyToShellRequest(event, requestId, currentHomeUiPreferences());
    } catch (error) {
      replyToShellRequest(event, requestId, null, error);
    }
    return;
  }
  if (
    action !== "write" ||
    !hasExactMessageKeys(data, ["type", "requestId", "homeToken", "action", "key", "value"])
  ) {
    refuse(say.english("home.home_rejected_the_appearance_preference"));
    return;
  }
  const key = typeof data.key === "string" ? data.key.trim() : "";
  const value = typeof data.value === "string" ? data.value.trim() : "";
  writeHomeUiPreference(key, value)
    .then((preferences) => replyToShellRequest(event, requestId, preferences))
    .catch((error) => replyToShellRequest(event, requestId, null, error));
}

// The first Recovery Kit, with the session that Home renewed when it opened.
async function saveFirstRecoveryKit(password, without) {
  const { saveRecoveryKit } = await import(`./home-recovery-kit.js?try=${Date.now()}`);
  await refreshHomeSession();
  return saveRecoveryKit({ homeToken: getHomeAuthorityToken(), password, without, stepUp: requestPasskeyStepUp, fetchJson });
}

// System has the button. The passphrases are typed on this page only. A Home
// without one gets its first here.
async function changePassphrase() {
  if ((await homeLockStatus())?.kek_backend !== "passphrase-argon2id") return manageHomeKeys(arriveHome, undefined, { saveKit: saveFirstRecoveryKit });
  const { changeHomePassphrase } = await import(`./home-passphrase-change.js?try=${Date.now()}`);
  return changeHomePassphrase(requestPasskeyStepUp);
}

// System has this button too. What Home says at the press counts, not what
// System showed.
async function chooseOpening() {
  const { opens_by_itself, locked, kek_backend } = await homeLockStatus() || {};
  if (locked !== false || kek_backend !== "passphrase-argon2id") throw new Error(say.english("home.set_a_home_passphrase_first"));
  const { chooseHomeOpening } = await import(`./home-opens-by-itself.js?try=${Date.now()}`);
  return chooseHomeOpening(requestPasskeyStepUp, opens_by_itself === true);
}

// What System shows about the lock. None of it is a secret.
async function lockFacts() {
  const { kek_backend, opens_by_itself, not_covered } = await homeLockStatus() || {};
  return { passphrase: kek_backend === "passphrase-argon2id", opensByItself: opens_by_itself === true, notCovered: not_covered || "" };
}

// The owner sets the Home passphrase as the last step of setup and types it
// after each restart. Everyone else keeps the page as it is.
async function offerHomeKeys() {
  const current = createHomeAuthorityCheck();
  try {
    const headers = { "x-elastos-home-token": getHomeAuthorityToken() };
    const { passkeys } = await fetchJson("/api/auth/passkeys", { headers, cache: "no-store", signal: AbortSignal.timeout(10_000) });
    if (!passkeys?.some(row => row.current === true && row.role === "admin")) return;
    if (await homeKeysWanted()) await manageHomeKeys(arriveHome, undefined, homeKeyHelpers());
  } catch (error) {
    // No answer is no "no": a new Home can still be without its passphrase.
    console.warn("home keys check failed", error);
    window.setTimeout(() => current() && offerHomeKeys(), DESKTOP_ASK_AGAIN_MS);
  } finally {
    releaseHomeUnlock();
  }
}

// What Home keys needs from this page: the kit, the sheet for another
// passphrase, and the sign-in picture.
function homeKeyHelpers() {
  return {
    role: signedInRole,
    saveKit: saveFirstRecoveryKit,
    changePassphrase,
    signIn: () => void showHostAuthGate({ presentation: "prompt", preserveSignedProfileLabel: true }),
  };
}

// Wallet is loaded ahead, out of sight. It is no window until somebody opens it.
function appWindowOpen() {
  // A small app that the desktop draws has no launch of its own here.
  return Boolean(shownV2App) || (document.querySelectorAll?.("#home-desktop .desk-screen") || []).length > 0 || [...launchedAppContexts.values()].some((context) =>
    ![HOME_GUI_SHELL_ID, shellState.activeShellRootTarget].includes(context.targetId) && !context.ahead && context.source?.closed !== true);
}

// Lock Screen and Sign Out both close the open windows and forget what was not
// sent in Chat, so both ask first.
async function agreesToLeave(name) {
  const question = document.querySelector("#home-lock");
  // An open question is not answered yet, whichever of the two it asks.
  if (question.open) return false;
  if (!appWindowOpen() && !chatTextLeft()) return true;
  question.querySelector("h1").textContent = `${name}?`;
  question.querySelector("[value]").textContent = name;
  question.returnValue = "";
  const answered = new Promise((resolve) => question.addEventListener("close", resolve, { once: true }));
  question.showModal();
  await answered;
  return question.returnValue === "lock";
}

async function showHostAuthGate(options = {}) {
  // Home ends the session first and answers later. That answer would end the next sign-in too.
  if (homeSignsOut) return;
  // The first of the checks that find the sign-in over closes the windows.
  if (!homeHostLocked) {
    ranOutNotice = "";
    if (homeSignInRanOut()) {
      const closed = appWindowOpen();
      ranOutNotice = (closed ? (closed || chatTextLeft() ? say("home.your_sign_in_ended_after_12_hours_so_home") : say("home.your_sign_in_ended_after_12_hours_so_home_2")) : (closed || chatTextLeft() ? say("home.your_sign_in_ended_after_12_hours_text_you") : say("home.your_sign_in_ended_after_12_hours")));
    }
  }
  enterHostAuthGate();
  startShellTimers();
  const unlockReady = showHomeUnlock(homeUnlocked, {
    ...options,
    notice: options.notice || ranOutNotice,
    onFace: askKeysOnFace,
  });
  hideHostBootMask();
  await unlockReady;
}

// A locked Home with a passphrase asks for it on the sign-in picture: one field
// under the person's name. Whoever is not signed in yet is signed in first by the
// arrow. False when Home has something else to say.
async function askKeysOnFace() {
  const status = await homeLockStatus().catch(() => null);
  if (status?.locked !== true || status.kek_backend !== "passphrase-argon2id" || !unlockFaceVisible()) return false;
  const signedIn = hasHomeAuthorityToken();
  if (signedIn) clearUnlockStatus();
  // The prompt says this one itself.
  else if (status.lock_unfinished) clearUnlockStatus(status.lock_unfinished);
  await manageHomeKeys(arriveHome, undefined, { role: signedInRole, face: { signedIn, signIn: signInOnFace, idle: homeSignInIsIdle,
    why: lockedHere() ? say("home.home_was_locked_so_it_asks_once") : say("home.home_was_restarted_so_it_asks_once") } });
  return true;
}

async function homeUnlocked(response, flow) {
  const locked = await boot();
  // Home reloads after the passphrase and opens then.
  if (locked || flow?.enrollmentPurpose === "recover") return;
  const profileActionTarget = profileReadinessActionTarget(response, flow);
  if (profileActionTarget) {
    await activateDesktopShell();
    const query = { settings: "security" };
    if (flow?.enrollmentPurpose !== "create" &&
        response?.profile_readiness?.schema === "elastos.profile.readiness/v1" &&
        response.profile_readiness.status === "setup_required") {
      query.recovery = "import";
    }
    await openTargetFromHomeGui(profileActionTarget, { query });
  }
}

// Whose desktop is on the screen. Another tab may have signed in somebody else by now.
const shownPerson = () => shellState.currentSummary?.authority?.principal_id || "";
// This page's sign-in ends or is over. A late press would end the next one.
let reloads = false;
const leaves = () => homeSignsOut || homeHostLocked || reloads;

// Lock Screen ends the session before the sign-in picture shows, so a reload or
// a new tab asks for the passkey too. Open windows close with it, and what was
// written in Chat and not sent goes, also from a closed window.
async function lockScreen() {
  const person = shownPerson();
  if (leaves() || !await agreesToLeave(say("home.lock_screen_2")) || leaves()) return;
  let notice = "";
  try {
    notice = await signOutHome(person, { lock: true });
  } catch (error) {
    showShellHostRecovery(shellState.activeShellRootTarget, error, {
      title: say("home.home_did_not_lock"),
      copy: say("home.you_may_still_be_signed_in_reload_home_then"),
      stays: true,
    });
    return;
  }
  await showHostAuthGate({ presentation: "prompt", notice });
}

async function launchHomeTarget(target, query = {}, { renewHomeToken = "", inWindow = false } = {}) {
  const authorityCurrent = createHomeAuthorityCheck();
  const lockSignal = homeLockSignal();
  if (!renewHomeToken && (target === "gba-emulator" ||
      targetById(shellState.currentSummary, target)?.viewer === "gba-emulator")) {
    // A second window can ask to open the same game before the first is gone.
    const closing = [...launchedAppContexts.values()].map((app) => app.gameClosing).filter(Boolean);
    if (closing.length) {
      const closed = await Promise.all(closing);
      if (!authorityCurrent()) throw new Error(say.english("home.home_session_changed"));
      if (!closed.every(Boolean)) throw new Error(say.english("home.home_did_not_take_it"));
    }
  }
  const pickerOwner = target === "library" && query.pickerRequestId
    ? [...launchedAppContexts.values()].map((context) => context.pickerRequest)
      .find((record) => record?.id === query.pickerRequestId && currentLibraryPicker(record))
    : null;
  if (target === "library" && query.mode && query.mode !== "browse" && !pickerOwner) {
    throw new Error(say.english("home.open_a_new_library_picker_from_the_receiving"));
  }
  const back = !renewHomeToken && !inWindow && bringHomeV2FrameBack(target, query);
  const body = {
    target,
    query: {
      ...query,
      home_origin: window.location.origin,
    },
  };
  const readBackgroundImage = target === SYSTEM_APP_ID
    ? createHomeBackgroundImageReader() : null;
  // The request ends with the lock, and with its own deadline if it has one.
  const endsWith = (deadline) => {
    if (!deadline || !lockSignal) return deadline || lockSignal;
    const request = new AbortController();
    for (const signal of [lockSignal, deadline]) {
      if (signal.aborted) request.abort(signal.reason);
      else signal.addEventListener("abort", () => request.abort(signal.reason), { once: true });
    }
    return request.signal;
  };
  const send = (deadline) => fetchJson("/api/apps/home/launch", {
    method: "POST",
    signal: endsWith(deadline),
    ...(renewHomeToken ? { headers: { "x-elastos-browser-renew-token": renewHomeToken } } : {}),
    body: JSON.stringify(body),
  }).catch(error => {
    // A lost response or incomplete JSON can follow a successful launch.
    if (error?.name !== "AbortError" && !error.status) error.launchUnconfirmed = true;
    throw error;
  });
  // Only what is known to open elsewhere is no opening in the panel: a window,
  // the renewal of one, and Home's own shells.
  const panel = Boolean(back) || !renewHomeToken && !inWindow &&
    ![HOME_GUI_SHELL_ID, HOME_CLI_SHELL_ID, HOME_DESK_SHELL_ID].includes(target) &&
    !UNLISTED_WINDOW_TARGETS.has(target) &&
    targetById(shellState.currentSummary, target)?.attach_kind !== "iframe";
  // Each has a number of its own. One that is surely for the panel is the newest
  // from here on; another becomes it when its answer turns out to be.
  const number = ++v2Openings;
  if (panel) v2Newest = number;
  const closings = v2Closings;
  const stepsBack = v2StepsBack;
  if (panel) {
    const deadline = AbortSignal.timeout(V2_LAUNCH_DEADLINE_MS);
    const check = () => {
      if (!authorityCurrent()) throw new Error(say.english("home.home_session_changed"));
      if (closings !== v2Closings) throw new Error(say.english("home.closed_before_it_opened"));
      deadline.throwIfAborted();
    };
    v2LaunchTurn = v2LaunchTurn.catch(() => {}).then(async () => {
      check();
      if (back) {
        const frame = await readHomeFrame(back.opening, endsWith(deadline), undefined, true);
        check();
        if (!frame?.ended && frame?.nodes?.length) return back;
      }
      return send(deadline);
    });
  }
  const launched = asWindow(await (panel ? v2LaunchTurn : send()), window.location.origin, query);
  if (lockSignal?.aborted || homeHostLocked || !authorityCurrent()) {
    const error = new Error(say.english("home.home_is_locked"));
    error.name = "AbortError";
    throw error;
  }
  const capsuleId = typeof launched?.capsule_id === "string" ? launched.capsule_id : "";
  // An app that did not start has no right to remember, but it says why.
  const refused = launched?.launch_status && launched.launch_status !== "launched" && !homeLaunchTokenFromRoute(launched.route || "");
  if (launched?.attach_kind === "iframe" && !refused) {
    rememberLaunchedAppContext(launched, readBackgroundImage, authorityCurrent);
    if (pickerOwner) {
      const token = homeLaunchTokenFromRoute(launched.route);
      if (!currentLibraryPicker(pickerOwner) || pickerOwner.pickerToken) {
        retireLaunchedAppContext(token);
        throw new Error(say.english("home.this_library_request_is_no_longer_available"));
      }
      pickerOwner.pickerToken = token;
      launchedAppContexts.get(token).pickerOwner = pickerOwner;
    }
  }
  // A typed-frame app draws in the v2 frame without an iframe window. The frame
  // that shows stays at an iframe launch, a renewal, a launch with no capsule
  // id, one that something else was opened after, and one of a person who left.
  if (
    launched?.attach_kind === "component" &&
    launched.role !== "shell" &&
    capsuleId &&
    !renewHomeToken &&
    !inWindow &&
    number >= v2Newest &&
    closings === v2Closings &&
    authorityCurrent() &&
    (!launched.launch_status || launched.launch_status === "launched")
  ) {
    v2Newest = number;
    if (launched !== back) shownV2Query = query;
    showV2App(capsuleId, typeof launched.opening === "string" ? launched.opening : "", launched.title, target);
    // Something else was opened while this app started. It waits behind that.
    if (stepsBack !== v2StepsBack) stepHomeV2FrameBack();
  }
  if (inWindow && launched?.attach_kind === "component") homeDesk.opened(launched);
  return launched;
}

function homeGuiActive() {
  return activeShellTarget(shellState.currentSummary) === HOME_GUI_SHELL_ID &&
    shellState.activeShellRootTarget === HOME_GUI_SHELL_ID &&
    !!activeShellFrame?.contentWindow;
}

function requireHomeGuiActive(action) {
  if (!homeGuiActive()) {
    throw new Error(say.english("home.action_requires_active_home_gui_shell_id", { action, home_gui_shell_id: HOME_GUI_SHELL_ID }));
  }
}

function homeGuiCanOpenBrowser() {
  return homeGuiActive() && !!targetById(shellState.currentSummary, "browser");
}

// The apps that open in a browser tab of their own. What they need of Home comes
// with the first one.
const OPENS_IN_TAB = new Set(["creator", "custody", "elacity-player", "elacity-reader", "file-viewer"]);
let homeTabs = null;
let homeTabsComing = null;
const tabsFile = lateFile((again) => import(`./home-tabs.js?v=home-tabs-1${again}`));
async function openInTab(target, query, from = null) {
  const direct = navigator.userActivation?.isActive === true;
  homeTabsComing ??= tabsFile().then(({ createHomeTabs }) => createHomeTabs({
    token: getHomeAuthorityToken, fetchJson, homeLockSignal, requestPasskeyStepUp, copyShownText,
    open: openThroughDesktop, outside: homeOutsideCopy.ask,
    titleOf: (app) => targetById(shellState.currentSummary, app)?.title,
    link: (opening, url) => requestExternalLink({ kind: "app-frame", targetId: "file-viewer", homeToken: opening },
      { type: "home:open-external", url, homeToken: opening }),
    front: (homeToken) => {
      if (homeGuiActive() && launchedAppContexts.has(homeToken)) postToActiveShell({ type: "home:gui-command", command: "focus-window", homeToken });
    },
  }));
  homeTabs = await homeTabsComing.catch((error) => {
    homeTabsComing = null;
    throw error;
  });
  return homeTabs.open(target, query, { direct, from: from?.screenApp || from?.targetId, token: from?.homeToken });
}

async function openTargetFromHomeGui(target, options = {}) {
  if (OPENS_IN_TAB.has(target)) return openInTab(target, options.query || {}, options.from);
  requireHomeGuiActive(say("home.open_target"));
  // An app that was installed a moment ago is not in Home's list yet. Without
  // it the desktop would refuse to open the app.
  if (!targetById(shellState.currentSummary, target)) {
    await refreshShellSummary().catch((error) => console.warn("home could not refresh its apps", error));
  }
  const message = {
    type: "home:gui-command",
    command: "open-target",
    target,
    query: options.query || {},
  };
  const { requestId } = options;
  if (!requestId) return postToActiveShell(message);
  // Each file has its own reply, even when the desktop reuses a window.
  const { port1, port2 } = new MessageChannel();
  return new Promise((resolve) => {
    const finish = (ok) => {
      window.clearTimeout(timer);
      port1.close();
      resolve(ok);
    };
    const timer = window.setTimeout(() => finish(false), 35_000);
    port1.onmessage = ({ data }) => finish(data?.requestId === requestId && data.ok === true);
    if (!postToActiveShell({ ...message, requestId, reply: port2 }, [port2])) finish(false);
  });
}

async function closeHomeGuiWindow(homeToken) {
  requireHomeGuiActive(say("home.close_window"));
  postToActiveShell({ type: "home:gui-command", command: "close-window", homeToken });
  // An app with the larger screen hears that its window is gone, which needs its
  // launch: that ends in `screenWindowClosed`. An app without a window goes on.
  if (!launchedAppContexts.get(homeToken)?.screens) retireLaunchedAppContext(homeToken);
}

function postBrowserAuthorityRenewalResult(record, result) {
  try {
    record.source.postMessage(
      {
        type: BROWSER_AUTHORITY_RENEWAL_RESULT_TYPE,
        requestId: record.requestId,
        homeToken: record.oldHomeToken,
        browserInstance: record.browserInstance,
        ok: result.ok,
        freshHomeToken: result.freshHomeToken,
        reason: result.reason,
      },
      OPAQUE_FRAME_TARGET,
    );
  } catch (error) {
    console.warn("home could not return Browser authority renewal", error);
  }
}

function cancelBrowserAuthorityRenewalsForToken(homeToken) {
  for (const [requestId, record] of pendingBrowserAuthorityRenewals) {
    if (record.frameToken !== homeToken) {
      continue;
    }
    window.clearTimeout(record.timeout);
    pendingBrowserAuthorityRenewals.delete(requestId);
  }
}

function clearPendingBrowserAuthorityRenewals() {
  for (const record of pendingBrowserAuthorityRenewals.values()) {
    window.clearTimeout(record.timeout);
  }
  pendingBrowserAuthorityRenewals.clear();
}

function settleBrowserAuthorityRenewal(record, result) {
  if (pendingBrowserAuthorityRenewals.get(record.requestId) !== record) {
    return false;
  }
  window.clearTimeout(record.timeout);
  pendingBrowserAuthorityRenewals.delete(record.requestId);
  if (result.ok && record.frameToken !== result.freshHomeToken) {
    retireLaunchedAppContext(record.frameToken);
  }
  postBrowserAuthorityRenewalResult(record, result);
  return true;
}

function startBrowserAuthorityRenewal(event, context, message) {
  const requestId =
    typeof message.requestId === "string" ? message.requestId.trim() : "";
  const browserInstance =
    typeof message.browserInstance === "string"
      ? message.browserInstance.trim()
      : "";
  if (
    context.kind !== "app-frame" ||
    context.targetId !== "browser" ||
    !hasExactMessageKeys(message, [
      "type",
      "requestId",
      "homeToken",
      "browserInstance",
    ]) ||
    message.type !== BROWSER_AUTHORITY_RENEWAL_REQUEST_TYPE ||
    !requestId ||
    requestId !== message.requestId ||
    requestId.length > 128 ||
    !browserInstance ||
    browserInstance !== message.browserInstance ||
    browserInstance.length > 256 ||
    context.browserInstance !== browserInstance ||
    context.source !== event.source
  ) {
    return false;
  }
  const pendingForFrame = [...pendingBrowserAuthorityRenewals.values()].find(
    (record) =>
      record.frameToken === context.homeToken &&
      record.browserInstance === browserInstance &&
      record.source === event.source,
  );
  if (pendingForFrame) {
    if (pendingForFrame.requestId !== requestId) {
      postBrowserAuthorityRenewalResult(
        {
          requestId,
          oldHomeToken: context.homeToken,
          browserInstance,
          source: event.source,
        },
        {
          ok: false,
          freshHomeToken: "",
          reason: "renewal_in_flight",
        },
      );
    }
    return true;
  }
  if (pendingBrowserAuthorityRenewals.has(requestId)) {
    return false;
  }
  const record = {
    requestId,
    frameToken: context.homeToken,
    oldHomeToken: context.homeToken,
    browserInstance,
    source: event.source,
    timeout: 0,
  };
  record.timeout = window.setTimeout(() => {
    settleBrowserAuthorityRenewal(record, {
      ok: false,
      freshHomeToken: "",
      reason: "gui_timeout",
    });
  }, BROWSER_AUTHORITY_RENEWAL_TIMEOUT_MS);
  pendingBrowserAuthorityRenewals.set(requestId, record);
  try {
    requireHomeGuiActive(say("home.renew_browser_authority"));
    if (!postToActiveShell({
      type: "home:gui-command",
      command: "renew-browser-authority",
      requestId,
      oldHomeToken: context.homeToken,
      browserInstance,
      expiresAt: Date.now() + BROWSER_AUTHORITY_RENEWAL_GUI_TIMEOUT_MS,
    })) {
      throw new Error(say.english("home.home_gui_did_not_accept_browser_authority"));
    }
  } catch (_error) {
    settleBrowserAuthorityRenewal(record, {
      ok: false,
      freshHomeToken: "",
      reason: "gui_unavailable",
    });
  }
  return true;
}

function handleBrowserAuthorityRenewalResult(context, message) {
  if (
    context.kind !== "shell-frame" ||
    context.targetId !== HOME_GUI_SHELL_ID ||
    !hasExactMessageKeys(message, [
      "type",
      "requestId",
      "oldHomeToken",
      "browserInstance",
      "ok",
      "freshHomeToken",
      "reason",
      "homeToken",
    ]) ||
    message.type !== BROWSER_AUTHORITY_RENEWAL_RESULT_TYPE
  ) {
    return false;
  }
  const record = pendingBrowserAuthorityRenewals.get(message.requestId);
  if (
    !record ||
    message.oldHomeToken !== record.oldHomeToken ||
    message.browserInstance !== record.browserInstance ||
    typeof message.ok !== "boolean" ||
    typeof message.freshHomeToken !== "string" ||
    message.freshHomeToken.length > 4_096 ||
    typeof message.reason !== "string" ||
    message.reason.length > 128
  ) {
    return false;
  }
  if (!message.ok) {
    if (message.freshHomeToken || !message.reason) {
      return false;
    }
    return settleBrowserAuthorityRenewal(record, {
      ok: false,
      freshHomeToken: "",
      reason: message.reason,
    });
  }
  const oldContext = launchedAppContexts.get(record.frameToken);
  const freshContext = launchedAppContexts.get(message.freshHomeToken);
  if (
    message.reason !== "" ||
    !message.freshHomeToken ||
    message.freshHomeToken === record.oldHomeToken ||
    (oldContext ? (oldContext.targetId !== "browser" ||
      oldContext.browserInstance !== record.browserInstance || oldContext.source !== record.source)
      : record.frameToken !== message.freshHomeToken || freshContext?.source !== record.source) ||
    freshContext?.targetId !== "browser" ||
    freshContext.browserInstance !== record.browserInstance
  ) {
    return false;
  }
  return settleBrowserAuthorityRenewal(record, {
    ok: true,
    freshHomeToken: message.freshHomeToken,
    reason: "",
  });
}

function currentLibraryPicker(record) {
  return !!record && launchedAppContexts.get(record.openerToken) === record.opener &&
    record.opener.source === record.source && record.opener.pickerRequest === record;
}

function settleLibraryPicker(record, accepted) {
  if (!record?.resolve) return false;
  window.clearTimeout(record.timer);
  const resolve = record.resolve;
  record.resolve = null;
  record.phase = accepted ? "accepted" : "rejected";
  resolve(accepted);
  return true;
}

function cancelLibraryPicker(context) {
  for (const record of [context?.pickerRequest, context?.pickerOwner]) {
    if (record) {
      settleLibraryPicker(record, false);
      record.phase = "retired";
    }
  }
  if (context) context.pickerRequest = null;
}

function openLibraryPicker(context, data) {
  const opener = launchedAppContexts.get(context.homeToken);
  const query = data.query || {};
  if (!opener || opener.source !== context.source ||
      !["browser", "chat-room"].includes(context.targetId) ||
      query.mode !== "attach" || query.returnTarget !== context.targetId ||
      !validPickerIdentity(data.requestId) || !validPickerIdentity(data.documentNonce) ||
      Object.keys(query).some((key) => !["mode", "returnTarget"].includes(key))) {
    throw new Error(say.english("home.this_library_request_is_unavailable"));
  }
  if (opener.pickerRequest?.requestId === data.requestId &&
      opener.pickerRequest?.documentNonce === data.documentNonce) return;
  cancelLibraryPicker(opener);
  const record = {
    id: crypto.randomUUID(), requestId: data.requestId, documentNonce: data.documentNonce,
    openerToken: context.homeToken, opener, source: context.source, phase: "ready",
  };
  opener.pickerRequest = record;
  return openTargetFromHomeGui("library", { query: { ...query, pickerRequestId: record.id } });
}

function validPickerIdentity(value) {
  return typeof value === "string" && /^[A-Za-z0-9_:-]{1,128}$/.test(value);
}

function acceptLibraryPicker(context, data) {
  const record = launchedAppContexts.get(context.homeToken)?.pickerRequest;
  if (!currentLibraryPicker(record) || record.phase !== "delivering" ||
      context.source !== record.source || data.pickerId !== record.id ||
      data.requestId !== record.requestId || data.documentNonce !== record.documentNonce ||
      data.deliveryId !== record.deliveryId || typeof data.accepted !== "boolean") return false;
  const picker = launchedAppContexts.get(record.pickerToken);
  return settleLibraryPicker(record, !!picker && picker.pickerOwner === record && data.accepted);
}

async function deliverMessageToHomeGuiTargetFrame(target, payload, sender = null, pickerId = "") {
  requireHomeGuiActive(say("home.deliver_target_message"));
  if (sender?.targetId === "library") {
    const picker = launchedAppContexts.get(sender.homeToken);
    const record = picker?.pickerOwner;
    const type = { browser: "browser:file-picker-selection", "chat-room": "chat-room:attach-library-item" }[target];
    if (!currentLibraryPicker(record) || picker.source !== sender.source ||
        record.id !== pickerId || record.opener.targetId !== target ||
        record.phase !== "ready" || payload.type !== type) return false;
    record.phase = "delivering";
    record.deliveryId = crypto.randomUUID();
    return new Promise((resolve) => {
      record.resolve = resolve;
      record.timer = window.setTimeout(() => settleLibraryPicker(record, false), 30_000);
      try {
        record.source.postMessage({
          ...payload, pickerId: record.id, requestId: record.requestId,
          documentNonce: record.documentNonce, deliveryId: record.deliveryId,
        }, OPAQUE_FRAME_TARGET);
      } catch (_error) { settleLibraryPicker(record, false); }
    });
  }
  const contexts = [...launchedAppContexts.values()].reverse();
  const context = contexts.find((candidate) => candidate.targetId === target
    && candidate.source && !candidate.source.closed);
  if (!context) {
    return false;
  }
  context.source.postMessage(payload, OPAQUE_FRAME_TARGET);
  return true;
}

const documentsRefusalFile = lateFile((_, alone) => import(`./documents-open-refusal.js${alone}`));
async function openHomeGuiTargetWithPayload(target, payload) {
  if (target === "documents") {
    return (await documentsRefusalFile()).refuseDocumentsAttachment();
  }
  requireHomeGuiActive(say("home.open_target_with_payload"));
  if (await deliverMessageToHomeGuiTargetFrame(target, payload)) {
    return true;
  }
  postToActiveShell({ type: "home:gui-command", command: "open-target", target, query: {} });
  for (let attempt = 0; attempt < 40; attempt += 1) {
    await new Promise((resolve) => window.setTimeout(resolve, 150));
    if (await deliverMessageToHomeGuiTargetFrame(target, payload)) {
      return true;
    }
  }
  console.warn("home target did not become ready for payload", target);
  return false;
}

async function showHomeGuiDesktop() {
  requireHomeGuiActive(say("home.show_desktop"));
  postToActiveShell({ type: "home:gui-command", command: "show-desktop" });
}

function syncActiveShellProjection(summary, activeShellMode) {
  if (
    activeShellMode !== "locked" &&
    activeShellTarget(summary) === shellState.activeShellRootTarget
  ) {
    postToActiveShell({ type: "home:shell-summary", summary });
  }
}

function postToActiveShell(message, transfer = []) {
  const route = shellState.activeShellRootRoute || activeShellFrame?.dataset?.route || "";
  if (!route || !activeShellFrame?.contentWindow) {
    return false;
  }
  activeShellFrame.contentWindow.postMessage(message, OPAQUE_FRAME_TARGET, transfer);
  return true;
}

function replyToShellRequest(event, requestId, result, error = null) {
  if (!requestId || !event.source) {
    return;
  }
  event.source.postMessage({
    type: "home:shell-response",
    requestId,
    result,
    error: error ? (error.message || String(error)) : undefined,
    status: Number(error?.status || 0),
    ...(error?.launchUnconfirmed === true ? { launchUnconfirmed: true } : {}),
  }, OPAQUE_FRAME_TARGET);
}

const HOME_OPEN_TARGET_RESULT_TYPE = "home:open-target-result";

function isBoundedOpenTargetRequestId(requestId) {
  return typeof requestId === "string" && /^[A-Za-z0-9-]{1,64}$/.test(requestId);
}

function postOpenTargetResult(event, requestId, target, ok, reason = "") {
  if (!isBoundedOpenTargetRequestId(requestId) || !event?.source) {
    return;
  }
  const message = {
    type: HOME_OPEN_TARGET_RESULT_TYPE,
    requestId,
    target: typeof target === "string" ? target : "",
    ok: !!ok,
  };
  if (!ok && reason) {
    message.reason = String(reason).slice(0, 256);
  }
  try {
    event.source.postMessage(message, OPAQUE_FRAME_TARGET);
  } catch (error) {
    console.warn("home could not return open-target result", error);
  }
}

function openTargetMessageData(data) {
  if (!data || typeof data !== "object" || data.requestId === undefined) {
    return data;
  }
  if (!isBoundedOpenTargetRequestId(data.requestId)) {
    return data;
  }
  const { requestId, ...rest } = data;
  return rest;
}

function rememberLaunchedAppContext(launched, readBackgroundImage, authorityCurrent) {
  const token = homeLaunchTokenFromRoute(launched?.route || "");
  if (!token || !launched?.target) {
    throw new Error(say.english("home.runtime_returned_an_incomplete_isolated"));
  }
  while (launchedAppContexts.size >= MAX_LAUNCHED_APP_CONTEXTS) {
    retireLaunchedAppContext(launchedAppContexts.keys().next().value);
  }
  launchedAppContexts.set(token, {
    targetId: launched.target,
    authorityCurrent,
    expiresAt: Number(launched.expires_at) * 1000,
    readBackgroundImage,
    browserInstance:
      launched.target === "browser"
        ? browserInstanceFromRoute(launched.route || "")
        : "",
    origin: OPAQUE_CAPSULE_ORIGIN,
    parentOrigin: window.location.origin,
    source: null,
    clipboardState:
      homeClipboardTargetSupported(launched.target)
        ? createHomeClipboardFrameState()
        : null,
    capsuleId: typeof launched.capsule_id === "string" ? launched.capsule_id : "",
    screens: isScreenRoute(launched.route) ? createScreenFrames(null) : null,
    // The app that the screen belongs to. For a game that is its viewer.
    screenApp: isScreenRoute(launched.route)
      ? new URL(launched.route, window.location.href).searchParams.get("app") || "" : "",
  });
}

function walletConnectorAttachmentDescriptor(target, launched) {
  const route = typeof launched?.route === "string" ? launched.route : "";
  let resolved;
  try {
    resolved = new URL(route, window.location.href);
  } catch (_error) {
    throw new Error(say.english("home.runtime_returned_an_invalid_wallet_connector"));
  }
  const routeQueryKeys = [...resolved.searchParams.keys()];
  const routeFragment = new URLSearchParams(resolved.hash.replace(/^#/, ""));
  const routeFragmentKeys = [...routeFragment.keys()];
  const homeLaunchToken = routeFragment.get("home_token") || "";
  const drawn = isScreenRoute(route) && resolved.searchParams.get("app") === target
    && Boolean(resolved.searchParams.get("run"))
    && [...routeQueryKeys].sort().join() === "app,home_origin,run,title";
  if (
    launched?.target !== target ||
    launched?.attach_kind !== "iframe" ||
    (launched?.launch_status && launched.launch_status !== "launched") ||
    !route ||
    route.length > 16_384 ||
    resolved.origin !== window.location.origin ||
    resolved.username ||
    resolved.password ||
    (!drawn && (resolved.pathname !== `/apps/${target}/` ||
      routeQueryKeys.length !== 1 ||
      routeQueryKeys[0] !== "home_origin")) ||
    resolved.searchParams.get("home_origin") !== window.location.origin ||
    routeFragmentKeys.length !== 1 ||
    routeFragmentKeys[0] !== "home_token" ||
    !homeLaunchToken ||
    homeLaunchToken !== homeLaunchToken.trim() ||
    homeLaunchToken.length > 4_096
  ) {
    throw new Error(say.english("home.runtime_returned_an_invalid_wallet_connector_2"));
  }
  return {
    schema: HOME_GUI_AUTHORIZED_ATTACHMENT_SCHEMA,
    receipt_id: walletConnectorAttachmentReceiptId(),
    target,
    title: "WalletConnect",
    attach_kind: "iframe",
    route,
  };
}

function walletConnectorAttachmentReceiptId() {
  if (typeof window.crypto?.randomUUID === "function") {
    return window.crypto.randomUUID();
  }
  if (typeof window.crypto?.getRandomValues === "function") {
    const bytes = new Uint8Array(16);
    window.crypto.getRandomValues(bytes);
    return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
  }
  throw new Error(say.english("home.home_requires_browser_crypto_for_connector"));
}

function activeShellTarget(summary) {
  const active = typeof summary?.active_shell?.active === "string"
    ? summary.active_shell.active.trim()
    : "";
  // The Desktop has one name for everything but its start.
  return normalizedActiveShellName(!active || active === HOME_DESK_SHELL_ID ? HOME_GUI_SHELL_ID : active);
}

function activeShellCandidate(summary, target) {
  const candidates = Array.isArray(summary?.active_shell?.candidates)
    ? summary.active_shell.candidates
    : [];
  const named = (name) => candidates.find((candidate) => candidate?.name === name);
  // The Desktop has a name of its own in this file.
  return named(target === HOME_GUI_SHELL_ID ? HOME_DESK_SHELL_ID : target) || null;
}

function pendingAppliedShellTarget(summary) {
  const target = normalizedActiveShellName(shellState.pendingAppliedShellTarget);
  if (!target) {
    return null;
  }
  if (activeShellTarget(summary) === target) {
    shellState.pendingAppliedShellTarget = "";
  }
  return target;
}

function resolvedActiveShellTarget(summary) {
  const pendingTarget = pendingAppliedShellTarget(summary);
  if (pendingTarget) {
    return pendingTarget;
  }
  return activeShellTarget(summary);
}

function activeShellRecoveryVisible(target) {
  return shellHostRecovery?.hidden === false &&
    shellHostRecovery?.dataset?.target === target;
}

function readActiveShellHint() {
  try {
    const value = window.localStorage.getItem(ACTIVE_SHELL_HINT_KEY);
    return typeof value === "string" ? value.trim() : "";
  } catch (_error) {
    return "";
  }
}

function activeShellBootHintTarget() {
  const target = readActiveShellHint();
  return target === HOME_CLI_SHELL_ID ? target : "";
}

function rememberActiveShellHint(target) {
  try {
    const canonicalTarget = normalizedActiveShellName(target);
    if (canonicalTarget && canonicalTarget !== HOME_GUI_SHELL_ID) {
      window.localStorage.setItem(ACTIVE_SHELL_HINT_KEY, canonicalTarget);
      document.documentElement.dataset.homeShellHint = "alternate";
      document.documentElement.dataset.homeShellBoot = "alternate";
      return;
    }
    window.localStorage.removeItem(ACTIVE_SHELL_HINT_KEY);
    delete document.documentElement.dataset.homeShellHint;
    delete document.documentElement.dataset.homeShellBoot;
  } catch (_error) {}
}

function normalizedActiveShellName(value) {
  return homeActiveShellName(value);
}

function preclaimActiveShellSwitch(active) {
  const target = normalizedActiveShellName(active === HOME_DESK_SHELL_ID ? HOME_GUI_SHELL_ID : active);
  if (!target) {
    return false;
  }
  shellState.activeShellRootHomeToken = activeShellRootHomeToken();
  clearLaunchedAppContexts();
  shellState.activeShellRootLaunchSeq += 1;
  showHostBootMask();
  hideShellHostRecovery();
  rememberActiveShellHint(target);
  document.body.dataset.homeShell = target === HOME_GUI_SHELL_ID ? "desktop" : "alternate";
  document.body.dataset.homeGui = target === HOME_GUI_SHELL_ID ? "mounted" : "dormant";
  if (activeShellRoot) {
    activeShellRoot.hidden = false;
    activeShellRoot.dataset.target = target;
  }
  resetActiveShellReadyState();
  pendingActiveShellReady.target = target;
  shellState.pendingAppliedShellTarget = target;
  shellState.activeShellRootTarget = target;
  shellState.activeShellRootRoute = "";
  if (activeShellFrame) {
    clearActiveShellFrameSource();
    activeShellFrame.title = target;
  }
  requestShellSummaryRefresh({ reason: "active-shell-applied", delay: 0 });
  return true;
}

function applyActiveShellBootHint() {
  const target = activeShellBootHintTarget();
  if (!target) {
    return;
  }
  showHostBootMask();
  document.documentElement.dataset.homeShellHint = "alternate";
  document.documentElement.dataset.homeShellBoot = "alternate";
  document.body.dataset.homeShell = "alternate";
  document.body.dataset.homeGui = "dormant";
  if (activeShellRoot) {
    activeShellRoot.hidden = false;
    activeShellRoot.dataset.target = target;
  }
  if (activeShellFrame) {
    clearActiveShellFrameSource();
  }
}

async function activateDesktopShell({ again = false } = {}) {
  const activeTarget = normalizedActiveShellName(
    shellState.pendingAppliedShellTarget || shellState.activeShellRootTarget,
  ) || (
    homeSummarySignedIn(shellState.currentSummary)
      ? activeShellTarget(shellState.currentSummary)
      : ""
  );
  if (activeTarget !== HOME_GUI_SHELL_ID) return chooseShell(HOME_DESK_SHELL_ID);
  if (!again) return showHomeGuiDesktop();
  // It did not open, and the person tries once more: it starts from the beginning.
  hideShellHostRecovery();
  showHostBootMask();
  shellState.activeShellRootTarget = "";
  shellState.activeShellRootRoute = "";
  await refreshShellSummary();
}

async function chooseShell(active) {
  shellState.pendingAppliedShellTarget = "";
  await fetchJson("/api/apps/home/active-shell", { method: "POST", body: JSON.stringify({ active }) });
  await refreshShellSummary();
}

async function resetActiveShellToDesktop(unavailableTarget) {
  if (homeHostLocked) {
    return;
  }
  try {
    await fetchJson("/api/apps/home/active-shell", {
      method: "POST",
      body: JSON.stringify({ active: HOME_DESK_SHELL_ID }),
    });
    if (homeHostLocked) {
      return;
    }
    await refreshShellSummary();
  } catch (error) {
    if (homeHostLocked) {
      return;
    }
    console.error("active shell desktop fallback failed", error);
    showActiveShellError(unavailableTarget, error);
  }
}

function shellDisplayName(target) {
  const shell = normalizedActiveShellName(target);
  if (shell === HOME_GUI_SHELL_ID) {
    return say("home.desktop");
  }
  if (shell === "home-cli") {
    return say("home.terminal");
  }
  return say("home.home_view");
}

function shellHostRecoveryDetailText(error) {
  if (!error) {
    return "";
  }
  const message = typeof error === "string" ? error : (error.message || String(error));
  if (["v2 resident cap", "v2 places are busy", "v2 person share"].some((why) => message.includes(why))) {
    return say("home.too_many_apps_are_open_open_desktop_and_close");
  }
  if (/session|token|unauthorized|forbidden|expired/i.test(message)) {
    return say("home.your_session_needs_to_be_unlocked_again");
  }
  if (/fetch|network|connect|refused|offline/i.test(message)) {
    return say("home.elastos_is_not_responding_on_the_computer");
  }
  return say("home.a_home_service_failed_while_loading");
}

function activeShellRootHomeToken() {
  return shellState.activeShellRootHomeToken || homeLaunchTokenFromRoute(
    shellState.activeShellRootRoute ||
      activeShellFrame?.dataset?.route ||
      activeShellFrame?.getAttribute("src") ||
      "",
  );
}

function hideShellHostRecovery() {
  if (shellHostRecovery) {
    shellHostRecovery.hidden = true;
    delete shellHostRecovery.dataset.stays;
  }
  if (shellHostRecoveryTitle) {
    shellHostRecoveryTitle.textContent = say("home.home_didnt_open");
  }
  if (shellHostRecoveryCopy) {
    shellHostRecoveryCopy.textContent = "";
  }
  if (shellHostRecoveryDetail) {
    shellHostRecoveryDetail.hidden = true;
    shellHostRecoveryDetail.textContent = "";
  }
  if (shellHostRecoveryHomeButton) {
    shellHostRecoveryHomeButton.disabled = false;
    shellHostRecoveryHomeButton.title = say("home.open_desktop");
  }
}

function clearPendingActiveShellReady() {
  if (pendingActiveShellReady.timer) {
    window.clearTimeout(pendingActiveShellReady.timer);
  }
  pendingActiveShellReady.target = "";
  pendingActiveShellReady.route = "";
  pendingActiveShellReady.timer = 0;
}

function clearStalledActiveShellReady() {
  stalledActiveShellReady.target = "";
  stalledActiveShellReady.route = "";
}

function resetActiveShellReadyState() {
  clearPendingActiveShellReady();
  clearStalledActiveShellReady();
}

function armPendingActiveShellReady(target, route, launchSeq) {
  resetActiveShellReadyState();
  pendingActiveShellReady.target = target;
  pendingActiveShellReady.route = route;
  pendingActiveShellReady.timer = window.setTimeout(() => {
    if (
      shellState.activeShellRootLaunchSeq !== launchSeq ||
      shellState.activeShellRootTarget !== target ||
      shellState.activeShellRootRoute !== route ||
      pendingActiveShellReady.target !== target ||
      pendingActiveShellReady.route !== route
    ) {
      return;
    }
    clearPendingActiveShellReady();
    stalledActiveShellReady.target = target;
    stalledActiveShellReady.route = route;
    showActiveShellError(target, say("home.shell_ready_timeout"));
  }, ACTIVE_SHELL_READY_TIMEOUT_MS);
}

function pendingActiveShellReadyMatches(target, route) {
  return pendingActiveShellReady.target === target &&
    pendingActiveShellReady.route === route;
}

function stalledActiveShellReadyMatches(target, route) {
  return stalledActiveShellReady.target === target &&
    stalledActiveShellReady.route === route;
}

function settleActiveShellReady(context) {
  const route = shellState.activeShellRootRoute || activeShellFrame?.dataset?.route || "";
  if (
    context.kind !== "shell-frame" ||
    context.targetId !== shellState.activeShellRootTarget ||
    !(
      pendingActiveShellReadyMatches(context.targetId, route) ||
      stalledActiveShellReadyMatches(context.targetId, route)
    )
  ) {
    return false;
  }
  resetActiveShellReadyState();
  if (activeShellFrame) {
    activeShellFrame.hidden = false;
  }
  hideShellHostRecovery();
  hideHostBootMask();
  return true;
}

function showShellHostRecovery(target, error, options = {}) {
  const detail = shellHostRecoveryDetailText(error);
  settleOpenOnDesktop(new Error(detail || say.english("home.the_view_did_not_start")));
  const tokenAvailable = hasHomeAuthorityToken();
  document.body.dataset.homeGui = "dormant";
  hideHostBootMask();
  globalThis.homeArrival?.end();
  if (!homeHostLocked) {
    hideHomeUnlock();
  }
  if (activeShellRoot) {
    activeShellRoot.hidden = false;
    activeShellRoot.dataset.target = target || "";
  }
  if (activeShellFrame) {
    activeShellFrame.hidden = true;
  }
  if (shellHostRecovery) {
    shellHostRecovery.hidden = false;
    shellHostRecovery.dataset.host = HOME_SHELL_HOST_ID;
    shellHostRecovery.dataset.target = target || "";
    if (options.stays) shellHostRecovery.dataset.stays = "true";
    else delete shellHostRecovery.dataset.stays;
  }
  if (shellHostRecoveryTitle) {
    shellHostRecoveryTitle.textContent = options.title || say("home.could_not_start_shell_display_name", { shellDisplayName: shellDisplayName(target) });
  }
  if (shellHostRecoveryCopy) {
    shellHostRecoveryCopy.textContent = options.copy || (
      tokenAvailable
        ? say("home.open_desktop_or_reload_to_try_again_your_data")
        : say("home.reload_to_try_again_your_data_is_unchanged")
    );
  }
  if (shellHostRecoveryDetail) {
    shellHostRecoveryDetail.hidden = !detail;
    shellHostRecoveryDetail.textContent = say.again(detail);
  }
  offerShellHostRecovery(target);
}

// The ways on that the message has. Home may be silent or closed when it comes, and
// answer later: then they open without loading the page again.
function offerShellHostRecovery(target) {
  const tokenAvailable = hasHomeAuthorityToken();
  if (shellHostRecoveryHomeButton) {
    shellHostRecoveryHomeButton.disabled = !tokenAvailable;
    shellHostRecoveryHomeButton.title = tokenAvailable
      ? say("home.open_desktop")
      : say("home.reload_home_before_opening_desktop");
    shellHostRecoveryHomeButton.textContent = say(target === HOME_GUI_SHELL_ID ? "home.try_again" : "home.desktop");
  }
  // Whoever has no desktop just now can still work in the other view.
  if (shellHostRecoveryTerminalButton) {
    shellHostRecoveryTerminalButton.hidden = !tokenAvailable || target !== HOME_GUI_SHELL_ID
      || activeShellCandidate(shellState.currentSummary, HOME_CLI_SHELL_ID)?.launchable !== true;
    shellHostRecoveryTerminalButton.disabled = false;
  }
  if (shellHostRecoverySystemButton) shellHostRecoverySystemButton.hidden = !tokenAvailable;
}

function reloadHomeShellHost() {
  if (typeof window.location.reload === "function") {
    window.location.reload();
    return;
  }
  window.location.href = "/home/";
}

// Home opens fresh after the passphrase. Until its desktop is there, this page
// and the next one show the same picture with the person's name.
async function arriveHome({ opened = false, kit = false, elsewhere = false } = {}) {
  rememberLockedHere(!opened && !elsewhere);
  if (opened && globalThis.homeArrival) {
    const name = newOwnerName() || currentSignedProfileDisplayName();
    homeArrival.begin({ name, kit });
    if (!name) {
      const summary = await fetchJson("/api/apps/home/summary", { cache: "no-store", signal: AbortSignal.timeout(5_000) }).catch(() => null);
      homeArrival.begin({ name: summary?.identity?.profile?.display_name, kit });
    }
    await homeArrival.painted();
  }
  reloadHomeShellHost();
}

// Home may have just started again. Without its page yet, a reload ends on the
// browser's own error page, where nothing asks Home again. So this page stays
// until Home has it, and asks again after a moment.
async function reloadOnceHomeHasItsPage() {
  const page = await fetch(window.location.pathname, { cache: "no-store", signal: AbortSignal.timeout(30_000) }).catch(() => null);
  if (page?.ok) return reloadHomeShellHost();
  requestShellSummaryRefresh({ reason: "locked", delay: SUMMARY_REFRESH_RETRY_MS });
}

// Home locked behind this page. A reload shows only the unlock prompt. While this
// page changes the keys itself, the lock is part of that, so it asks Home again. A
// page that shows nothing of a person stays, with what somebody types in it. So
// does Home's answer about a new passphrase, until it is read.
function showLockedHomeAgain(reload) {
  if (!homeSummarySignedIn(shellState.currentSummary)) return;
  if (!homeKeysChanging() && !document.querySelector("#home-passphrase[data-told]")) return reload();
  requestShellSummaryRefresh({ reason: "locked", delay: SUMMARY_REFRESH_RETRY_MS });
}

// The Runtime version that served this page's code. After an update the page,
// the shell and every open window run the code they loaded until the page
// reloads (Home's files are never cached, so once is enough). Home does not
// reload by itself: open windows would lose what is not saved.
let homePageRuntimeVersion = "";
// The language that the windows of this page opened in. Home's own words change
// at once; an open window keeps its sentences until it loads again.
let homePageLanguage = "";

function applyHomeLanguage(summary) {
  if (!homeSummarySignedIn(summary)) return;
  const language = homeSummaryLanguage(summary);
  window.elastosKeepHomeLanguage?.(language);
  elastosWords.set(language);
}

// Before the restart the same bar says that it is coming: an update that one
// person approved ends the open apps, websites and uploads of everybody.
function syncHomeUpdateBar(summary) {
  const version = typeof summary?.runtime?.version === "string" ? summary.runtime.version.trim() : "";
  homePageRuntimeVersion ||= version;
  if (!homeUpdateBar) return;
  const updated = Boolean(version) && version !== homePageRuntimeVersion;
  const restarting = summary?.runtime?.restart_is_coming === true;
  const spoken = Boolean(homePageLanguage) && homePageLanguage !== elastosWords.language();
  if (updated || restarting || spoken) {
    const text = updated ? say("home.home_was_updated_reload_to_finish")
      : restarting ? say("home.home_restarts_soon_for_an_update_save_your")
        : say("home.reload_to_see_the_new_language_everywhere");
    // Written once, so a screen reader reads it once.
    if (homeUpdateText.textContent !== text) homeUpdateText.textContent = text;
    homeUpdateBar.querySelector("button").hidden = !updated && restarting;
  }
  homeUpdateBar.hidden = !homeSummarySignedIn(summary) || !(updated || restarting || spoken);
}

// The Desktop once more, or Terminal in its place.
async function recoverToView(target) {
  if (!hasHomeAuthorityToken()) {
    showShellHostRecovery(shellState.activeShellRootTarget, say("home.no_home_launch_token_is_available"), {
      title: say("home.desktop_is_unavailable"),
      copy: say("home.reload_to_try_again_your_data_is_unchanged"),
    });
    return;
  }
  for (const button of [shellHostRecoveryHomeButton, shellHostRecoveryTerminalButton]) {
    if (button) button.disabled = true;
  }
  const was = shellState.activeShellRootTarget;
  try {
    await (target === HOME_CLI_SHELL_ID ? chooseShell(target) : activateDesktopShell({ again: true }));
  } catch (error) {
    console.error("home recovery failed", error);
    showShellHostRecovery(was, error, target === HOME_CLI_SHELL_ID ? {} : {
      title: say("home.desktop_didnt_open"),
      copy: say("home.reload_to_try_again_your_data_is_unchanged"),
    });
  }
}

async function settleRootShellClose(context, data) {
  const activeShell = normalizedActiveShellName(data?.activeShell);
  if (activeShell === HOME_GUI_SHELL_ID || activeShell === HOME_DESK_SHELL_ID) {
    try {
      await refreshShellSummary();
      if (activeShellTarget(shellState.currentSummary) === HOME_GUI_SHELL_ID) {
        return;
      }
    } catch (error) {
      console.warn("home shell close refresh failed", error);
    }
  }
  await activateDesktopShell();
}

async function signOutFromShellHostRecovery() {
  shellHostRecoverySignOutButton.disabled = true;
  await signOutFromRootShell();
  shellHostRecoverySignOutButton.disabled = false;
}

async function signOutFromRootShell() {
  const person = shownPerson();
  if (leaves() || !await agreesToLeave(say("home.sign_out_2")) || leaves()) return;
  document.body.dataset.homeStatus = "booting";
  try {
    // The desktop stays whole until Home has answered.
    const notice = await signOutHome(person).finally(clearLaunchedAppContexts);
    reloads = !notice;
    chatDrafts = { person: "", pages: new Map() };
    // A reload clears the page of the person who left, and what Home still has to
    // say about its lock with it, so the sign-in picture shows that.
    if (!notice) {
      await takeBackCopies();
      return reloadHomeShellHost();
    }
    await showHostAuthGate({ presentation: "prompt", notice });
  } catch (error) {
    console.error("home shell sign out failed", error);
    showShellHostRecovery(shellState.activeShellRootTarget, error, {
      title: say("home.could_not_sign_out"),
      copy: say("home.reload_home_and_try_again"),
      stays: true,
    });
  }
}

function clearActiveShellRoot({ resetHint = false } = {}) {
  clearLaunchedAppContexts();
  resetActiveShellReadyState();
  if (resetHint) {
    rememberActiveShellHint(HOME_GUI_SHELL_ID);
  }
  document.body.dataset.homeShell = "resolving";
  document.body.dataset.homeGui = "dormant";
  shellState.pendingAppliedShellTarget = "";
  shellState.activeShellRootTarget = "";
  shellState.activeShellRootRoute = "";
  shellState.activeShellRootHomeToken = "";
  if (activeShellRoot) {
    activeShellRoot.hidden = true;
    activeShellRoot.dataset.target = "";
  }
  clearActiveShellFrameSource();
  if (activeShellFrame) {
    activeShellFrame.title = say("home.active_home_shell");
  }
  hideShellHostRecovery();
}

function showActiveShellError(target, error) {
  showShellHostRecovery(target, error);
}

function shouldDeferHomeGuiForBootHint(summary, options = {}) {
  if (activeShellTarget(summary) !== HOME_GUI_SHELL_ID) {
    return false;
  }
  if (options.deferHomeGuiForRuntimeSettle === true) {
    return true;
  }
  return options.deferHomeGuiForBootHint === true &&
    Boolean(activeShellBootHintTarget());
}

// The view runs and is on the screen. A new start hands it the new words.
async function tellHomeView(target, summary) {
  const facts = homeViewFacts(summary);
  if (homeView.facts === facts) return;
  const launchSeq = shellState.activeShellRootLaunchSeq;
  try {
    const launched = await launchHomeTarget(target);
    if (shellState.activeShellRootLaunchSeq !== launchSeq || !homeView.shows(target)) return;
    if (launched.launch_status !== "launched" || !launched.capsule_id) {
      throw new Error(launched.launch_detail || say.english("home.the_view_did_not_start"));
    }
    homeView.show({ target, app: launched.capsule_id, title: shellDisplayName(target), facts });
  } catch (error) {
    if (isHomeLockedError(error)) return showLockedHomeAgain(reloadHomeShellHost);
    console.error("home could not tell the view what changed", error);
  }
}

async function syncActiveShellRoot(summary, options = {}) {
  const target = resolvedActiveShellTarget(summary);
  if (!homeSummarySignedIn(summary)) {
    clearActiveShellRoot({ resetHint: true });
    return "locked";
  }
  if (target === HOME_GUI_SHELL_ID && shouldDeferHomeGuiForBootHint(summary, options)) {
    showHostBootMask();
    clearActiveShellRoot();
    return "alternate";
  }

  const candidate = activeShellCandidate(summary, target);
  if (!candidate || candidate.launchable !== true) {
    clearActiveShellRoot({ resetHint: true });
    if (
      target !== HOME_GUI_SHELL_ID &&
      activeShellCandidate(summary, HOME_GUI_SHELL_ID)?.launchable === true
    ) {
      // A saved view that can no longer start must not strand the user: reset
      // the saved choice so this and every later load land on the Desktop.
      showHostBootMask();
      void resetActiveShellToDesktop(target);
      return "alternate";
    }
    showActiveShellError(target, say("home.the_selected_home_shell_is_not_launchable"));
    return "locked";
  }

  if (
    shellState.activeShellRootTarget === target &&
    activeShellRecoveryVisible(target)
  ) {
    if (
      shellState.activeShellRootRoute &&
      !stalledActiveShellReadyMatches(target, shellState.activeShellRootRoute)
    ) {
      hideShellHostRecovery();
    } else {
      offerShellHostRecovery(target);
      return target === HOME_GUI_SHELL_ID ? "desktop" : "alternate";
    }
  }

  if (
    shellState.activeShellRootTarget === target &&
    !shellState.activeShellRootRoute &&
    activeShellRecoveryVisible(target)
  ) {
    return target === HOME_GUI_SHELL_ID ? "desktop" : "alternate";
  }

  if (homeView.shows(target)) {
    await tellHomeView(target, summary);
    return "alternate";
  }

  rememberActiveShellHint(target);
  showHostBootMask();
  document.body.dataset.homeShell = target === HOME_GUI_SHELL_ID ? "desktop" : "alternate";
  document.body.dataset.homeGui = target === HOME_GUI_SHELL_ID ? "mounted" : "dormant";
  if (activeShellRoot) {
    activeShellRoot.hidden = false;
    activeShellRoot.dataset.target = target;
  }
  hideShellHostRecovery();
  if (activeShellFrame) {
    activeShellFrame.title = candidate.title || target;
  }
  if (
    shellState.activeShellRootTarget === target &&
    shellState.activeShellRootRoute &&
    activeShellFrame?.dataset.route === shellState.activeShellRootRoute
  ) {
    shellState.activeShellRootHomeToken = activeShellRootHomeToken();
    if (
      pendingActiveShellReadyMatches(target, shellState.activeShellRootRoute) ||
      stalledActiveShellReadyMatches(target, shellState.activeShellRootRoute)
    ) {
      activeShellFrame.hidden = true;
      if (stalledActiveShellReadyMatches(target, shellState.activeShellRootRoute)) {
        hideHostBootMask();
        showShellHostRecovery(target, say("home.shell_ready_timeout"));
      } else {
        showHostBootMask();
      }
    } else {
      activeShellFrame.hidden = false;
      hideHostBootMask();
    }
    return target === HOME_GUI_SHELL_ID ? "desktop" : "alternate";
  }

  globalThis.homeArrival?.wait();
  const launchSeq = shellState.activeShellRootLaunchSeq + 1;
  shellState.activeShellRootLaunchSeq = launchSeq;
  shellState.activeShellRootTarget = target;
  shellState.activeShellRootRoute = "";
  clearLaunchedAppContexts();
  if (activeShellFrame) {
    clearActiveShellFrameSource();
  }
  const facts = homeViewFacts(summary);
  try {
    const launched = await (target === HOME_GUI_SHELL_ID ? homeDesk.launch({ shell_mode: "root" })
      : launchHomeTarget(target, { shell_mode: "root" }));
    if (shellState.activeShellRootLaunchSeq !== launchSeq) {
      return target === HOME_GUI_SHELL_ID ? "desktop" : "alternate";
    }
    if (launched.target !== target) {
      throw new Error(say.english("home.runtime_launched_target_instead_of_target2", { target: launched.target || "unknown", target2: target }));
    }
    if (launched.attach_kind === "component") {
      if (launched.launch_status !== "launched" || !launched.capsule_id) {
        throw new Error(launched.launch_detail || say.english("home.the_view_did_not_start"));
      }
      resetActiveShellReadyState();
      shellState.activeShellRootHomeToken = "";
      homeView.show({ target, app: launched.capsule_id, title: shellDisplayName(target), facts });
      hideHostBootMask();
      return "alternate";
    }
    if (launched.attach_kind !== "iframe") {
      throw new Error(say.english("home.unsupported_shell_attach_kind_attach_kind", { attach_kind: launched.attach_kind || "unknown" }));
    }
    shellState.activeShellRootTarget = target;
    shellState.activeShellRootRoute = launched.route;
    shellState.activeShellRootHomeToken = homeLaunchTokenFromRoute(launched.route || "");
    if (pendingActiveShellReady.target !== target) {
      clearStalledActiveShellReady();
    }
    if (activeShellFrame && activeShellFrame.dataset.route !== launched.route) {
      activeShellFrame.hidden = pendingActiveShellReady.target === target;
      homePageLanguage = elastosWords.language();
      activeShellFrame.src = elastosWords.addressed(launched.route);
      activeShellFrame.dataset.route = launched.route;
    }
    launched.shown?.();
    if (pendingActiveShellReady.target === target) {
      armPendingActiveShellReady(target, launched.route, launchSeq);
    } else {
      hideHostBootMask();
    }
  } catch (error) {
    if (shellState.activeShellRootLaunchSeq !== launchSeq) {
      return target === HOME_GUI_SHELL_ID ? "desktop" : "alternate";
    }
    resetActiveShellReadyState();
    console.error("active shell root launch failed", error);
    showActiveShellError(target, error);
  }
  return target === HOME_GUI_SHELL_ID ? "desktop" : "alternate";
}

// A stale service worker can strand the shell on old modules while provider
// APIs are live, so any that an older build left goes. The one that may stay
// answers for none of Home's own code (away-worker.js).
function clearHomeServiceWorkers() {
  clearOlderWorkers().catch((error) => {
    console.warn("home service worker cleanup failed", error);
  });
}

// Only the device of somebody who is signed in writes the time down.
function noteHomeSeen() {
  if (homeSummarySignedIn(shellState.currentSummary)) homeAway.seen();
}

// Once Home is open and the browser has nothing better to do: this device keeps
// the page for the time when Home is silent.
let awayPageKept = false;
function keepPageForSilence() {
  if (awayPageKept || !homeSummarySignedIn(shellState.currentSummary)) return;
  awayPageKept = true;
  const later = window.requestIdleCallback ?? ((callback) => window.setTimeout(callback, 0));
  later(() => {
    keepAwayPage(homePageRuntimeVersion).catch((error) => {
      console.warn("home could not keep its away page", error);
    });
  });
}

applyActiveShellBootHint();
bindKeyboardInsetRelay({ post: postToActiveShell, frame: activeShellFrame });
const homeAway = createHomeAway();
const homeLink = createHomeLinkStatus({
  post: (message) => {
    postToActiveShell(message);
    homeAway.linkChanged(message.reachable);
  },
  retry: () => requestShellSummaryRefresh({ reason: "reconnect", delay: 0 }),
  answered: noteHomeSeen,
});
if (activeShellFrame) {
  activeShellFrame.addEventListener("load", () => homeLink.replay());
  activeShellFrame.failed = (error) => showActiveShellError(HOME_GUI_SHELL_ID, error);
}

boot().catch(async (error) => {
  document.body.dataset.homeStatus = "error";
  console.error("home boot failed", error);
  // A mistake in this page can look like a lost line. Home answers then, and
  // opening the page again and again would hide it.
  if (isGatewayUnreachable(error) && await lookForHome({ path: window.location.pathname }) !== "home") {
    hideHostBootMask();
    hideHomeUnlock();
    homeAway.notOpened();
    return;
  }
  showShellHostRecovery(HOME_SHELL_HOST_ID, error, {
    title: say("home.home_didnt_open"),
    copy: say("home.reload_to_try_again_your_data_is_unchanged"),
  });
});

clearHomeServiceWorkers();
bindHomeUnlock({openTarget:openTargetFromHomeGui, signInEnded: () => {
  signInEndedElsewhere = true;
  void (homeHostLocked ? openWithOtherSignIn() : checkSignedHomeSession());
}});
// Whose sign-in ended is not who asks now.
document.querySelector("#home-unlock-not-me")?.addEventListener("click", () => {
  if (ranOutNotice) clearUnlockStatus(ranOutNotice);
  ranOutNotice = "";
});

for (const [button, target] of [[shellHostRecoveryHomeButton, HOME_GUI_SHELL_ID], [shellHostRecoveryTerminalButton, HOME_CLI_SHELL_ID]]) {
  button?.addEventListener("click", () => {
    recoverToView(target).catch((error) => {
      console.error("home recovery failed", error);
    });
  });
}

shellHostRecoveryReloadButton?.addEventListener("click", () => {
  reloadHomeShellHost();
});

document.querySelector("#home-update-reload")?.addEventListener("click", () => {
  reloadHomeShellHost();
});

shellHostRecoverySystemButton?.addEventListener("click", () => {
  openSettingsHere({}, shellHostRecoverySystemButton).catch((error) => console.error("home could not open System", error));
});

shellHostRecoverySignOutButton?.addEventListener("click", () => {
  signOutFromShellHostRecovery().catch((error) => {
    console.error("shell host recovery sign out failed", error);
  });
});

window.addEventListener("message", (event) => {
  const data = event.data;
  const context = homeMessageContext(event, data);
  if (!context) {
    return;
  }
  if (data.type === "home:session-check" && context.kind === "app-frame"
    && context.targetId === SYSTEM_APP_ID && hasExactMessageKeys(data,["type","homeToken"])) {
    // What Home answered before this says nothing about a passkey that was removed since.
    signInEndedElsewhere = true;
    void checkSignedHomeSession();
    return;
  }
  if (data.type === "home:wallet-signin-request" && handleWalletSigninRequest(event, context, {
    authorityToken: getHomeAuthorityToken,
    authorityCurrent: createHomeAuthorityCheck,
    sessionMethodId:()=>shellState.currentSummary?.authority?.proof_binding_id||'',
    summary:()=>shellState.currentSummary,
    api: (path, body, token) => ["/api/auth/passkeys", "/api/apps/wallet/wallet/inventory"].includes(path)
      ? fetchJson(path, {headers:{"x-elastos-home-token":token}}) : walletSigninApi(path, body, token),
    manage: manageWalletSignin,
    openConnector: openSigninConnector,
    focusCaller: ()=>postToActiveShell({type:"home:gui-command",command:"focus-window",homeToken:context.homeToken}),
    selectWalletConnect: options=>selectConnectedWalletConnect(options,{open:()=>signinConnectorWindow(),current:currentSigninConnector}),
    current: () => homeMessageContext(event, data)?.homeToken === context.homeToken,
    changed: () => {
      void refreshSignedHomeSession();
      for (const launched of launchedAppContexts.values()) {
        if ([SYSTEM_APP_ID, "wallet"].includes(launched.targetId)) launched.source?.postMessage({type:"home:wallet-signin-changed"}, OPAQUE_FRAME_TARGET);
      }
    },
  })) return;
  if (data.type === "home:background-image") {
    if (!hasExactMessageKeys(data, ["type", "requestId", "homeToken"])
      || typeof data.requestId !== "string" || !data.requestId || data.requestId.length > 128
      || !((context.kind === "shell-frame" && context.targetId === HOME_GUI_SHELL_ID)
        || (context.kind === "app-frame" && context.targetId === SYSTEM_APP_ID))) return;
    const launched = launchedAppContexts.get(context.homeToken);
    if (!launched?.readBackgroundImage) return;
    const reply = (blob) => {
      const current = homeMessageContext(event, data);
      if (current?.kind !== context.kind || current?.targetId !== context.targetId
        || current?.homeToken !== context.homeToken
        || launchedAppContexts.get(context.homeToken) !== launched) return;
      event.source.postMessage({ type: "home:background-image-result",
        requestId: data.requestId, blob }, OPAQUE_FRAME_TARGET);
    };
    launched.readBackgroundImage().then(reply, () => reply(null));
    return;
  }
  if (data.type === "home:chat-drafts") {
    if (context.kind === "app-frame" && context.targetId === "chat-room"
      && hasExactMessageKeys(data, ["type", "homeToken", "drafts"])) {
      keepChatDrafts(shellState.currentSummary?.authority?.principal_id, event.source, data.drafts);
    }
    return;
  }
  if (data.type === "home:navigation-hint") {
    relayHomeNavigation(context, data);
    return;
  }
  if (homeDesk.message(context, data, (result, error) => replyToShellRequest(event, data.requestId, result, error))) {
    return;
  }
  if (data.type === "home:screen-window-closed") {
    void screenWindowClosed(context, data).then((closed) => {
      if (isBoundedOpenTargetRequestId(data.requestId)) replyToShellRequest(event, data.requestId, closed);
    });
    return;
  }
  if (data.type === "home:screen-launch-unused") {
    // The app runs in the window that it had, so no page comes for this one.
    if (context.kind === "shell-frame" && context.targetId === HOME_GUI_SHELL_ID
      && hasExactMessageKeys(data, ["type", "homeToken", "appToken"])) {
      const launched = launchedAppContexts.get(data.appToken);
      if (launched?.screens && !launched.source) retireLaunchedAppContext(data.appToken);
    }
    return;
  }
  if (data.type === FORM_FACTOR_MESSAGE) {
    if (context.kind === "shell-frame") {
      applyPhoneViewport(data.phone === true);
    }
    return;
  }
  if (data.type === "home:shell-ready") {
    if (context.kind === "shell-frame") {
      // A reloaded Home CLI cannot inherit its earlier link request.
      homeExternalLinkPrompt.retire(context.homeToken);
      homeOutsideCopy.retire(context.homeToken);
      settleActiveShellReady(context);
      globalThis.homeArrival?.end();
      if (context.targetId === HOME_GUI_SHELL_ID) {
        let browserContextId = "";
        try {
          browserContextId = loadOrCreateHomeBrowserContextId(
            window.localStorage,
            window.crypto,
          );
        } catch (_error) {
          browserContextId = "";
        }
        if (browserContextId) {
          postToActiveShell({
            type: "home:shell-context",
            browserContextId,
          });
        }
        tellDesktopOfPanel();
      }
      if (shellState.currentSummary) {
        postToActiveShell({ type: "home:shell-summary", summary: shellState.currentSummary });
      }
      if (context.targetId === HOME_GUI_SHELL_ID) {
        readyDesktop = shellState.activeShellRootRoute;
        settleOpenOnDesktop();
      }
    }
    return;
  }
  if (data.type === "home:frame-authority-ready") {
    if (context.kind === "app-frame" && context.clipboardState &&
        hasExactMessageKeys(data, ["type", "homeToken"])) {
      homeClipboardHost.resetFrame(context.clipboardState, context);
    }
    return;
  }
  if (data.type === "home:app-retired") {
    if (context.kind === "app-frame" && hasExactMessageKeys(data, ["type", "homeToken"])) {
      retireLaunchedAppContext(context.homeToken);
    }
    return;
  }
  if (data.type === "home:app-ready") {
    if (context.kind === "app-frame" && ["library", "gba-emulator", "chat-room"].includes(context.targetId) &&
        hasExactMessageKeys(data, ["type", "homeToken"])) {
      postToActiveShell({ type: "home:gui-command", command: "navigation-hint",
        homeToken: context.homeToken, navigation: null });
    }
    if (context.kind === "app-frame") {
      // A reloaded app document cannot inherit its earlier link request.
      homeExternalLinkPrompt.retire(context.homeToken);
      homeOutsideCopy.retire(context.homeToken);
      homeShareSheet.retire(context.homeToken);
      const app = launchedAppContexts.get(context.homeToken);
      if (app?.pickerRequest) cancelLibraryPicker(app);
      if (app?.pickerOwner?.phase === "delivering") settleLibraryPicker(app.pickerOwner, false);
      const picker = app?.pickerOwner;
      if (app?.screens && app.targetId === "library" && currentLibraryPicker(picker)
          && picker.phase === "ready" && picker.opener.targetId === "browser") {
        app.source.postMessage({ type: "home:library-picker", pickerId: picker.id,
          root: shellState.currentSummary.browser_state.localhost_root }, OPAQUE_FRAME_TARGET);
      }
    }
    if (
      context.kind === "app-frame" &&
      context.clipboardState &&
      hasExactMessageKeys(data, ["type", "homeToken"])
    ) {
      homeClipboardHost.resetFrame(context.clipboardState, context);
    }
    return;
  }
  if (data.type === "home:picker-accepted") {
    if (context.kind === "app-frame" && hasExactMessageKeys(data, [
      "type", "homeToken", "pickerId", "requestId", "documentNonce", "deliveryId", "accepted",
    ])) acceptLibraryPicker(context, data);
    return;
  }
  if (homeClipboardHost.handle(event, context, data)) {
    return;
  }
  if (data.type === BROWSER_AUTHORITY_RENEWAL_REQUEST_TYPE) {
    if (!startBrowserAuthorityRenewal(event, context, data)) {
      console.warn("home ignored invalid Browser authority renewal request");
    }
    return;
  }
  if (data.type === BROWSER_AUTHORITY_RENEWAL_RESULT_TYPE) {
    if (!handleBrowserAuthorityRenewalResult(context, data)) {
      console.warn("home ignored invalid Browser authority renewal result");
    }
    return;
  }
  if (data.type === "home:frame-authority-renewed") {
    if (context.kind !== "shell-frame" || context.targetId !== HOME_GUI_SHELL_ID
      || !hasExactMessageKeys(data, ["type", "requestId", "oldHomeToken", "freshHomeToken", "ok", "homeToken"])) return;
    const old = launchedAppContexts.get(data.oldHomeToken);
    const record = old?.frameRenewalPending;
    if (!record || record.requestId !== data.requestId || record.freshToken !== data.freshHomeToken
      || !record.launched || typeof data.ok !== "boolean") return;
    settleFrameRenewal(old, record, data.ok ? null : new Error(say.english("home.home_could_not_reopen_this_app_window")));
    return;
  }
  if (data.type === "home:frame-authority-committed") {
    if (context.kind !== "shell-frame" || context.targetId !== HOME_GUI_SHELL_ID
      || !hasExactMessageKeys(data, ["type", "requestId", "oldHomeToken", "freshHomeToken", "ok", "homeToken"])) return;
    const fresh = launchedAppContexts.get(data.freshHomeToken);
    const commit = fresh?.frameRenewalCommit;
    if (!fresh || !commit || commit.requestId !== data.requestId
      || commit.oldToken !== data.oldHomeToken || typeof data.ok !== "boolean") return;
    delete fresh.frameRenewalCommit;
    if (!data.ok) retireLaunchedAppContext(data.freshHomeToken);
    return;
  }
  if (data.type === "home:launch-target") {
    const requestId = typeof data.requestId === "string" ? data.requestId.trim() : "";
    const target = typeof data.target === "string" ? data.target.trim() : "";
    if (context.kind === "app-frame" && (context.screens || ["system", "inbox", "chat-room", "assistant", "library", "marketplace"].includes(context.targetId))) {
      const query = data.query;
      const keys = query && typeof query === "object" && !Array.isArray(query) ? Object.keys(query) : null;
      // A screen goes on with the run it shows; nothing is started again.
      const allowedKeys = context.screens ? ["run"] : {
        system: [], inbox: [],
        "chat-room": ["conversation_id"], assistant: [],
        library: ["uri", "pickerRequestId"],
        marketplace: [],
      }[context.targetId];
      const picker = launchedAppContexts.get(context.homeToken)?.pickerOwner;
      const validQuery = keys && keys.length <= (context.targetId === "library" ? 2 : 1)
        && keys.every(key => allowedKeys.includes(key) && typeof query[key] === "string"
          && query[key].length > 0 && query[key].length <= 2048)
        && (!context.screens || query.run === launchedAppContexts.get(context.homeToken)?.capsuleId)
        && (context.screens || context.targetId !== "chat-room" || !keys.length || /^[A-Za-z0-9:._-]{1,512}$/.test(query.conversation_id))
        && (!keys.includes("pickerRequestId") || (currentLibraryPicker(picker)
          && picker.id === query.pickerRequestId && picker.pickerToken === context.homeToken
          && ["ready", "delivering"].includes(picker.phase)));
      if (!hasExactMessageKeys(data, ["type", "requestId", "target", "query", "homeToken"])
        || !/^[A-Za-z0-9-]{1,64}$/.test(requestId) || requestId !== data.requestId
        || target !== (context.screenApp || context.targetId) || target !== data.target || data.homeToken !== context.homeToken || !validQuery) {
        replyToShellRequest(event, requestId, null, new Error(say.english("home.home_denied_the_app_reconnect")));
        return;
      }
      const old = launchedAppContexts.get(context.homeToken);
      if (old.frameRenewalPending) {
        if (old.frameRenewalPending.requestId !== requestId) {
          replyToShellRequest(event, requestId, null, new Error(say.english("home.this_app_is_already_reconnecting")));
        }
        return;
      }
      const record = { requestId, oldToken: context.homeToken, event, freshToken: "", launched: null,
        principal: shellState.currentSummary?.authority?.principal_id,
        proofBinding: shellState.currentSummary?.authority?.proof_binding_id,
        expiresAt: Date.now() + 20000, timeout: 0 };
      old.frameRenewalPending = record;
      record.timeout = window.setTimeout(() => {
        if (old.frameRenewalPending !== record) return;
        settleFrameRenewal(old, record, new Error(say.english("home.home_could_not_reopen_this_app_in_time")));
      }, 25000);
      let createdToken = "";
      // Transfer the existing picker with the frame; a renewal does not open a picker.
      const launchQuery = { ...query };
      delete launchQuery.pickerRequestId;
      // The screen of a game names its viewer; the window is the one of the game.
      const own = context.targetId;
      // System has an app and a page. The page goes on as the page.
      if (own === SYSTEM_APP_ID && !context.screens) launchQuery.view = "page";
      launchHomeTarget(own, launchQuery).then((launched) => {
        const freshToken = homeLaunchTokenFromRoute(launched?.route || "");
        createdToken = freshToken;
        const fresh = launchedAppContexts.get(freshToken);
        if (launched?.target !== own || launched.attach_kind !== "iframe"
          || (launched.launch_status && launched.launch_status !== "launched")
          || !fresh || freshToken === context.homeToken || fresh.source
          || launchedAppContexts.get(context.homeToken) !== old || old.source !== event.source
          || old.frameRenewalPending !== record) {
          if (freshToken && freshToken !== context.homeToken) retireLaunchedAppContext(freshToken);
          throw new Error(say.english("home.home_could_not_reopen_this_app_window"));
        }
        requireHomeGuiActive(say("home.reconnect_this_app"));
        record.freshToken = freshToken;
        record.launched = launched;
        if (!postToActiveShell({ type: "home:gui-command", command: "renew-frame-authority",
          phase: "prepare", requestId, homeToken: context.homeToken, launched, expiresAt: record.expiresAt })) {
          throw new Error(say.english("home.home_gui_could_not_reopen_this_app"));
        }
      }).catch((error) => {
        if (createdToken && createdToken !== context.homeToken) retireLaunchedAppContext(createdToken);
        settleFrameRenewal(old, record, error);
      });
      return;
    }
    if (
      context.kind !== "shell-frame" ||
      ![HOME_GUI_SHELL_ID, HOME_CLI_SHELL_ID].includes(context.targetId) ||
      !requestId ||
      !target ||
      !(canOpenTargetFromHomeMessage(context, target) ||
        (context.targetId === HOME_GUI_SHELL_ID && consumeOwnerLaunchGrant(target, data.query)))
    ) {
      replyToShellRequest(event, requestId, null, new Error(say.english("home.home_denied_the_shell_launch")));
      return;
    }
    const query = data.query && typeof data.query === "object" ? data.query : {};
    let renewHomeToken = "";
    if (Object.hasOwn(data, "renewHomeToken")) {
      const old = launchedAppContexts.get(data.renewHomeToken);
      if (context.targetId !== HOME_GUI_SHELL_ID || target !== "browser" ||
          !hasExactMessageKeys(data, ["type", "requestId", "target", "query", "homeToken", "renewHomeToken"]) ||
          typeof data.renewHomeToken !== "string" || !data.renewHomeToken || data.renewHomeToken.length > 4096 ||
          old?.targetId !== "browser" || !old.source || old.browserInstance !== query.browser_instance) {
        replyToShellRequest(event, requestId, null, new Error(say.english("home.home_denied_the_browser_renewal")));
        return;
      }
      renewHomeToken = data.renewHomeToken;
    }
    // The New Desktop has a window for every app, also for one without a page.
    const inWindow = data.inWindow === true && context.targetId === HOME_GUI_SHELL_ID;
    launchHomeTarget(target, query, { renewHomeToken, inWindow })
      .then((launched) => {
        const app = launchedAppContexts.get(homeLaunchTokenFromRoute(launched?.route || ""));
        if (app) app.ahead = data.ahead === true;
        replyToShellRequest(event, requestId, launched);
      })
      .catch((error) => replyToShellRequest(event, requestId, null, error));
    return;
  }
  if (acceptDesktopEscape(context, data) || acceptStepInFront(context, data)) {
    return;
  }
  if (data.type === "home:open-tab") {
    // The desktop names an app that it lists, or a file for Viewer. It has no window for either.
    const { target } = data, query = data.query && typeof data.query === "object" ? data.query : {};
    if (context.kind !== "shell-frame" || context.targetId !== HOME_GUI_SHELL_ID || !OPENS_IN_TAB.has(target)
      || !hasExactMessageKeys(data, ["type", "homeToken", "target", "query"])
      || !(targetById(shellState.currentSummary, target) || isFileForViewer(target, query))) {
      console.warn("home ignored an open-tab message", context.targetId);
      return;
    }
    openInTab(target, query).catch((error) => console.error("home could not open a tab", error));
    return;
  }
  if (data.type === "home:app-shown") {
    if (context.kind === "shell-frame") for (const app of launchedAppContexts.values()) app.ahead = false;
    return;
  }
  if (data.type === "home:request-unlock") {
    const requestId = typeof data.requestId === "string" ? data.requestId.trim() : "";
    if (
      context.kind !== "shell-frame" ||
      ![HOME_GUI_SHELL_ID, HOME_CLI_SHELL_ID].includes(context.targetId)
    ) {
      replyToShellRequest(event, requestId, null, new Error(say.english("home.home_denied_the_unlock_request")));
      return;
    }
    replyToShellRequest(event, requestId, true);
    if (data.vault === true && context.targetId === HOME_GUI_SHELL_ID) {
      void manageHomeKeys(arriveHome, undefined, homeKeyHelpers());
      return;
    }
    if (data.lock === true) {
      lockScreen().catch((error) => console.error("home lock screen failed", error));
      return;
    }
    showHostAuthGate({ presentation: "prompt" }).catch((error) => {
      console.error("home unlock failed", error);
    });
    return;
  }
  const keyQuestion = context.kind === "app-frame" && context.targetId === SYSTEM_APP_ID
    && { "home:change-passphrase": changePassphrase, "home:choose-opening": chooseOpening, "home:lock-facts": lockFacts }[data.type];
  if (keyQuestion) {
    keyQuestion().then((facts) => replyToShellRequest(event, data.requestId, facts || true),
      (error) => replyToShellRequest(event, data.requestId, null, error));
    return;
  }
  if (data.type === "home:refresh-summary") {
    notifyOpenWallets(context, broadcastHomeRuntimeEvents);
    requestShellSummaryRefresh({ reason: "child-message" });
    return;
  }
  if (data.type === "home:ui-preference") {
    handleHomeUiPreferenceMessage(event, context, data);
    return;
  }
  if (data.type === "home:menu-manifest") {
    // Menus are self-declared UI, not authority: a window shapes only its OWN
    // entry in the menu bar. The host does not know GUI window ids, so it
    // forwards the sender's launch token, and the isolated GUI finds its window.
    if (context.kind !== "app-frame" || !context.homeToken) {
      console.warn("home ignored unauthorized menu-manifest message", context.targetId);
      return;
    }
    postToActiveShell({
      type: "home:gui-command",
      command: "set-menu-manifest",
      homeToken: context.homeToken,
      menus: data.menus,
    });
    return;
  }
  if (data.type === "home:active-shell-applied") {
    const trustedSystemApp = context.kind === "app-frame" && context.targetId === SYSTEM_APP_ID;
    const trustedRootShell = context.kind === "shell-frame" &&
      [HOME_GUI_SHELL_ID, HOME_CLI_SHELL_ID].includes(context.targetId);
    if (!trustedSystemApp && !trustedRootShell) {
      console.warn("home ignored unauthorized active-shell-applied message", context.targetId);
      return;
    }
    preclaimActiveShellSwitch(data.activeShell);
    return;
  }
  if (data.type === "elastos.home.wallet-question.request/v1" || data.type === "elastos.home.wallet-question.end/v1") {
    // Only a number comes from the window. What the person reads and signs
    // comes from Home, and their yes goes straight back to Home.
    const { requestId, number } = data;
    const asks = data.type.includes(".request/");
    if (
      context.kind !== "app-frame"
      || !(context.targetId === "wallet" || (context.targetId === WALLET_CONNECTOR && context.screens))
      || !hasExactMessageKeys(data, ["type", "homeToken", "number", ...(asks ? ["requestId"] : [])])
      || (asks && (typeof requestId !== "string" || !/^[a-zA-Z0-9-]{1,128}$/.test(requestId)))
      || typeof number !== "string" || !/^[0-9a-f]{32}$/.test(number)
    ) {
      console.warn("home ignored unauthorized wallet question", context.targetId);
      return;
    }
    let request = walletQuestions.get(number);
    if (!asks) {
      request?.controller.abort();
      return;
    }
    if (!request) {
      const controller = new AbortController();
      const done = walletQuestionFile()
        .then((file) => file.answerWalletQuestion(number, {
          question: homeWalletQuestion(file), post: file.walletQuestionPost(fetchJson), signal: controller.signal,
        }))
        .catch((error) => console.warn("home could not ask the wallet question", error))
        .finally(() => walletQuestions.delete(number));
      request = { owner: launchedAppContexts.get(context.homeToken), controller, done };
      walletQuestions.set(number, request);
    }
    request.done.then(() => event.source?.postMessage(
      { type: "elastos.home.wallet-question.result/v1", requestId },
      OPAQUE_FRAME_TARGET,
    ));
    return;
  }
  if (data.type === "elastos.home.passkey-step-up.request/v1") {
    const requestId = typeof data.requestId === "string" ? data.requestId.trim() : "";
    const operation = typeof data.operation === "string" ? data.operation.trim() : "";
    const request = data.request
      && typeof data.request === "object"
      && !Array.isArray(data.request)
      ? data.request
      : null;
    if (
      context.kind !== "app-frame"
      || !(canRequestAppPasskeyStepUp(context.targetId, operation) || context.screens)
      || !hasExactMessageKeys(data, ["type", "requestId", "homeToken", "operation", "request"])
      || !requestId
      || requestId.length > 128
      || !operation
      || operation.length > 128
      || !request
      || !isBoundedStepUpRequest(request)
    ) {
      console.warn("home ignored unauthorized passkey request", context.targetId);
      return;
    }
    const reply = (payload) => {
      try {
        event.source?.postMessage({
          type: "elastos.home.passkey-step-up.result/v1",
          requestId,
          ...payload,
        }, OPAQUE_FRAME_TARGET);
      } catch (error) {
        console.error("home could not return passkey result", error);
      }
    };
    const ask = (signal) => requestPasskeyStepUp(context.homeToken, operation, request, { signal });
    const askForWeb = async () => {
      const { askWebAccess, requestedHosts } = await webAccessFile()
        .catch(() => { throw new Error(say("home.home_is_not_responding_if_it_is_not_running")); });
      const hosts = requestedHosts(context.targetId, request);
      // The app can have closed while the box was on its way. A lock closes every app.
      if (!hosts || !launchedAppContexts.has(context.homeToken)) {
        console.warn("home refused a web access request", context.targetId);
        return { error: say("home.web_access_was_not_allowed") };
      }
      return { stepUpToken: await askWebAccess(document.querySelector("#home-web-access"), context.targetId, hosts, ask) };
    };
    (operation === "web-access.allow" ? askForWeb() : Promise.resolve(homeLockSignal()).then(ask).then((stepUpToken) => ({ stepUpToken })))
      .then(reply)
      .catch((error) => reply(passkeyStepUpResultErrorPayload(error)));
    return;
  }
  if (data.type === "elastos.home.passkey-add.request/v1") {
    const requestId = typeof data.requestId === "string" ? data.requestId.trim() : "";
    if (
      context.kind !== "app-frame"
      || context.targetId !== SYSTEM_APP_ID
      || !hasExactMessageKeys(data, ["type", "requestId", "homeToken"])
      || !requestId
      || requestId.length > 128
    ) {
      console.warn("home ignored unauthorized passkey add request", context.targetId);
      return;
    }
    const reply = (payload) => {
      try {
        event.source?.postMessage({
          type: "elastos.home.passkey-add.result/v1",
          requestId,
          ...payload,
        }, OPAQUE_FRAME_TARGET);
      } catch (error) {
        console.error("home could not return passkey add result", error);
      }
    };
    addAccountPasskey(context.homeToken, { signal: homeLockSignal() })
      .then(({ role }) => reply({ role }))
      .catch((error) => reply({
        error: error instanceof Error ? error.message : say("home.home_did_not_add_the_passkey"),
      }));
    return;
  }
  if (data.type === "home:sign-out") {
    const requestId = typeof data.requestId === "string" ? data.requestId.trim() : "";
    if (
      context.kind !== "shell-frame" ||
      ![HOME_GUI_SHELL_ID, HOME_CLI_SHELL_ID].includes(context.targetId)
    ) {
      console.warn("home ignored unauthorized sign-out message", context.targetId);
      replyToShellRequest(event, requestId, null, new Error(say.english("home.home_denied_the_sign_out_request")));
      return;
    }
    replyToShellRequest(event, requestId, true);
    signOutFromRootShell().catch((error) => {
      console.error("home shell sign out failed", error);
    });
    return;
  }
  if (data.type === "home:switch-shell-and-open-target") {
    const requestId = typeof data.requestId === "string" ? data.requestId.trim() : "";
    const target = typeof data.target === "string" ? data.target.trim() : "";
    if (
      context.kind !== "shell-frame" ||
      context.targetId !== HOME_CLI_SHELL_ID ||
      !requestId ||
      !target ||
      !canOpenTargetFromHomeMessage(context, target)
    ) {
      replyToShellRequest(event, requestId, null, new Error(say.english("home.home_denied_the_graphical_launch")));
      return;
    }
    const query = data.query && typeof data.query === "object" ? data.query : {};
    switchToHomeGuiAndOpenTarget(context, target, { query })
      .then(() => replyToShellRequest(event, requestId, true))
      .catch((error) => replyToShellRequest(event, requestId, null, error));
    return;
  }
  if (data.type === HOME_OPEN_EXTERNAL_TYPE) {
    requestExternalLink(context, data);
    return;
  }
  if (data.type === SCREEN_MESSAGE) {
    handleScreenMessage(context, data);
    return;
  }
  if (data.type === "home:open-outside") {
    if (context.kind !== "app-frame" || context.targetId !== "library"
      || !hasExactMessageKeys(data, ["type", "homeToken", "name", "blob"])
      || typeof data.name !== "string" || data.name.length > 1024 || !(data.blob instanceof Blob)) {
      console.warn("home ignored an open-outside message");
      return;
    }
    homeOutsideCopy.ask(context.homeToken, (part, owner) => part.offer({ name: data.name, owner, load: async () => data.blob }));
    return;
  }
  if (data.type === "home:open-uri") {
    requestHomeSharedContent({ context, data, prompt: homeExternalLinkPrompt, fetchJson });
    return;
  }
  if (data.type === "home:share-file" || data.type === "home:shared-files") {
    // Looked at as it came: the app can have another token by the time the sheet is here.
    const came = { kind: context.kind, targetId: context.targetId, homeToken: context.homeToken };
    homeShareSheet.ask(context.homeToken, (part, owner) => {
      const uri = data.type === "home:share-file" ? part.requestedShare(came, data) : "";
      if (uri) void part.open({ uri, owner });
      else if (data.type === "home:shared-files" && part.asksForSharedFiles(came, data)) void part.openList({ owner });
      else console.warn("home ignored a share message", came.targetId);
    });
    return;
  }
  if (data.type === "home:deliver-to-target") {
    const target = typeof data.target === "string" ? data.target.trim() : "";
    if (!target || !canDeliverTargetFromHomeMessage(context, target)) {
      console.warn("home ignored unauthorized deliver-to-target message", context.targetId, target);
      return;
    }
    const payload = data.payload && typeof data.payload === "object" ? data.payload : null;
    if (!payload || typeof payload.type !== "string") {
      console.warn("home ignored malformed deliver-to-target payload", context.targetId, target);
      return;
    }
    deliverMessageToHomeGuiTargetFrame(target, payload, context, data.pickerId)
      .then((delivered) => {
        if (context.targetId === "library") replyToShellRequest(event, data.requestId, { accepted: delivered });
        if (!delivered) {
          console.warn("home could not deliver message to target", target);
        }
      })
      .catch((error) => {
        if (context.targetId === "library") replyToShellRequest(event, data.requestId, { accepted: false });
        console.error("home deliver-to-target failed", error);
      });
    return;
  }
  if (data.type === "home:open-target-with-payload") {
    const target = typeof data.target === "string" ? data.target.trim() : "";
    if (!target || !canDeliverTargetFromHomeMessage(context, target)) {
      console.warn("home ignored unauthorized open-target-with-payload message", context.targetId, target);
      return;
    }
    const payload = data.payload && typeof data.payload === "object" ? data.payload : null;
    if (!payload || typeof payload.type !== "string") {
      console.warn("home ignored malformed open-target-with-payload payload", context.targetId, target);
      return;
    }
    openHomeGuiTargetWithPayload(target, payload)
      .then((opened) => {
        if (!opened) {
          console.warn("home could not open target with payload", target);
        }
      })
      .catch((error) => {
        console.error("home open-target-with-payload failed", error);
      });
    return;
  }
  if (data.type === "home:wallet-content-size") {
    if (context.kind !== "app-frame" || context.targetId !== WALLET_CONNECTOR
      || !hasExactMessageKeys(data,["type","homeToken","width","height"])
      || !Number.isSafeInteger(data.width) || !Number.isSafeInteger(data.height)
      || data.width < 280 || data.width > 2000 || data.height < 100 || data.height > 4000) return;
    postToActiveShell({type:"home:gui-command",command:"fit-wallet-window",homeToken:context.homeToken,width:data.width,height:data.height});
    return;
  }
  if (data.type === "home:close-self") {
    if (context.kind === "shell-frame") {
      settleRootShellClose(context, data).catch((error) => {
        console.error("home shell close failed", error);
      });
      return;
    }
    if (context.kind !== "app-frame") {
      console.warn("home ignored unauthorized close-self message", context.targetId);
      return;
    }
    closeHomeGuiWindow(context.homeToken).catch((error) => {
      console.error("home close-self failed", error);
    });
    return;
  }
  if (data.type === "home:focus-app") {
    // Wallet leads back to the app that asked. It opens nothing: an app whose
    // window is gone stays closed.
    if (context.kind !== "app-frame" || context.targetId !== "wallet"
      || !hasExactMessageKeys(data, ["type", "homeToken", "target"])
      || typeof data.target !== "string" || data.target === "wallet") return;
    const asker = [...launchedAppContexts.entries()].findLast(([, app]) => app.targetId === data.target
      && app.source && !app.source.closed && app.expiresAt > Date.now());
    if (asker) postToActiveShell({ type: "home:gui-command", command: "focus-window", homeToken: asker[0] });
    return;
  }
  if (data.type === "home:focus-browser") {
    if (context.kind === "app-frame" && context.targetId === "inbox"
      && hasExactMessageKeys(data, ["type", "homeToken", "requestId"])
      && typeof data.requestId === "string" && data.requestId.length > 0 && data.requestId.length <= 256) {
      postToActiveShell({type:"home:gui-command", command:"focus-browser",
        ...(browserInternetRequester?.requestId === data.requestId
          ? {browserInstance:browserInternetRequester.browserInstance} : {})});
      browserInternetRequester = null;
    }
    return;
  }
  if (data.type === "home:ask-in-window") {
    const question = windowQuestion(context, data);
    if (question) {
      postToActiveShell({ type: "home:gui-command", command: "ask-in-window", homeToken: context.homeToken, ...question });
    }
    return;
  }
  if (data.type !== "home:open-target") {
    return;
  }
  const target = typeof data.target === "string" ? data.target.trim() : "";
  const openTargetRequestId = isBoundedOpenTargetRequestId(data.requestId) ? data.requestId : "";
  // Browser's chooser serial belongs to the picker protocol, not the launch receipt.
  const browserPicker = context.targetId === "browser" && target === "library"
    && data.query?.mode === "attach" && validPickerIdentity(data.requestId)
    && /^file-chooser:[0-9]+$/.test(data.requestId);
  if (data.requestId !== undefined && !openTargetRequestId && !browserPicker) {
    return;
  }
  const openValidateData = openTargetMessageData(data);
  const refuseOpenTarget = (reason) => {
    postOpenTargetResult(event, openTargetRequestId, target, false, reason);
  };
  if (!target) {
    refuseOpenTarget(say("home.open_target_is_missing"));
    return;
  }
  if (context.kind === "app-frame" && context.targetId === "system" && target === "wallet") {
    if (!hasExactMessageKeys(openValidateData, ["type", "target", "query", "homeToken"])
      || !data.query || !hasExactMessageKeys(data.query, ["wallet_entry"])
      || typeof data.query.wallet_entry !== "string" || data.query.wallet_entry.length > 256
      || !/^(eip155:[1-9][0-9]*:0x[0-9a-f]{40}|bip122:[a-zA-Z0-9]+:[a-zA-Z0-9]+)$/.test(data.query.wallet_entry)) return;
  }
  if (context.kind === "app-frame" && context.targetId === "wallet" && target === "system") {
    if (!hasExactMessageKeys(openValidateData, ["type", "target", "query", "homeToken"])
      || !data.query || !hasExactMessageKeys(data.query, ["settings"]) || data.query.settings !== "account") return;
  }
  const storage = context.targetId === "library" && target === "system";
  if (storage && (context.kind !== "app-frame"
    || !hasExactMessageKeys(openValidateData, ["type", "target", "query", "homeToken"])
    || !isQueryOfPart({ settings: ["storage"] }, data.query))) {
    refuseOpenTarget(say("home.home_refused_this_system_settings_open"));
    return;
  }
  const marketplaceViewer = context.kind === "app-frame" && context.targetId === "marketplace"
    && (target === "elacity-player" || target === "elacity-reader");
  if (marketplaceViewer && (
    !hasExactMessageKeys(openValidateData, ["type", "target", "query", "homeToken"])
    || !data.query || typeof data.query !== "object" || Array.isArray(data.query)
    || !hasExactMessageKeys(data.query, ["mint_id"])
    || typeof data.query.mint_id !== "string" || !/^[0-9a-f]{64}$/.test(data.query.mint_id)
  )) {
    refuseOpenTarget(say("home.home_refused_this_marketplace_viewer_open"));
    return;
  }
  // Marketplace selects a connection window; Wallet remains its launch owner.
  // Home constructs the payload, so app queries cannot become Wallet commands.
  if (context.kind === "app-frame" && context.targetId === "marketplace" && target === "wallet"
    && Object.hasOwn(data, "query")) {
    if (!hasExactMessageKeys(openValidateData, ["type", "target", "query", "homeToken"])
      || !data.query || typeof data.query !== "object" || Array.isArray(data.query)
      || !hasExactMessageKeys(data.query, ["connect"])
      || !WALLET_CONNECTIONS.has(data.query.connect)) return;
    openTargetFromHomeGui("wallet", { query: { start: JSON.stringify({ connect: data.query.connect }) } })
      .catch((error) => console.error("home Wallet connection open failed", error));
    return;
  }
  if (context.kind === "app-frame" && context.targetId === WALLET_CONNECTOR && target === "wallet") {
    if (!hasExactMessageKeys(openValidateData, ["type", "target", "homeToken"]) || !targetById(shellState.currentSummary, target)) return;
    openTargetFromHomeGui("wallet", {query:{}}).catch(error => console.error("home Wallet recovery open failed", error));
    return;
  }
  if (!canOpenTargetFromHomeMessage(context, target)) {
    console.warn("home ignored unauthorized open-target message", context.targetId, target);
    refuseOpenTarget(say("home.home_denied_this_open_target"));
    return;
  }
  const part = partOfApp(context, target);
  if (part && (!hasExactMessageKeys(data, ["type", "target", "query", "homeToken"])
    || !isQueryOfPart(part, data.query))) {
    console.warn("home ignored a malformed open of a part of an app", context.targetId, target);
    return;
  }
  // An app opens Browser only empty. A web address from an app goes through
  // Home's link sheet (home:open-external, #430), never straight into Browser.
  if (context.kind === "app-frame" && target === "browser" && data.query !== undefined && (
    !data.query || typeof data.query !== "object" || Array.isArray(data.query) ||
    Object.keys(data.query).length !== 0
  )) {
    console.warn("home ignored an app's Browser open with a query", context.targetId);
    return;
  }
  if (context.targetId === "browser" && target === "inbox") {
    if (!hasExactMessageKeys(openValidateData, ["type", "target", "query", "homeToken"])
      || !data.query || typeof data.query !== "object" || Array.isArray(data.query)
      || !hasExactMessageKeys(data.query, data.query.browser_request_id === undefined
        ? ["notification_id"] : ["notification_id", "browser_request_id"])
      || data.query.notification_id !== "browser-internet:permission") return;
    if (data.query.browser_request_id !== undefined) {
      if (typeof data.query.browser_request_id !== "string" || !data.query.browser_request_id
        || data.query.browser_request_id.length > 256) return;
      if (context.browserInstance && browserInternetRequester?.requestId !== data.query.browser_request_id) {
        browserInternetRequester = {requestId:data.query.browser_request_id, browserInstance:context.browserInstance};
      }
    }
  }
  if (context.targetId === "wallet-walletconnect" && target === "inbox") {
    if (!hasExactMessageKeys(openValidateData, ["type", "target", "query", "homeToken"])
      || !data.query || typeof data.query !== "object" || Array.isArray(data.query)
      || !hasExactMessageKeys(data.query, ["notification_id"])
      || data.query.notification_id !== "walletconnect-internet:permission") return;
  }
  if (context.targetId === "chat-room" && ["people", "inbox"].includes(target)) {
    if (!hasExactMessageKeys(openValidateData, ["type", "target", "query", "homeToken"])
      || !data.query || typeof data.query !== "object" || Array.isArray(data.query)) return;
    const keys = Object.keys(data.query);
    const peopleDid = target === "people" && keys.length === 1 && keys[0] === "did"
      && typeof data.query.did === "string" && data.query.did.length <= 512
      && data.query.did === data.query.did.trim()
      && /^did:key:z[1-9A-HJ-NP-Za-km-z]+$/.test(data.query.did);
    if (keys.length !== 0 && !peopleDid) return;
  }
  if (["assistant", "home-agent"].includes(context.targetId)) {
    if (!hasExactMessageKeys(openValidateData, ["type", "target", "query", "homeToken"])) return;
    const marketplace = data.target === "marketplace" && assistantModelsMarketplaceQuery(data.query);
    const settings = data.target === "system" && assistantAiProviderSettingsQuery(data.query);
    const inbox = data.target === "inbox" && data.query && typeof data.query === "object"
      && !Array.isArray(data.query) && Object.keys(data.query).length === 0;
    if (!marketplace && !settings && !inbox) return;
  }
  if (context.targetId === "marketplace" && target === "assistant") {
    // The app card opens Assistant without selecting a model. Model cards use
    // the separate, bounded handoff contract.
    const plainOpen = hasExactMessageKeys(openValidateData, ["type", "target", "homeToken"]);
    const modelOpen = hasExactMessageKeys(openValidateData, ["type", "target", "query", "homeToken"])
      && marketplaceAssistantHandoffQuery(data.query);
    if (!plainOpen && !modelOpen) return;
  }
  if (
    context.kind === "app-frame" &&
    opensWalletConnector(context.targetId, target)
  ) {
    const inboxReturn = context.targetId === "inbox", connect = context.targetId === "wallet" && Object.hasOwn(data, "query");
    if (!hasExactMessageKeys(openValidateData, inboxReturn || connect ? ["type", "target", "homeToken", "query"] : ["type", "target", "homeToken"])
      || (inboxReturn || connect) && (!data.query || typeof data.query !== "object" || Array.isArray(data.query)
        || !hasExactMessageKeys(data.query, connect ? ["start"] : []) || connect && data.query.start !== "1")) {
      console.warn("home ignored malformed Wallet connector launch", target);
      return;
    }
    launchWalletConnectorFromTrustedSource(context, target, connect).then(
      () => postOpenTargetResult(event, openTargetRequestId, target, true),
      (error) => {
        console.error("home Wallet connector launch failed", error);
        postOpenTargetResult(event, openTargetRequestId, target, false, error.message);
      },
    );
    return;
  }
  const query = context.targetId === "browser" && target === "inbox"
    ? {notification_id: "browser-internet:permission"}
    : data.query && typeof data.query === "object" ? data.query : {};
  if (target === "library" && query.mode && query.mode !== "browse") {
    Promise.resolve().then(() => openLibraryPicker(context, data)).catch((error) => {
      replyToShellRequest(event, data.requestId, null, error);
    });
    return;
  }
  const acknowledgeOpenTarget = (opened, error = null) => {
    if (!openTargetRequestId) {
      return;
    }
    if (opened) {
      postOpenTargetResult(event, openTargetRequestId, target, true);
      return;
    }
    const reason = error instanceof Error ? error.message : String(error || say("home.open_target_failed"));
    postOpenTargetResult(event, openTargetRequestId, target, false, reason);
  };
  if (context.kind === "shell-frame") {
    if (context.targetId === HOME_GUI_SHELL_ID) {
      openTargetFromHomeGui(target, { query })
        .then(() => acknowledgeOpenTarget(true))
        .catch((error) => {
          console.error("home shell open-target failed", error);
          acknowledgeOpenTarget(false, error);
        });
    } else {
      console.warn("home ignored non-graphical shell open-target message", context.targetId, target);
      acknowledgeOpenTarget(false, say("home.home_denied_this_open_target"));
    }
    return;
  }
  if (context.kind === "app-frame" &&
      (part || SHELL_MESSAGE_OPEN_TARGET_SOURCES[context.targetId] instanceof Set) &&
      !targetById(shellState.currentSummary, target)) {
    grantOwnerLaunch(target, query);
  }
  const viewer = context.targetId === "library" && (target === "documents" || target === "archive-manager");
  (homeGuiActive() ? openTargetFromHomeGui : openThroughDesktop)(target, { query, requestId: viewer ? openTargetRequestId : "", from: context })
    .then((opened) => acknowledgeOpenTarget(opened))
    .catch((error) => {
      console.error("home open-target failed", error);
      acknowledgeOpenTarget(false, error);
    });
});

// An app with the larger screen asks for what its windows need.
function handleScreenMessage(context, data) {
  const said = readScreenMessage(data);
  if (!context.screens || !said) {
    console.warn("home ignored a screen message", context.targetId);
    return;
  }
  const { kind, ask } = said;
  const { screens, homeToken } = context;
  const command = (command, more) => postToActiveShell({ type: "home:gui-command", command, homeToken, ...more });
  const open = (target, query) => {
    openTargetFromHomeGui(target, { query, from: context }).catch((error) => console.error("home open-target failed", error));
  };
  // Library hands over a file. Marketplace names the purchase in its start
  // value. Both viewers take just the mint of that item, once.
  const viewer = kind === "file" ? ask.viewer : kind === "open_app" ? ask.app : null;
  if (viewer === "elacity-player" || viewer === "elacity-reader") {
    const owner = kind === "file" ? "library" : "marketplace";
    if (context.targetId !== owner) return;
    const query = kind === "file" ? fileTarget(ask).query : pageQuery(viewer, ask.query);
    if (Object.keys(query).length !== 1 || typeof query.mint_id !== "string" || !/^[0-9a-f]{64}$/.test(query.mint_id)) return;
    return open(viewer, query);
  }
  if (kind === "window") {
    if (ask.window === 0 || screens.has(ask.window)) command("name-screen-window", ask);
    else if (screens.await(ask.window)) command("open-screen-window", ask);
  } else if (kind === "close") {
    screens.leave(ask.window);
    command("close-screen-window", ask);
  } else if (kind === "badge") command("badge-screen", ask);
  else if (kind === "front") command("focus-window", { asks: true });
  else if (kind === "renew") context.source?.postMessage({ type: "home:screen-renew" }, OPAQUE_FRAME_TARGET);
  else if (kind === "again") command("relaunch-window", {});
  else if (kind === "settings") {
    if (ask.page === "lock") void manageHomeKeys(arriveHome, undefined, homeKeyHelpers());
    else if (ask.page === "opening") chooseOpening().catch((error) => console.error("home cannot show how it opens", error));
    else open(SYSTEM_APP_ID, homesOwnPageQuery(ask.page, ask.agent, context.screenApp || context.targetId, ask.task));
  }
  else if (kind === "file" && !ask.viewer && /^(video|audio)\//.test(ask.media_type)) {
    playFile(ask).catch((error) => console.error("home cannot play this file", error));
  }
  else if (kind === "file") {
    const { target, query } = fileTarget(ask);
    // Archive opens from another app only, so the desktop needs this once.
    if (target === "archive-manager") grantOwnerLaunch(target, query);
    open(target, query);
  } else if (kind === "open_app") {
    const shells = [HOME_GUI_SHELL_ID, HOME_CLI_SHELL_ID, HOME_DESK_SHELL_ID];
    if (shells.includes(normalizedActiveShellName(ask.app))) return;
    // The window for a phone's wallet opens for Wallet, and for Inbox after a yes.
    // "Connect" in Wallet begins it there too. No other connection has a window.
    if (WALLET_CONNECTIONS.has(ask.app)) {
      const connect = context.targetId === "wallet" && ask.query.start === '{"start":"1"}';
      const selection = context.targetId === "wallet" && ask.app === "wallet-walletconnect"
        && JSON.parse(ask.query.start || "null");
      const requestId = selection && Object.keys(selection).length === 1 && typeof selection.request_id === "string"
        ? selection.request_id : "";
      launchWalletConnectorFromTrustedSource(context, ask.app, connect, requestId)
        .catch((error) => console.error("home Wallet connector launch failed", error));
      return;
    }
    const known = targetById(shellState.currentSummary, ask.app);
    // Wallet goes back to whoever asked. Home itself can ask, and then there is no app to go to.
    if (context.targetId === "wallet" && !known && Object.keys(ask.query).length === 0) return;
    // The desktop needs the section from Inbox to choose between System and Home's own page.
    const systemFromInbox = context.targetId === "inbox" && ask.app === "system";
    // The press in Chat opens the file itself, in front of Library's window.
    if (ask.file && context.targetId === "chat-room" && known && isScreenRoute(known.route)) {
      const { file } = ask;
      const query = { start: JSON.stringify({ objectUri: file.library }) };
      openTargetFromHomeGui(ask.app, { query, requestId: "chat-file" }).then((there) => {
        if (!there) return;
        if (!file.viewer) return playFile(file);
        const shown = fileTarget(file);
        if (shown.target === "archive-manager") grantOwnerLaunch(shown.target, shown.query);
        open(shown.target, shown.query);
      }).catch((error) => console.error("home cannot show this file", error));
      return;
    }
    if (!systemFromInbox && (!known || isScreenRoute(known.route))) return open(ask.app, ask.query);
    // A page of Home takes no start value. An app of Home that leads to it may
    // still say what to show there, as a conversation in Chat, by the few names
    // that page has. Chat names a place in only one form.
    if (context.targetId === "chat-room") {
      return open(ask.app, pageStart(context.targetId, ask.app, JSON.parse(ask.query.start || "null")));
    }
    const leads = SHELL_MESSAGE_OPEN_TARGET_SOURCES[context.targetId];
    const may = leads instanceof Set ? leads.has(ask.app) : Boolean(leads);
    open(ask.app, may ? pageQuery(ask.app, ask.query) : {});
  }
}

// A film or a sound that no app opens plays here, in front of everything, and
// ends with the lock of Home.
let mediaPlayer = null;
const mediaPlayerFile = lateFile((again) => import(`./home-media-player.js?v=home-31-1${again}`));
async function playFile({ library, name, media_type: mediaType }) {
  const { createHomeMediaPlayer } = await mediaPlayerFile();
  if (homeLockSignal()?.aborted) return;
  mediaPlayer ??= createHomeMediaPlayer();
  homeLockSignal()?.addEventListener("abort", () => mediaPlayer.close(), { once: true });
  const load = async (signal) => {
    const response = await fetch("/api/apps/home/film", {
      method: "POST", cache: "no-store", signal, body: JSON.stringify({ uri: library }),
      headers: { "content-type": "application/json", "x-elastos-home-token": getHomeAuthorityToken() },
    });
    if (!response.ok) throw new Error(say.english("home.the_file_answered_status", { status: response.status }));
    return response.blob();
  };
  mediaPlayer.play({ name, mediaType, load }).catch((error) => console.error("home cannot play this file", error));
}

// A desktop can wait for the last turn of a game before it removes the window.
async function screenWindowClosed(context, data) {
  const keys = ["type", "homeToken", "appToken", "window"];
  if (isBoundedOpenTargetRequestId(data.requestId)) keys.push("requestId");
  if (context.kind !== "shell-frame" || context.targetId !== HOME_GUI_SHELL_ID
    || !hasExactMessageKeys(data, keys)
    || !Number.isInteger(data.window) || data.window < 0) return false;
  const launched = launchedAppContexts.get(data.appToken);
  if (!launched?.screens) {
    // Home's own page of System.
    if (launched?.targetId === "system" && data.window === 0) return finishScreenClose(launched, data, false);
    return true;
  }
  if (launched.screenApp !== "gba-emulator" || data.window !== 0) {
    return finishScreenClose(launched, data, false);
  }
  if (launched.gameClosing) return launched.gameClosing;
  launched.gameClosing = finishScreenClose(launched, data, true);
  try {
    return await launched.gameClosing;
  } finally {
    launched.gameClosing = null;
  }
}

async function finishScreenClose(launched, data, game) {
  function leave() {
    if (!launched.screens || launched !== launchedAppContexts.get(data.appToken)) return;
    launched.screens.leave(data.window);
    if (data.window === 0) retireLaunchedAppContext(data.appToken);
  }
  if (!game) leave();
  try {
    const answers = await fetchJson("/api/apps/home/window-closed", {
      method: "POST",
      headers: { "content-type": "application/json", "x-elastos-home-token": getHomeAuthorityToken() },
      body: JSON.stringify({
        app: launched.screenApp || launched.targetId, app_token: data.appToken,
        run: launched.screens ? launched.capsuleId : "", window: data.window,
      }),
    });
    if (game && !Object.hasOwn(answers?.[0] ?? {}, "ok")) return false;
  } catch (error) {
    // An app that stopped before knows it already.
    if (error?.status !== 410) {
      console.warn("home could not tell the app that its window closed", error);
      if (game) return false;
    }
  }
  if (game) leave();
  return true;
}

// An app says that its own question may stand in its own window now. It names no
// words and no answer: the desktop puts Inbox's page there, which reads the open
// request from Home.
function windowQuestion(context, data) {
  if (context.kind !== "app-frame") return null;
  if (context.targetId === "browser" && data.question === "browser") {
    if (!hasExactMessageKeys(data, ["type", "homeToken", "question", "browser_request_id", "site"])
      || typeof data.browser_request_id !== "string" || !data.browser_request_id || data.browser_request_id.length > 256
      || typeof data.site !== "string" || data.site.length > 253 || !/^[a-z0-9.:[\]-]*$/i.test(data.site)) return null;
    if (context.browserInstance && browserInternetRequester?.requestId !== data.browser_request_id) {
      browserInternetRequester = { requestId: data.browser_request_id, browserInstance: context.browserInstance };
    }
    return { question: "browser", site: data.site, place: null };
  }
  if (context.targetId === "chat-room" && data.question === "community") {
    if (!hasExactMessageKeys(data, ["type", "homeToken", "question", "place"])) return null;
    const place = data.place;
    if (place !== null && (!place || typeof place !== "object" || !hasExactMessageKeys(place, ["left", "top", "width", "height"])
      || Object.values(place).some((side) => !Number.isSafeInteger(side) || side < 0 || side > 20_000))) return null;
    return { question: "community", site: "", place };
  }
  return null;
}

function relayHomeNavigation(context, data) {
  if (context.kind !== "app-frame" || !["library", "gba-emulator", "chat-room"].includes(context.targetId) ||
      !hasExactMessageKeys(data, ["type", "homeToken", "requestId", "documentNonce", "sequence", "phase", "query"]) ||
      ![data.requestId, data.documentNonce].every((value) => typeof value === "string" && /^[A-Za-z0-9-]{1,64}$/.test(value)) ||
      !Number.isSafeInteger(data.sequence) || data.sequence < 0 ||
      !["state", "unloading"].includes(data.phase)) return false;
  // Bound the relay; the GUI validates the exact presentation selector shape.
  if (data.query !== null && (!data.query || typeof data.query !== "object" || Array.isArray(data.query) ||
      Object.keys(data.query).length > 1 || Object.entries(data.query).some(([key, value]) =>
        !["doc", "objectUri", "uri", "capsule", "conversation_id"].includes(key) || typeof value !== "string" || value.length > 2048))) return false;
  postToActiveShell({ type: "home:gui-command", command: "navigation-hint",
    homeToken: context.homeToken, navigation: data });
  return true;
}

function homeMessageContext(event, data) {
  if (!data || typeof data !== "object") {
    return null;
  }
  if (event.source === window) {
    return event.origin === window.location.origin
      ? { kind: "home", targetId: HOME_GUI_SHELL_ID }
      : null;
  }
  const tokenValue = data.homeToken;
  const homeToken = typeof tokenValue === "string" ? tokenValue.trim() : "";
  if (!homeToken) {
    return null;
  }
  if (activeShellFrame) {
    let shellFrameWindow = null;
    try {
      shellFrameWindow = activeShellFrame.contentWindow;
    } catch (_error) {
      shellFrameWindow = null;
    }
    if (shellFrameWindow === event.source) {
      if (event.origin !== OPAQUE_CAPSULE_ORIGIN) {
        return null;
      }
      const expectedToken = homeLaunchTokenFromRoute(
        activeShellFrame.dataset.route || activeShellFrame.getAttribute("src") || "",
      );
      if (!expectedToken || expectedToken !== homeToken) {
        return null;
      }
      const targetId = typeof activeShellRoot?.dataset?.target === "string"
        ? activeShellRoot.dataset.target
        : "";
      return { kind: "shell-frame", targetId, homeToken };
    }
  }
  const launched = launchedAppContexts.get(homeToken);
  if (!launched || launched.origin !== event.origin) {
    return null;
  }
  if (!launched.source) {
    if (
      data.type !== "home:app-ready" ||
      !hasExactMessageKeys(data, ["type", "homeToken"])
    ) {
      return null;
    }
    launched.source = event.source;
    if (launched.screens) launched.screens = createScreenFrames(event.source);
    if (launched.targetId === "browser" && launched.browserInstance) {
      // A renewal keeps the same document and its Home-owned associations.
      for (const [oldToken, old] of launchedAppContexts) {
        if (oldToken !== homeToken && old.targetId === "browser" && old.source === event.source &&
            old.browserInstance === launched.browserInstance) {
          transferFrameAssociations(old, launched, homeToken);
          retireLaunchedAppContext(oldToken);
        }
      }
    }
  } else if (launched.source !== event.source) {
    // Another window of the same app, which Home opened for it.
    const said = launched.screens && readScreenMessage(data);
    const joins = said?.kind === "ready" && launched.screens.join(said.ask.window, event.source);
    if (!joins && !launched.screens?.knows(event.source)) return null;
  }
  return {
    kind: "app-frame",
    targetId: launched.targetId,
    homeToken,
    origin: launched.origin,
    parentOrigin: launched.parentOrigin,
    source: launched.source,
    clipboardState: launched.clipboardState,
    authorityCurrent: launched.authorityCurrent,
    browserInstance: launched.browserInstance,
    screens: launched.screens,
    screenApp: launched.screenApp,
  };
}

function homeLaunchTokenFromRoute(route) {
  try {
    const url = new URL(route, window.location.href);
    return new URLSearchParams(url.hash.replace(/^#/, "")).get("home_token") || "";
  } catch (_error) {
    return "";
  }
}

function browserInstanceFromRoute(route) {
  try {
    return new URL(route, window.location.href).searchParams.get("browser_instance") || "";
  } catch (_error) {
    return "";
  }
}

const MODEL_CONTENT_CID = /^bafybei[a-z2-7]{51}[aeimquy4]$/;
const MODEL_OFFER_ID = /^model:[0-9a-f]{64}$/;

function assistantModelsMarketplaceQuery(query) {
  if (!query || typeof query !== "object" || Array.isArray(query) || query.category !== "models") {
    return false;
  }
  const keys = Object.keys(query);
  if (keys.length === 1) {
    return keys[0] === "category";
  }
  return keys.length === 2
    && Object.prototype.hasOwnProperty.call(query, "category")
    && Object.prototype.hasOwnProperty.call(query, "model_cid")
    && MODEL_CONTENT_CID.test(query.model_cid);
}

function assistantAiProviderSettingsQuery(query) {
  if (!query || typeof query !== "object" || Array.isArray(query)) {
    return false;
  }
  const keys = Object.keys(query);
  return keys.length === 1 && keys[0] === "settings" && query.settings === "models";
}

function marketplaceAssistantHandoffQuery(query) {
  if (query && typeof query === "object" && !Array.isArray(query)
      && Object.keys(query).length === 1 && typeof query.offer_id === "string"
      && /^remote:[A-Za-z0-9_-]{1,128}:[A-Za-z0-9_.:-]{1,160}$/.test(query.offer_id)) return true;
  if (!query || typeof query !== "object" || Array.isArray(query)
      || !MODEL_CONTENT_CID.test(query.model_cid || "")) {
    return false;
  }
  const keys = Object.keys(query);
  if (keys.length === 1) {
    return keys[0] === "model_cid";
  }
  return keys.length === 2
    && Object.prototype.hasOwnProperty.call(query, "offer_id")
    && MODEL_OFFER_ID.test(query.offer_id);
}

function hasExactMessageKeys(message, expectedKeys) {
  const actual = Object.keys(message).sort();
  const expected = [...expectedKeys].sort();
  return actual.length === expected.length
    && actual.every((key, index) => key === expected[index]);
}

export function passkeyStepUpResultErrorPayload(error) {
  const name = error instanceof Error ? String(error.name || "") : "";
  const message = error instanceof Error ? String(error.message || "") : String(error || "");
  if (name === "NotAllowedError" || name === "AbortError"
    || /cancelled|canceled|not allowed/i.test(message)
    || message.includes("w3.org") || message.includes("webauthn")) {
    return { error: say("home.passkey_verification_was_cancelled") };
  }
  return { error: message || say("home.passkey_verification_failed") };
}

function isBoundedStepUpRequest(request) {
  try {
    const serialized = JSON.stringify(request);
    return typeof serialized === "string"
      && new TextEncoder().encode(serialized).byteLength <= 65_536;
  } catch (_error) {
    return false;
  }
}

// An app frame or Home CLI asks to open a web link. The Runtime names the app
// from its signed launch and returns the one validated address; Home shows its
// own sheet (home-external-link.js). The app never gets a reply.
function requestExternalLink(context, data) {
  const sender = context.kind === "app-frame" ||
    (context.kind === "shell-frame" && context.targetId === HOME_CLI_SHELL_ID);
  if (
    !sender ||
    !hasExactMessageKeys(data, ["type", "url", "homeToken"]) ||
    typeof data.url !== "string" ||
    !data.url ||
    data.url.length > MAX_EXTERNAL_LINK_LENGTH
  ) {
    console.warn("home ignored an open-external message");
    return false;
  }
  const requestId = homeExternalLinkPrompt.begin({
    homeToken: context.homeToken,
    appId: context.targetId,
  });
  if (!requestId) {
    return false;
  }
  return fetchJson("/api/apps/home/external-link", {
    method: "POST",
    body: JSON.stringify({
      schema: EXTERNAL_LINK_REQUEST_SCHEMA,
      app_token: context.homeToken,
      url: data.url,
    }),
  })
    .then((result) => {
      const shown = homeExternalLinkPrompt.show(requestId, result);
      if (!shown) console.warn("home ignored an open-external message");
      return Boolean(shown);
    })
    .catch(() => {
      homeExternalLinkPrompt.abandon(requestId);
      console.warn("home ignored an open-external message");
      return false;
    });
}

function externalLinkSenderIsLive(homeToken) {
  return launchedAppContexts.has(homeToken) || homeTabs?.isLive(homeToken) || (
    shellState.activeShellRootTarget === HOME_CLI_SHELL_ID &&
    activeShellRootHomeToken() === homeToken
  );
}

function canOpenTargetFromHomeMessage(context, target) {
  if (context.kind === "home") {
    return true;
  }
  if (WALLET_CONNECTIONS.has(target)) {
    return context.kind === "app-frame" && opensWalletConnector(context.targetId, target);
  }
  const policy = SHELL_MESSAGE_OPEN_TARGET_SOURCES[context.targetId];
  if (!policy) {
    return false;
  }
  if (partOfApp(context, target)) {
    return true;
  }
  if (policy === "visible-target") {
    return !!targetById(shellState.currentSummary, target) &&
      normalizedActiveShellName(target) !== HOME_GUI_SHELL_ID;
  }
  if (policy === "runtime-target") {
    return normalizedActiveShellName(target) !== HOME_GUI_SHELL_ID;
  }
  return policy.has(target);
}

// The queries of `target` when it is a part of the app that asks.
function partOfApp(context, target) {
  const parts = context.kind === "app-frame" && Object.hasOwn(PARTS_OF_AN_APP, context.targetId)
    ? PARTS_OF_AN_APP[context.targetId] : null;
  return parts && Object.hasOwn(parts, target) ? parts[target] : null;
}

function isQueryOfPart(queries, query) {
  if (!query || typeof query !== "object" || Array.isArray(query)) return false;
  const asked = Object.entries(query);
  return asked.length === 1 && asked.every(([key, value]) =>
    Object.hasOwn(queries, key) && queries[key].includes(value));
}

// Viewer is in no list, because it opens only with a file. The desktop shows
// files and opens them, as it opens Documents. Runtime checks whose file it is.
function isFileForViewer(target, query) {
  return target === "file-viewer" && typeof query?.objectUri === "string"
    && query.objectUri.startsWith("localhost://");
}

function ownerLaunchGrantKey(target, query) {
  const entries = Object.entries(query && typeof query === "object" ? query : {})
    .filter(([key]) => key.trim())
    .map(([key, value]) => [key, typeof value === "string" ? value : String(value ?? "")])
    .sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0));
  return JSON.stringify([target, entries]);
}

function grantOwnerLaunch(target, query) {
  const now = Date.now();
  const live = ownerLaunchGrants.filter((grant) => grant.expiresAt > now).slice(1 - OWNER_LAUNCH_GRANT_LIMIT);
  ownerLaunchGrants.splice(0, ownerLaunchGrants.length, ...live,
    { key: ownerLaunchGrantKey(target, query), expiresAt: now + OWNER_LAUNCH_GRANT_MS });
}

function consumeOwnerLaunchGrant(target, query) {
  const key = ownerLaunchGrantKey(target, query);
  const index = ownerLaunchGrants.findIndex((grant) => grant.key === key && grant.expiresAt > Date.now());
  if (index < 0) return false;
  ownerLaunchGrants.splice(index, 1);
  return true;
}

function canDeliverTargetFromHomeMessage(context, target) {
  if (context.kind !== "app-frame" && context.kind !== "shell-frame") {
    return false;
  }
  const policy = SHELL_MESSAGE_DELIVER_TARGET_SOURCES[context.targetId];
  return !!policy && policy.has(target);
}

function isHomeLockedError(error) {
  return Number(error?.status) === 423;
}

// Home locked behind this page.
function leaveLockedHome(error) {
  if (!isHomeLockedError(error) || homeHostLocked) return false;
  showLockedHomeAgain(reloadOnceHomeHasItsPage);
  return true;
}

// A locked Home answers sign-in, unlock and command approval only. The picture
// also signs in, so the owner can take over from another account.
async function showLockedHome() {
  globalThis.homeArrival?.end();
  document.body.dataset.homeAuthority = "signed";
  document.body.dataset.homeStatus = "ready";
  startHomeCliMintWatch();
  if (!unlockFaceVisible()) {
    await showHomeUnlock(homeUnlocked, { presentation: "prompt", onFace: askKeysOnFace });
    document.body.dataset.homeAuthority = "signed";
    hideHostBootMask();
  }
  if (await askKeysOnFace()) return true;
  await manageHomeKeys(arriveHome, () => void showHostAuthGate({ presentation: "prompt" }), homeKeyHelpers());
  return true;
}

function homeShellRootMounted() {
  return Boolean(
    activeShellRoot &&
    activeShellRoot.hidden === false &&
    shellState.activeShellRootTarget,
  );
}

// The files of the shell come first. A browser asks Home for six things at a
// time, so what the first picture does not need waits for all of them: the
// start of the app Runtime, and the second look at Home that it and the channel
// of events take. With no shell on its way nothing waits.
async function boot() {
  let there;
  shellState.shellIsThere = new Promise((resolve) => { there = resolve; });
  try {
    globalThis.homeArrival?.wait();
    return await bootShell();
  } catch (error) {
    globalThis.homeArrival?.end();
    throw error;
  } finally {
    if (activeShellFrame?.dataset.route) activeShellFrame.addEventListener("load", there, { once: true });
    else there();
  }
}

async function bootShell() {
  homeHostLocked = false;
  renewHomeLockAbort();
  document.body.dataset.homeStatus = "booting";
  let summary = null;
  const deferHomeGuiForBootHint = Boolean(activeShellBootHintTarget());
  let sessionRefused = false;
  // Both are asked at once. The summary counts only after the session, and only
  // when it is that session's own.
  const ask = async () => fetchJson("/api/apps/home/summary", { signal: homeLockSignal() });
  const renewing = refreshHomeSession({ signal: homeLockSignal() });
  let asked = ask();
  asked.catch(() => {});
  try {
    const { principal_id, session_id, role } = await renewing;
    signedInRole = role || "";
    asked = asked.then((early) => early?.authority?.signed_in === true
      && early.authority.principal_id === principal_id && early.authority.session_id === session_id
      ? early : ask());
    asked.catch(() => {});
  } catch (error) {
    if (!isHomeAuthError(error)) {
      throw error;
    }
    // A session the Runtime will not renew cannot mint the launch tokens that
    // every window needs. The summary can still read as signed (a live grant
    // whose principal is gone), and the desktop would be empty frames. So ask
    // for the passkey: one click.
    sessionRefused = true;
  }
  try {
    summary = await refreshShellSummary({ deferHomeGuiForBootHint, asked });
  } catch (error) {
    if (isHomeLockedError(error)) {
      return showLockedHome();
    }
    if (isHomeAuthError(error)) {
      await showHostAuthGate();
      return;
    }
    throw error;
  }
  if (sessionRefused) {
    document.body.dataset.homeStatus = "ready";
    await showHostAuthGate({ presentation: "prompt" });
    startShellTimers();
    return;
  }
  if (!homeSummarySignedIn(summary)) {
    document.body.dataset.homeStatus = "ready";
    await showHostAuthGate({ presentation: "prompt" });
    startShellTimers();
    return;
  }
  const runtimeReady = shellState.shellIsThere
    .then(() => homeHostLocked ? null : fetchJson("/api/apps/home/runtime/ensure", { method: "POST" }))
    .catch((error) => {
      console.error("home runtime ensure failed", error);
      return null;
    });
  document.body.dataset.homeStatus = "ready";
  if (homeShellRootMounted()) {
    hideHomeUnlock();
  }
  runtimeReady.then(async () => {
    if (homeHostLocked) return;
    try {
      await refreshShellSummary();
      if (!homeHostLocked && homeShellRootMounted()) {
        hideHomeUnlock();
      }
    } catch (error) {
      if (homeHostLocked) return;
      // A slow Home is not one that did not open. The look is asked again.
      if (error?.name === "TimeoutError" && homeIsSilent(error)) return;
      if (isHomeLockedError(error)) {
        showLockedHomeAgain(reloadHomeShellHost);
        return;
      }
      if (isHomeAuthError(error)) {
        await showHostAuthGate();
        return;
      }
      hideHomeUnlock();
      showShellHostRecovery(
        shellState.activeShellRootTarget || HOME_GUI_SHELL_ID,
        error,
      );
    }
  });
  startShellTimers();
  startHomeCliMintWatch();
  void offerHomeKeys();
  void openAskedSettings().catch((error) => console.error("home could not open System", error));
}

function startShellTimers() {
  if (!shellState.frameRenewalTimer) {
    shellState.frameRenewalTimer = window.setInterval(renewExpiringFrames, 30_000);
    window.addEventListener("online", () => refreshSignedHomeSession());
    window.addEventListener("home:session-check", () => checkSignedHomeSession());
    window.setInterval(() => {
      if (!document.hidden) void (homeHostLocked ? openWithOtherSignIn() : checkSignedHomeSession());
      else if (signInEndedElsewhere) void checkSignedHomeSession();
    }, SESSION_CHECK_MS);
  }
  if (!shellState.sessionRefreshTimer) {
    shellState.sessionRefreshTimer = window.setInterval(() => {
      refreshSignedHomeSession();
    }, SESSION_REFRESH_MS);
  }
  if (!shellState.summaryVisibilityRefreshBound) {
    shellState.summaryVisibilityRefreshBound = true;
    let hiddenTimer = 0;
    document.addEventListener("visibilitychange", () => {
      window.clearTimeout(hiddenTimer);
      if (document.hidden) {
        hiddenTimer = window.setTimeout(() => {
          stopHomeEventChannel();
          // Shown again, the page asks for all changes first, so that every open app hears what it missed.
          shellState.homeEventsStreamFailed = true;
        }, HOME_EVENTS_HIDDEN_MS);
        return;
      }
      if (homeHostLocked) {
        void openWithOtherSignIn();
        return;
      }
      refreshSignedHomeSession();
      homeEventsReconnectAttempts = 0;
      requestShellSummaryRefresh({ reason: "visibilitychange", delay: 0 });
      ensureHomeEventChannel();
    });
  }
}

function requestShellSummaryRefresh({ reason = "request", delay = SUMMARY_REFRESH_DEBOUNCE_MS } = {}) {
  window.clearTimeout(shellState.summaryRefreshDebounceTimer);
  shellState.summaryRefreshDebounceTimer = window.setTimeout(() => {
    if (homeHostLocked) {
      return;
    }
    // The page asks when it is shown again; nobody reads an answer before that.
    if (document.hidden) {
      return;
    }
    if (shellState.summaryRefreshInFlight) {
      requestShellSummaryRefresh({ reason, delay: SUMMARY_REFRESH_RETRY_MS });
      return;
    }
    shellState.summaryRefreshInFlight = true;
    refreshShellSummary().then(() => {
      homeLink.reportSuccess();
    }).catch((error) => {
      if (homeHostLocked) {
        return;
      }
      // A refusal is an answer too: Home is back, and says what it needs.
      const unreachable = homeIsSilent(error);
      // Home locked behind this page. A reload shows only the unlock prompt.
      if (isHomeLockedError(error)) return showLockedHomeAgain(reloadOnceHomeHasItsPage);
      if (isHomeAuthError(error)) {
        showHostAuthGate().catch((unlockError) => {
          console.error("home unlock failed", unlockError);
        });
        return;
      }
      if (unreachable) {
        return;
      }
      console.error(`home summary refresh failed (${reason})`, error);
    })
      .finally(() => {
        shellState.summaryRefreshInFlight = false;
      });
  }, delay);
}

// The next look is this page's own: an answer to another question ends
// "Reconnecting", but it does not bring what this look was for.
function homeIsSilent(error) {
  if (!homeLink.reportFailure(error)) return false;
  requestShellSummaryRefresh({ reason: "reconnect", delay: LINK_RETRY_MS });
  return true;
}

function homeSummarySignedIn(summary) {
  return summary?.authority?.signed_in === true;
}

function signedHomePersonChanged(previous, next) {
  if (!homeSummarySignedIn(previous) || !homeSummarySignedIn(next)) {
    return false;
  }
  const previousPrincipal = typeof previous?.authority?.principal_id === "string"
    ? previous.authority.principal_id
    : "";
  const nextPrincipal = typeof next?.authority?.principal_id === "string"
    ? next.authority.principal_id
    : "";
  const previousSession = typeof previous?.authority?.session_id === "string"
    ? previous.authority.session_id
    : "";
  const nextSession = typeof next?.authority?.session_id === "string"
    ? next.authority.session_id
    : "";
  return (previousPrincipal !== "" && nextPrincipal !== "" && previousPrincipal !== nextPrincipal)
    || (previousSession !== "" && nextSession !== "" && previousSession !== nextSession);
}

async function retireOpenWindowsForPersonChange() {
  stopHomeEventChannel();
  // First, so that nothing which closes below still sends for the person before.
  clearHomeAuthorityToken();
  stopHomeCliMintWatch();
  const webAccess = document.querySelector("#home-web-access");
  if (webAccess?.open) {
    webAccess.close("");
  }
  closeWalletSignin();
  closeOpenDialogs();
  clearLaunchedAppContexts();
  resetActiveShellReadyState();
  hideShellHostRecovery();
  shellState.pendingAppliedShellTarget = "";
  shellState.activeShellRootTarget = "";
  shellState.activeShellRootLaunchSeq += 1;
  shellState.activeShellRootRoute = "";
  shellState.activeShellRootHomeToken = "";
  if (activeShellFrame) {
    clearActiveShellFrameSource();
  }
  const refreshed = await refreshHomeSession({ fresh: true });
  if (!homeHostLocked) startHomeCliMintWatch();
  return refreshed;
}

function homeSummaryHasProofBoundSession(summary) {
  return (
    homeSummarySignedIn(summary) &&
    typeof summary?.authority?.proof_binding_id === "string" &&
    summary.authority.proof_binding_id.trim() !== ""
  );
}

function renewExpiringFrames() {
  if (!homeSummarySignedIn(shellState.currentSummary)) return;
  for (const [homeToken, context] of launchedAppContexts) {
    if (!context.source || context.frameRenewalPending || !Number.isFinite(context.expiresAt)
      || context.expiresAt > Date.now() + 60_000) continue;
    context.source.postMessage({ type: "elastos.home.authority.request/v1", homeToken }, OPAQUE_FRAME_TARGET);
  }
}

function checkSignedHomeSession() {
  if (homeHostLocked) return Promise.resolve(null);
  if (!getHomeAuthorityToken()) return Promise.resolve(null);
  // An answer to an older question says nothing about a sign-in that ended since.
  const anew = signInEndedElsewhere;
  if (!anew && sessionCheckInFlight) return sessionCheckInFlight;
  if (!anew && Date.now() - sessionCheckStartedAt < 1000) return Promise.resolve(null);
  signInEndedElsewhere = false;
  sessionCheckStartedAt = Date.now();
  const current = createHomeAuthorityCheck();
  // This authority-checked read validates the session without renewing it or writing an audit event.
  sessionCheckInFlight = fetchJson("/api/auth/passkeys", {
    headers: { "x-elastos-home-token": getHomeAuthorityToken() },
    cache: "no-store",
    signal: AbortSignal.timeout(10_000),
  }).then(() => {
    if (current()) homeLink.reportSuccess();
  }).catch(async error => {
    if (!current() || leaveLockedHome(error)) return;
    // Whether the sign-in ended is not known yet, so the next look asks again.
    if (!isHomeAuthError(error)) signInEndedElsewhere ||= anew;
    // An open event stream says nothing when the computer falls asleep.
    if (homeLink.reportFailure(error)) return;
    if (isHomeAuthError(error)) {
      clearHomeAuthorityToken();
      await showHostAuthGate({ presentation: "prompt" });
    } else {
      console.error("home session check failed", error);
    }
  }).finally(() => { sessionCheckInFlight = null; });
  return sessionCheckInFlight;
}

let otherSignInCheck = null;

// One browser has one sign-in. A page at the sign-in picture opens with the one
// made in another tab, so nobody signs in again here and closes the windows
// there. The sign-in that this lock closed does not open it. Once nobody is
// signed in, what Home copied in that tab goes from here too.
function openWithOtherSignIn() {
  const copied = recall(COPIED_KEY);
  if (otherSignInCheck || !copied && !homeSignInIsIdle()) return otherSignInCheck;
  otherSignInCheck = fetchJson("/api/apps/home/summary", { cache: "no-store", signal: AbortSignal.timeout(10_000) })
    .then((summary) => {
      const newer = homeSummarySignedIn(summaryBeforeLock)
        ? signedHomePersonChanged(summaryBeforeLock, summary) : homeSummarySignedIn(summary);
      if (newer && homeHostLocked && homeSignInIsIdle()) reloadHomeShellHost();
    })
    // Nobody is signed in, or Home is locked or away. The next look asks again.
    .catch((error) => { if (homeHostLocked && isHomeAuthError(error)) void takeBackCopies(copied); })
    .finally(() => { otherSignInCheck = null; });
  return otherSignInCheck;
}

function refreshSignedHomeSession() {
  if (homeHostLocked) {
    return Promise.resolve(null);
  }
  if (document.body.dataset.homeAuthority !== "signed" || !homeSummaryHasProofBoundSession(shellState.currentSummary)) {
    return Promise.resolve(null);
  }
  return withinTime((signal) => refreshHomeSession({ signal }))
    .then(() => refreshShellSummary())
    .then(() => renewExpiringFrames())
    .catch((error) => {
      if (homeIsSilent(error) || leaveLockedHome(error)) return null;
      if (isHomeAuthError(error)) {
        showHostAuthGate({ presentation: "prompt" }).catch((unlockError) => {
          console.error("home unlock failed", unlockError);
        });
        return null;
      }
      console.error("home session refresh failed", error);
      return null;
    });
}

let shellSummaryRefreshTail = Promise.resolve();

async function refreshShellSummary(options = {}) {
  const previous = shellSummaryRefreshTail;
  let release = () => {};
  shellSummaryRefreshTail = new Promise((resolve) => {
    release = resolve;
  });
  await previous;
  try {
    return await refreshShellSummaryNow(options);
  } finally {
    release();
  }
}

async function refreshShellSummaryNow({
  deferHomeGuiForBootHint = false,
  deferHomeGuiForRuntimeSettle = false,
  asked,
  signal,
} = {}) {
  if (homeHostLocked && !homeSummarySignedIn(summaryBeforeLock)) {
    return shellState.currentSummary;
  }
  const lockedBefore = homeHostLocked, lock = lockedBefore ? null : homeLockSignal();
  const previousSummary = shellState.currentSummary ?? summaryBeforeLock;
  const previousAuthority = document.body.dataset.homeAuthority;
  // A look from before a lock ends with it, or its answer changes the desktop of the next sign-in.
  const look = (signal) => fetchJson("/api/apps/home/summary", { signal });
  const summary = await (asked || (signal ? look(signal) : withinTime(look, lock)))
    .catch((error) => { if (!lock?.aborted) throw error; });
  // Another tab may have signed in by now. The lock that comes would hold against that sign-in.
  if (homeSignsOut) return shellState.currentSummary;
  if (homeHostLocked) {
    // The lock holds against the sign-in that it closed. Only a newer one,
    // made in another tab, takes it away.
    if (!lockedBefore || !signedHomePersonChanged(summaryBeforeLock, summary)) {
      return shellState.currentSummary;
    }
    homeHostLocked = false;
    renewHomeLockAbort();
  }
  const personChanged = signedHomePersonChanged(previousSummary, summary);
  // Home did not lock, and whoever pressed has to read that. A look does not open the desktop again over it.
  if (shellHostRecovery?.dataset.stays && homeSummarySignedIn(summary) && !personChanged) {
    return shellState.currentSummary;
  }
  // Home answers before it has read the Desktop folder when its files are busy.
  // What was shown stays, and this page asks again.
  if (homeSummarySignedIn(summary) && summary.desktop_objects?.stale === true) {
    if (!summary.desktop_objects.error) {
      requestShellSummaryRefresh({ reason: "desktop", delay: DESKTOP_ASK_AGAIN_MS });
    }
    if (!personChanged && homeSummarySignedIn(previousSummary) && previousSummary.desktop_objects) {
      summary.desktop_objects = { ...previousSummary.desktop_objects, stale: true };
    }
  }
  const signedInAgain =
    previousSummary != null &&
    homeSummarySignedIn(summary) &&
    (previousAuthority === "unsigned" || !homeSummarySignedIn(previousSummary));
  const missingToken =
    previousSummary != null &&
    homeSummarySignedIn(summary) &&
    !hasHomeAuthorityToken();
  let refreshedSession = null;
  // What somebody wrote and did not send ends with their sign-in, here as at a
  // lock. The same person in the same session keeps it.
  if (personChanged || signedInAgain) chatDrafts = { person: "", pages: new Map() };
  if (personChanged || signedInAgain || missingToken) {
    refreshedSession = await retireOpenWindowsForPersonChange();
    if (homeHostLocked) {
      return shellState.currentSummary;
    }
  } else if (!homeSummarySignedIn(summary)) {
    retireSignedInHostPrompts();
  }
  if (Array.isArray(summary.targets)) summary.targets = summary.targets.map((target) => asWindow(target, window.location.origin));
  shellState.currentSummary = summary;
  applyHomeLanguage(summary);
  rememberPerson(currentSignedProfileDisplayName(), summary.authority?.principal_id);
  syncHomeUpdateBar(summary);
  noteHomeSeen();
  keepPageForSilence();
  shellState.requestSummaryRefresh = refreshShellSummary;
  document.body.dataset.homeAuthority = homeSummarySignedIn(summary) ? "signed" : "unsigned";
  if (
    refreshedSession &&
    homeSummarySignedIn(summary) &&
    (refreshedSession.principal_id !== summary.authority?.principal_id ||
      refreshedSession.session_id !== summary.authority?.session_id)
  ) {
    clearHomeAuthorityToken();
    await showHostAuthGate({ presentation: "prompt" });
    return summary;
  }
  // The lock screen of a new sign-in goes away below, when the shell is there.
  if (homeSummarySignedIn(summary)) {
    ensureHomeEventChannel();
  } else {
    stopHomeEventChannel();
  }

  const activeShellMode = await syncActiveShellRoot(summary, {
    deferHomeGuiForBootHint,
    deferHomeGuiForRuntimeSettle,
  });
  syncActiveShellProjection(summary, activeShellMode);
  const unlockPanel = document.querySelector("#home-unlock");
  if (
    !homeHostLocked &&
    (signedInAgain || unlockPanel?.hidden === false) &&
    (homeShellRootMounted() || shellHostRecovery?.hidden === false)
  ) {
    hideHomeUnlock();
  }
  return summary;
}

// Home's own page of System goes with the page that it stands in, and whoever
// opens System next asks the update server anew. An app goes on without its page.
function tellSystemPagesGone() {
  for (const [appToken, launched] of launchedAppContexts) {
    if (launched.targetId !== "system" || launched.screens) continue;
    void fetch("/api/apps/home/window-closed", {
      method: "POST", keepalive: true,
      headers: { "content-type": "application/json", "x-elastos-home-token": getHomeAuthorityToken() },
      body: JSON.stringify({ app: "system", app_token: appToken, run: "", window: 0 }),
    }).catch(() => {});
  }
}

function bindHomeEventLifecycle() {
  window.addEventListener("pagehide", () => {
    homeEventsChannelActive = false;
    stopHomeEventChannel();
    tellSystemPagesGone();
  });
  window.addEventListener("pageshow", () => {
    homeEventsChannelActive = true;
    if (homeHostLocked) {
      return;
    }
    ensureHomeEventChannel();
  });
}

bindHomeEventLifecycle();

async function withHomeEventRequestDeadline(controller, timeout, request) {
  const clearDeadline = () => {
    window.clearTimeout(timer);
    controller.signal.removeEventListener("abort", clearDeadline);
  };
  const timer = window.setTimeout(() => {
    const error = new Error(say.english("home.home_event_request_timed_out"));
    error.name = "TimeoutError";
    controller.abort(error);
  }, timeout);
  controller.signal.addEventListener("abort", clearDeadline, { once: true });
  try {
    if (controller.signal.aborted) {
      const error = new Error(say.english("home.home_event_request_was_cancelled"));
      error.name = "AbortError";
      throw error;
    }
    return await request(controller.signal);
  } finally {
    clearDeadline();
  }
}

// A sleeping computer or a line that was cut leaves a question open for minutes,
// and the next one waits behind it. So each has an end: this one, or the lock.
async function withinTime(request, lock = homeLockSignal()) {
  const controller = new AbortController();
  const end = () => controller.abort();
  if (lock?.aborted) end();
  lock?.addEventListener("abort", end, { once: true });
  try {
    return await withHomeEventRequestDeadline(controller, HOME_EVENTS_RECONNECT_TIMEOUT_MS, request);
  } finally {
    lock?.removeEventListener("abort", end);
  }
}

function ensureHomeEventChannel() {
  if (
    homeHostLocked ||
    !homeEventsChannelActive ||
    document.hidden ||
    !homeSummarySignedIn(shellState.currentSummary)
  ) {
    return;
  }
  if (window.EventSource && !shellState.homeEventsStreamFailed) {
    ensureHomeEventStream();
    return;
  }
  if (shellState.homeEventsInFlight) {
    return;
  }
  window.clearTimeout(shellState.homeEventsTimer);
  shellState.homeEventsTimer = window.setTimeout(pollHomeEvents, 0);
}

function stopHomeEventChannel() {
  homeEventsChannelGeneration += 1;
  homeEventsPollController?.abort();
  homeEventsPollController = null;
  homeEventsReconnectController?.abort();
  homeEventsReconnectController = null;
  homeEventsReconnectInFlight = null;
  homeEventsReconnectAttempts = 0;
  delete document.body?.dataset?.homeEvents;
  shellState.homeEventsCursor = "";
  shellState.homeEventsInFlight = false;
  shellState.homeEventsStreamFailed = false;
  if (shellState.homeEventsSource) {
    shellState.homeEventsSource.close();
    shellState.homeEventsSource = null;
  }
  window.clearTimeout(shellState.homeEventsTimer);
  shellState.homeEventsTimer = null;
}

function refreshHomeAfterEventReconnect() {
  if (!homeEventsChannelActive || document.hidden) return Promise.resolve(null);
  if (!homeEventsReconnectInFlight) {
    const generation = homeEventsChannelGeneration;
    const controller = new AbortController();
    homeEventsReconnectController = controller;
    const current = () => homeEventsChannelActive && generation === homeEventsChannelGeneration;
    const pending = Promise.resolve()
      .then(() => current() && homeSummaryHasProofBoundSession(shellState.currentSummary)
        ? withHomeEventRequestDeadline(controller, HOME_EVENTS_RECONNECT_TIMEOUT_MS,
          signal => refreshHomeSession({ signal })) : null)
      .then(() => shellState.shellIsThere)
      .then(() => current() ? withHomeEventRequestDeadline(controller, HOME_EVENTS_RECONNECT_TIMEOUT_MS,
        signal => refreshShellSummary({ signal })) : null)
      .then((summary) => {
        if (current() && homeSummarySignedIn(summary)) {
          renewExpiringFrames();
          broadcastHomeRuntimeEvents([{
            kind: "home.summary.changed",
            scope: "home",
            at: Math.floor(Date.now() / 1000),
          }], true);
        }
        return summary;
      })
      .finally(() => {
        if (homeEventsReconnectInFlight === pending) homeEventsReconnectInFlight = null;
        if (homeEventsReconnectController === controller) homeEventsReconnectController = null;
      });
    homeEventsReconnectInFlight = pending;
  }
  return homeEventsReconnectInFlight;
}

function retryHomeEventChannel(error) {
  if (!homeEventsChannelActive || leaveLockedHome(error)) return;
  if (isHomeAuthError(error)) {
    clearHomeAuthorityToken();
    stopHomeEventChannel();
    showHostAuthGate({ presentation: "prompt" }).catch((unlockError) => {
      console.error("home unlock failed", unlockError);
    });
    return;
  }
  homeEventsReconnectAttempts = Math.min(homeEventsReconnectAttempts + 1, 5);
  scheduleHomeEventPoll(Math.min(HOME_EVENTS_RETRY_MS * 2 ** (homeEventsReconnectAttempts - 1), HOME_EVENTS_MAX_RETRY_MS));
}

function ensureHomeEventStream({ refreshOnOpen = true } = {}) {
  if (!homeEventsChannelActive || document.hidden || shellState.homeEventsSource) {
    return;
  }
  window.clearTimeout(shellState.homeEventsTimer);
  const source = new EventSource(HOME_EVENTS_STREAM_URL, { withCredentials: true });
  shellState.homeEventsSource = source;
  const reconnect = (error) => {
    if (shellState.homeEventsSource !== source) {
      return;
    }
    source.close();
    shellState.homeEventsSource = null;
    delete document.body?.dataset?.homeEvents;
    if (!homeSummarySignedIn(shellState.currentSummary)) {
      stopHomeEventChannel();
      return;
    }
    shellState.homeEventsStreamFailed = true;
    retryHomeEventChannel(error);
  };
  source.addEventListener("open", () => {
    // Read by the questions in shell-auth.js: Home tells about them now.
    if (shellState.homeEventsSource === source) {
      document.body.dataset.homeEvents = "live";
      homeAway.listens();
    }
    if (!refreshOnOpen || shellState.homeEventsSource !== source) {
      return;
    }
    refreshHomeAfterEventReconnect()
      .then(() => {
        if (shellState.homeEventsSource === source) {
          homeEventsReconnectAttempts = 0;
          homeAway.linkChanged(true);
        }
      })
      .catch(reconnect);
  });
  source.addEventListener("runtime-events", (event) => {
    if (shellState.homeEventsSource !== source) {
      return;
    }
    try {
      handleHomeEventsPayload(JSON.parse(event.data || "{}"), { broadcastInitial: true });
    } catch (error) {
      console.warn("home event stream returned invalid payload", error);
    }
  });
  // Home's last word before it stops: the page can say why it is silent.
  source.addEventListener("home-leaving", (event) => {
    if (shellState.homeEventsSource !== source) {
      return;
    }
    try {
      homeAway.leaves(JSON.parse(event.data || "{}").reason);
    } catch (error) {
      console.warn("home event stream returned invalid payload", error);
    }
  });
  source.onerror = reconnect;
}

async function pollHomeEvents() {
  if (
    homeHostLocked ||
    !homeEventsChannelActive ||
    shellState.homeEventsInFlight ||
    shellState.homeEventsSource
  ) {
    return;
  }
  if (!homeSummarySignedIn(shellState.currentSummary)) {
    stopHomeEventChannel();
    return;
  }
  if (document.hidden) {
    return;
  }
  shellState.homeEventsInFlight = true;
  const generation = homeEventsChannelGeneration;
  const controller = new AbortController();
  homeEventsPollController = controller;
  const reconnecting = shellState.homeEventsStreamFailed || homeEventsReconnectAttempts > 0;
  const params = new URLSearchParams({
    wait_ms: String(reconnecting ? 0 : HOME_EVENTS_WAIT_MS),
  });
  if (shellState.homeEventsCursor) {
    params.set("cursor", shellState.homeEventsCursor);
  }
  const hadCursor = Boolean(shellState.homeEventsCursor);
  let restartStream = false;
  try {
    const payload = await withHomeEventRequestDeadline(controller,
      reconnecting ? HOME_EVENTS_RECONNECT_TIMEOUT_MS : HOME_EVENTS_POLL_TIMEOUT_MS,
      signal => fetchJson(`/api/apps/home/events?${params.toString()}`, { signal }));
    if (generation !== homeEventsChannelGeneration) {
      return;
    }
    if (reconnecting) {
      await refreshHomeAfterEventReconnect();
    }
    if (generation !== homeEventsChannelGeneration || !homeSummarySignedIn(shellState.currentSummary)) {
      return;
    }
    homeLink.reportSuccess();
    if (reconnecting) homeAway.linkChanged(true);
    handleHomeEventsPayload(payload, { broadcastInitial: hadCursor });
    homeEventsReconnectAttempts = 0;
    if (window.EventSource) {
      shellState.homeEventsStreamFailed = false;
      restartStream = homeSummarySignedIn(shellState.currentSummary);
    } else {
      scheduleHomeEventPoll(Number(payload.retry_after_ms || HOME_EVENTS_RETRY_MS));
    }
  } catch (error) {
    if (generation === homeEventsChannelGeneration) {
      if (!homeLink.reportFailure(error)) {
        console.warn("home event channel failed", error);
      }
      retryHomeEventChannel(error);
    }
  } finally {
    if (homeEventsPollController === controller) {
      homeEventsPollController = null;
      shellState.homeEventsInFlight = false;
    }
  }
  if (restartStream) {
    ensureHomeEventStream({ refreshOnOpen: false });
  }
}

function handleHomeEventsPayload(payload, { broadcastInitial = true } = {}) {
  if (payload?.schema !== "elastos.home.events/v1") {
    throw new Error(say.english("home.home_updates_could_not_be_read"));
  }
  const hadCursor = Boolean(shellState.homeEventsCursor);
  shellState.homeEventsCursor = String(payload.cursor || "");
  const changes = Array.isArray(payload.events) ? payload.events : [];
  // A question of a terminal or a publisher is for Home's own page, not for an app.
  const events = changes.filter(event => event?.kind !== "home.prompts.changed");
  if (events.length !== changes.length) window.dispatchEvent(new Event("home:prompts-changed"));
  if (events.some(event => event?.kind === "inbox.changed" || event?.kind === "home.summary.changed")) tellAppQuestions();
  if ((hadCursor || broadcastInitial || events.length > 0) && events.length > 0) {
    const summaryComes = homeEventsRequireShellSummary(events);
    broadcastHomeRuntimeEvents(events, summaryComes);
    if (summaryComes) {
      requestShellSummaryRefresh({ reason: "runtime-events", delay: 0 });
    }
  }
}

function homeEventsRequireShellSummary(events) {
  return events.some((event) => {
    const scope = typeof event?.scope === "string" ? event.scope : "";
    const kind = typeof event?.kind === "string" ? event.kind : "";
    return (
      scope === "home" ||
      scope === "inbox" ||
      scope === "wallet" ||
      scope === "people" ||
      kind === "home.summary.changed" ||
      kind === "inbox.changed" ||
      kind === "wallet.requests.changed" ||
      kind === "people.changed" ||
      kind === "home.desktop.changed"
    );
  });
}

function scheduleHomeEventPoll(delayMs) {
  window.clearTimeout(shellState.homeEventsTimer);
  shellState.homeEventsTimer = null;
  if (!homeEventsChannelActive || document.hidden || !homeSummarySignedIn(shellState.currentSummary)) return;
  shellState.homeEventsTimer = window.setTimeout(
    pollHomeEvents,
    Math.max(250, Number(delayMs) || HOME_EVENTS_RETRY_MS),
  );
}

// Two buttons of Home's own People app open another app of Home, as an app's
// window may (SHELL_MESSAGE_OPEN_TARGET_SOURCES). The app names a contact by
// its key; which conversation that is, Home knows.
function peopleOpens(action) {
  if (action === "open.inbox") return { target: "inbox", query: {} };
  const key = /^open\.chat-room\.([0-9a-f]{24})$/.exec(action)?.[1];
  if (!key) return null;
  const contacts = shellState.currentSummary?.people?.contacts;
  const contact = Array.isArray(contacts)
    ? contacts.find((row) => row?.contact_id === `contact:${key}`) : null;
  return contact?.can_message === true && typeof contact.conversation_id === "string"
    ? { target: "chat-room", query: { conversation_id: contact.conversation_id } } : null;
}

async function openForHomeV2Frame(app, action) {
  if (app !== "people" || !action.startsWith("open.")) return null;
  let opens = peopleOpens(action);
  if (!opens) {
    // Somebody who became a contact a moment ago is not in this page's list yet.
    await refreshShellSummary().catch((error) => console.warn("home could not refresh its contacts", error));
    opens = peopleOpens(action);
  }
  if (!opens || !SHELL_MESSAGE_OPEN_TARGET_SOURCES.people.has(opens.target)) {
    return { ok: false, status: 404, text: say("home.you_cannot_write_to_this_person_yet") };
  }
  await openTargetFromHomeGui(opens.target, { query: opens.query });
  // The other app's window comes before this panel.
  if (shownV2App === app) stepHomeV2FrameBack();
  return { ok: true, status: 204, text: "" };
}

async function pressHomeV2Frame({ app, revision, action }, running = shownHomeV2App() || app) {
  const opened = await openForHomeV2Frame(app, action);
  if (opened) return opened;
  const headers = { "content-type": "application/json" };
  if (homeAuthorityToken) headers["x-elastos-home-token"] = homeAuthorityToken;
  const response = await fetch("/api/apps/home/press", {
    method: "POST",
    headers,
    body: JSON.stringify({ app: running, revision, action }),
  });
  const text = response.status === 204 ? "" : await response.text().catch(() => "");
  return { ok: response.ok, status: response.status, text };
}

// The app in the panel has ended. The desktop opens it again, as after a press
// on its icon: it shows how the app opens, and why when it does not.
async function openHomeV2FrameAgain() {
  const ended = shownHomeV2App();
  if (!await openTargetFromHomeGui(homeV2Frame.dataset.openedAs, { query: shownV2Query })) return { ok: false, status: 0, text: "" };
  // The person may have opened something else by now.
  if (shownHomeV2App() === ended) dismissHomeV2Frame();
  return { ok: true, status: 204, text: "" };
}

// The one running app that is on screen in the panel, for what is read from it
// and for what is sent to it.
function shownHomeV2App() {
  return homeV2Frame?.dataset.opening || homeV2Frame?.dataset.app || "";
}

function sendFrameInput(kind, body) {
  return fetchJson("/api/apps/home/frame/" + kind, {
    method: "POST",
    headers: { "x-elastos-home-token": getHomeAuthorityToken() },
    body: JSON.stringify(body),
    signal: AbortSignal.timeout(3000),
  });
}

// Home tells a sender that a message was shown only while the person has the app
// in front of them. The panel goes on behind what was brought before it.
function readHomeFrame(app, signal, after, watchRun = false,
  inFront = app === shownHomeV2App() && v2FrameInFront() && !homeV2Frame.hidden) {
  if (!app) return Promise.resolve({ revision: 0, nodes: [] });
  const newer = after === undefined ? "" : "&after=" + after;
  const watch = watchRun ? "&watch_run=true" : "";
  const seen = inFront ? "&in_front=true" : "";
  return fetchJson("/api/apps/home/frame?app=" + encodeURIComponent(app) + newer + seen + watch, { signal, cache: "no-store" });
}

// An invite in People is drawn as a card with a picture to scan. What draws it
// is loaded with the first one; without it the message and Copy stay.
const inviteFile = lateFile((again) => import(`./home-invite.js?v=home-invite-3${again}`));
async function drawPeopleInvite(parts) {
  if (!parts.text.includes("\n")) return;
  try {
    (await inviteFile()).drawInvite(parts);
  } catch (error) {
    console.warn("The invite could not be drawn", error);
  }
}

// Home's own window for choosing one of the person's files, for an app.
const chooserFile = lateFile((again) => import(`./home-file-chooser.js?v=home-file-chooser-1${again}`));
function openChooser(choice) {
  let open = null, closed = false;
  chooserFile().then(({ openFileChooser }) => {
    if (!closed) open = openFileChooser({ ...choice, picture: readChoosersPicture });
  }).catch((error) => {
    console.error("home could not open its window for choosing", error);
    choice.cancel();
    choice.closed?.();
  });
  return { close() { closed = true; if (open) open.close(); else choice.closed?.(); } };
}

// The same for an app in a window of the New Desktop. Its page is not asked.
function chooseForWindow({ app, ask }) {
  openChooser({
    document,
    app,
    browse: (folder, start) => ask({
      kind: "browse", ...(folder ? { directory: folder } : {}), ...(start ? { start } : {}),
    }),
    async choose(uri) {
      try {
        await ask({ kind: "selected", uri });
      } catch (error) {
        throw new Error(refusal(error) || say("home.home_could_not_confirm_your_choice_open_the"));
      }
    },
    cancel: () => { ask({ kind: "cancelled" }).catch(() => {}); },
  });
}

if (homeV2Frame) {
  const sendPanelInput = (kind, body) => sendFrameInput(kind, { ...body, app: shownHomeV2App() || body.app });
  startHomeFrame(homeV2Frame, (signal, after) => {
    if (shownHomeV2App()) watchAppQuestions();
    // Home knows a run for a minute after its end. For a page that was hidden
    // for longer, a run that is gone has ended too. A name alone may still start.
    return readHomeFrame(shownHomeV2App(), signal, after, Boolean(homeV2Frame.dataset.opening));
  }, 2000, {
    checkAuthority: createHomeAuthorityCheck,
    watchMedia: true,
    press: pressHomeV2Frame,
    openAgain: openHomeV2FrameAgain,
    submit: (body) => sendPanelInput("submit", body),
    change: (body) => sendPanelInput("change", body),
    picker: (body) => sendPanelInput("picker", body),
    chooser: openChooser,
    // The person's own ID in People, for somebody who wants to add them.
    copyFrom: (app) => (app === "people" ? copyShownText : undefined),
    drawFrom: (app) => (app === "people" ? drawPeopleInvite : undefined),
    status: homeV2FrameStatus,
    onRefresh: (repoll) => {
      refreshV2Frame = repoll;
    },
    onPainted: () => {
      const app = shownHomeV2App();
      if (!app) return;
      const headers = { "content-type": "application/json" };
      if (homeAuthorityToken) headers["x-elastos-home-token"] = homeAuthorityToken;
      fetch("/api/apps/home/frame/shown", {
        method: "POST",
        headers,
        body: JSON.stringify({ app }),
      }).catch(() => {});
    },
    ...frameTimers,
  });
}

// What Home answers here is a sentence for the person, also when it refuses.
async function answerAppQuestion(body) {
  const answer = await fetch("/api/apps/home/frame/answer", {
    method: "POST",
    headers: { "content-type": "application/json", "x-elastos-home-token": getHomeAuthorityToken() },
    body: JSON.stringify(body),
    signal: AbortSignal.timeout(10_000),
  });
  if (!answer.ok) throw new Error((await answer.text().catch(() => "")).slice(0, 300));
}

// A picture for Home's own window for choosing. The app is not asked for it.
async function readChoosersPicture(uri) {
  const headers = homeAuthorityToken ? { "x-elastos-home-token": homeAuthorityToken } : {};
  const answer = await fetch("/api/apps/home/frame/picture?uri=" + encodeURIComponent(uri), { headers, cache: "no-store" });
  return answer.ok ? answer.blob() : null;
}

// The first app over the desktop brings the part that shows its questions.
let appQuestions = null;
const appQuestionFile = lateFile((again) => import(`./home-app-question.js?v=home-app-question-1${again}`));
// Home's news of Inbox say that an app may ask something new.
let tellAppQuestions = () => {};
function watchAppQuestions() {
  appQuestions ??= appQuestionFile().then(({ createAppQuestion }) => {
    const questions = createAppQuestion({
      document,
      // An app can ask before it has drawn anything. Its panel is still out of sight then, and it waits all the same.
      shown: (due) => (v2FrameInFront() ? shownHomeV2App()
        : homeDesk.asked(document.querySelector("#home-app-question")?.open === true, due)),
      news: {
        live: () => (document.body?.dataset?.homeEvents === "live" ? shellState.homeEventsSource : null),
        front: () => (v2FrameInFront() ? homeV2Frame.dataset.frameEpoch || "" : null),
      },
      read: (app) => fetchJson("/api/apps/home/frame/question?app=" + encodeURIComponent(app), {
        headers: { "x-elastos-home-token": getHomeAuthorityToken() }, cache: "no-store", signal: AbortSignal.timeout(5000),
      }),
      answer: answerAppQuestion,
      openInbox: () => openTargetFromHomeGui("inbox", { query: {} }),
      answered: () => { if (typeof refreshV2Frame === "function") refreshV2Frame(); },
      clock: window,
    });
    if (questions.told) tellAppQuestions = questions.told;
    questions.start();
  }).catch((error) => {
    appQuestions = null;
    console.error("home could not watch for the question of an app", error);
  });
}

// The shell draws from the summary. Where that comes anyway, or came just now,
// the shell need not ask for it a second time.
function broadcastHomeRuntimeEvents(events, summaryComes = false) {
  const message = {
    type: "elastos:runtime-events",
    schema: "elastos.home.runtime-events/v1",
    events,
  };
  postToActiveShell(summaryComes ? { ...message, summary_comes: true } : message);
  for (const context of launchedAppContexts.values()) {
    if (context.source) {
      context.source.postMessage(message, OPAQUE_FRAME_TARGET);
    }
  }
}
