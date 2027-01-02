import "./words.js";
import {readWalletInventory} from "/apps/home/wallet-signin-methods.mjs?v=wallet-signin-4";
import { activityPayment, createWalletActivity, unansweredPayment, unconfirmedPayment } from "./wallet-activity.js?v=wallet-20261224e";
import {
  createWalletApi,
  homeAnswered,
  readHomeOrigin,
  readLaunchToken,
  readQueryParam,
} from "./wallet-api.js?v=wallet-20261224e";
import { createWalletAccountActions } from "./wallet-account-actions.js?v=yes-no-sheet-3";
import {
  BALANCE_NETWORKS,
  HIDDEN_AMOUNT,
  MANAGED_CHAIN_NAMESPACES,
  METHOD_LABELS,
  METHOD_MONOGRAMS,
  accountDisplayBalance,
  accountDisplayName,
  walletDisplay,
  cardAddressDisplay,
  cardNetworkLabel,
  chainLabel,
  changeWords,
  coinAmounts,
  delta24h,
  formatAmount,
  formatMoney,
  groupName,
  isEvmChainNamespace,
  isPasskeyManagedAccount,
  methodForAccount,
  nextAccountName,
  readText,
  servesAllEvmChains,
  shortAddress,
  validateAddress,
} from "./wallet-format.js?v=wallet-20261225a";
import { createWalletFlows } from "./wallet-flows.js?v=yes-no-sheet-1";
import { createWalletRequests } from "./wallet-requests.js?v=wallet-20261224e";
import { createWalletSendFlow } from "./wallet-send-flow.js?v=wallet-20261224e";
import { createWalletStateLoader } from "./wallet-state.js?v=wallet-20261224d";
import { bindWebAccess } from "./wallet-web-access.js?v=wallet-20261222a";
import { createWalletPreferences } from "./wallet-preferences.js?v=home-sixth-1";
import {
  accountCard,
  copyButton,
  copyIconButton,
  createWalletRender,
  emptyHero,
  setBusy,
  showChildren,
  textNode,
  updateInPlace,
} from "./wallet-render.js?v=wallet-20261225a";
import {
  createHomeClipboardClient,
} from "/apps/home/home-clipboard-client.js?v=home-20261227a";

const statusNode = document.querySelector("#wallet-status");
const homeParentOrigin = readHomeOrigin();
const accountsNode = document.querySelector("#wallet-accounts");
const requestsNode = document.querySelector("#wallet-hero-pending");
const stateNode = document.querySelector("#wallet-account-state");
const balanceStateNode = document.querySelector("#wallet-balance-state");
const totalBalanceNode = document.querySelector("#wallet-total-balance");
const deltaNode = document.querySelector("#wallet-delta");
const deltaValueNode = document.querySelector("#wallet-delta-value");
const sendButton = document.querySelector("#wallet-send");
const receiveButton = document.querySelector("#wallet-receive");
const getStartedNode = document.querySelector("#wallet-get-started");
const connectCtaButton = document.querySelector("#wallet-connect-cta");
const signersSection = document.querySelector("#wallet-signers");
const accountCardNode = document.querySelector("#wallet-account-card");
const accountCardAddressNode = document.querySelector("#wallet-account-card-address");
const accountCardCopyNode = document.querySelector("#wallet-account-card-copy");
const accountCardNameNode = document.querySelector("#wallet-account-card-name");
const accountCardNetworkNode = document.querySelector("#wallet-account-card-network");
const heroSceneNode = document.querySelector(".wallet-hero-scene");
const heroNode = document.querySelector(".wallet-hero");
const heroBackNode = document.querySelector("#wallet-hero-back");
const accountsSectionNode = document.querySelector(".wallet-accounts-section");
const accountsBackNode = document.querySelector("#wallet-accounts-back");
const modalBackdropNode = document.querySelector("#wallet-modal-backdrop");
const modalNode = document.querySelector("#wallet-modal");
const activityNode = document.querySelector("#wallet-activity");

