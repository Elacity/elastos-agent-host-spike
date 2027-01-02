import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const read = name => readFileSync(new URL(`../website/elastos/${name}`, import.meta.url), "utf8");
const html = read("index.html");
const script = read("site.js");
const downloads = { schema: "elastos.home-downloads/v1", files: { mac: { name: "elastos-home-3.1.0-mac.dmg" } } };

function visit(navigator, files) {
  const elements = {};
  const part = () => ({
    classList: { add() {} },
    addEventListener(type, act) { this[type] = act; },
    append(child) { this.firstChild = child; },
    setAttribute() {},
    replaceChildren(...parts) { this.textContent = parts.filter(p => typeof p === "string").join(""); },
  });
  for (const [tag, id, text] of html.matchAll(/<[^>]*\bid="([^"]+)"[^>]*>([^<]*)/g)) {
    elements[id] = { ...part(), hidden: /\bhidden\b/.test(tag), className: tag.match(/class="([^"]*)"/)?.[1], textContent: text.trim() };
  }
  const document = {
    querySelector: id => elements[id.slice(1)], createElement: part, createElementNS: part,
    createRange: () => ({ selectNodeContents(node) { elements.selected = node; } }), head: part(),
  };
  const window = { getSelection: () => ({ removeAllRanges() {}, addRange() {} }) };
  const location = { href: "https://home.example/start/?source=phone#install" };
  const offer = vm.runInNewContext(script + "\noffer", { document, window, navigator, location, URL, setTimeout() {} });
  if (files) offer(files);
  return elements;
}

test("a phone can send the page even before the download list arrives", () => {
  const page = visit({ platform: "iPhone" });
  assert.equal(page["get-first"].textContent, "Send the link to my computer");
  assert.equal(new URL(page["get-first"].href).searchParams.get("body"), "https://home.example/start/");
  assert.equal(page["hero-tagline-phone"].hidden, false);
});

test("a phone gets the handoff instructions and a Mac gets the install steps", () => {
  const phone = visit({ platform: "MacIntel", maxTouchPoints: 5 }, downloads);
  assert.equal(phone["get-steps"].hidden, true);
  assert.equal(phone["hero-tagline-phone"].hidden, false);
  assert.equal(visit({ platform: "MacIntel" }, downloads)["get-steps"].hidden, false);
});

test("a phone can still send the address if sharing fails", async () => {
  const page = visit({ platform: "Android", share: async () => { throw new Error(); } }, downloads);
  const note = page["get-note"];
  await page["get-first"].click({ preventDefault() {} });
  assert.equal(note.hidden, false);
  assert.match(note.textContent, /https:\/\/home\.example\/start\/$/);
});

test("when Copy only selects the command, the next step is visible", async () => {
  const page = visit({ platform: "Linux" });
  await page["copy-install"].click();
  assert.equal(page.selected, page["install-command"]);
  assert.match(page["copy-status"].textContent, /Copy command/);
  assert.doesNotMatch(page["copy-status"].className, /sr-only/);
});
