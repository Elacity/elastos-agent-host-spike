import "./words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";
import {
  accountName,
  chainLabel,
  defaultIntentForAccount,
  defaultIntentLabel,
  isPasskeyManagedAccount,
  readText,
  shortAddress,
} from "./wallet-format.js?v=wallet-20261225a";
import { publicWalletText, pulseCopied, setBusy, textNode } from "./wallet-render.js?v=wallet-20261225a";

export function createWalletAccountActions({
  askForAddress,
  buildViewAccounts,
  clearAccountSelection,
  closeModal,
  copyText,
  currentSheet = () => ({ live: () => true }),
  fetchJson,
  flowHost = () => modalNode,
  flowRow,
  flowStaticRow,
  getSelectedAccountId,
  hasBrowser = () => true,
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
}) {
  async function onAccountClick(event) {
    const menu = event.target && event.target.closest("[data-wallet-account-menu]");
    if (menu) {
      event.stopPropagation();
      openAccountMenu(menu.dataset.walletAccountMenu);
      return;
    }
    const copy = event.target && event.target.closest("[data-wallet-copy-address]");
    if (copy) {
      event.stopPropagation();
      await copyAddress(copy);
      return;
    }
    const detail = event.target && event.target.closest("[data-wallet-account-detail]");
    if (detail) {
      openAccountDetail(detail.dataset.walletAccountDetail);
    }
  }

  function openAccountMenu(accountId) {
    const account = buildViewAccounts().find((item) => item.account_id === accountId);
    if (!account) {
      return;
    }
    const grouped = groupedAccountRecords(account);
    // Home lets a site use built-in addresses only.
    const sites = hasBrowser() && !isPasskeyManagedAccount(account) && account.chain_namespace.startsWith("eip155:")
      ? ". Sites in Browser need a built-in address" : "";
    const rows = [
      flowRow(
        getSelectedAccountId() === account.account_id ? say("wallet.show_default_wallet") : say("wallet.show_in_hero"),
        account.network,
        () => {
          closeModal();
          if (getSelectedAccountId() === account.account_id) {
            clearAccountSelection();
          } else {
            openAccountDetail(account.account_id);
          }
        },
      ),
      flowRow(say("wallet.rename"), say("wallet.change_display_name"), () => openRenameAccount(account)),
      flowRow(say("wallet.receive_2"), say("wallet.show_qr_code"), () => renderReceiveAddress(account)),
      flowRow(say("wallet.copy_address"), shortAddress(account.address), async () => {
        const sheet = currentSheet();
        if (!await copyIfHere(account.address, account.group_key)) return;
        if (sheet.live()) closeModal();
        showStatus(say("wallet.address_copied"), "success");
      }),
      flowRow(
        say("wallet.use_by_default"),
        `${grouped.length > 1 ? say("wallet.choose_the_chain") : defaultIntentLabel(account)}${sites}`,
        () => openDefaultAccountChoice(account),
      ),
    ];
    if (isPasskeyManagedAccount(account)) {
      rows.push(
        flowRow(
          say("wallet.show_recovery_key"),
          grouped.length > 1 ? say("wallet.choose_the_chain") : say("wallet.requires_passkey"),
          () => openRecoveryAccountChoice(account),
        ),
      );
    }
    rows.push(
      flowRow(say("wallet.delete_address"), say("wallet.delete_from_wallet"), () => confirmDeleteAccount(account)),
    );
    openFlowModal(say("wallet.address"), account.name, rows);
  }

  function openRenameAccount(account) {
    const form = document.createElement("form");
    form.className = "wallet-flow-form";
    const field = document.createElement("label");
    field.append(document.createTextNode(say("wallet.address_name")));
    const input = document.createElement("input");
    input.name = "label";
    input.autocomplete = "off";
    input.maxLength = 80;
    input.value = account.name;
    field.append(input);
    form.append(field);
    if (groupedAccountRecords(account).length > 1) {
      form.append(
        textNode(
          "p",
          say("wallet.this_address_is_on_count_chains_the_new_name", { count: groupedAccountRecords(account).length }),
          "wallet-flow-hint",
        ),
      );
    }
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      renameAccountFromForm(account, form).catch((error) =>
        showStatus(String(error.message || error), "error"),
      );
    });
    openFlowModal(say("wallet.rename_address"), account.network, [form], [
      modalButton(say("wallet.cancel"), closeModal, true),
      modalButton(say("wallet.save"), () => form.requestSubmit()),
    ]);
    input.focus();
    input.select();
  }

  async function renameAccountFromForm(account, form) {
    const data = new FormData(form);
    const label = readText(data.get("label"));
    if (!label) {
      showStatus(say("wallet.enter_an_address_name"), "error");
      return;
    }
    const button = flowHost().querySelector(
      ".wallet-modal-actions .wallet-button:not(.wallet-button-secondary)",
    );
    if (button?.disabled) return;
    setBusy(button, true);
    const sheet = currentSheet();
    try {
      await Promise.all(accountIds(account).map((accountId) =>
        fetchJson(`/api/apps/wallet/wallet/accounts/${encodeURIComponent(accountId)}`, {
          method: "PUT",
          headers: shellHeaders({ "content-type": "application/json" }),
          body: JSON.stringify({ label }),
        }),
      ));
      if (sheet.live()) closeModal();
      showStatus(say("wallet.label_renamed", { label }), "success", { safe: true });
      await refreshWalletState();
    } catch (error) {
      showStatus(String(error.message || error), "error");
    } finally {
      setBusy(button, false);
    }
  }

  function confirmDeleteAccount(account) {
    const grouped = groupedAccountRecords(account);
    const warning = document.createElement("p");
    warning.className = "wallet-flow-hint";
    warning.append(
      `${say("wallet.delete")} `,
      elastosSheet.nameNode(account.name),
      grouped.length > 1
        ? ` ${say("wallet.from_this_wallet_on_all_count_chains_export", { count: grouped.length })}`
        : ` ${say("wallet.from_this_wallet_export_the_recovery_key")}`,
    );
    openFlowModal(say("wallet.delete_address"), account.network, [warning], [
      modalButton(say("wallet.cancel"), closeModal, true),
      modalButton(say("wallet.delete"), () => deleteAccount(account), true, true),
    ]);
  }

  async function deleteAccount(account) {
    const button = flowHost().querySelector(".wallet-modal-actions .wallet-button-danger");
    if (button?.disabled) return;
    setBusy(button, true);
    const sheet = currentSheet();
    const ids = accountIds(account);
    let deleted = 0;
    let failed = "";
    try {
      try {
        for (const accountId of accountIds(account)) {
          if (!sheet.live()) break;
          const stepUpToken = await requestPasskeyStepUp(
            "wallet.account.delete",
            { account_id: accountId },
          ).catch((error) => {
            // On a closed sheet a cancelled passkey is what the person asked for.
            if (sheet.live()) throw error;
          });
          if (!sheet.live()) break;
          await fetchJson(`/api/apps/wallet/wallet/accounts/${encodeURIComponent(accountId)}`, {
            method: "DELETE",
            headers: shellHeaders({ "content-type": "application/json" }),
            body: JSON.stringify({ step_up_token: stepUpToken }),
          });
          deleted += 1;
        }
      } catch (error) {
        // Put in public words here, so that the status line keeps the count beside it.
        failed = publicWalletText(error.message || error);
      }
      const all = deleted === ids.length;
      // Say what Home did delete, then why it stopped.
      const count = all ? say("wallet.name_deleted", { name: account.name })
        : deleted ? say("wallet.deleted_of_count_addresses_deleted", { deleted, count: ids.length }) : failed ? "" : say("wallet.nothing_was_deleted");
      const result = `${count} ${failed}`.trim();
      showStatus(result, failed ? "error" : all ? "success" : "muted");
      if (!deleted) return;
      if (sheet.live()) closeModal();
      if (all) clearAccountSelection();
      notifyHomeSummaryChanged();
      await refreshWalletState().catch((error) =>
        showStatus(`${result} ${publicWalletText(error.message || error, say("wallet.wallet_could_not_refresh_the_list"))}`, "error"));
    } finally {
      setBusy(button, false);
    }
  }

  async function showRecoveryKey(account) {
    if (!isPasskeyManagedAccount(account)) {
      openInfoModal(
        say("wallet.recovery"),
        say("wallet.this_address_is_controlled_by_an_external"),
        { safe: true },
      );
      return;
    }
    openFlowModal(say("wallet.passkey_required"), say("wallet.confirm_with_your_passkey_to_view_this"), [
      textNode(
        "p",
        say("wallet.the_key_is_shown_only_after_fresh_passkey"),
        "wallet-flow-hint",
      ),
    ]);
    const sheet = currentSheet();
    try {
      const stepUpToken = await requestPasskeyStepUp(
        "wallet.recovery-key.export",
        { account_id: account.account_id },
      );
      if (!sheet.live()) return;
      const payload = await fetchJson(
        `/api/apps/wallet/wallet/accounts/${encodeURIComponent(account.account_id)}/recovery-key`,
        {
          method: "POST",
          headers: shellHeaders({ "content-type": "application/json" }),
          body: JSON.stringify({ step_up_token: stepUpToken }),
        },
      );
      if (!sheet.live()) return;
      renderRecoveryKey(account, payload);
    } catch (error) {
      if (!sheet.live()) return;
      openInfoModal(say("wallet.recovery"), String(error.message || error));
    }
  }

  function renderRecoveryKey(account, payload) {
    const recoveryKey = {
      schema: "elastos.wallet.recovery-key/v1",
      account_id: readText(payload.account_id),
      chain_namespace: readText(payload.chain_namespace),
      address: readText(payload.address),
      secret_type: readText(payload.secret_type),
      private_key_hex: readText(payload.private_key_hex),
      note: readText(payload.note),
    };
    const recoveryKeyText = JSON.stringify(recoveryKey, null, 2);
    const note = textNode(
      "p",
      say("wallet.use_the_full_wallet_recovery_key_json_below"),
      "wallet-flow-hint",
    );
    const never = textNode(
      "p",
      say("wallet.whoever_has_this_key_can_take_the_coins_at"),
      "wallet-flow-hint",
    );
    const key = textNode("code", recoveryKeyText, "wallet-secret");
    const details = [
      flowStaticRow(say("wallet.address"), readText(account.name) || accountName(account)),
      flowStaticRow(say("wallet.chain"), readText(account.network) || chainLabel(readText(account.chain_namespace))),
      flowStaticRow(say("wallet.address"), shortAddress(account.address)),
    ];
    const copy = modalButton(say("wallet.copy_key"), async (button) => {
      await copyText(recoveryKeyText, "wallet.recovery-key");
      pulseCopied(button);
    });
    openFlowModal(say("wallet.recovery_key"), say("wallet.keep_this_private"), [note, never, key, ...details], [
      modalButton(say("wallet.done"), closeModal, true),
      copy,
    ]);
  }

  async function setDefaultAccount(account, displayName = account.name) {
    const sheet = currentSheet();
    await fetchJson("/api/apps/wallet/wallet/default", {
      method: "POST",
      headers: shellHeaders({ "content-type": "application/json" }),
      body: JSON.stringify({
        account_id: account.account_id,
        chain_namespace: account.chain_namespace,
        intent: defaultIntentForAccount(account),
      }),
    });
    if (sheet.live()) closeModal();
    showStatus(
      say("wallet.display_name_is_now_the_default_for_default", { displayName: readText(displayName) || accountName(account), defaultIntentLabel: defaultIntentLabel(account).toLowerCase() }),
      "success",
      { safe: true },
    );
    await refreshWalletState();
  }

  function accountIds(account) {
    return Array.isArray(account.account_ids) && account.account_ids.length > 0
      ? account.account_ids
      : [account.account_id];
  }

  function groupedAccountRecords(account) {
    if (Array.isArray(account.account_records) && account.account_records.length > 0) {
      return account.account_records;
    }
    return [account];
  }

  function exactRecordLabel(record) {
    return chainLabel(readText(record.chain_namespace));
  }

  function exactRecordDetail(record) {
    return shortAddress(readText(record.address));
  }

  function openDefaultAccountChoice(account) {
    const grouped = groupedAccountRecords(account);
    if (grouped.length <= 1) {
      return setDefaultAccount(account);
    }
    openFlowModal(
      say("wallet.use_by_default"),
      say("wallet.choose_the_chain"),
      grouped.map((record) =>
        flowRow(
          exactRecordLabel(record),
          `${defaultIntentLabel(record)} · ${exactRecordDetail(record)}`,
          () => setDefaultAccount(record, account.name),
        )),
    );
  }

  function openRecoveryAccountChoice(account) {
    const grouped = groupedAccountRecords(account);
    if (grouped.length <= 1) {
      return showRecoveryKey(account);
    }
    openFlowModal(
      say("wallet.recovery_key"),
      say("wallet.choose_the_chain"),
      grouped.map((record) =>
        flowRow(
          exactRecordLabel(record),
          exactRecordDetail(record),
          () => showRecoveryKey(record),
        )),
    );
  }

  function onDocumentClick(event) {
    const openMethod = event.target && event.target.closest("[data-wallet-open-method]");
    if (openMethod) {
      // "Connect" or "Add address": a request's own button does not come this far.
      openApprovalMethod(readText(openMethod.dataset.walletOpenMethod), true);
      return;
    }
    const copy = event.target && event.target.closest("[data-wallet-copy-address]");
    if (copy) {
      event.stopPropagation();
      copyAddress(copy);
    }
  }

  let lastCopy = 0;
  // Only what was asked for last is copied.
  async function copyIfHere(address, group) {
    const mine = ++lastCopy;
    const refused = await askForAddress(address, group).then(() => null, (error) => error);
    if (mine !== lastCopy) return false;
    if (refused) throw refused;
    await copyText(address);
    return true;
  }

  async function copyAddress(button) {
    const address = readText(button.dataset.walletCopyAddress);
    if (!address) {
      return;
    }
    setBusy(button, true);
    try {
      const hash = /^0x[0-9a-f]{64}$/i.test(address);
      if (hash) {
        lastCopy += 1;
        await copyText(address);
      } else if (!await copyIfHere(address)) return;
      pulseCopied(button);
      showStatus(hash ? say("wallet.transaction_hash_copied") : say("wallet.address_copied"), "success");
    } catch (error) {
      showStatus(String(error.message || error), "error");
    } finally {
      setBusy(button, false);
    }
  }

  return {
    copyAddress,
    onAccountClick,
    onDocumentClick,
    openAccountMenu,
  };
}
