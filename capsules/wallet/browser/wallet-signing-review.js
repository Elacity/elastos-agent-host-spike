import { chainLabel, readText } from "./wallet-format.js?v=wallet-20261225a";
import { textNode } from "./wallet-render.js?v=wallet-20261225a";
import { coinAmount, coinOf, exactAmount, feeName } from "./transaction-text.js?v=transaction-text-1";

// Characters that show nothing, look like a plain space, or turn the reading
// direction. The opening mark is written out too, so no two texts look the same.
const HIDDEN = /[\p{Cc}\p{Cf}\p{Cs}\p{Co}\p{Cn}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}⠀⟦]|(?! )\p{Zs}/gu;

/**
 * The text with nothing hidden: a character that a person could not see is
 * written as ⟦U+202E⟧, and a stretch of empty lines or spaces as its count, so
 * it cannot push the rest out of sight.
 */
export function visibleText(value) {
  return String(value).replace(HIDDEN, character => character === "\n" ? character
    : `⟦U+${character.codePointAt(0).toString(16).toUpperCase().padStart(4, "0")}⟧`)
    .replace(/\n(?: *\n){2,}/g, lines =>
      `\n⟦${lines.split("\n").length - 2} ${lines.includes(" ") ? "lines with only spaces" : "empty lines"}⟧\n`)
    .replace(/ {9,}/g, spaces => `⟦${spaces.length} spaces⟧`);
}

/** A name on one line. */
const visibleName = value => visibleText(value).replace(/\n/g, "⟦new line⟧");

function rows(entries, className = "") {
  const list = document.createElement("dl");
  if (className) list.className = className;
  for (const [label, value] of entries) {
    list.append(textNode("dt", label), textNode("dd", value));
  }
  return list;
}

// Never cut and never in a box that scrolls: Approve stands below its end.
const fullText = text => textNode("div", text, "wallet-signing-text");

const NO_TOKEN = "0x0000000000000000000000000000000000000000";

/**
 * What Marketplace asks to pay for. Home made this instruction itself and
 * compared it with what stands here, so Wallet can say what it does.
 */
function purchase(bought, transaction, chain, fee, request) {
  const { symbol, decimals } = bought.currency || {};
  const known = typeof symbol === "string" && Number.isInteger(decimals);
  const price = bought.pay_token === NO_TOKEN ? coinAmount(BigInt(bought.price), chain)
    : known ? exactAmount(BigInt(bought.price), visibleName(symbol), decimals)
      : `${BigInt(bought.price)} of the smallest unit of ${bought.pay_token}`;
  const what = bought.app ? `One pass for ${visibleName(bought.app)}` : "Access to one item";
  const buys = bought.step === "buy";
  return [
    textNode("h3", buys ? "Purchase" : "Allow a payment"),
    ...(buys ? [] : [textNode("p", "This only allows the payment. Wallet asks you once more before you pay.")]),
    rows([
      [buys ? "You pay" : "You allow", price],
      ["Receiver", bought.seller],
      ["You get", what],
      ["Chain", chainLabel(chain)],
      [feeName(chain), `${coinAmount(fee, chain)} (${BigInt(transaction.gas_limit)} units at ${BigInt(transaction.gas_price)} wei)`],
      ["From", readText(request.address)],
      [buys ? "Through the contract" : "At the contract", transaction.to],
      ["Transaction number", `${BigInt(transaction.nonce)} (counted by Home for this address)`],
    ]),
    textNode("h4", "The instruction"), fullText(transaction.data),
  ];
}

const chainOf = transaction => `eip155:${transaction.chain_id}`;

/** The exact amount that leaves with a payment, with its coin. */
export const paymentAmount = ({ transaction }) => coinAmount(BigInt(transaction.value), chainOf(transaction));

// Base charges a part on top, so only another chain's fee is never more.
const mostFee = chain => feeName(chain) === "Highest fee" ? "Fee, never more than" : feeName(chain);

// Send asks Base for that part. `extra` is null when Base did not say, and
// undefined where nobody asked: then the name of the fee says that it is missing.
const extraName = "Base's extra charge";
const extraUnknown = "Not known. Home could not look it up, so this payment can cost more than the fee above.";

