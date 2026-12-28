// The pass of a paid app: what it costs, and buying it. Home asks the chain and
// Wallet, records the purchase before it asks for money, and goes on with that
// one record however often a person presses. This file only says in words what
// Home answered.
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
    return `${digits} of the smallest unit of ${offer?.pay_token || "an unknown currency"}`;
  }
  const padded = digits.padStart(decimals + 1, "0");
  const whole = padded.slice(0, padded.length - decimals);
  const part = padded.slice(padded.length - decimals).replace(/0+$/, "");
  return `${whole}${part ? `.${part}` : ""} ${symbol}`;
}

const shortKey = (address) => {
  const text = String(address || "");
  return text.length > 14 ? `${text.slice(0, 8)}…${text.slice(-6)}` : text;
};

const REFUSALS = {
  pass_unsupported: "This Home has no settings for the chain that holds this pass, so it can neither check nor buy it.",
  pass_unchecked: "Home got no answer from the chain or from Wallet about this pass. Try again.",
  pass_not_sold: "Nobody sells the pass for this app right now.",
  pass_other_currency: "The pass is sold only in a currency that this Home does not know, so it cannot show you the price.",
  not_enough_money: "Your wallet has less than the price and the fee.",
  bought_before: "You bought this pass before, and none of your wallets holds it now. Home does not buy it a second time.",
  already_owned: "You got this item in Marketplace before. Home does not buy it a second time.",
  chain_refused: "The chain refused this purchase. The price was not paid. The fee was.",
  own_offer: "You are the one who sells this pass, so you cannot buy it.",
  attempt_in_progress: "You already started to buy this pass, at another price or in another place in Marketplace. Finish that first.",
  declined: DECLINED_COPY,
  approval_rejected: DECLINED_COPY,
  approval_expired: "This request expired before you answered it in your wallet. Try again.",
  no_wallet: "You need a wallet to buy this pass. Make one in Wallet.",
  not_owner: "Only the owner of this Home can buy an app.",
  no_publisher: "The publisher was not approved.",
  unavailable: "The purchase did not finish.",
};
// These say themselves what happened to the money, or are no answer to a press.
const COMPLETE = new Set(["chain_refused", "bought_before", "already_owned", "maybe_sent",
  "pass_unsupported", "pass_not_sold", "pass_other_currency"]);

/** Why there is no pass, and what happened to the money. `pressed` is the offer that the person pressed Buy on. */
export function refusalText(answer, pressed = null) {
  const code = String(answer?.code || "");
  if (code === "maybe_sent") return String(answer.message || REFUSALS.unavailable);
  let why = (code === "not_owner" && answer.message) || REFUSALS[code] || REFUSALS.unavailable;
  if (code === "terms_changed") why = answer.current ? "The price changed. Look at the new price before you buy." : "This offer has ended.";
  if (code === "app_refused") why = installRefusal(answer.install);
  if (!pressed || COMPLETE.has(code)) return why;
  if (answer?.started) return `${why} Your purchase is kept. Home starts no second one.`;
  // To allow a token has a fee of its own, so there "nothing" may not be true.
  return `${why} ${pressed.pay_token === COIN ? "Nothing was paid." : "The price was not paid."}`;
}

/** Another wallet got a request, to allow the payment or to pay, and nobody knows whether it sent it. Wallet says the same. */
export const NOBODY_KNOWS = "Your wallet got a request from Home, and nobody knows how it ended. Look in your wallet. If it was a payment and you pay again before you know, you could pay twice. If it was not sent, say so in Wallet under Activity. Until then this purchase stays open.";
const WAITING = {
  allowance_approval: "Wallet waits for your answer. First you allow the payment, then you pay.",
  purchase_approval: "Wallet waits for your answer. It shows the amount, the receiver and the chain.",
  external_wallet_result: NOBODY_KNOWS,
  chain_settlement: "Home handed your request to the chain, and the chain has not confirmed it yet. You can close this page. Home never pays twice.",
  access_evidence: "Your payment is sent. The chain has not confirmed it yet. You can close this page. Home never pays twice.",
};
const NO_ANSWER = new Set(["unavailable", "pass_unchecked"]);

/** Whether a press on Buy has its last answer. A purchase that Home has kept goes on when the chain is silent for a while. */
export function isOver(answer) {
  if (answer?.state === "unknown") return false;
  return answer?.state === "held" || (answer?.state === "refused" && !(answer.started && NO_ANSWER.has(answer.code)));
}

const ASKS_WALLET = new Set(["allowance_approval", "purchase_approval"]);

/** What a person gets for the price. */
export function whatYouGet(app) {
  return [
    `One pass for ${app.name}. The app opens for whoever holds it.`,
    "The pass is in the wallet that pays. It stays there when you remove the app.",
    "You pay the price, and the fee of the chain. Wallet shows both before you approve.",
  ];
}

/**
 * What the details of a paid app say now. `pass` is Home's answer to
 * readPass(), or null before it came. `press` is what became of the last press
 * on Buy: { offer, answer }, with the answer null while Home works.
 */
export function passView({ pass, press }) {
  if (press && !isOver(press.answer)) {
    const stage = press.answer?.stage || "";
    const text = ["refused", "unknown"].includes(press.answer?.state)
      ? "There is no answer yet. Home asks again, and starts no second purchase."
      : WAITING[stage] || "Home prepares the payment.";
    return { text, offers: [], button: ASKS_WALLET.has(stage) ? "wallet" : "wait" };
  }
  const said = press ? refusalText(press.answer, press.offer) : "";
  const view = (text, more = {}) => ({ text: [said, text].filter(Boolean).join(" "), offers: [], button: "", ...more });
  if (!pass) return view("Home asks the chain for the price.");
  if (pass.state === "held") return view("You have the pass for this app.", { held: true });
  if (pass.state === "buying" && !pass.mine) return view(REFUSALS.attempt_in_progress);
  if (pass.state === "buying") {
    const what = pass.paid
      ? "Your payment is sent. The chain has not confirmed it yet."
      : `You started to buy this pass${pass.offer ? ` for ${priceText(pass.offer)}` : ""}.`;
    // The press on Continue sends the recorded terms, so nothing new starts.
    return view(said ? "" : `${what} Home starts no second purchase.`, { button: pass.offer ? "continue" : "", offer: pass.offer });
  }
  if (pass.state === "offered") {
    return view("", { offers: pass.offers.map((offer) => ({ offer, price: priceText(offer),
      seller: `Sold by ${shortKey(offer.seller)} on ${pass.chain}` })) });
  }
  // The same reason once is enough.
  return said && pass.code === press.answer.code ? view("") : view(refusalText(pass));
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

/** Starts the purchase on exactly these terms, or goes on with the one that Home has. */
export async function buyPass({ fetch, token, app, offer, signal }) {
  const agreed = { seller: offer.seller, price: offer.price, pay_token: offer.pay_token };
  const answer = await post("buy", { fetch, token, signal, body: { announcement: app.announcement, agreed } });
  if (answer.code === "publisher_trust_required") return { state: "trust" };
  if (["held", "waiting", "refused"].includes(answer.state)) return answer;
  // Home would not take the app, so its pass is not bought. The reason is the one that Install gives.
  if (typeof answer.code === "string") return { state: "refused", code: "app_refused", started: answer.started === true, install: answer };
  // Nobody knows what became of this press. If it ended, asking again buys anew.
  return { state: "unknown" };
}
