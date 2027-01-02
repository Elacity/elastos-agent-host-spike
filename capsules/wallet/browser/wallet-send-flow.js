import "./words.js";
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
  const NOT_CHECKED = say("wallet.home_could_not_check_this_balance");

  // The payment that Home is sending now. Until Home answers, this page has no
  // way back to the form, and Send opens it again instead of a second form.
  let sending = null;

  function showSending(account) {
    openFlowModal(say("wallet.send_2"), payer(account), [textNode("p", say("wallet.sending_do_not_send_again"), "wallet-flow-hint")], []);
    sending = { account, sheet: currentSheet() };
  }

  /** Whether that page is still open, now that Home answered. */
  function endSending() {
    const open = Boolean(sending?.sheet.live());
    sending = null;
    return open;
  }

  /** Which address pays. It stands at the top of every page of Send. */
  const payer = (account) => say("wallet.from_name_address", { name: account.name, address: shortAddress(account.address) });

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
    const name = own === say("wallet.your_wallet") ? { metamask: "MetaMask", btc: "UniSat" }[shown.method] || own : own;
    const why = !usable ? [{ name }, ` ${say("wallet.cannot_be_used_here")}`]
      : shown.balanceIncomplete ? [`${say("wallet.home_could_not_check_the_balance_of")} `, { name }, "."]
        : [{ name }, ` ${say("wallet.has_no_ela_or_eth")}`];
    const line = textNode("p", "", "wallet-flow-hint");
    elastosSheet.fill(line, [...why, ...(account ? [` ${say("wallet.you_pay_from")} `, { name: account.name }, "."] : [])]);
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
        say("wallet.send_2"),
        say("wallet.create_or_import_a_wallet_address_before"),
        [
          textNode(
            "p",
            say("wallet.create_an_evm_or_bitcoin_address_from"),
            "wallet-flow-hint",
          ),
        ],
        [modalButton(say("wallet.done"), closeModal)],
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
              say("wallet.create_a_passkey_managed_evm_address_before"),
              "wallet-flow-hint",
            ),
          ];
      openFlowModal(say("wallet.send_2"), say("wallet.no_signing_address_available"), rows, [
        modalButton(say("wallet.done"), closeModal),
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
        : account.balanceIncomplete ? NOT_CHECKED : say("wallet.no_ela_or_eth");
      return flowRow(account.name, `${shortAddress(account.address)} · ${balance}`, () => renderSendAssetStep(account));
    });
    openFlowModal(say("wallet.send_2"), say("wallet.choose_the_address_that_pays"), [notThisOne(null), ...rows].filter(Boolean));
  }

  function renderSendAssetStep(account) {
    if (account.assets.length === 0) {
      openPayerPage(
        say("wallet.send_2"),
        account,
        "",
        [
          textNode(
            "p",
            account.balanceIncomplete ? NOT_CHECKED
              : say("wallet.wallet_sees_no_ela_or_eth_at_this_address_if"),
            "wallet-flow-hint",
          ),
        ],
        [modalButton(say("wallet.back"), openSendFlow, true), modalButton(say("wallet.done"), closeModal)],
      );
      return;
    }
    // One coin is no choice, but a balance that Home could not read may hide another.
    if (account.assets.length === 1 && !account.balanceIncomplete) {
      renderSendForm(account, account.assets[0]);
      return;
    }
    openPayerPage(
      say("wallet.send_2"),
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
      <label>${say("wallet.amount")} <input name="amount" inputmode="decimal" autocomplete="off" maxlength="64" placeholder="0.00"></label>
      <label>${say("wallet.to_address")} <input name="to" autocomplete="off" placeholder="${sendAccount.chain_namespace.startsWith("eip155:") ? "0x..." : "bc1q..."}"></label>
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
        showStatus(say("wallet.enter_a_valid_amount_greater_than_zero"), "error");
        return;
      }
      const [whole = "", fraction = ""] = amount.split(".");
      if (fraction.length > 18) {
        showStatus(say("wallet.amount_supports_at_most_18_decimal_places"), "error", { safe: true });
        return;
      }
      // Home counts in 128 bits. More digits than that are not even counted here.
      const significantWhole = whole.replace(/^0+/, "");
      const units = () => BigInt(significantWhole || "0") * 10n ** 18n + BigInt(fraction.padEnd(18, "0"));
      if (significantWhole.length > 21 || units() > (1n << 128n) - 1n) {
        showStatus(say("wallet.amount_is_too_large"), "error", { safe: true });
        return;
      }
      if (!to || !validateAddress(to, sendAccount.chain_namespace)) {
        showStatus(say("wallet.enter_a_valid_amount_and_address"), "error");
        return;
      }
      renderSendReview(sendAccount, asset, amount, to, { amount: written, to });
    });
    const next = modalButton(say("wallet.review"), () => form.requestSubmit());
    const reason = why && textNode("p", why, "wallet-flow-why");
    openPayerPage(
      say("wallet.send_2"),
      account,
      ` · ${asset.symbol}`,
      // Without the choice of the coin only this line names the balance. A refusal names its own.
      reason ? [reason, form] : [form, textNode("p", say("wallet.you_have_amount_symbol_on_network", { amount: formatAmount(asset.amount), symbol: asset.symbol, network: asset.network || account.name }), "wallet-flow-hint")],
      [modalButton(say("wallet.cancel"), closeModal, true), next],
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
    const back = modalButton(say("wallet.back"), () => renderSendForm(account, asset, typed), true);
    const unavailableReason = sendUnavailableReason(account);
    if (unavailableReason) {
      openPayerPage(say("wallet.review_send"), account, "", [flowStaticRow(say("wallet.status"), unavailableReason)], [back]);
      return;
    }
    const intent = { account_id: account.account_id, chain_namespace: account.chain_namespace, to, amount };
    const waiting = textNode("p", say("wallet.preparing_the_payment"), "wallet-flow-hint");
    openPayerPage(say("wallet.review_send"), account, "", [waiting], [back]);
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
      if (!review || !same) throw new Error(say.english("wallet.wallet_cannot_show_this_payment_so_it_cannot"));
      const signer = flowStaticRow(say("wallet.signer"), METHOD_LABELS[account.method] || say("wallet.unknown"));
      const last = textNode("p", say("wallet.money_you_send_cannot_be_called_back"), "wallet-flow-hint");
      const send = modalButton(say("wallet.send_payment_amount", { paymentAmount: paymentAmount(shown.review) }), (button) =>
        sendTransactionFromReview(account, { ...intent, review_hash: shown.review_hash }, button, back, paymentAmount(shown.review)));
      send.className += " wallet-button-yes";
      openPayerPage(say("wallet.review_send"), account, "", [review, signer, last], [back, send]);
      showFromTop(review);
    } catch (error) {
      if (!sheet.live() || !waiting.isConnected) return;
      // The chain can say that the funds do not reach, also after Home's own look at the balance.
      renderSendForm(account, asset, typed, /\binsufficient funds\b/i.test(error.detail || "")
        ? say("wallet.this_address_cannot_pay_this_amount_and_its")
        : publicWalletText(error.message || error, say("wallet.home_could_not_prepare_this_payment_try_again")));
    }
  }

  // Home prepared no payment, because the address cannot pay it with its fee.
  function missingFunds(short, coin) {
    const amount = (units) => exactAmount(BigInt(units), coin);
    const has = say("wallet.this_address_has_amount", { amount: amount(short.balance) });
    const fee = `${amount(short.highest_fee)}${short.extra_fee_unknown ? ` ${say("wallet.and_bases_extra_charge_which_home_could_not")}` : ""}`;
    if (!short.extra_fee_unknown && BigInt(short.balance) === BigInt(short.highest_fee)) {
      return say("wallet.has_the_maximum_fee_is_fee_that_leaves_nothing", { has, fee });
    }
    if (BigInt(short.most) <= 0n) return say("wallet.has_that_does_not_cover_the_fee_which_can_be_2", { has, fee });
    return short.extra_fee_unknown ? say("wallet.has_the_fee_can_be_up_to_fee_so_you_can_send", { has, fee, amount: amount(short.most) })
      : say("wallet.has_the_fee_can_be_up_to_fee_so_the_most_you", { has, fee, amount: amount(short.most) });
  }

  // What an amount is worth, when Wallet has a price for the coin already. An
  // old price says nothing here: the exact amounts stand alone then.
  function worth(coin, amount) {
    const prices = getFreshPrices();
    const usd = amount * prices[coin]?.usd;
    if (!Number.isFinite(usd) || usd <= 0) return "";
    return usd < 0.01 ? say("wallet.less_than_0_01") : say("wallet.about_usd", { usd: formatMoney(usd, "usd", prices) });
  }

  function sendUnavailableReason(account) {
    if (canSendFromAccount(account)) {
      return "";
    }
    if (!account.chain_namespace || !account.chain_namespace.startsWith("eip155:")) {
      return say("wallet.sending_currently_supports_built_in_evm");
    }
    if (!["eip155:20", "eip155:8453"].includes(account.chain_namespace)) {
      return say("wallet.this_chain_is_not_available_yet");
    }
    if (!isPasskeyManagedAccount(account)) {
      return say("wallet.open_the_approval_method_for_this_address_to");
    }
    if (account.signing_status === "managed_key_missing") {
      return say("wallet.this_built_in_address_is_missing_its_local");
    }
    if (account.signing_status === "managed_key_unavailable") {
      return say("wallet.this_address_cannot_be_unlocked_on_this_home");
    }
    if (!managedAccountCanSign(account)) {
      return say("wallet.this_built_in_address_cannot_sign_on_this_2");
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
    return sendUnavailableReason(account) || say("wallet.ready_to_sign_on_this_home");
  }

  async function sendTransactionFromReview(account, intent, button, back, amount) {
    setBusy(button, true);
    showStatus(say("wallet.confirm_with_your_passkey_to_send"), "muted");
    const sheet = currentSheet();
    // From here on the payment may leave, and only an answer from Home says no.
    let asked = false;
    try {
      const stepUpToken = await requestPasskeyStepUp("wallet.send", intent);
      if (!sheet.live()) {
        showStatus(say("wallet.nothing_was_sent"), "muted");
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
      const sent = hash ? say("wallet.transaction_sent_hash", { hash: shortAddress(hash) }) : say("wallet.transaction_sent");
      const told = showSent(say("wallet.amount_went_from_name_to_to", { amount, name: account.name, to: intent.to }), hash);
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
        openPayerPage(say("wallet.send_2"), account, "", [textNode("p", publicWalletText(error.message || error), "wallet-flow-hint")], [back]);
      }
      showStatus(String(error.message || error), "error");
    } finally {
      setBusy(button, false);
    }
  }

  const NOT_REFRESHED = say("wallet.wallet_could_not_refresh_your_balances");

  function showMayHaveBeenSent(hash) {
    showMayHaveLeft(say("wallet.payment_not_confirmed"),
      say("wallet.this_payment_may_have_been_sent_check"), hash);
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