let activeHomeToken = readLaunchToken();
const homeClipboard = createHomeClipboardClient({
  targetId: "wallet",
  homeOrigin: homeParentOrigin,
  homeToken: activeHomeToken,
});
homeClipboard.start();
let currentAccounts = [];
// Home could not read the addresses, so the last list stays on the page.
let addressesUnread = false;
const ADDRESSES_UNREAD = say("wallet.wallet_is_not_running_your_addresses_are_not");
// The cards on the page, by address group. A refresh updates them in place.
let accountCards = new Map();
// The addresses of other wallets, once Home has named them.
let connectedWallets = null;
let currentInventory = { principal_id: "", entries: [], apps_available: false, unavailable: false };
let walletAccountLoadGeneration = 0;
let walletEntryToOpen = readQueryParam("wallet_entry");
let currentDefaults = [];
let currentBalanceRows = [];
let currentPrices = {};
// Until Home has said what it has, Wallet speaks of no Browser.
let currentApprovalMethods = { left_out: ["browser"] };
// Home preloads Wallet out of sight. Balances and prices wait until the person opens it.
let walletShownToUser = readQueryParam("preload") !== "1";
let pricesStale = false;
let pricesUnavailable = false;
let currentRequests = [];
let selectedAccountId = "";
let reviewWalletRequestId = readQueryParam("wallet_request");
let refreshWalletStateInFlight = null;
let walletRefreshQueued = false;
let walletStateRevision = 0;
let refreshWalletMarketInFlight = null;
let walletMarketRefreshQueued = false;
const { fetchJson, notifyHomeSummaryChanged, requestPasskeyStepUp, shellHeaders } = createWalletApi({
  getHomeToken: () => activeHomeToken,
});
const { showStatus } = createWalletRender({ statusNode });
const webAccess = bindWebAccess({
  section: document.querySelector("#wallet-web-access"),
  fetchJson,
  shellHeaders,
  requestPasskeyStepUp,
  showStatus,
  refresh: () => refreshWalletMarketState(),
});
const {
  closeModal,
  closeNote,
  currentSheet,
  flowHost,
  flowRow,
  flowStaticRow,
  modalButton,
  openFlowModal,
  openInfoModal,
  whenFree,
} = createWalletFlows({
  modalNode,
  modalBackdropNode,
  heroNode,
  heroBackNode,
  accountsSectionNode,
  accountsBackNode,
  showStatus,
});
const { renderActivity } = createWalletActivity({ activityNode, textNode, lookAtChain, sayNotSent });
const { loadBalanceRows, loadPrices } = createWalletStateLoader({ fetchJson, shellHeaders });
const {
  applyCurrencySelection,
  applyPrivacyState,
  applyView,
  bindPreferenceEvents,
  closeDrawers,
  getDisplayCurrency,
  getPrivacyMode,
  openApprovalMethod,
  openDrawer,
  renderMethods,
  togglePrivacy,
  viewAsked,
} = createWalletPreferences({
  closeModal,
  fetchJson,
  getHomeToken: () => activeHomeToken,
  modalButton,
  notifyHomeSummaryChanged,
  openFlowModal,
  renderAll,
  requestPasskeyStepUp,
  refreshWalletState,
  shellHeaders,
  showStatus,
});
const {
  onRequestClick,
  openPendingReview,
  pendingWalletRequests,
  requestsWithDecisions,
  renderRequests,
} = createWalletRequests({
  clearRequestSelection: () => {
    reviewWalletRequestId = "";
    currentRequests = requestsWithDecisions(currentRequests);
    renderActivity(currentRequests);
    renderApprovalsBadge(pendingWalletRequests(currentRequests).length);
  },
  fetchJson,
  notifyHomeSummaryChanged,
  openApprovalMethod,
  requestPasskeyStepUp,
  refreshWalletState,
  requestsNode,
  returnToAsker: (target) => {
    if (activeHomeToken && homeParentOrigin && window.top !== window) {
      window.top.postMessage({ type: "home:focus-app", homeToken: activeHomeToken, target }, homeParentOrigin);
    }
  },
  shellHeaders,
  showMayHaveLeft,
  showStatus,
});
// Each comes with its first press. Whoever does something else meanwhile stays there.
let flowsAsked = 0;
function flowOnPress(load, make) {
  let flow = null, tries = 0;
  return async (open, ...shown) => {
    const account = () => selectedOrDefaultAccount()?.account_id;
    const asked = flowsAsked += 1, sheet = currentSheet(), over = sheet.live(), chosen = account();
    flow ||= load(tries ? `try=${tries}` : "v=wallet-20261224e").then(make);
    const made = await flow.catch(() => { flow = null; tries += 1; });
    if (asked !== flowsAsked || currentSheet() !== sheet || over && !sheet.live() || account() !== chosen) return;
    if (made) await made[open](...shown);
    else showStatus(say("wallet.home_did_not_answer_try_again"), "error");
  };
}
const receive = flowOnPress((which) => import(`./wallet-receive-flow.js?${which}`), (it) => it.createWalletReceiveFlow({
  askForAddress,
  buildViewAccounts,
  closeModal,
  copyButton,
  currentSheet,
  fetchJson,
  flowRow,
  modalButton,
  openFlowModal,
  openInfoModal,
  selectedOrDefaultAccount,
  shellHeaders,
  textNode,
}));
const openReceiveFlow = () => receive("openReceiveFlow"), renderReceiveAddress = (account) => receive("renderReceiveAddress", account);
const createAddress = flowOnPress((which) => import(`./wallet-create-account-flow.js?${which}`), (it) => it.createWalletCreateAccountFlow({
  MANAGED_CHAIN_NAMESPACES,
  currentSheet,
  buildViewAccounts,
  closeModal,
  fetchJson,
  flowHost,
  flowRow,
  modalButton,
  nextAccountName,
  notifyHomeSummaryChanged,
  openFlowModal,
  readText,
  refreshWalletState,
  requestPasskeyStepUp,
  setBusy,
  shellHeaders,
  showStatus,
}));
const openCreateAccountFlow = () => createAddress("openCreateAccountFlow"), openImportRecoveryKeyFlow = () => createAddress("openImportRecoveryKeyFlow");
const { canSendFromAccount, openSendFlow } = createWalletSendFlow({
  METHOD_LABELS,
  currentSheet,
  accountDisplayBalance: (...shown) => (getPrivacyMode() ? HIDDEN_AMOUNT : accountDisplayBalance(...shown)),
  buildViewAccounts,
  closeModal,
  fetchJson,
  flowRow,
  flowStaticRow,
  formatAmount: (amount) => (getPrivacyMode() ? HIDDEN_AMOUNT : formatAmount(amount)),
  getCurrentPrices: () => currentPrices,
  getCurrentRequests: () => requestsWithDecisions(currentRequests),
  getDisplayCurrency,
  getFreshPrices: () => (pricesStale ? {} : currentPrices),
  isPasskeyManagedAccount,
  modalButton,
  notifyHomeSummaryChanged,
  openFlowModal,
  readText,
  refreshWalletState,
  renderActivity,
  requestPasskeyStepUp,
  selectedOrDefaultAccount,
  setBusy,
  setCurrentRequests: (requests) => {
    currentRequests = requests;
  },
  shellHeaders,
  shortAddress,
  showMayHaveLeft,
  // It stays until the person closes it, and never takes the place of a sheet
  // that they opened meanwhile.
  showSent: (message, hash) => whenFree(() => showMayHaveLeft(say("wallet.transaction_sent"), message, hash)),
  showStatus,
  textNode,
  validateAddress,
});
const { onAccountClick, onDocumentClick } = createWalletAccountActions({
  askForAddress,
  buildViewAccounts,
  currentSheet,
  clearAccountSelection,
  closeModal,
  copyText,
  fetchJson,
  flowRow,
  flowStaticRow,
  getSelectedAccountId: () => selectedAccountId,
  hasBrowser: () => !currentApprovalMethods.left_out?.includes("browser"),
  flowHost,
  modalButton,
  modalNode,
  notifyHomeSummaryChanged,
  openAccountDetail,
  openApprovalMethod,
  openFlowModal,
  openInfoModal,
  refreshWalletState,
  renderReceiveAddress,
  requestPasskeyStepUp,
  shellHeaders,
  showStatus,
});

boot();

