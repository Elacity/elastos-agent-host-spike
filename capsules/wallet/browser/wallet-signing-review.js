import { chainLabel, readText } from "./wallet-format.js?v=wallet-20260523a";
import { textNode } from "./wallet-render.js?v=wallet-20260523a";

const COINS = Object.freeze({ "eip155:20": "ELA", "eip155:8453": "ETH" });

// Characters that show nothing, look like a plain space, or turn the reading
// direction: controls, format and unassigned characters, and the few letters
// and marks that are drawn empty. The opening mark itself is written out too,
// so two different texts never look the same.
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

function exactAmount(units, coin) {
  if (!coin) return `${units} of the smallest unit`;
  const digits = units.toString().padStart(19, "0");
  const part = digits.slice(-18).replace(/0+$/, "");
  return `${digits.slice(0, -18)}${part ? `.${part}` : ""} ${coin}`;
}

function rows(entries) {
  const list = document.createElement("dl");
  for (const [label, value] of entries) {
    list.append(textNode("dt", label), textNode("dd", value));
  }
  return list;
}

// Never cut and never in a box that scrolls: Approve stands below its end.
const fullText = text => textNode("div", text, "wallet-signing-text");

function payment(review, request) {
  const transaction = review.transaction;
  const chain = `eip155:${transaction.chain_id}`;
  const coin = COINS[chain];
  const fee = BigInt(transaction.gas_limit) * BigInt(transaction.gas_price);
  // What an instruction does to tokens is not in the amount below it.
  const instruction = transaction.data !== "0x";
  const nodes = instruction ? [
    textNode("h3", "Instruction to a contract"),
    textNode("p", "This tells a contract to do something. It can move your tokens. Wallet cannot explain what it does. Approve only if you trust the site.",
      "wallet-signing-warning"),
  ] : [textNode("h3", "Payment")];
  nodes.push(rows([
    ["To", transaction.to],
    [instruction ? "Sent with it" : "Amount", exactAmount(BigInt(transaction.value), coin)],
    ["Chain", chainLabel(chain)],
    ["Highest fee", `${exactAmount(fee, coin)} (${BigInt(transaction.gas_limit)} units at ${BigInt(transaction.gas_price)} wei)`],
    ["From", readText(request.address)],
    [instruction ? "Transaction number" : "Payment number", `${BigInt(transaction.nonce)} (counted by Home for this address)`],
  ]));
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

/** Home refuses an approval without the hash that came with the review. */
export const hasReviewHash = request => /^0x[0-9a-f]{64}$/.test(readText(request.review_hash));

/**
 * What a built-in account would sign, or null when Wallet cannot show all of
 * it. The caller then offers no approval.
 */
export function signingReview(request) {
  const review = request.review;
  if (!review || !hasReviewHash(request)) return null;
  const show = { payment, message, typed_data: typedData }[review.kind];
  if (!show) return null;
  try {
    const section = document.createElement("section");
    section.className = "wallet-request-review";
    section.append(...show(review, request));
    return section;
  } catch (_) {
    return null;
  }
}
