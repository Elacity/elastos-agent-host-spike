import "./words.js";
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
      `\n⟦${lines.split("\n").length - 2} ${lines.includes(" ") ? say("wallet.lines_with_only_spaces") : say("wallet.empty_lines")}⟧\n`)
    .replace(/ {9,}/g, spaces => say("wallet.count_spaces", { count: spaces.length }));
}

/** A name on one line. */
const visibleName = value => visibleText(value).replace(/\n/g, say("wallet.new_line"));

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
      : say("wallet.big_int_of_the_smallest_unit_of_pay_token", { bigInt: BigInt(bought.price), pay_token: bought.pay_token });
  const rest = [
    [say("wallet.chain"), chainLabel(chain)],
    [feeName(chain), say("wallet.coin_amount_big_int_units_at_big_int2_wei", { coinAmount: coinAmount(fee, chain), bigInt: BigInt(transaction.gas_limit), bigInt2: BigInt(transaction.gas_price) })],
    [say("wallet.from"), readText(request.address)],
  ];
  const last = [[say("wallet.transaction_number"), say("wallet.big_int_counted_by_home_for_this_address", { bigInt: BigInt(transaction.nonce) })]];
  if (bought.step === "sell") {
    return [
      textNode("h3", say("wallet.put_a_pass_up_for_sale")),
      textNode("p", say("wallet.this_makes_the_passes_and_offers_them_for")),
      rows([
        [say("wallet.app"), visibleName(bought.app)],
        [say("wallet.price_of_one_pass"), price],
        [say("wallet.number_of_passes"), String(BigInt(bought.copies))],
        ...rest,
        [say("wallet.in_the_channel"), bought.channel],
        ...last,
      ]),
      textNode("h4", say("wallet.the_instruction")), fullText(transaction.data),
    ];
  }
  const what = bought.app ? say("wallet.one_pass_for_visible_name", { visibleName: visibleName(bought.app) }) : say("wallet.access_to_one_item");
  const buys = bought.step === "buy";
  return [
    textNode("h3", buys ? say("wallet.purchase") : say("wallet.allow_a_payment")),
    ...(buys ? [] : [textNode("p", say("wallet.this_only_allows_the_payment_wallet_asks_you"))]),
    rows([
      [buys ? say("wallet.you_pay") : say("wallet.you_allow"), price],
      [say("wallet.receiver"), bought.seller],
      [say("wallet.you_get"), what],
      ...rest,
      [buys ? say("wallet.through_the_contract") : say("wallet.at_the_contract"), transaction.to],
      ...last,
    ]),
    textNode("h4", say("wallet.the_instruction")), fullText(transaction.data),
  ];
}

const chainOf = transaction => `eip155:${transaction.chain_id}`;

/** The exact amount that leaves with a payment, with its coin. */
export const paymentAmount = ({ transaction }) => coinAmount(BigInt(transaction.value), chainOf(transaction));

// Base charges a part on top, so only another chain's fee is never more.
const mostFee = chain => feeName(chain) === say("wallet.highest_fee") ? say("wallet.fee_never_more_than") : feeName(chain);

// Send asks Base for that part. `extra` is null when Base did not say, and
// undefined where nobody asked: then the name of the fee says that it is missing.
const extraName = say("wallet.bases_extra_charge");
const extraUnknown = say("wallet.not_known_home_could_not_look_it_up_so_this");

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
    textNode("h3", say("wallet.instruction_to_a_contract")),
    textNode("p", say("wallet.this_tells_a_contract_to_do_something_it_can"),
      "wallet-signing-warning"),
  ] : [textNode("h3", say("wallet.payment"))];
  const amountAbout = about(BigInt(transaction.value));
  const extra = typeof review.extra_fee === "string" ? BigInt(review.extra_fee) : review.extra_fee;
  const whole = typeof extra === "bigint" ? fee + extra : fee;
  const feeAbout = about(whole);
  nodes.push(rows([
    [say("wallet.to"), transaction.to],
    [instruction ? say("wallet.sent_with_it") : say("wallet.amount"), paymentAmount(review)],
    ...(amountAbout ? [[say("wallet.worth"), amountAbout]] : []),
    [typeof extra === "bigint" ? say("wallet.highest_fee_with_bases_extra_charge") : mostFee(chain), `${coinAmount(whole, chain)}${feeAbout ? `, ${feeAbout}` : ""}`],
    ...(extra === null ? [[extraName, extraUnknown]] : []),
  ], "wallet-review-first"), textNode("h4", say("wallet.all_details")), rows([
    [say("wallet.chain"), chainLabel(chain)],
    [feeName(chain), say("wallet.coin_amount_big_int_units_at_big_int2_wei", { coinAmount: coinAmount(fee, chain), bigInt: BigInt(transaction.gas_limit), bigInt2: BigInt(transaction.gas_price) })],
    ...(typeof extra === "bigint" ? [[extraName, say("wallet.coin_amount_twice_of_what_base_asks_now", { coinAmount: coinAmount(extra, chain) })]] : []),
    [say("wallet.from"), readText(request.address)],
    [instruction ? say("wallet.transaction_number") : say("wallet.payment_number"), say("wallet.big_int_counted_by_home_for_this_address", { bigInt: BigInt(transaction.nonce) })],
  ], "wallet-review-rest"));
  if (instruction) nodes.push(textNode("h4", say("wallet.the_instruction")), fullText(transaction.data));
  return nodes;
}

function message(review) {
  const readable = typeof review.text === "string";
  const text = visibleText(readable ? review.text : review.hex);
  const nodes = [textNode("h3", say("wallet.message")), fullText(text)];
  if (!readable) nodes.push(textNode("p", /^0x$/i.test(review.hex) ? say("wallet.this_message_is_empty") : say("wallet.wallet_cannot_read_this_message"), "wallet-signing-warning"));
  else if (review.from_hex) nodes.push(textNode("p", say("wallet.the_site_sent_this_text_as_hex")));
  return nodes;
}

function typedRows(fields) {
  return rows(fields.map(field => [
    `${field.path.map(visibleName).join(" › ")} (${visibleName(field.type)})`,
    Array.isArray(field.value) ? say("wallet.empty_list") : typeof field.value === "object" ? say("wallet.empty") : visibleText(field.value) || say("wallet.empty_text"),
  ]));
}

function typedData(review) {
  const box = document.createElement("div");
  box.className = "wallet-signing-text";
  box.append(
    textNode("h4", say("wallet.the_site_says_it_is_for")), typedRows(review.domain),
    textNode("h4", say("wallet.the_site_calls_it_visible_name", { visibleName: visibleName(review.primary_type) })), typedRows(review.fields),
  );
  const nodes = [textNode("h3", say("wallet.data")), box,
    textNode("p", say("wallet.signing_can_allow_a_contract_to_move_your"), "wallet-signing-warning")];
  if (review.unsigned_fields) {
    nodes.push(textNode("p", say("wallet.the_site_also_sent_details_that_are_not_part")));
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
