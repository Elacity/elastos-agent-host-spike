import "./words.js";
import { BITCOIN_STAYS, EVM_COINS } from "./wallet-format.js?v=wallet-20261225a";

export function createWalletCreateAccountFlow({
  MANAGED_CHAIN_NAMESPACES,
  buildViewAccounts,
  closeModal,
  currentSheet = () => ({ live: () => true }),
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
}) {
  const evmChainNamespaces = MANAGED_CHAIN_NAMESPACES.filter((namespace) =>
    namespace.startsWith("eip155:"),
  );
  const bitcoinChainNamespace = MANAGED_CHAIN_NAMESPACES.find((namespace) =>
    namespace.startsWith("bip122:"),
  );

  async function onCreateManagedWallet(event) {
    event.preventDefault();
    openCreateAccountFlow();
  }

  function openCreateAccountFlow() {
    const rows = [];
    if (evmChainNamespaces.length > 0) {
      rows.push(
        flowRow(
          "EVM",
          say("wallet.one_address_for_elastos_smart_chain_and_base"),
          () => openCreateAccountTypeForm("evm"),
        ),
      );
    }
    if (bitcoinChainNamespace) {
      rows.push(
        flowRow(
          "Bitcoin",
          say("wallet.native_bitcoin_address_controlled_by_this_2", { bitcoin_stays: BITCOIN_STAYS }),
          () => openCreateAccountTypeForm("bitcoin"),
        ),
      );
    }
    openFlowModal(
      say("wallet.create_address"),
      say("wallet.choose_the_address_type_you_want_to_create"),
      rows,
      [modalButton(say("wallet.cancel"), closeModal, true)],
    );
  }

  function openCreateAccountTypeForm(accountType) {
    const form = document.createElement("form");
    form.className = "wallet-flow-form";
    const defaultLabel = accountType === "bitcoin" ? say("wallet.savings") : say("wallet.evm_address");
    form.innerHTML = `
      <label>${say("wallet.name")} <input name="label" autocomplete="off" maxlength="40" placeholder="${defaultLabel}"></label>
    `;
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      createManagedAccountFromForm(form, accountType).catch((error) =>
        showStatus(String(error.message || error), "error"),
      );
    });
    openFlowModal(
      say("wallet.create_address"),
      accountType === "bitcoin"
        ? say("wallet.create_a_native_bitcoin_address_bitcoin_stays", { bitcoin_stays: BITCOIN_STAYS })
        : say("wallet.create_an_evm_address_evm_coins", { evm_coins: EVM_COINS }),
      [form],
      [
        modalButton(say("wallet.back"), openCreateAccountFlow, true),
        modalButton(say("wallet.create_2"), () => form.requestSubmit()),
      ],
    );
  }

  // Each address has its own key, so this stays until the person closes it.
  function askForNewRecoveryKit(sure) {
    openFlowModal(
      say("wallet.save_a_new_recovery_kit"),
      sure
        ? say("wallet.a_recovery_kit_you_saved_before_does_not_hold")
        : say("wallet.a_recovery_kit_you_saved_before_may_not_hold"),
      [],
      [modalButton(say("wallet.done"), closeModal)],
    );
  }

  async function createManagedAccountFromForm(form, accountType) {
    const data = new FormData(form);
    const targetNamespaces =
      accountType === "bitcoin"
        ? [bitcoinChainNamespace].filter(Boolean)
        : evmChainNamespaces.slice(0, 1);
    const firstNamespace = targetNamespaces[0];
    const label =
      readText(data.get("label")) ||
      (accountType === "bitcoin"
        ? nextAccountName(
            firstNamespace,
            buildViewAccounts().map((account) => account.name),
          )
        : say("wallet.evm_address"));
    if (targetNamespaces.length === 0) {
      showStatus(say("wallet.this_address_type_is_not_available_yet"), "error");
      return;
    }
    const submit = flowHost().querySelector(
      ".wallet-modal-actions .wallet-button:not(.wallet-button-secondary)",
    );
    if (submit?.disabled) return; // Enter in the form while Home still answers.
    setBusy(submit, true);
    try {
      for (const [index, chainNamespace] of targetNamespaces.entries()) {
        await fetchJson("/api/apps/wallet/wallet/managed", {
          method: "POST",
          headers: shellHeaders({ "content-type": "application/json" }),
          body: JSON.stringify({
            chain_namespace: chainNamespace,
            label,
            create_new: index === 0,
          }),
        });
      }
      askForNewRecoveryKit(true);
      showStatus(
        accountType === "bitcoin"
          ? say("wallet.label_created_save_a_new_recovery_kit_in", { label })
          : say("wallet.label_evm_address_created_save_a_new_recovery", { label }),
        "success",
        { safe: true },
      );
      notifyHomeSummaryChanged();
      await refreshWalletState();
    } catch (error) {
      showStatus(String(error.message || error), "error");
    } finally {
      setBusy(submit, false);
    }
  }

  function openImportRecoveryKeyFlow() {
    const form = document.createElement("form");
    form.className = "wallet-flow-form";
    form.innerHTML = `
      <label>${say("wallet.wallet_recovery_key")}
        <textarea name="recovery_key" rows="8" spellcheck="false" placeholder="${say("wallet.paste_your_wallet_recovery_key")}"></textarea>
      </label>
      <label>${say("wallet.name")} <input name="label" autocomplete="off" maxlength="40" placeholder="${say("wallet.recovered_address")}"></label>
      <p class="wallet-flow-hint">${say("wallet.paste_one_wallet_recovery_key_to_restore_a")}</p>
    `;
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      importRecoveryKeyFromForm(form).catch((error) =>
        showStatus(String(error.message || error), "error"),
      );
    });
    openFlowModal(
      say("wallet.import_recovery_key"),
      say("wallet.requires_fresh_passkey_verification"),
      [form],
      [
        modalButton(say("wallet.cancel"), closeModal, true),
        modalButton(say("wallet.import_2"), () => form.requestSubmit()),
      ],
    );
  }

  async function importRecoveryKeyFromForm(form) {
    const data = new FormData(form);
    const recoveryKeyText = readText(data.get("recovery_key"));
    const label = readText(data.get("label"));
    if (!recoveryKeyText) {
      showStatus(say("wallet.paste_a_wallet_recovery_key"), "error");
      return;
    }
    let recoveryKey;
    try {
      recoveryKey = JSON.parse(recoveryKeyText);
    } catch {
      showStatus(say("wallet.recovery_key_must_be_valid_json"), "error");
      return;
    }
    if (!recoveryKey || recoveryKey.schema !== "elastos.wallet.recovery-key/v1") {
      showStatus(say("wallet.this_is_not_a_valid_wallet_recovery_key"), "error");
      return;
    }
    const submit = flowHost().querySelector(
      ".wallet-modal-actions .wallet-button:not(.wallet-button-secondary)",
    );
    if (submit?.disabled) return; // Enter in the form while Home still answers.
    setBusy(submit, true);
    const sheet = currentSheet();
    try {
      const intent = {
        recovery_key: recoveryKey,
        label: label || null,
      };
      const stepUpToken = await requestPasskeyStepUp(
        "wallet.recovery-key.import",
        intent,
      );
      if (!sheet.live()) {
        showStatus(say("wallet.nothing_was_imported"), "muted");
        return;
      }
      await fetchJson("/api/apps/wallet/wallet/accounts/import-recovery-key", {
        method: "POST",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({
          step_up_token: stepUpToken,
          ...intent,
        }),
      });
      askForNewRecoveryKit(false);
      showStatus(
        say("wallet.wallet_recovery_key_imported_save_a_new"),
        "success",
      );
      notifyHomeSummaryChanged();
      await refreshWalletState();
    } catch (error) {
      showStatus(String(error.message || error), "error");
    } finally {
      setBusy(submit, false);
    }
  }

  return {
    onCreateManagedWallet,
    openCreateAccountFlow,
    openImportRecoveryKeyFlow,
  };
}
