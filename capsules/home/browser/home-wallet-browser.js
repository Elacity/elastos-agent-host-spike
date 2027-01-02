import "./words.js";

// Home's own page talks to MetaMask and UniSat. No connector window stands
// between them. Home never holds a key of these wallets. What is signed and
// shown stays decided where it is today.

/* words: english */

/** True when this connector is a wallet of this browser. */
export function browserWallet(connector) {
  return connector === "wallet-metamask" || connector === "wallet-unisat";
}

// Home's words for what an extension answered. Anything else is not repeated.
// A request that a wallet has already had is not tried again from this map.
const WALLET_WORDS = new Map([
  [say.english("home.your_wallet_declined_the_request"), () => say("home.your_wallet_said_no_nothing_was_signed")],
  [say.english("home.unlock_unisat_then_select_try_again"), () => say("home.unlock_unisat_then_try_again")],
  [say.english("home.home_could_not_find_a_browser_wallet_in_this"), () => say("home.this_browser_has_no_such_wallet_install_it_or")],
  [say.english("home.unisat_was_not_found_in_this_browser_profile"), () => say("home.this_browser_has_no_unisat_install_it_or_use")],
  [say.english("home.the_selected_browser_wallet_is_not_available"), () => say("home.this_wallet_is_not_there_any_more_try_again")],
  [say.english("home.switch_unisat_to_bitcoin_mainnet"), () => say("home.switch_unisat_to_bitcoin_then_try_again")],
  [say.english("home.your_wallet_declined_to_connect"), () => say("home.your_wallet_declined_to_connect")],
  [say.english("home.this_address_is_already_connected"), () => say("home.this_address_is_already_connected_choose")],
]);

// Words of a connection that can still be tried again. They do not keep a
// request that a wallet has already had.
const CONNECT_WORDS = new Map([
  [say.english("home.wallet_account_changed_before_signing"), () => say("home.your_wallet_uses_another_address_now_choose")],
  [say.english("home.unisat_account_changed_before_signing"), () => say("home.your_wallet_uses_another_address_now_choose")],
  [say.english("home.switch_to_the_connected_account_before"), () => say("home.your_wallet_uses_another_address_now_choose")],
  [say.english("home.switch_to_the_connected_bitcoin_account"), () => say("home.your_wallet_uses_another_address_now_choose")],
  [say.english("home.wallet_did_not_switch_to_the_runtime_selected"), () => say("home.select_this_wallet_address_and_chain_then_try")],
  [say.english("home.select_this_wallet_address_and_chain_then_try"), () => say("home.select_this_wallet_address_and_chain_then_try")],
  [say.english("shared.add_this_chain_in_your_wallet"), () => say("shared.add_this_chain_in_your_wallet")],
  [say.english("home.a_wallet_request_is_already_active"), () => say("home.your_wallet_still_has_an_earlier_request")],
  [say.english("home.connection_cancelled"), () => say("home.you_said_no_nothing_was_changed")],
]);

/** Whether Home knows these words of an extension for a request that can wait. */
export function knownWalletAnswer(text) {
  return WALLET_WORDS.has(text);
}

/** The sentence Home shows for a connection that can be tried again. */
export function connectRetryWords(text) {
  return WALLET_WORDS.get(text)?.()
    ?? CONNECT_WORDS.get(text)?.()
    ?? say("home.your_wallet_could_not_be_connected_try_again");
}
