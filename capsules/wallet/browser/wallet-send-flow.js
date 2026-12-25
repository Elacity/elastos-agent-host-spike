import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { homeAnswered, homeSaid } from "./wallet-api.js?v=wallet-20261224d";
import { publicWalletText } from "./wallet-render.js?v=wallet-20261224a";
import { signingReview } from "./wallet-signing-review.js?v=wallet-20261224c";

export function createWalletSendFlow({
  METHOD_LABELS,
  accountDisplayBalance,
  buildViewAccounts,
  closeModal,
  currentSheet = () => ({ live: () => true }),
  fetchJson,
  flowRow,
  flowStaticRow,
  formatAmount,
  getCurrentPrices,
  getCurrentRequests,
  getDisplayCurrency,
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
  setCurrentRequests,
  shellHeaders,
  shortAddress,
  showMayHaveLeft = (_title, message) => showStatus(message, "error"),
  showStatus,
  textNode,
  validateAddress,
}) {
  function openSendFlow() {
    const accounts = buildViewAccounts();
    const selected = selectedOrDefaultAccount(accounts);
    const sendableAccounts = accounts.filter(canSendFromAccount);
    if (accounts.length === 0) {
      openFlowModal(
        "Send",
        "Create or import a Wallet address before sending funds.",
        [
          textNode(
            "p",
            "Create an EVM or Bitcoin address from Addresses, or import a Wallet key there.",
            "wallet-flow-hint",
          ),
        ],
        [modalButton("Done", closeModal)],
      );
      return;
    }
    if (sendableAccounts.length === 0) {
      const rows = accounts.length
        ? accounts.map((account) =>
            flowStaticRow(account.name, sendAccountStatusMessage(account)),
          )
        : [
            textNode(
              "p",
              "Create a passkey-managed EVM address before sending on an EVM chain.",
              "wallet-flow-hint",
            ),
          ];
      openFlowModal("Send", "No signing address available", rows, [
        modalButton("Done", closeModal),
      ]);
      return;
    }
    const fundedSendableAccounts = sendableAccounts.filter((account) => account.assets.length > 0);
    if (selected && canSendFromAccount(selected) && selected.assets.length > 0) {
      renderSendAssetStep(selected);
      return;
    }
    if ((!selected || !canSendFromAccount(selected) || selected.assets.length === 0)
      && fundedSendableAccounts.length === 1) {
      renderSendAssetStep(fundedSendableAccounts[0]);
      return;
    }
    const rows = [];
    if (selected) {
      rows.push(
        textNode(
          "p",
          `${selected.name}: ${sendAccountStatusMessage(selected)}`,
          "wallet-flow-hint",
        ),
      );
    }
    rows.push(
      ...sendableAccounts.map((account) =>
        flowRow(
          account.name,
          account.assets.length > 0
            ? accountDisplayBalance(account, getCurrentPrices(), getDisplayCurrency())
            : "Unfunded",
          () => renderSendAssetStep(account),
        ),
      ),
    );
    openFlowModal("Send", "Choose a signing address", rows);
  }

  function renderSendAssetStep(account) {
    if (account.assets.length === 0) {
      openFlowModal(
        "Send",
        account.name,
        [
          textNode(
            "p",
            "This address is unfunded. Receive assets before sending.",
            "wallet-flow-hint",
          ),
        ],
        [modalButton("Back", openSendFlow, true), modalButton("Done", closeModal)],
      );
      return;
    }
    openFlowModal(
      "Send",
      "Choose an asset",
      account.assets.map((asset) =>
        flowRow(
          `${formatAmount(asset.amount)} ${asset.symbol}`,
          asset.network || account.name,
          () => renderSendForm(account, asset),
        ),
      ),
    );
  }

  function renderSendForm(account, asset) {
    const sendAccount = accountForAsset(account, asset);
    const form = document.createElement("form");
    form.className = "wallet-flow-form";
    form.innerHTML = `
      <label>Amount <input name="amount" inputmode="decimal" autocomplete="off" placeholder="0.00"></label>
      <label>To address <input name="to" autocomplete="off" placeholder="${sendAccount.chain_namespace.startsWith("eip155:") ? "0x..." : "bc1q..."}"></label>
    `;
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      const data = new FormData(form);
      const amount = readText(data.get("amount"));
      const to = readText(data.get("to"));
      if (!amount || !to || !validateAddress(to, sendAccount.chain_namespace)) {
        showStatus("Enter a valid amount and address.", "error");
        return;
      }
      renderSendReview(sendAccount, asset, amount, to);
    });
    const next = modalButton("Review", () => form.requestSubmit());
    openFlowModal(
      "Send",
      `${account.name} · ${asset.symbol}`,
      [form],
      [modalButton("Cancel", closeModal, true), next],
    );
  }

  function accountForAsset(account, asset) {
    return {
      ...account,
      account_id: asset.account_id || account.account_id,
      chain_namespace: asset.chain_namespace || account.chain_namespace,
      network: asset.network || account.network,
    };
  }

  // Home prepares the payment first. This page shows all of it, and Home then
  // signs exactly the shown one.
  async function renderSendReview(account, asset, amount, to) {
    const back = modalButton("Back", () => renderSendForm(account, asset), true);
    const unavailableReason = sendUnavailableReason(account);
    if (unavailableReason) {
      openFlowModal("Review send", "This address cannot send", [flowStaticRow("Status", unavailableReason)], [back]);
      return;
    }
    const intent = { account_id: account.account_id, chain_namespace: account.chain_namespace, to, amount };
    const waiting = textNode("p", "Preparing the payment.", "wallet-flow-hint");
    openFlowModal("Review send", account.name, [waiting], [back]);
    const sheet = currentSheet();
    try {
      const shown = await fetchJson("/api/apps/wallet/wallet/send/review", {
        method: "POST",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify(intent),
      });
      // A closed sheet stays closed, also while it still slides away.
      if (!sheet.live() || !waiting.isConnected) return;
      const review = signingReview(shown);
      if (!review) throw new Error("Wallet cannot show this payment, so it cannot be sent.");
      const signer = flowStaticRow("Signer", METHOD_LABELS[account.method] || "Unknown");
      openFlowModal("Review send", account.name, [review, signer], [
        back,
        modalButton("Sign", (button) =>
          sendTransactionFromReview(account, { ...intent, review_hash: shown.review_hash }, button)),
      ]);
    } catch (error) {
      if (!waiting.isConnected) return;
      // The chain's words come here too, for example that the funds do not reach.
      const said = elastosSheet.clean(homeSaid(error)) || error.message;
      waiting.textContent = publicWalletText(said, "Wallet could not prepare this payment. Try again.");
    }
  }

  function sendUnavailableReason(account) {
    if (canSendFromAccount(account)) {
      return "";
    }
    if (!account.chain_namespace || !account.chain_namespace.startsWith("eip155:")) {
      return "Sending currently supports built-in EVM addresses protected by your passkey.";
    }
    if (!["eip155:20", "eip155:8453"].includes(account.chain_namespace)) {
      return "This EVM network is not available yet.";
    }
    if (!isPasskeyManagedAccount(account)) {
      return "Open the approval method for this address to send.";
    }
    if (account.signing_status === "managed_key_missing") {
      return "This built-in address is missing its local signing key. Import this address's Wallet recovery key or create a new address.";
    }
    if (account.signing_status === "managed_key_unavailable") {
      return "This address cannot be unlocked on this device. Import its Wallet recovery key or create a new address.";
    }
    if (!managedAccountCanSign(account)) {
      return "This built-in address cannot sign on this device yet.";
    }
    return "";
  }

  function canSendFromAccount(account) {
    return (
      Boolean(account) &&
      ["eip155:20", "eip155:8453"].includes(account.chain_namespace) &&
      isPasskeyManagedAccount(account) &&
      managedAccountCanSign(account)
    );
  }

  function managedAccountCanSign(account) {
    return (
      account.signing_available === true ||
      account.signing_status === "managed_key_available"
    );
  }

  function sendAccountStatusMessage(account) {
    return sendUnavailableReason(account) || "Ready to sign on this device.";
  }

  async function sendTransactionFromReview(account, intent, button) {
    setBusy(button, true);
    showStatus("Confirm with your passkey to sign.", "muted");
    const sheet = currentSheet();
    // From here on the payment may leave, and only an answer from Home says no.
    let asked = false;
    try {
      const stepUpToken = await requestPasskeyStepUp("wallet.send", intent);
      if (!sheet.live()) {
        showStatus("Nothing was sent.", "muted");
        return;
      }
      asked = true;
      const payload = await fetchJson("/api/apps/wallet/wallet/send", {
        method: "POST",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({
          ...intent,
          step_up_token: stepUpToken,
        }),
      });
      const hash = readText(payload.transaction_hash);
      const confirmed = payload.completion_status !== "unknown";
      notifyHomeSummaryChanged();
      recordSendActivity(payload, account, confirmed);
      schedulePostSendBalanceRefresh();
      if (!confirmed) {
        showMayHaveBeenSent(hash);
        return;
      }
      if (sheet.live()) closeModal();
      const sent = hash ? `Transaction sent: ${shortAddress(hash)}` : "Transaction sent";
      showStatus(hash ? sent : `${sent}.`, "success");
      try {
        await refreshWalletState();
      } catch (_) {
        showStatus(`${sent}. ${NOT_REFRESHED}`, "error");
      }
    } catch (error) {
      if (asked && !homeAnswered(error)) {
        showMayHaveBeenSent();
        return;
      }
      showStatus(String(error.message || error), "error");
    } finally {
      setBusy(button, false);
    }
  }

  const NOT_REFRESHED = "Wallet could not refresh your balances.";

  function showMayHaveBeenSent(hash) {
    showMayHaveLeft("Payment not confirmed",
      "This payment may have been sent. Check Activity before you send again.", hash);
  }

  function recordSendActivity(payload, account, confirmed) {
    const request = payload && payload.approval_request;
    if (!request || !request.request_id) {
      return;
    }
    const completed = {
      ...request,
      status: "completed",
      capsule_id: "wallet",
      address: request.address || account.address,
      completed_at: Math.floor(Date.now() / 1000),
      [confirmed ? "transaction_hash" : "signed_transaction_hash"]: readText(payload.transaction_hash),
    };
    const currentRequests = getCurrentRequests();
    const nextRequests = [
      completed,
      ...currentRequests.filter((item) => item.request_id !== completed.request_id),
    ];
    setCurrentRequests(nextRequests);
    renderActivity(nextRequests);
  }

  function schedulePostSendBalanceRefresh() {
    [2500, 7000, 15000].forEach((delay) => {
      window.setTimeout(() => {
        refreshWalletState().catch(() => showStatus(NOT_REFRESHED, "error"));
      }, delay);
    });
  }

  return {
    canSendFromAccount,
    openSendFlow,
    sendUnavailableReason,
  };
}
