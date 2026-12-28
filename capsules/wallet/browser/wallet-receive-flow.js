import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { BITCOIN_STAYS, EVM_COINS, servesAllEvmChains } from "./wallet-format.js?v=wallet-20261225a";

export function createWalletReceiveFlow({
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
}) {
  // One request per address.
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

  function warningFor(account) {
    const text = servesAllEvmChains(account)
      ? `${EVM_COINS} Always choose the correct chain in the sending wallet.`
      : account.proof_type === "siwe_erc1271"
      ? `This is a contract wallet. It exists only on ${account.network}. Coins sent to this address on another chain may be lost.`
      : `Send only ${account.network} assets to this address. Other assets may be lost.`;
    // Another wallet's address can send with that wallet.
    return account.proof_type === "managed_btc_p2wpkh" ? `${text} ${BITCOIN_STAYS}` : text;
  }

  async function renderReceiveAddress(account) {
    // The sheet has its size from the start and is only filled in, so Done stays where
    // it is. What stands there comes with the address, from the account as it is then.
    const qrBox = document.createElement("div");
    qrBox.className = "wallet-qr";
    qrBox.append(textNode("p", "Preparing QR.", "wallet-state"));
    const place = "0".repeat(account.address.length);
    const address = textNode("div", place, "wallet-qr-address");
    const warning = textNode("p", warningFor(account), "wallet-flow-hint");
    const copy = copyButton(place);
    for (const node of [address, copy, warning]) node.style.visibility = "hidden";
    openFlowModal("Receive", account.name, [qrBox, address, copy, warning], [
      modalButton("Done", closeModal),
    ]);
    const sheet = currentSheet();
    qrForAccount(account);
    try {
      const now = await askForAddress(account.address, account.group_key);
      if (!sheet.live()) return;
      qrBox.parentNode.previousElementSibling.lastChild.textContent = elastosSheet.clean(now.name);
      address.textContent = now.address;
      warning.textContent = warningFor(now);
      address.style.visibility = warning.style.visibility = "";
      copy.replaceWith(copyButton(now.address));
      const qr = await qrForAccount(now);
      if (!buildViewAccounts().some((held) => held.group_key === now.group_key)) throw new Error("This address is not in Wallet any more.");
      qrBox.innerHTML = qr;
    } catch (error) {
      if (sheet.live()) openInfoModal("Receive", String(error.message || error));
    }
  }

  return {
    openReceiveFlow,
    renderReceiveAddress,
  };
}
