import "./words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { BITCOIN_STAYS, EVM_COINS, servesAllEvmChains } from "./wallet-format.js?v=wallet-20261225a";

export function createWalletReceiveFlow({
  askForAddress,
  buildViewAccounts,
  closeModal,
  copyButton,
  currentSheet = () => ({ live: () => true }),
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
      }).then((qr) => {
        if (!qr.svg) throw new Error(say("wallet.home_did_not_answer_try_again"));
        return { svg: qr.svg };
      }).catch((error) => {
        // The next look asks anew.
        accountQrs.delete(account.address);
        return { problem: String(error.message || error) };
      }));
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
      openInfoModal(say("wallet.receive_2"), say("wallet.create_an_account_before_receiving_funds"));
      return;
    }
    if (accounts.length === 1) {
      renderReceiveAddress(accounts[0]);
      return;
    }
    openFlowModal(
      say("wallet.receive_2"),
      say("wallet.choose_an_account"),
      accounts.map((account) =>
        flowRow(account.name, account.network, () => renderReceiveAddress(account)),
      ),
    );
  }

  function warningFor(account) {
    const text = servesAllEvmChains(account)
      ? say("wallet.evm_coins_always_choose_the_correct_chain_in", { evm_coins: EVM_COINS })
      : account.proof_type === "siwe_erc1271"
      ? say("wallet.this_is_a_contract_wallet_it_exists_only_on", { network: account.network })
      : say("wallet.send_only_network_assets_to_this_address", { network: account.network });
    // Another wallet's address can send with that wallet.
    return account.proof_type === "managed_btc_p2wpkh" ? `${text} ${BITCOIN_STAYS}` : text;
  }

  async function renderReceiveAddress(account) {
    // The sheet has its size from the start and is only filled in, so Done stays where
    // it is. What stands there comes with the address, from the account as it is then.
    const qrBox = document.createElement("div");
    qrBox.className = "wallet-qr";
    qrBox.append(textNode("p", say("wallet.preparing_qr"), "wallet-state"));
    const place = "0".repeat(account.address.length);
    const address = textNode("div", place, "wallet-qr-address");
    const warning = textNode("p", warningFor(account), "wallet-flow-hint");
    const copy = copyButton(place);
    for (const node of [address, copy, warning]) node.style.visibility = "hidden";
    openFlowModal(say("wallet.receive_2"), account.name, [qrBox, address, copy, warning], [
      modalButton(say("wallet.done"), closeModal),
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
      if (!buildViewAccounts().some((held) => held.group_key === now.group_key)) throw new Error(say("wallet.this_address_is_not_in_wallet_any_more"));
      // Only the picture may be missing. The address and its Copy stay.
      if (qr.problem) qrBox.replaceChildren(textNode("p", qr.problem, "wallet-state"));
      else qrBox.innerHTML = qr.svg;
    } catch (error) {
      if (sheet.live()) openInfoModal(say("wallet.receive_2"), String(error.message || error));
    }
  }

  return {
    openReceiveFlow,
    renderReceiveAddress,
  };
}