// What a person has to know stands first: who, how much, and the highest fee.
// Everything else follows on the same page and nothing is folded.
function payment(review, request, worth) {
  const transaction = review.transaction;
  const chain = chainOf(transaction);
  const fee = BigInt(transaction.gas_limit) * BigInt(transaction.gas_price);
  if (review.purchase) return purchase(review.purchase, transaction, chain, fee, request);
  const about = units => worth && coinOf(chain) ? worth(coinOf(chain), Number(units) / 1e18) : "";
  // What an instruction does to tokens is not in the amount below it.
  const instruction = transaction.data !== "0x";
  const nodes = instruction ? [
    textNode("h3", "Instruction to a contract"),
    textNode("p", "This tells a contract to do something. It can move your tokens. Wallet cannot explain what it does. Approve only if you trust the site.",
      "wallet-signing-warning"),
  ] : [textNode("h3", "Payment")];
  const amountAbout = about(BigInt(transaction.value));
  const extra = typeof review.extra_fee === "string" ? BigInt(review.extra_fee) : review.extra_fee;
  const whole = typeof extra === "bigint" ? fee + extra : fee;
  const feeAbout = about(whole);
  nodes.push(rows([
    ["To", transaction.to],
    [instruction ? "Sent with it" : "Amount", paymentAmount(review)],
    ...(amountAbout ? [["Worth", amountAbout]] : []),
    [typeof extra === "bigint" ? "Highest fee, with Base's extra charge" : mostFee(chain), `${coinAmount(whole, chain)}${feeAbout ? `, ${feeAbout}` : ""}`],
    ...(extra === null ? [[extraName, extraUnknown]] : []),
  ], "wallet-review-first"), textNode("h4", "All details"), rows([
    ["Chain", chainLabel(chain)],
    [feeName(chain), `${coinAmount(fee, chain)} (${BigInt(transaction.gas_limit)} units at ${BigInt(transaction.gas_price)} wei)`],
    ...(typeof extra === "bigint" ? [[extraName, `${coinAmount(extra, chain)} (twice of what Base asks now, because it changes)`]] : []),
    ["From", readText(request.address)],
    [instruction ? "Transaction number" : "Payment number", `${BigInt(transaction.nonce)} (counted by Home for this address)`],
  ], "wallet-review-rest"));
  if (instruction) nodes.push(textNode("h4", "The instruction"), fullText(transaction.data));
  return nodes;
}

function message(review) {
  const readable = typeof review.text === "string";
  const text = visibleText(readable ? review.text : review.hex);
  const nodes = [textNode("h3", "Message"), fullText(text)];
  if (!readable) nodes.push(textNode("p", /^0x$/i.test(review.hex) ? "This message is empty." : "Wallet cannot read this message.", "wallet-signing-warning"));
  else if (review.from_hex) nodes.push(textNode("p", "The site sent this text as hex."));
  return nodes;
}

function typedRows(fields) {
  return rows(fields.map(field => [
    `${field.path.map(visibleName).join(" › ")} (${visibleName(field.type)})`,
    Array.isArray(field.value) ? "Empty list" : typeof field.value === "object" ? "Empty" : visibleText(field.value) || "Empty text",
  ]));
}

function typedData(review) {
  const box = document.createElement("div");
  box.className = "wallet-signing-text";
  box.append(
    textNode("h4", "The site says it is for"), typedRows(review.domain),
    textNode("h4", `The site calls it: ${visibleName(review.primary_type)}`), typedRows(review.fields),
  );
  const nodes = [textNode("h3", "Data"), box,
    textNode("p", "Signing can allow a contract to move your tokens.", "wallet-signing-warning")];
  if (review.unsigned_fields) {
    nodes.push(textNode("p", "The site also sent details that are not part of what you sign. They are not shown."));
  }
  return nodes;
}

/** Whether what would be signed could take something away and Wallet cannot say what it does. */
export function couldTakeMoney({ review }) {
  if (review?.kind === "payment") return review.transaction?.data !== "0x" && !review.purchase;
  if (review?.kind === "message") return typeof review.text !== "string" && !/^0x$/i.test(review.hex);
  return review?.kind === "typed_data";
}

/** Home refuses an approval without the hash that came with the review. */
export const hasReviewHash = request => /^0x[0-9a-f]{64}$/.test(readText(request.review_hash));

/**
 * What a built-in account would sign, or null when Wallet cannot show all of
 * it. The caller then offers no approval. `worth(coin, amount)` may say what an
 * amount is worth; the exact amounts stand there in any case.
 */
export function signingReview(request, { worth } = {}) {
  const review = request.review;
  if (!review || !hasReviewHash(request)) return null;
  const show = { payment, message, typed_data: typedData }[review.kind];
  if (!show) return null;
  try {
    const section = document.createElement("section");
    section.className = "wallet-request-review";
    section.tabIndex = -1;
    section.append(...show(review, request, worth));
    return section;
  } catch (_) {
    return null;
  }
}
