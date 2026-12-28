import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { homeAnswered } from "./wallet-api.js?v=wallet-20261224e";
import { publicWalletText } from "./wallet-render.js?v=wallet-20261225a";
import { exactAmount } from "./transaction-text.js?v=transaction-text-1";
import { accountDisplayName, amountHint, formatMoney, typedAmount } from "./wallet-format.js?v=wallet-20261225a";
import { paymentAmount, signingReview } from "./wallet-signing-review.js?v=wallet-20261224e";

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
  getFreshPrices = () => ({}),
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
  showSent = () => false,
  showStatus,
  textNode,
  validateAddress,
}) {
  // An address that Home could not read may hold coins.
  const NOT_CHECKED = "Home could not check this balance.";

  // The payment that Home is sending now. Until Home answers, this page has no
  // way back to the form, and Send opens it again instead of a second form.
  let sending = null;

  function showSending(account) {
    openFlowModal("Send", payer(account), [textNode("p", "Sending. Do not send again.", "wallet-flow-hint")], []);
    sending = { account, sheet: currentSheet() };
  }

  /** Whether that page is still open, now that Home answered. */
  function endSending() {
    const open = Boolean(sending?.sheet.live());
    sending = null;
    return open;
  }

  /** Which address pays. It stands at the top of every page of Send. */
  const payer = (account) => `From ${account.name} · ${shortAddress(account.address)}`;

  /**
   * Why the address that Wallet shows as the chosen one does not pay here, or
   * null when it is the one that pays.
   */
  function notThisOne(account) {
    const shown = selectedOrDefaultAccount(buildViewAccounts());
    if (!shown || shown.group_key === account?.group_key) return null;
    const usable = canSendFromAccount(shown);
    if (usable && shown.assets.length > 0) return null;
    const own = accountDisplayName(shown);
    const name = own === "Your wallet" ? { metamask: "MetaMask", btc: "UniSat" }[shown.method] || own : own;
    const why = !usable ? [{ name }, " cannot be used here."]
      : shown.balanceIncomplete ? ["Home could not check the balance of ", { name }, "."]
        : [{ name }, " has no ELA or ETH."];
    const line = textNode("p", "", "wallet-flow-hint");
    elastosSheet.fill(line, [...why, ...(account ? [" You pay from ", { name: account.name }, "."] : [])]);
    return line;
  }

  /** A page of Send for this address, with the note above it when one is due. */
  function openPayerPage(title, account, more, nodes, actions) {
    openFlowModal(title, `${payer(account)}${more}`, [notThisOne(account), ...nodes].filter(Boolean), actions);
  }

  function openSendFlow() {
    if (sending) {
      showSending(sending.account);
      return;
    }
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
    const rows = sendableAccounts.map((account) => {
      const balance = account.assets.length > 0
        ? accountDisplayBalance(account, getCurrentPrices(), getDisplayCurrency())
        : account.balanceIncomplete ? NOT_CHECKED : "No ELA or ETH";
      return flowRow(account.name, `${shortAddress(account.address)} · ${balance}`, () => renderSendAssetStep(account));
    });
    openFlowModal("Send", "Choose the address that pays", [notThisOne(null), ...rows].filter(Boolean));
  }

  function renderSendAssetStep(account) {
    if (account.assets.length === 0) {
      openPayerPage(
        "Send",
        account,
        "",
        [
          textNode(
            "p",
            account.balanceIncomplete ? NOT_CHECKED
              : "Wallet sees no ELA or ETH at this address. If you sent another coin here, it is still at this address, but Wallet cannot show or send it.",
            "wallet-flow-hint",
          ),
        ],
        [modalButton("Back", openSendFlow, true), modalButton("Done", closeModal)],
      );
      return;
    }
    // One coin is no choice, but a balance that Home could not read may hide another.
    if (account.assets.length === 1 && !account.balanceIncomplete) {
      renderSendForm(account, account.assets[0]);
      return;
    }
    openPayerPage(
      "Send",
      account,
      ". Choose an asset.",
      account.assets.map((asset) =>
        flowRow(
          `${formatAmount(asset.amount)} ${asset.symbol}`,
          asset.network || account.name,
          () => renderSendForm(account, asset),
        ),
      ),
    );
  }

  // What was typed comes back with the form, and `why` says above it what stood in the way.
  function renderSendForm(account, asset, typed = null, why = "") {
    const sendAccount = accountForAsset(account, asset);
    const form = document.createElement("form");
    form.className = "wallet-flow-form";
    form.innerHTML = `
      <label>Amount <input name="amount" inputmode="decimal" autocomplete="off" maxlength="64" placeholder="0.00"></label>
      <label>To address <input name="to" autocomplete="off" placeholder="${sendAccount.chain_namespace.startsWith("eip155:") ? "0x..." : "bc1q..."}"></label>
    `;
    for (const name in typed) form.elements[name].value = typed[name];
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      const data = new FormData(form);
      const written = readText(data.get("amount"));
      const amount = typedAmount(written);
      const to = readText(data.get("to"));
      if (written && !amount) {
        showStatus(amountHint(), "error");
        return;
      }
      if (/^0*(?:\.0*)?$/.test(amount)) {
        showStatus("Enter a valid amount greater than zero.", "error");
        return;
      }
      const [whole = "", fraction = ""] = amount.split(".");
      if (fraction.length > 18) {
        showStatus("Amount supports at most 18 decimal places.", "error", { safe: true });
        return;
      }
      // Home counts in 128 bits. More digits than that are not even counted here.
      const significantWhole = whole.replace(/^0+/, "");
      const units = () => BigInt(significantWhole || "0") * 10n ** 18n + BigInt(fraction.padEnd(18, "0"));
      if (significantWhole.length > 21 || units() > (1n << 128n) - 1n) {
        showStatus("Amount is too large.", "error", { safe: true });
        return;
      }
      if (!to || !validateAddress(to, sendAccount.chain_namespace)) {
        showStatus("Enter a valid amount and address.", "error");
        return;
      }
      renderSendReview(sendAccount, asset, amount, to, { amount: written, to });
    });
    const next = modalButton("Review", () => form.requestSubmit());
    const reason = why && textNode("p", why, "wallet-flow-why");
    openPayerPage(
      "Send",
      account,
      ` · ${asset.symbol}`,
      // Without the choice of the coin only this line names the balance. A refusal names its own.
      reason ? [reason, form] : [form, textNode("p", `You have ${formatAmount(asset.amount)} ${asset.symbol} on ${asset.network || account.name}.`, "wallet-flow-hint")],
      [modalButton("Cancel", closeModal, true), next],
    );
    if (reason) showFromTop(reason);
  }

  // A new page is read from its first line.
  function showFromTop(node) {
    node.closest?.(".wallet-hero-face-back, .wallet-modal")?.scrollIntoView({ block: "start" });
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
  async function renderSendReview(account, asset, amount, to, typed) {
    const back = modalButton("Back", () => renderSendForm(account, asset, typed), true);
    const unavailableReason = sendUnavailableReason(account);
    if (unavailableReason) {
      openPayerPage("Review send", account, "", [flowStaticRow("Status", unavailableReason)], [back]);
      return;
    }
    const intent = { account_id: account.account_id, chain_namespace: account.chain_namespace, to, amount };
    const waiting = textNode("p", "Preparing the payment.", "wallet-flow-hint");
    openPayerPage("Review send", account, "", [waiting], [back]);
    showStatus(""); // What it said about the form is settled.
    const sheet = currentSheet();
    try {
      const shown = await fetchJson("/api/apps/wallet/wallet/send/review", {
        method: "POST",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify(intent),
      });
      // A closed sheet stays closed, also while it still slides away.
      if (!sheet.live() || !waiting.isConnected) return;
      if (shown.short) {
        renderSendForm(account, asset, typed, missingFunds(shown.short, asset.symbol));
        return;
      }
      const review = signingReview(shown, { worth });
      // The page names the paying address twice, and Home has to mean the same one.
      const same = readText(shown.address).toLowerCase() === readText(account.address).toLowerCase();
      if (!review || !same) throw new Error("Wallet cannot show this payment, so it cannot be sent.");
      const signer = flowStaticRow("Signer", METHOD_LABELS[account.method] || "Unknown");
      const last = textNode("p", "Money you send cannot be called back.", "wallet-flow-hint");
      const send = modalButton(`Send ${paymentAmount(shown.review)}`, (button) =>
        sendTransactionFromReview(account, { ...intent, review_hash: shown.review_hash }, button, back, paymentAmount(shown.review)));
      send.className += " wallet-button-yes";
      openPayerPage("Review send", account, "", [review, signer, last], [back, send]);
      showFromTop(review);
    } catch (error) {
      if (!sheet.live() || !waiting.isConnected) return;
      // The chain can say that the funds do not reach, also after Home's own look at the balance.
      renderSendForm(account, asset, typed, /\binsufficient funds\b/i.test(error.detail || "")
        ? "This address cannot pay this amount and its fee."
        : publicWalletText(error.message || error, "Home could not prepare this payment. Try again."));
    }
  }

  // Home prepared no payment, because the address cannot pay it with its fee.
  function missingFunds(short, coin) {
    const amount = (units) => exactAmount(BigInt(units), coin);
    const has = `This address has ${amount(short.balance)}.`;
    const fee = `${amount(short.highest_fee)}${short.extra_fee_unknown ? " and Base's extra charge, which Home could not look up" : ""}`;
    if (!short.extra_fee_unknown && BigInt(short.balance) === BigInt(short.highest_fee)) {
      return `${has} The maximum fee is ${fee}. That leaves nothing for the payment.`;
    }
    if (BigInt(short.most) <= 0n) return `${has} That does not cover the fee, which can be up to ${fee}.`;
    return short.extra_fee_unknown ? `${has} The fee can be up to ${fee}, so you can send less than ${amount(short.most)}.`
      : `${has} The fee can be up to ${fee}, so the most you can send is ${amount(short.most)}.`;
  }

  // What an amount is worth, when Wallet has a price for the coin already. An
  // old price says nothing here: the exact amounts stand alone then.
  function worth(coin, amount) {
    const prices = getFreshPrices();
    const usd = amount * prices[coin]?.usd;
    if (!Number.isFinite(usd) || usd <= 0) return "";
    return usd < 0.01 ? "less than $0.01" : `about ${formatMoney(usd, "usd", prices)}`;
  }

  function sendUnavailableReason(account) {
    if (canSendFromAccount(account)) {
      return "";
    }
    if (!account.chain_namespace || !account.chain_namespace.startsWith("eip155:")) {
      return "Sending currently supports built-in EVM addresses protected by your passkey.";
    }
    if (!["eip155:20", "eip155:8453"].includes(account.chain_namespace)) {
      return "This chain is not available yet.";
    }
    if (!isPasskeyManagedAccount(account)) {
      return "Open the approval method for this address to send.";
    }
    if (account.signing_status === "managed_key_missing") {
      return "This built-in address is missing its local signing key. Import this address's Wallet recovery key or create a new address.";
    }
    if (account.signing_status === "managed_key_unavailable") {
      return "This address cannot be unlocked on this Home. Import its Wallet recovery key or create a new address.";
    }
    if (!managedAccountCanSign(account)) {
      return "This built-in address cannot sign on this Home yet.";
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
    return sendUnavailableReason(account) || "Ready to sign on this Home.";
  }

  async function sendTransactionFromReview(account, intent, button, back, amount) {
    setBusy(button, true);
    showStatus("Confirm with your passkey to send.", "muted");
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
      showSending(account);
      showStatus("");
      const payload = await fetchJson("/api/apps/wallet/wallet/send", {
        method: "POST",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({
          ...intent,
          step_up_token: stepUpToken,
        }),
      });
      if (endSending()) closeModal();
      const hash = readText(payload.transaction_hash);
      const confirmed = payload.completion_status !== "unknown";
      notifyHomeSummaryChanged();
      recordSendActivity(payload, account, confirmed);
      schedulePostSendBalanceRefresh();
      if (!confirmed) {
        showMayHaveBeenSent(hash);
        return;
      }
      const sent = hash ? `Transaction sent: ${shortAddress(hash)}` : "Transaction sent";
      const told = showSent(`${amount} went from ${account.name} to ${intent.to}.`, hash);
      showStatus(hash ? sent : `${sent}.`, "success", { told });
      try {
        await refreshWalletState();
      } catch (_) {
        showStatus(`${sent}. ${NOT_REFRESHED}`, "error");
      }
    } catch (error) {
      const open = endSending();
      if (asked && !homeAnswered(error)) {
        if (open) closeModal();
        showMayHaveBeenSent();
        return;
      }
      // Home refused, so nothing was sent and the form is free again.
      if (open) {
        openPayerPage("Send", account, "", [textNode("p", publicWalletText(error.message || error), "wallet-flow-hint")], [back]);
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
