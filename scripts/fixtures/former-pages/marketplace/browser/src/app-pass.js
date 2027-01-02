// The pass of a paid app: what it costs, and buying it. Home asks the chain and
// Wallet, records the purchase before it asks for money, and goes on with that
// one record however often a person presses. This file only says in words what
// Home answered.
import "../words.js";
import { installRefusal } from "./found-apps.js";
import { DECLINED_COPY, uint256Decimal } from "./listing.js";

const LIST = "/api/apps/marketplace/capsules";
const COIN = "0x0000000000000000000000000000000000000000";
const PRICE = /^0x(?:0|[1-9a-f][0-9a-f]{0,63})$/;

/** The price as a person writes it, exact: "0.01 ETH". */
export function priceText(offer) {
  const digits = uint256Decimal(offer?.price);
  const { symbol, decimals } = offer?.currency || {};
  if (typeof symbol !== "string" || !Number.isInteger(decimals)) {
    return say("marketplace.digits_of_the_smallest_unit_of_pay_token", { digits, pay_token: offer?.pay_token || say("marketplace.an_unknown_currency") });
  }
  const padded = digits.padStart(decimals + 1, "0");
  const whole = padded.slice(0, padded.length - decimals);
  const part = padded.slice(padded.length - decimals).replace(/0+$/, "");
  return `${whole}${part ? `.${part}` : ""} ${symbol}`;
}

/** An address as people compare it. The whole one stands in the title. */
export const shortKey = (address) => {
  const text = String(address || "");
  return text.length > 14 ? `${text.slice(0, 8)}…${text.slice(-6)}` : text;
};

const REFUSALS = {
  paid_apps_off: say("marketplace.paid_apps_are_off_in_this_home_so_it_neither"),
  pass_unsupported: say("marketplace.this_home_has_no_settings_for_the_chain_that"),
  pass_unchecked: say("marketplace.home_got_no_answer_from_the_chain_or_from"),
  pass_not_sold: say("marketplace.nobody_sells_the_pass_for_this_app_right_now"),
  pass_other_currency: say("marketplace.the_pass_is_sold_only_in_a_currency_that_this"),
  not_enough_money: say("marketplace.your_wallet_has_less_than_the_price_and_the"),
  bought_before: say("marketplace.you_bought_this_pass_before_and_none_of_your"),
  already_owned: say("marketplace.you_got_this_item_in_marketplace_before_home"),
  chain_refused: say("marketplace.the_chain_refused_this_purchase_the_price_was"),
  purchase_ended: say("marketplace.this_purchase_has_ended_look_in_your_wallet"),
  own_offer: say("marketplace.you_are_the_one_who_sells_this_pass_so_you"),
  attempt_in_progress: say("marketplace.you_already_started_to_buy_this_pass_at"),
  declined: DECLINED_COPY,
  approval_rejected: DECLINED_COPY,
  approval_expired: say("marketplace.this_request_expired_before_you_answered_it"),
  no_wallet: say("marketplace.you_need_a_wallet_to_buy_this_pass_make_one"),
  not_owner: say("marketplace.only_the_owner_of_this_home_can_buy_an_app"),
  no_publisher: say("marketplace.the_publisher_was_not_approved"),
  unavailable: say("marketplace.the_purchase_did_not_finish"),
};
// These say themselves what happened to the money, or are no answer to a press.
const COMPLETE = new Set(["paid_apps_off", "chain_refused", "purchase_ended", "bought_before", "already_owned", "maybe_sent",
  "pass_unsupported", "pass_not_sold", "pass_other_currency"]);

