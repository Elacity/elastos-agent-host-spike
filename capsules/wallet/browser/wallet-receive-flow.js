import { BITCOIN_STAYS, EVM_COINS, servesAllEvmChains } from "./wallet-format.js?v=wallet-20261225a";

export function createWalletReceiveFlow({
  buildViewAccounts,
  closeModal,
  copyButton,
  fetchJson,
  flowRow,
  modalButton,
  openFlowModal,
  openInfoModal,
  selectedOrDefaultAccount,
  shellHeaders,
  textNode,
}) {
  // One request per address: every sheet waits for the same answer.
  const accountQrs = new Map();

  function qrForAccount(account) {
    if (!accountQrs.has(account.address)) {
      accountQrs.set(account.address, fetchJson("/api/wallet/qr", {
        method: "POST",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ address: account.address }),
      }).then((qr) => qr.svg || "", () => ""));
    }
    return accountQrs.get(account.address);
  }

  function selectedOrAllAccounts() {
    const accounts = buildViewAccounts();
    const selected = selectedOrDefaultAccount(accounts);
    return selected ? [selected] : accounts;
  }

  function openReceiveFlow() {
    const accounts = selectedOrAllAccounts();
    if (accounts.length === 0) {
      openInfoModal("Receive", "Create an account before receiving funds.");
      return;
    }
    if (accounts.length === 1) {
      renderReceiveAddress(accounts[0]);
      return;
    }
    openFlowModal(
      "Receive",
      "Choose an account",
      accounts.map((account) =>
        flowRow(account.name, account.network, () => renderReceiveAddress(account)),
      ),
    );
  }

  async function renderReceiveAddress(account) {
    // The sheet is complete from the start and only the code is filled in, so
    // Done stays where it is and a sheet that was closed stays closed.
    const qrBox = document.createElement("div");
    qrBox.className = "wallet-qr";
    qrBox.append(textNode("p", "Preparing QR.", "wallet-state"));
    const address = textNode("div", account.address, "wallet-qr-address");
    const warningText = servesAllEvmChains(account)
      ? `${EVM_COINS} Always choose the correct chain in the sending wallet.`
      : account.proof_type === "siwe_erc1271"
      ? `This is a contract wallet. It exists only on ${account.network}. Coins sent to this address on another chain may be lost.`
      : `Send only ${account.network} assets to this address. Other assets may be lost.`;
    const warning = textNode(
      "p",
      warningText,
      "wallet-flow-hint",
    );
    // Another wallet's address can send with that wallet.
    if (account.proof_type === "managed_btc_p2wpkh") warning.textContent += ` ${BITCOIN_STAYS}`;
    const copy = copyButton(account.address);
    openFlowModal("Receive", account.name, [qrBox, address, copy, warning], [
      modalButton("Done", closeModal),
    ]);
    try {
      qrBox.innerHTML = await qrForAccount(account);
    } catch (error) {
      openInfoModal("Receive", String(error.message || error));
    }
  }

  return {
    openReceiveFlow,
    renderReceiveAddress,
  };
}