function boot() {
  configureWalletWindowSelection();
  applyCurrencySelection();
  applyPrivacyState();
  accountsNode?.addEventListener("click", onAccountClick);
  // A card with the focus answers Enter and Space as it answers a click.
  accountsNode?.addEventListener("keydown", (event) => {
    if (!["Enter", " "].includes(event.key) || !event.target.matches("[data-wallet-account-detail]")) return;
    event.preventDefault();
    onAccountClick(event);
  });
  requestsNode?.addEventListener("click", onRequestClick);
  document.addEventListener("click", onWalletActionClick);
  sendButton?.addEventListener("click", openSendFlow);
  receiveButton?.addEventListener("click", openReceiveFlow);
  connectCtaButton?.addEventListener("click", focusSignersSection);
  document.querySelector("#wallet-create-cta")?.addEventListener("click", openCreateAccountFlow);
  modalBackdropNode?.addEventListener("click", () => closeNote() || closeModal());
  document.addEventListener("click", onDocumentClick);
  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || closeNote()) {
      return;
    }
    const settingsDrawer = document.querySelector("#wallet-settings-drawer");
    const activityDrawer = document.querySelector("#wallet-activity-drawer");
    const hadOverlay = Boolean(
      (modalNode && !modalNode.hidden)
        || (settingsDrawer && !settingsDrawer.hidden)
        || (activityDrawer && !activityDrawer.hidden)
        || heroNode?.classList.contains("is-flipped")
        || accountsSectionNode?.classList.contains("is-flipped"),
    );
    closeModal();
    closeDrawers();
    if (!hadOverlay) {
      clearAccountSelection();
    }
  });
  bindPreferenceEvents();
  document.querySelector("#wallet-activity-open")?.addEventListener("click", openActivityChrome);
  applyRailPresentationChrome();
  window.addEventListener("message", onRuntimeEvents);
  window.addEventListener("message", onWalletRefreshMessage);
  window.addEventListener("message", onShellMenuCommand);
  window.addEventListener("message", onWalletChromeCommand);
  window.addEventListener("message", onHomeConnectCommand);
  // From here on somebody hears a press. Send and Receive wait for the first list.
  for (const button of document.querySelectorAll("[data-wallet-starts]")) button.disabled = false;
  window.addEventListener("pagehide", () => {
    if (activeHomeToken && homeParentOrigin && window.top !== window) {
      window.top.postMessage({type:"home:app-retired", homeToken:activeHomeToken}, homeParentOrigin);
    }
  }, {once:true});
  refreshWalletState().catch((error) => showStatus(String(error.message || error), "error"));
}

function walletSelectionBlocked() {
  return Boolean((modalNode && !modalNode.hidden)
    || document.querySelector("#wallet-settings-drawer:not([hidden]), #wallet-activity-drawer:not([hidden]), .wallet-request button:disabled:not([data-wallet-review])")
    || heroNode?.classList.contains("is-flipped") || accountsSectionNode?.classList.contains("is-flipped"));
}

function configureWalletWindowSelection() {
  if (!activeHomeToken || readQueryParam("presentation") === "rail" || window.parent === window.top) return;
  const homeToken = activeHomeToken;
  const documentNonce = window.crypto.randomUUID();
  let active = true;
  let busy = false;
  let lastSequence = 0;
  const exact = (value, keys) => Boolean(value && typeof value === "object" && !Array.isArray(value)
    && Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key)));
  window.addEventListener("pagehide", () => {
    active = false;
    window.parent.postMessage({ type: "home:app-unloading", homeToken, documentNonce }, "*");
  }, { once: true });
  window.addEventListener("message", async (event) => {
    const data = event.data;
    if (!active || event.source !== window.parent || event.origin !== "null"
      || homeToken !== activeHomeToken || !data || data.homeToken !== homeToken
      || typeof data.requestId !== "string" || !/^[a-zA-Z0-9-]{1,64}$/.test(data.requestId)) return;
    if (data.type === "elastos.wallet.window-ready.request/v1"
      && exact(data, ["type", "homeToken", "requestId"])) {
      window.parent.postMessage({ type: "elastos.wallet.window-ready.result/v1",
        homeToken, documentNonce, requestId: data.requestId }, "*");
      return;
    }
    if (data.type !== "elastos:wallet-chrome-command" || !["review-request", "open-entry"].includes(data.cmd)
      || !exact(data, ["type", "cmd", "homeToken", "requestId", "documentNonce", "sequence", "expiresAt", "query"])
      || data.documentNonce !== documentNonce || !Number.isSafeInteger(data.sequence)
      || data.sequence <= lastSequence || !Number.isSafeInteger(data.expiresAt)
      || data.expiresAt <= Date.now() || data.expiresAt > Date.now() + 15000) return;
    lastSequence = data.sequence;
    const current = () => active && homeToken === activeHomeToken && Date.now() < data.expiresAt;
    let ok = false;
    let failureCopy = say("wallet.finish_the_current_review_or_edit_then_open");
    if (data.cmd === 'open-entry' && !busy && !walletSelectionBlocked()
      && exact(data.query, ['wallet_entry']) && typeof data.query.wallet_entry === 'string'
      && /^[a-zA-Z0-9:._-]{1,256}$/.test(data.query.wallet_entry)) {
      busy = true;
      try {
        ok = await openWalletEntry(data.query.wallet_entry, current);
      } catch (_) {failureCopy = say("wallet.could_not_open_this_wallet_refresh_wallet_and");}
      finally {busy = false;}
    }
    if (data.cmd === "review-request" && !busy && !walletSelectionBlocked() && exact(data.query, ["wallet_request"])
      && typeof data.query.wallet_request === "string" && /^[a-zA-Z0-9:._-]{1,256}$/.test(data.query.wallet_request)) {
      busy = true;
      try {
        // Read without repainting: the person can start a review while this waits.
        const summary = await fetchJson("/api/apps/wallet/wallet/summary", { headers: shellHeaders() });
        if (summary?.wallet_approvals?.available === false) throw new Error(say.english("wallet.wallet_could_not_load_your_requests"));
        if (current() && !walletSelectionBlocked()) {
          currentRequests = Array.isArray(summary?.wallet_approvals?.approval_requests)
            ? summary.wallet_approvals.approval_requests : [];
          reviewWalletRequestId = data.query.wallet_request;
          renderWalletReviewRequests();
          ok = true;
        }
      } catch (_error) {
        failureCopy = say("wallet.could_not_open_this_request_refresh_wallet");
      } finally { busy = false; }
    }
    if (current() && !ok) showStatus(failureCopy, "muted", { safe: true });
    if (active) window.parent.postMessage({ type: "elastos.wallet.window.result/v1",
      homeToken, documentNonce, requestId: data.requestId, ok }, "*");
  });
  window.parent.postMessage({ type: "home:app-ready", homeToken, documentNonce }, "*");
}

function applyRailPresentationChrome() {
  const presentation = readQueryParam("presentation") === "rail" ? "rail" : "window";
  document.documentElement.dataset.walletPresentation = presentation;
  if (presentation === "rail") {
    document.querySelector(".wallet-hero-nav")?.setAttribute("hidden", "");
  }
}

function openActivityChrome() {
  const pending = pendingWalletRequests(currentRequests);
  // What waits stands on the page too. A payment that nobody knows the end of stands only in Activity.
  if (pending.length > 0 && !currentRequests.some((request) => unansweredPayment(request) || unconfirmedPayment(request))) {
    closeDrawers();
    openPendingReview();
    return;
  }
  openDrawer("activity");
  askAboutPayments().catch(() => {});
}