/** Why there is no pass, and what happened to the money. `pressed` is the offer that the person pressed Buy on. */
export function refusalText(answer, pressed = null) {
  const code = String(answer?.code || "");
  if (["maybe_sent", "copy_refused"].includes(code)) return String(answer.message || REFUSALS.unavailable);
  let why = (code === "not_owner" && answer.message) || REFUSALS[code] || REFUSALS.unavailable;
  if (code === "terms_changed") why = answer.current ? say("marketplace.the_price_changed_look_at_the_new_price") : say("marketplace.this_offer_has_ended");
  if (code === "app_refused") why = installRefusal(answer.install);
  if (!pressed || COMPLETE.has(code)) return why;
  if (answer?.started) return say("marketplace.why_your_purchase_is_kept_home_starts_no", { why });
  // To allow a token has a fee of its own, so there "nothing" may not be true.
  return `${why} ${pressed.pay_token === COIN ? say("marketplace.nothing_was_paid") : say("marketplace.the_price_was_not_paid")}`;
}

/** Another wallet got a request, to allow the payment or to pay, and nobody knows whether it sent it. Wallet says the same. */
export const NOBODY_KNOWS = say("marketplace.nobody_knows");
const WAITING = {
  allowance_approval: say("marketplace.wallet_waits_for_your_answer_first_you_allow"),
  purchase_approval: say("marketplace.wallet_waits_for_your_answer_it_shows_the"),
  external_wallet_result: NOBODY_KNOWS,
  chain_settlement: say("marketplace.home_handed_your_request_to_the_chain_and_the"),
  access_evidence: say("marketplace.payment_confirmed_checking_pass_page"),
};
const NO_ANSWER = new Set(["unavailable", "pass_unchecked"]);

/** Whether a press on Buy has its last answer. A purchase that Home has kept goes on when the chain is silent for a while. */
export function isOver(answer) {
  if (answer?.state === "unknown") return false;
  return answer?.state === "held" || (answer?.state === "refused" && !(answer.started && NO_ANSWER.has(answer.code)));
}

/** The same answers for an app with numbered copies. A register keeps those, without a chain and without Wallet. */
const COPY = {
  held: say("marketplace.you_have_a_copy_of_this_app"),
  look: say("marketplace.home_looks_up_the_price"),
  wait: say("marketplace.home_enters_your_copy"),
  pass_not_sold: say("marketplace.every_copy_of_this_app_has_an_owner_under"),
  pass_unchecked: say("marketplace.home_cannot_read_the_register_of_copies_right"),
};

const ASKS_WALLET = new Set(["allowance_approval", "purchase_approval"]);

/** What a person gets for the price. */
export function whatYouGet(app) {
  if (app.numbered) {
    return [
      say("marketplace.one_numbered_copy_of_name_you_find_it_under", { name: app.name }),
      say("marketplace.it_stays_yours_when_you_remove_the_app_and"),
      say("marketplace.you_pay_with_test_coins_they_are_for_trying"),
    ];
  }
  return [
    say("marketplace.one_pass_for_name_the_app_opens_for_whoever", { name: app.name }),
    say("marketplace.the_pass_is_in_the_wallet_that_pays_it_stays"),
    say("marketplace.you_pay_the_price_and_the_fee_of_the_chain"),
  ];
}

/**
 * What the details of a paid app say now. `pass` is Home's answer to
 * readPass(), or null before it came. `press` is what became of the last press
 * on Buy: { offer, answer }, with the answer null while Home works. `numbered`:
 * the app has numbered copies. The button "switch" turns paid apps on in this Home.
 */
