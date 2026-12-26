// The pages write letters with normalize("NFC"), Home with letter_forms.rs.
// Both must give the same bytes: a passphrase set on a page opens in the terminal.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";

const source = new URL("../elastos/crates/elastos-server/src/", import.meta.url);
const table = readFileSync(new URL("letter_forms.txt", source), "utf8")
  .split("\n").filter((line) => !line.startsWith("#")).join(" ").trim().split(/\s+/);
const char = (hex) => String.fromCodePoint(typeof hex === "number" ? hex : Number.parseInt(hex, 16));

test("Home's letter table and a page's normalize give the same text", () => {
  const wholes = table.filter((token) => !token.includes(":")).map((token) => char(token.split(/[=!]/)[0]));
  const marks = table.filter((token) => token.includes(":")).flatMap((token) => {
    const [first, last] = token.split(":")[0].split("-").map((hex) => Number.parseInt(hex, 16));
    return Array.from({ length: last - first + 1 }, (_, at) => char(first + at));
  });
  let text = wholes.map((whole) => `${whole}̧̣́`).join("");
  text += marks.map((mark) => `â${mark}̣`).join("");
  for (let at = 0; at < 11172; at += 1) text += char(0x1100 + at % 19) + char(0x1161 + at % 21) + char(0x11a7 + at % 28) + char(0xac00 + at);
  text += wholes.map((whole) => whole.normalize("NFD")).join("");
  assert.equal([...text].length, 60026);
  const proof = readFileSync(new URL("letter_forms.rs", source), "utf8").match(/PROOF: &str = "([0-9a-f]{64})"/)[1];
  assert.equal(createHash("sha256").update(text.normalize("NFC")).digest("hex"), proof);
});

test("the table names every letter with parts up to its Unicode version", () => {
  const known = new Set(table.filter((token) => !token.includes(":")).map((token) => Number.parseInt(token, 16)));
  // Four historic scripts came after Unicode 15: Todhri, Tulu-Tigalari, Gurung Khema, Kirat Rai.
  const later = [[0x105c0, 0x105ff], [0x11380, 0x113ff], [0x16100, 0x1613f], [0x16d40, 0x16d7f]];
  for (let code = 0x80; code <= 0x10ffff; code += 1) {
    if (code >= 0xd800 && code <= 0xdfff || code >= 0xac00 && code <= 0xd7a3) continue;
    if (later.some(([first, last]) => code >= first && code <= last)) continue;
    assert.equal(char(code).normalize("NFD") !== char(code), known.has(code), code.toString(16));
  }
});