// Home asks the chain once more about the payments it could not confirm.
async function askAboutPayments() {
  if (!currentRequests.some(unconfirmedPayment)) return;
  await fetchJson("/api/apps/wallet/wallet/activity/check", { method: "POST", headers: shellHeaders() });
  await refreshWalletState();
}

async function lookAtChain(requestId) {
  const answer = await fetchJson("/api/apps/wallet/wallet/activity/check", {
    method: "POST",
    headers: shellHeaders({ "content-type": "application/json" }),
    body: JSON.stringify({ request_id: requestId }),
  });
  return answer.number_used;
}

// Only the person can know that another wallet did not send a payment.
function sayNotSent(request, addressSentSince) {
  const why = textNode("p", say("wallet.look_in_your_wallet_first_if_the_payment_is"), "wallet-flow-hint");
  const since = addressSentSince ? [textNode("p", say("wallet.this_address_has_sent_something_since_then_be"), "wallet-signing-warning")] : [];
  openFlowModal(say("wallet.was_this_payment_not_sent"), activityPayment(request), [...since, why], [
    modalButton(say("wallet.go_back"), closeModal),
    modalButton(say("wallet.it_was_not_sent"), async (button) => {
      const sheet = currentSheet();
      setBusy(button, true);
      let said = say("wallet.ended_as_not_sent_you_can_start_this_payment"), tone = "success";
      try {
        await fetchJson(`/api/apps/wallet/wallet/approvals/${encodeURIComponent(request.request_id)}/reject`, {
          method: "POST",
          headers: shellHeaders({ "content-type": "application/json" }),
          body: JSON.stringify({ not_sent: true }),
        });
      } catch (error) {
        tone = "error";
        said = homeAnswered(error) ? say("wallet.nothing_was_ended_your_wallet_may_have")
          : say("wallet.home_did_not_answer_so_the_payment_may_be");
      }
      if (!sheet.live()) return;
      closeModal();
      showStatus(said, tone);
      notifyHomeSummaryChanged();
      refreshWalletState().catch(() => showStatus(say("wallet.said_wallet_could_not_refresh_activity", { said }), "error"));
    }, true),
  ], { surface: "modal" });
}

function onShellMenuCommand(event) {
  if (event.origin !== "null" || event.source !== window.parent) {
    return;
  }
  const message = event.data;
  if (message?.type !== "elastos:menu-command" || typeof message.cmd !== "string") {
    return;
  }
  switch (message.cmd) {
    case "send":
      openSendFlow();
      return;
    case "receive":
      openReceiveFlow();
      return;
    case "refresh":
      refreshWalletState().catch((error) => showStatus(String(error.message || error), "error"));
      return;
    case "create-account":
      openCreateAccountFlow();
      return;
    case "import-recovery-key":
      openImportRecoveryKeyFlow();
      return;
    default:
  }
}


function onHomeConnectCommand(event) {
  if (event.source !== window.top || event.origin !== homeParentOrigin) return;
  const message = event.data;
  if (message?.type === "elastos.wallet.connect-entry/v1" && Object.keys(message).length === 1) {
    void refreshWalletState().then(focusSignersSection, error => showStatus(error.message, "error"));
    return;
  }
  if (message?.type !== "elastos.wallet.connect/v1"
    || Object.keys(message).length !== 2
    || !["wallet-metamask", "wallet-unisat", "wallet-walletconnect"].includes(message.target)) return;
  openApprovalMethod(message.target);
}

function onWalletChromeCommand(event) {
  if (event.origin !== "null" || event.source !== window.parent) {
    return;
  }
  const message = event.data;
  if (message?.type !== "elastos:wallet-chrome-command" || typeof message.cmd !== "string") {
    return;
  }
  switch (message.cmd) {
    case "open-activity":
    case "open-approvals":
      openActivityChrome();
      return;
    case "open-settings":
      openDrawer("settings");
      return;
    case "toggle-privacy":
      togglePrivacy();
      return;
    case "close-overlays":
      closeNote();
      closeModal();
      closeDrawers();
      return;
    default:
  }
}

function onWalletRefreshMessage(event) {
  if (event.origin !== "null" || event.source !== window.parent) {
    return;
  }
  const message = event.data || {};
  if (message.type !== "elastos:wallet-refresh") {
    return;
  }
  // Home sends this refresh when the user opens the Wallet rail.
  walletShownToUser = true;
  refreshWalletState().catch((error) =>
    showStatus(String(error.message || error), "error"),
  );
}

function onRuntimeEvents(event) {
  if (event.origin !== homeParentOrigin || event.source !== window.top) {
    return;
  }
  const message = event.data || {};
  if (message.type === 'home:wallet-signin-changed' && Object.keys(message).length === 1) {
    refreshWalletState().catch(error=>showStatus(String(error.message || error),'error')); return;
  }
  if (message.type !== "elastos:runtime-events" || !Array.isArray(message.events)) {
    return;
  }
  if (message.events.some(walletRuntimeEventIsRelevant)) {
    refreshWalletState().catch((error) =>
      showStatus(String(error.message || error), "error"),
    );
  }
}

function walletRuntimeEventIsRelevant(event) {
  const kind = String(event && event.kind || "");
  const scope = String(event && event.scope || "");
  return (
    scope === "wallet" ||
    kind.startsWith("wallet.") ||
    kind === "web-access.changed" ||
    kind === "account.balance.changed"
  );
}

function onWalletActionClick(event) {
  const create = event.target && event.target.closest("[data-wallet-create-account]");
  if (create) {
    event.preventDefault();
    openCreateAccountFlow();
    return;
  }
  const importKey = event.target && event.target.closest("[data-wallet-import-recovery-key]");
  if (importKey) {
    openImportRecoveryKeyFlow();
  }
}

async function refreshWalletState() {
  if (refreshWalletStateInFlight) {
    walletRefreshQueued = true;
    return refreshWalletStateInFlight.finally(refreshWalletMarketState);
  }
  refreshWalletStateInFlight = (async () => {
    try {
      do {
        walletRefreshQueued = false;
        await loadWalletState();
      } while (walletRefreshQueued);
    } finally {
      refreshWalletStateInFlight = null;
    }
  })();
  // The caller gets the error of the accounts, and the market reads go on.
  return refreshWalletStateInFlight.finally(refreshWalletMarketState);
}

function emptyInventory(unavailable = false) {
  return { principal_id: "", entries: [], apps_available: false, unavailable };
}