export function passView({ pass, press, numbered = false }) {
  const copy = numbered ? COPY : {};
  if (press && !isOver(press.answer)) {
    const stage = press.answer?.stage || "";
    const text = ["refused", "unknown"].includes(press.answer?.state)
      ? say("marketplace.there_is_no_answer_yet_home_asks_again_and")
      : WAITING[stage] || copy.wait || say("marketplace.home_prepares_the_payment");
    return { text, offers: [], button: ASKS_WALLET.has(stage) ? "wallet" : "wait" };
  }
  let said = press ? copy[press.answer.code] || refusalText(press.answer, press.offer) : "";
  if (press?.asked && press.answer?.state === "refused") {
    said = say("marketplace.message_the_request_for_asked_is_still_in_inbox", { message: said, asked: press.asked });
  }
  const view = (text, more = {}) => ({ text: [said, text].filter(Boolean).join(" "), offers: [], button: "", ...more });
  if (!pass) return view(copy.look || say("marketplace.home_asks_the_chain_for_the_price"));
  if (pass.state === "held") return view(copy.held || say("marketplace.you_have_the_pass_for_this_app"), { held: true });
  if (pass.state === "buying" && !pass.mine) return view(REFUSALS.attempt_in_progress);
  if (pass.state === "buying") {
    const currency = pass.offer?.currency;
    const priced = pass.offer?.pay_token === COIN
      || (typeof currency?.symbol === "string" && Number.isInteger(currency.decimals));
    const what = pass.paid
      ? say("marketplace.payment_confirmed_checking_pass")
      : (priced ? say("marketplace.you_started_to_buy_this_pass_for_price_text", { priceText: priceText(pass.offer) }) : say("marketplace.you_started_to_buy_this_pass"));
    // The press on Continue sends the recorded terms, so nothing new starts.
    return view(said ? "" : say("marketplace.what_home_starts_no_second_purchase", { what }), { button: priced ? "continue" : "look", offer: pass.offer });
  }
  if (pass.state === "offered") {
    return view("", { offers: pass.offers.map((offer) => ({ offer, price: priceText(offer),
      seller: say("marketplace.sold_by_seller_on_chain", { seller: shortKey(offer.seller), chain: pass.chain }) })) });
  }
  if (pass.code === "paid_apps_off") return view(refusalText(pass), { button: "switch" });
  // The same reason once is enough.
  return said && pass.code === press.answer.code ? view("") : view(copy[pass.code] || refusalText(pass));
}

async function post(path, { fetch, token, body, signal = AbortSignal.timeout(6e4) }) {
  const response = await fetch(`${LIST}/${path}`, {
    method: "POST",
    headers: { "x-elastos-home-token": token, "content-type": "application/json" },
    body: JSON.stringify(body),
    signal,
  });
  const answer = await response.json().catch(() => ({}));
  // An owner who signed in with a wallet is told to use the passkey.
  if (response.status === 403) return { state: "refused", code: "not_owner", ...(answer.code === "passkey_sign_in" ? { message: answer.message } : {}) };
  return answer && typeof answer === "object" ? answer : {};
}

/** Whether this person holds the pass, buys it, or can buy it. Changes nothing. */
export async function readPass({ fetch, token, app }) {
  const answer = await post("pass", { fetch, token, body: { announcement: app.announcement } });
  if (answer.state === "offered") {
    const offers = Array.isArray(answer.offers) ? answer.offers.filter((offer) => PRICE.test(offer?.price)) : [];
    return offers.length ? { ...answer, offers } : { state: "refused", code: "pass_unchecked" };
  }
  return ["held", "buying", "refused"].includes(answer.state) ? answer : { state: "refused", code: "pass_unchecked" };
}

/** Starts the purchase on exactly these terms, or goes on with the one that Home has. `goOn`: it only goes on. */
export async function buyPass({ fetch, token, app, offer, signal, goOn = false }) {
  const agreed = { seller: offer.seller, price: offer.price, pay_token: offer.pay_token };
  const answer = await post("buy", { fetch, token, signal, body: { announcement: app.announcement, agreed, ...(goOn ? { go_on: true } : {}) } });
  // Home already kept the purchase: a refusal of the owner still says so.
  if (goOn && answer.code === "not_owner") answer.started = true;
  if (answer.code === "publisher_trust_required") return { state: "trust", started: answer.started === true };
  if (["held", "waiting", "refused"].includes(answer.state)) return answer;
  // Home would not take the app, so its pass is not bought. The reason is the one that Install gives.
  if (typeof answer.code === "string") return { state: "refused", code: "app_refused", started: answer.started === true, install: answer };
  // Nobody knows what became of this press. If it ended, asking again buys anew.
  return { state: "unknown" };
}