async function loadWalletState() {
  if (!activeHomeToken) {
    walletAccountLoadGeneration += 1;
    walletStateRevision += 1;
    currentAccounts = [];
    connectedWallets = null;
    addressesUnread = false;
    currentInventory = emptyInventory();
    currentDefaults = [];
    currentBalanceRows = [];
    currentPrices = {};
    currentRequests = [];
    renderAll();
    showStatus(say("wallet.open_wallet_from_home"), "error");
    return;
  }
  const token = activeHomeToken;
  const generation = ++walletAccountLoadGeneration;
  const asked = viewAsked();
  const [summary, inventoryResult] = await Promise.all([
    fetchJson("/api/apps/wallet/wallet/summary", { headers: shellHeaders() }),
    readWalletInventory(token).then(
      (inventory) => ({ ok: true, inventory }),
      () => ({ ok: false }),
    ),
  ]);
  if (generation !== walletAccountLoadGeneration || token !== activeHomeToken) return;
  const walletAccounts = summary && summary.wallet_accounts;
  const walletApprovals = summary && summary.wallet_approvals;
  const requestsUnavailable = walletApprovals?.available === false;
  currentApprovalMethods = summary && summary.approval_methods
    ? summary.approval_methods
    : {};
  addressesUnread = walletAccounts?.available === false;
  if (!addressesUnread) {
    currentAccounts = Array.isArray(walletAccounts && walletAccounts.accounts)
      ? walletAccounts.accounts
      : [];
    currentDefaults = Array.isArray(walletAccounts && walletAccounts.default_accounts)
      ? walletAccounts.default_accounts
      : [];
  }
  let otherPerson = false;
  if (inventoryResult.ok) {
    const inventory = inventoryResult.inventory;
    if (currentInventory.principal_id && inventory.principal_id
      && inventory.principal_id !== currentInventory.principal_id) {
      otherPerson = true;
      selectedAccountId = "";
      connectedWallets = null;
      // A list that was kept is another person's.
      if (addressesUnread) {
        currentAccounts = [];
        currentDefaults = [];
        currentBalanceRows = [];
      }
    }
    currentInventory = {
      principal_id: inventory.principal_id,
      entries: Array.isArray(inventory.entries) ? inventory.entries : [],
      apps_available: inventory.apps_available !== false,
      unavailable: false,
    };
  } else {
    currentInventory = {
      principal_id: currentInventory.principal_id,
      entries: [],
      apps_available: false,
      unavailable: true,
    };
  }
  if (!requestsUnavailable) currentRequests = requestsWithDecisions(Array.isArray(walletApprovals && walletApprovals.approval_requests)
    ? walletApprovals.approval_requests : []);
  applyView(summary?.view, otherPerson, asked);
  // Only a committed account read can supersede an in-flight market result.
  walletStateRevision += 1;
  // Saved addresses are ready before market reads.
  renderAll();
  if (!addressesUnread) {
    const before = connectedWallets;
    connectedWallets = currentAccounts.filter((account) => !isPasskeyManagedAccount(account));
    showArrived(before && connectedWallets.find((account) => !before.some((known) => known.account_id === account.account_id)));
  }
  if (walletEntryToOpen) {
    const entry = walletEntryToOpen;
    walletEntryToOpen = "";
    await openWalletEntry(entry);
  }
  if (requestsUnavailable) throw new Error(say.english("wallet.wallet_could_not_load_your_requests"));
}

async function refreshWalletMarketState() {
  if (!activeHomeToken || !walletShownToUser) return;
  if (refreshWalletMarketInFlight) {
    walletMarketRefreshQueued = true;
    return refreshWalletMarketInFlight;
  }
  refreshWalletMarketInFlight = (async () => {
    try {
      do {
        walletMarketRefreshQueued = false;
        const revision = walletStateRevision;
        const [prices, balances] = await Promise.all([
          loadPrices(),
          loadBalanceRows(currentAccounts),
        ]);
        // A newer account read owns the view. Coalesce its market refresh too.
        if (revision !== walletStateRevision) continue;
        currentPrices = prices.prices || {};
        pricesStale = Boolean(prices.stale);
        pricesUnavailable = Boolean(prices.unavailable);
        currentBalanceRows = balances;
        renderAll();
        // Without an address there is nothing to look up.
        const looksUp = currentAccounts.length > 0;
        await webAccess.update(balances, { stale: looksUp && pricesStale, unavailable: looksUp && pricesUnavailable });
      } while (walletMarketRefreshQueued);
    } finally {
      refreshWalletMarketInFlight = null;
    }
  })();
  return refreshWalletMarketInFlight;
}

function renderAll() {
  const scrollY = window.scrollY;
  currentRequests = requestsWithDecisions(currentRequests);
  const allAccounts = buildViewAccounts();
  const pending = pendingWalletRequests(currentRequests);
  renderHero(allAccounts);
  renderHeroAccount(allAccounts);
  renderAccounts(allAccounts);
  renderSettingsWallets(allAccounts);
  renderWalletReviewRequests();
  renderMethods(allAccounts, currentApprovalMethods, currentInventory);
  renderActivity(currentRequests);
  renderApprovalsBadge(pending.length);
  updateFlowButtons(allAccounts);
  if (window.scrollY !== scrollY) window.scrollTo(0, scrollY);
}

// Something left, or may have. This stays until the person closes it.
function showMayHaveLeft(title, message, hash = "") {
  openFlowModal(title, message, hash ? [textNode("div", say("wallet.transaction_hash_hash", { hash }), "wallet-transaction")] : [], [
    modalButton(say("wallet.done"), closeNote, true),
    modalButton(say("wallet.open_activity"), () => {
      closeNote();
      openDrawer("activity");
      refreshWalletState().then(() => { askAboutPayments().catch(() => {}); }, () =>
        showStatus(say("wallet.wallet_could_not_load_activity_try_again"), "error"));
    }),
  ], { surface: "note" });
  refreshWalletState().catch(() => {});
}

function renderWalletReviewRequests() {
  const pending = pendingWalletRequests(currentRequests);
  // An answered request, also one from another window, needs no review.
  const chosen = currentRequests.find((request) => readText(request.request_id) === reviewWalletRequestId);
  if (["completed", "rejected"].includes(readText(chosen?.status))) {
    reviewWalletRequestId = "";
    showStatus(say("wallet.this_request_is_already_answered_activity"), "muted");
  }
  const reviewRequests = reviewWalletRequestId
    ? pending.filter((request) => readText(request.request_id) === reviewWalletRequestId)
    : pending;
  const focusedRequestVisible = renderRequests(reviewRequests, reviewWalletRequestId);
  if (reviewWalletRequestId && focusedRequestVisible) {
    // The request itself is in front of the person then, and nothing lies over it.
    showStatus(say("wallet.review_this_request"), "muted", { told: true });
  } else if (reviewWalletRequestId) {
    showStatus(say("wallet.this_request_is_unavailable_check_activity"), "muted");
  }
}

// `known`: only what this list has too.
function buildViewAccounts(known = currentAccounts) {
  const groups = new Map();
  currentAccounts.forEach((account, index) => {
    if (!known.some((it) => it.account_id === account.account_id && it.address === account.address)) return;
    const method = methodForAccount(account);
    const groupKey = accountGroupKey(account, method);
    if (!groups.has(groupKey)) {
      groups.set(groupKey, {
        key: groupKey,
        method,
        records: [],
        firstIndex: index,
      });
    }
    groups.get(groupKey).records.push(account);
  });
  return [...groups.values()].map((group) => viewAccountForGroup(group));
}

function accountGroupKey(account, method) {
  const address = readText(account.address).toLowerCase();
  if (isEvmChainNamespace(account.chain_namespace)) {
    return `${method}:eip155:${address}`;
  }
  return `${method}:${account.chain_namespace}:${address || account.account_id}`;
}

function viewAccountForGroup(group) {
  const primary = primaryAccountRecord(group.records);
  const namespaces = namespacesForAccountGroup(group.records);
  const assets = namespaces
    .map((namespace) => assetForNamespace(group.records, namespace))
    .filter(Boolean);
  const usd = assets.reduce((sum, asset) => sum + asset.usd, 0);
  const held = assets.filter((asset) => asset.rawValue > 0n);
  const symbol = assets[0]?.symbol || BALANCE_NETWORKS[primary.chain_namespace]?.symbol || "";
  // A balance that could not be checked is unknown, never zero.
  const balanceIncomplete = assets.some((asset) => !asset.available);
  const balanceAvailable = assets.some((asset) => asset.available) && (held.length > 0 || !balanceIncomplete);
  // One held coin without a price, and the sum of the others is not what is here.
  const priceAvailable = assets.some((asset) => asset.priceAvailable) && held.every((asset) => asset.priceAvailable);
  return {
    ...primary,
    group_key: group.key,
    account_id: primary.account_id,
    account_ids: group.records.map((account) => account.account_id),
    account_records: group.records,
    chain_namespaces: namespaces,
    name: groupName(group.records, group.firstIndex),
    network: accountNetworkLabel(group.records),
    method: group.method,
    monogram: METHOD_MONOGRAMS[group.method] || "?",
    balanceAvailable,
    balanceIncomplete,
    priceAvailable,
    symbol,
    usd,
    assets: held,
  };
}

function primaryAccountRecord(records) {
  const defaultIds = new Set(currentDefaults.map((item) => item.account_id));
  return records.find((account) => defaultIds.has(account.account_id)) || records[0];
}

function namespacesForAccountGroup(records) {
  if (records.some(servesAllEvmChains)) {
    return Object.keys(BALANCE_NETWORKS).filter((namespace) => namespace.startsWith("eip155:"));
  }
  return [...new Set(records.map((account) => account.chain_namespace))];
}

function accountNetworkLabel(records) {
  if (records.some(servesAllEvmChains)) {
    return "EVM";
  }
  return namespacesForAccountGroup(records).map(chainLabel).join(" and ");
}

function assetForNamespace(records, namespace) {
  const account = records.find((item) => item.chain_namespace === namespace) || records[0];
  const key = balanceKey(namespace, account.address);
  const row = currentBalanceRows.find((item) => {
    if (item.balance_key) {
      return item.balance_key === key;
    }
    const rowAccount = item.account || {};
    return balanceKey(rowAccount.chain_namespace, rowAccount.address) === key;
  });
  const config = BALANCE_NETWORKS[namespace];
  const symbol = row?.symbol || config?.symbol || "";
  if (!symbol) {
    return null;
  }
  const amount = row?.available ? row.amount : 0;
  const usd = amount * (currentPrices[symbol]?.usd || 0);
  return {
    symbol,
    amount,
    usd,
    rawValue: row?.rawValue || 0n,
    decimals: row?.decimals,
    available: Boolean(row?.available),
    priceAvailable: Boolean(currentPrices[symbol]),
    chain_namespace: namespace,
    account_id: account.account_id,
    network: chainLabel(namespace),
  };
}

function balanceKey(namespace, address) {
  return `${readText(namespace)}:${readText(address).toLowerCase()}`;
}

function renderHero(accounts) {
  const totalUsd = accounts.reduce((sum, account) => sum + account.usd, 0);
  const pricedAssets = accounts.filter((account) => account.balanceAvailable && account.priceAvailable);
  if (accounts.length === 0) {
    totalBalanceNode.textContent = "—";
    totalBalanceNode.classList.remove("is-loading");
    balanceStateNode.textContent = say("wallet.this_home_account_has_no_wallet_yet");
    if (addressesUnread) balanceStateNode.textContent = ADDRESSES_UNREAD;
    balanceStateNode.hidden = false;
    deltaNode.hidden = true;
    return;
  }
  if (getPrivacyMode()) {
    totalBalanceNode.textContent = HIDDEN_AMOUNT;
    totalBalanceNode.classList.remove("is-loading");
  } else if (pricedAssets.length === 0 && Object.keys(currentPrices).length === 0 && pricesUnavailable) {
    totalBalanceNode.textContent = "$—,———";
    totalBalanceNode.classList.remove("is-loading");
  } else if (pricedAssets.length === 0 && Object.keys(currentPrices).length === 0) {
    totalBalanceNode.textContent = "$—,———";
    totalBalanceNode.classList.add("is-loading");
  } else if (totalUsd === 0 && !accounts.some((account) => account.balanceAvailable)) {
    totalBalanceNode.textContent = "$—,———";
    totalBalanceNode.classList.toggle("is-loading", currentBalanceRows.length === 0);
  } else if (totalUsd === 0) {
    totalBalanceNode.textContent = coinAmounts(accounts.flatMap((account) => account.assets))
      || formatMoney(totalUsd, getDisplayCurrency(), currentPrices);
    totalBalanceNode.classList.remove("is-loading");
  } else {
    totalBalanceNode.textContent = formatMoney(totalUsd, getDisplayCurrency(), currentPrices);
    totalBalanceNode.classList.remove("is-loading");
  }
  const delta = delta24h(accounts, currentPrices);
  deltaNode.hidden = pricedAssets.length === 0;
  deltaNode.classList.toggle("is-negative", delta < 0);
  if (deltaValueNode) {
    deltaValueNode.textContent = changeWords(delta);
  }
  const missingPrices = new Set(accounts.flatMap((account) => account.assets)
    .filter((asset) => !asset.priceAvailable).map((asset) => asset.symbol)).size;
  const unchecked = currentBalanceRows.length > 0 && accounts.some((account) => account.balanceIncomplete);
  const noPrices = pricesUnavailable && Object.keys(currentPrices).length === 0;
  // Only a missing yes is in the way: Wallet's question below says so instead (style.css).
  balanceStateNode.dataset.asked = String(currentBalanceRows.some((row) => row.refused)
    ? currentBalanceRows.every((row) => row.refused) : !unchecked && missingPrices === 0);
  if (addressesUnread) {
    balanceStateNode.textContent = ADDRESSES_UNREAD;
  } else if (unchecked) {
    balanceStateNode.textContent = currentBalanceRows.some((row) => row.available)
      ? say("wallet.some_balances_could_not_be_checked_the_total")
      : say("wallet.balances_could_not_be_checked");
    if (currentBalanceRows.some((row) => row.hidden)) {
      balanceStateNode.textContent += ` ${say("wallet.a_vpn_app_on_this_computer_hides_the_real")}`;
    }
  } else if (missingPrices > 0) {
    balanceStateNode.textContent = say("wallet.missing_prices_assets_without_price_the_total", { missingPrices });
  } else if (noPrices) {
    balanceStateNode.textContent = say("wallet.home_could_not_get_prices");
  } else if (pricesStale && Object.keys(currentPrices).length > 0) {
    balanceStateNode.textContent = say("wallet.these_prices_are_old_home_could_not_get_new");
  } else {
    balanceStateNode.textContent = "";
    balanceStateNode.hidden = true;
    return;
  }
  balanceStateNode.hidden = false;
}

function renderHeroAccount(accounts) {
  const account = selectedOrDefaultAccount(accounts);
  if (!accountCardNode) {
    return;
  }
  if (!account) {
    accountCardNode.hidden = true;
    heroSceneNode?.classList.remove("has-account-card");
    if (accountCardCopyNode) {
      delete accountCardCopyNode.dataset.walletCopyLabel;
      accountCardCopyNode.replaceChildren();
    }
    return;
  }

  const privacy = getPrivacyMode();
  const addressText = cardAddressDisplay(account.address, { privacy });
  const networkText = cardNetworkLabel(account);
  const displayName = accountDisplayName(account);
  const selectionLabel = selectedAccountId ? say("wallet.selected_display_name", { displayName }) : say("wallet.default_display_name", { displayName });

  accountCardNode.hidden = false;
  heroSceneNode?.classList.add("has-account-card");
  accountCardNode.classList.toggle("is-selected", Boolean(selectedAccountId));
  accountCardNode.setAttribute("aria-label", `${selectionLabel}. ${networkText}`);
  accountCardNode.title = `${displayName} · ${account.address}`;

  if (accountCardAddressNode) {
    accountCardAddressNode.textContent = addressText;
    accountCardAddressNode.dataset.walletCopyAddress = account.address;
  }
  if (accountCardNameNode) {
    accountCardNameNode.textContent = displayName;
    accountCardNameNode.dir = "auto";
  }
  if (accountCardNetworkNode) {
    accountCardNetworkNode.textContent = networkText;
  }
  if (accountCardCopyNode) {
    // Balance and post-send refreshes call renderAll while copyText is still
    // waiting on Home Clipboard. Keep this button when the address and display
    // name are unchanged so the Copied pulse stays on the connected node.
    const copyLabel = say("wallet.copy_display_name_address", { displayName });
    const existing = accountCardCopyNode.querySelector(".wallet-copy-icon");
    const sameAddress = existing?.dataset.walletCopyAddress === account.address;
    const sameLabel = accountCardCopyNode.dataset.walletCopyLabel === displayName;
    if (!(existing && sameAddress && sameLabel)) {
      accountCardCopyNode.dataset.walletCopyLabel = displayName;
      accountCardCopyNode.replaceChildren(
        copyIconButton(account.address, copyLabel),
      );
    }
  }
}

function selectedOrDefaultAccount(accounts = buildViewAccounts()) {
  const selected = accounts.find((account) => account.account_id === selectedAccountId);
  if (selected) {
    return selected;
  }
  selectedAccountId = "";
  const defaultAccount = defaultWalletAccount(accounts);
  return defaultAccount || accounts[0] || null;
}

function defaultWalletAccount(accounts) {
  const preferredDefault = latestDefault("transaction_intent") || latestDefault("");
  return preferredDefault
    ? accounts.find((account) => accountMatchesDefault(account, preferredDefault)) || null
    : null;
}

function latestDefault(intent) {
  const defaults = intent
    ? currentDefaults.filter((item) => item.intent === intent)
    : currentDefaults;
  return defaults.reduce((latest, item) => {
    if (!latest || Number(item.set_at || 0) > Number(latest.set_at || 0)) {
      return item;
    }
    return latest;
  }, null);
}

function accountMatchesDefault(account, defaultAccount) {
  if (account.account_id === defaultAccount.account_id) {
    return true;
  }
  return Array.isArray(account.account_ids) && account.account_ids.includes(defaultAccount.account_id);
}

function renderAccounts(accounts) {
  stateNode.textContent = addressesUnread ? "" : say("wallet.count_addresses", { count: accounts.length });
  // A new address could not be saved now, and none is missing.
  for (const button of document.querySelectorAll("[data-wallet-create-account], [data-wallet-import-recovery-key]")) {
    button.hidden = addressesUnread;
  }
  if (accounts.length === 0) {
    accountCards = new Map();
    accountsNode.replaceChildren(addressesUnread ? textNode("p", ADDRESSES_UNREAD, "wallet-state") : emptyHero());
    return;
  }
  const displayedAccountId = selectedOrDefaultAccount(accounts)?.account_id || "";
  const cards = new Map();
  for (const account of accounts) {
    const card = accountCard(account, displayedAccountId, {
      privacyMode: getPrivacyMode(),
      prices: currentPrices,
      displayCurrency: getDisplayCurrency(),
    });
    const shown = accountCards.get(account.group_key);
    if (shown) {
      updateInPlace(shown, card);
    }
    cards.set(account.group_key, shown || card);
  }
  accountCards = cards;
  showChildren(accountsNode, [...cards.values()]);
}

function renderSettingsWallets(accounts) {
  const section = document.querySelector("#wallet-settings-wallets");
  const list = document.querySelector("#wallet-settings-wallet-list");
  const connected = accounts.filter(account => account.connector_id === "wallet-walletconnect");
  section.hidden = connected.length === 0;
  list.replaceChildren();
  for (const account of connected) {
    const display = walletDisplay(account);
    const row = document.createElement("div");
    row.className = "wallet-card-title";
    const name = textNode("p", display.name, "wallet-display-name");
    name.dir = "auto";
    row.append(name);
    const address = textNode("bdi", getPrivacyMode() ? HIDDEN_AMOUNT : shortAddress(account.address), "wallet-card-address");
    address.dir = "auto";
    row.append(address);
    list.append(row);
  }
}

function updateFlowButtons(accounts) {
  const empty = accounts.length === 0;
  const canSend = accounts.some((account) => canSendFromAccount(account));
  sendButton.disabled = empty || addressesUnread;
  receiveButton.disabled = empty;
  if (sendButton) {
    sendButton.hidden = empty;
    sendButton.title = empty || canSend
      ? say("wallet.send_2")
      : say("wallet.wallet_send_needs_a_built_in_passkey_address");
    sendButton.setAttribute("aria-description", sendButton.title);
  }
  if (receiveButton) {
    receiveButton.hidden = empty;
  }
  if (getStartedNode) {
    getStartedNode.hidden = !empty || addressesUnread;
  }
}

async function openWalletEntry(inventoryId, current = () => true) {
  let inventory = currentInventory.unavailable ? null : currentInventory;
  if (!inventory || !Array.isArray(inventory.entries)) {
    try {
      inventory = await readWalletInventory(activeHomeToken);
    } catch {
      inventory = null;
    }
  }
  if (!current() || walletSelectionBlocked()) return false;
  const entry = inventory?.entries?.find(item => item.inventory_id === inventoryId);
  if (!entry) {
    focusSignersSection();
    return true;
  }
  const account = buildViewAccounts().find(item =>
    entry.accounts.some(record => item.account_ids.includes(record.account_id))
    || inventoryIdentityMatches(item, entry));
  if (account) {
    selectedAccountId = account.account_id;
    renderAll();
    accountCardNode.scrollIntoView({behavior:"smooth", block:"nearest"});
  }
  const row = methodsRowForInventory(inventoryId);
  if (row) {
    highlightInventoryRow(row);
  } else if (!account) {
    focusSignersSection();
  }
  return true;
}

function inventoryIdentityMatches(account, entry) {
  const address = readText(account.address);
  const entryAddress = readText(entry.address);
  if (!address || !entryAddress) return false;
  const namespaces = Array.isArray(account.chain_namespaces) && account.chain_namespaces.length
    ? account.chain_namespaces
    : [account.chain_namespace];
  if (!namespaces.includes(entry.chain_namespace)) return false;
  if (isEvmChainNamespace(entry.chain_namespace)) {
    return address.toLowerCase() === entryAddress.toLowerCase();
  }
  return address === entryAddress;
}

function methodsRowForInventory(inventoryId) {
  const methodsNode = document.querySelector("#wallet-methods");
  if (!methodsNode || typeof inventoryId !== "string" || !inventoryId) return null;
  return methodsNode.querySelector(`[data-wallet-inventory-id="${CSS.escape(inventoryId)}"]`);
}

function highlightInventoryRow(row) {
  row.classList.add("is-highlighted");
  row.scrollIntoView({ behavior: "auto", block: "nearest" });
  window.setTimeout(() => {
    row.classList.remove("is-highlighted");
  }, 1600);
}

// The window of a wallet that was just connected is gone, and its address stands here.
// Nothing moves under a person who does something else.
function showArrived(account) {
  if (!account || walletSelectionBlocked() || !requestsNode.hidden) return;
  showStatus(say("wallet.your_wallet_is_connected"), "success");
  const entry = currentInventory.entries.find((item) => item.accounts?.some((record) => record.account_id === account.account_id));
  const row = entry && methodsRowForInventory(entry.inventory_id);
  if (row) highlightInventoryRow(row);
}

function focusSignersSection() {
  if (!signersSection) {
    return;
  }
  signersSection.classList.add("is-highlighted");
  signersSection.scrollIntoView({ behavior: "smooth", block: "nearest" });
  window.setTimeout(() => {
    signersSection.classList.remove("is-highlighted");
  }, 1600);
}



function renderApprovalsBadge(pendingCount) {
  const badge = document.querySelector("#wallet-approvals-badge");
  const button = document.querySelector("#wallet-activity-open");
  const count = Math.max(0, Number(pendingCount) || 0);
  if (badge && button) {
    if (count <= 0) {
      badge.hidden = true;
      badge.textContent = "";
      button.setAttribute("aria-label", say("wallet.activity"));
    } else {
      badge.hidden = false;
      badge.textContent = count > 9 ? "9+" : String(count);
      button.setAttribute(
        "aria-label",
        say("wallet.activity_count_pending", { count }),
      );
    }
  }
  if (window.parent !== window) {
    window.parent.postMessage(
      {
        type: "wallet:pending-count",
        count,
      },
      "*",
    );
  }
}

function openAccountDetail(accountId) {
  const account = buildViewAccounts().find((item) => item.account_id === accountId);
  if (!account) {
    return;
  }
  closeDrawers();
  selectedAccountId = selectedAccountId === accountId ? "" : accountId;
  renderAll();
}

function clearAccountSelection() {
  if (!selectedAccountId) {
    return;
  }
  selectedAccountId = "";
  renderAll();
}

// Another window may have deleted it. So nobody gets an address before Home has just said
// that it is here. Answers the account as it is now, in Home's answer and in the list.
async function askForAddress(address, group) {
  const known = (await fetchJson("/api/apps/wallet/wallet/summary", {
    headers: shellHeaders(), signal: AbortSignal.timeout(10_000),
  }).catch(() => null))?.wallet_accounts;
  if (known?.available === false || !Array.isArray(known?.accounts)) {
    throw new Error(say.english("wallet.home_did_not_say_if_this_address_is_still_in"));
  }
  const now = buildViewAccounts(known.accounts).find((account) => group ? account.group_key === group
    : account.account_records.some((record) => record.address === address));
  if (!now) throw new Error(say.english("wallet.this_address_is_not_in_wallet_any_more"));
  return now;
}

async function copyText(value, purpose = "wallet.address") {
  const text = readText(value);
  if (!text) {
    throw new Error(say.english("wallet.nothing_to_copy"));
  }
  await homeClipboard.writeText(text, { purpose });
}
