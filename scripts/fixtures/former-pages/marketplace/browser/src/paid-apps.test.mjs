// What the sheet "Paid apps" asks of Home, and what it says of each answer.
import assert from "node:assert/strict";
import test from "node:test";
import { spoken } from "../../../../../words.mjs";
import { askedFrom, createPaidApps, mountPaidApps, saleRefusal, saleRow } from "./paid-apps.js";

const USDC = { symbol: "USDC", address: "0x" + "aa".repeat(20), decimals: 6 };
const WORDS = { name: " pro-notes ", price: "4.50", payToken: USDC.address, copies: "100", channel: "0x" + "c7".repeat(20) };
const PASS = { app_name: "pro-notes", state: "asked", price: "0x44aa20", pay_token: USDC.address, currency: USDC,
  copies: 100, channel: WORDS.channel, mine: true };
const ON = { on: true, currencies: [USDC], passes: [], unread: 0 };

/** A Home that gives these answers, and keeps what it was asked. */
function home(answers) {
  const asked = [];
  const fetch = async (path, { method, body }) => {
    const name = path.replace("/api/apps/marketplace/", "");
    asked.push([method, name, body && JSON.parse(body)]);
    let answer = answers[name];
    if (typeof answer === "function") answer = await answer(body && JSON.parse(body));
    else if (Array.isArray(answer)) answer = answer.length > 1 ? answer.shift() : answer[0];
    if (answer === undefined) throw new Error("no answer");
    const { status = 200, ...rest } = answer;
    return { status, ok: status < 300, json: async () => rest };
  };
  let paints = 0;
  const apps = createPaidApps({ fetch, getToken: () => "token", changed: () => { paints += 1; }, pause: async () => {} });
  return { apps, asked, sells: () => asked.filter(([, name]) => name === "passes/sell").map(([, , body]) => body), paints: () => paints };
}

const refused = (code) => ({ status: 409, state: "refused", code });
const waiting = (stage) => ({ state: "waiting", stage });

test("the terms go to Home as they were typed, and only once", async () => {
  const { apps, sells } = home({
    passes: [ON, { ...ON, passes: [PASS] }],
    "passes/sell": [waiting("purchase_approval"), waiting("chain_settlement"), { ...PASS, state: "on_sale" }],
  });
  await apps.look();
  const answer = await apps.sell(WORDS);
  assert.equal(answer.state, "on_sale");
  assert.deepEqual(sells(), [
    { app_name: "pro-notes", terms: { price: "4.50", pay_token: USDC.address, copies: 100, channel: WORDS.channel } },
    { app_name: "pro-notes" }, { app_name: "pro-notes" },
  ]);
  assert.equal(apps.state.press, null);
  assert.equal(apps.state.formText, "");
});

test("a comma is no point, so no price becomes another one", () => {
  assert.equal(askedFrom({ ...WORDS, price: "1,000" }).terms.price, "1,000");
  for (const copies of ["", "0", "1.5", "-1", "ten", "10000000000000"]) assert.equal(askedFrom({ ...WORDS, copies }).terms.copies, 0);
});

test("a number that is none is said without asking Home", async () => {
  const { apps, asked } = home({});
  assert.equal(await apps.sell({ ...WORDS, copies: "ten" }), null);
  assert.match(apps.state.formText, /whole number/);
  assert.equal(asked.length, 0);
});

test("a no in Wallet ends it, and says that nothing is for sale", async () => {
  const { apps, sells } = home({ passes: ON, "passes/sell": [waiting("purchase_approval"), refused("declined"), waiting("x")] });
  assert.equal((await apps.sell(WORDS)).code, "declined");
  assert.equal(sells().length, 2);
  assert.equal(apps.state.formText, `pro-notes: ${saleRefusal({ code: "declined" })}`);
  // It was about those words. With others in the form it goes at once.
  apps.typed();
  assert.equal(apps.state.formText, "");
});

test("without an answer the page asks by name, and does not say that it failed", async () => {
  let calls = 0;
  const { apps, sells } = home({ passes: ON, "passes/sell": () => { calls += 1; } });
  assert.equal(await apps.sell(WORDS), null);
  assert.equal(calls, 3);
  assert.ok(sells().slice(1).every((body) => !("terms" in body)));
  assert.match(apps.state.formText, /What it has begun, it keeps/);
});

test("one press at a time", async () => {
  let release;
  const { apps, sells } = home({ passes: ON, "passes/sell": () => new Promise((done) => { release = done; }) });
  const first = apps.sell(WORDS);
  assert.equal(await apps.sell({ ...WORDS, name: "other" }), null);
  assert.equal(apps.state.press.name, "pro-notes");
  release(refused("not_enough_money"));
  await first;
  assert.equal(sells().length, 1);
});

test("a look that failed keeps what was known, and an older one changes nothing", async () => {
  const later = [];
  const { apps } = home({ passes: () => new Promise((done) => later.push(done)) });
  assert.equal(apps.state.on, null);
  const first = apps.look();
  const second = apps.look();
  later[1]({ ...ON, passes: [PASS] });
  await second;
  later[0]({ on: false, currencies: null, passes: [], unread: 0 });
  await first;
  assert.equal(apps.state.on, true);
  assert.equal(apps.state.passes.length, 1);
  const third = apps.look();
  later[2](undefined);
  await third;
  assert.deepEqual([apps.state.lookFailed, apps.state.on, apps.state.passes.length], [true, true, 1]);
  // A list that Home could not make is not an empty list.
  const fourth = apps.look();
  later[3]({ ...ON, passes: null });
  await fourth;
  assert.equal(apps.state.passes, null);
});

test("Look again refreshes a seller's stock and stays hidden during a look", async (t) => {
  const buttons = [];
  const createElement = (tag) => {
    const element = {
      options: [], classList: { add() {} }, append() {}, setAttribute() {}, replaceChildren() {},
      contains: () => false, querySelector: () => null,
      addEventListener(name, handler) { this[name] = handler; },
    };
    if (tag === "button") buttons.push(element);
    return element;
  };
  t.after(() => { delete globalThis.document; delete globalThis.elastosSheet; });
  globalThis.document = { createElement };
  globalThis.elastosSheet = { fill() {} };
  const answers = [{ ...ON, passes: [{ ...PASS, state: "on_sale" }] }, ON, null, { ...ON, passes: null }];
  const sheet = mountPaidApps({
    dialog: { open: true, append() {} }, getToken: () => "token", access: { read: async () => {}, need: () => null },
    fetch: async () => ({ ok: true, json: async () => answers.shift() }),
  });
  const again = buttons.find((button) => button.textContent === "Look again");
  sheet.open();
  await new Promise(setImmediate);
  assert.equal(again.hidden, false);
  const refreshing = again.click();
  assert.equal(again.hidden, true);
  await refreshing;
  assert.equal(again.hidden, true);
  sheet.open();
  await new Promise(setImmediate);
  assert.equal(again.hidden, false);
  await again.click();
  assert.equal(again.hidden, false);
  assert.equal(answers.length, 0);
});

test("the switch says what Home says, and never what was only pressed", async () => {
  const off = { on: false, currencies: null, passes: [], unread: 0 };
  const works = home({ passes: [off, ON], "paid-apps": { on: true } });
  await works.apps.look();
  assert.equal(await works.apps.turn(true), true);
  assert.deepEqual(works.asked[1], ["POST", "paid-apps", { on: true }]);
  assert.equal(works.apps.state.on, true);
  for (const [answer, said] of [[refused("not_switched"), /all is as it was/], [undefined, /did not answer/], [{ status: 403 }, /Only the owner/],
    [{ status: 403, code: "passkey_sign_in", message: "Sign in with your passkey." }, /Sign in with your passkey/]]) {
    const { apps } = home({ passes: off, "paid-apps": () => answer });
    await apps.look();
    assert.equal(await apps.turn(true), false);
    assert.equal(apps.state.on, false);
    assert.match(apps.state.switchText, said);
  }
});

test("the directory of channels is a help and no gate", async () => {
  const found = { channels: [{ address: WORDS.channel, name: "Notes" }], needs_approval: false, known: true };
  const { apps } = home({ "passes/channels": [found, { channels: [], needs_approval: true, known: false }, { channels: [], known: true }, refused("no_wallet")] });
  const says = [];
  for (let at = 0; at < 4; at += 1) {
    await apps.findChannels();
    says.push(apps.state.channelText);
    // What was found once stays there to choose.
    assert.equal(apps.state.channels[0].name, "Notes");
  }
  assert.equal(says[0], "");
  assert.match(says[1], /Say yes in Inbox/);
  assert.match(says[2], /knows no channel/);
  assert.equal(says[3], saleRefusal({ code: "no_wallet" }));
});

test("a row says how far the pass is, and what comes next", () => {
  const terms = "4.5 USDC for one pass. 100 passes in all.";
  assert.deepEqual([saleRow(PASS).terms, saleRow(PASS).button], [terms, "continue"]);
  assert.equal(saleRow({ ...PASS, mine: false }).button, undefined);
  const wallet = { name: "pro-notes", answer: waiting("purchase_approval") };
  assert.equal(saleRow(PASS, wallet).button, "wallet");
  const sent = saleRow({ ...PASS, state: "sent" }, { name: "pro-notes", answer: waiting("chain_settlement") });
  assert.match(sent.text, /never sends it twice/);
  const sold = saleRow({ ...PASS, state: "on_sale" });
  assert.equal(sold.state, "On sale");
  assert.equal(sold.command, "elastos capsule pass");
  for (const [state, label] of [["sold_out", "Sold out"], ["stock_unknown", "Unknown"]]) {
    const row = saleRow({ ...PASS, state });
    assert.deepEqual([row.state, row.terms, row.command, row.button], [label, terms, sold.command, undefined]);
  }
  assert.match(saleRow({ ...PASS, currency: null }).terms, /^4500000 of the smallest unit of 0xaaaaaa…aaaaaa/);
});

test("the maker reads what the market keeps before the press, and it is what Home asks the chain for", async () => {
  const { readFile } = await import("node:fs/promises");
  const read = (path) => readFile(new URL(path, import.meta.url), "utf8");
  assert.match(spoken(await read("./paid-apps.js")), /You get 95 percent of the price of each pass, and the market keeps 5\./);
  // 950 of 1000 shares, for the maker alone when nobody else is named.
  assert.match(await read("../../../../../../capsules/chain-provider/src/main.rs"), /const PROTECTED_CONTENT_CREATOR_ROYALTY_UNITS: u32 = 950;/);
  const selling = await read("../../../../../../elastos/crates/elastos-server/src/api/gateway_marketplace_sell.rs");
  assert.doesNotMatch(selling, /royalties/);
});

test("no sentence uses a word that people do not know", async () => {
  const source = await (await import("node:fs/promises")).readFile(new URL("./paid-apps.js", import.meta.url), "utf8");
  const sentences = spoken(source).match(/"[^"\n]*"|`[^`]*`/g).filter((text) => / /.test(text));
  assert.ok(sentences.length > 40);
  // The page says these to everybody. The command stands in a field of its own.
  const { BANNED_PUBLIC_COPY } = await import("../../../../../lib/banned-public-copy.mjs");
  assert.deepEqual(sentences.filter((text) => BANNED_PUBLIC_COPY.test(text)), [`"elastos capsule pass"`]);
  for (const word of [/\bInternet\b/i, /\bnetwork\b/i, /\bCarrier\b/i, /\bDID\b/]) {
    assert.deepEqual(sentences.filter((text) => word.test(text)), []);
  }
});

test("finishing a sale only clears a form that still matches all five fields", async () => {
  const { readFile } = await import("node:fs/promises");
  const source = await readFile(new URL("./paid-apps.js", import.meta.url), "utf8");
  const start = source.indexOf('form.addEventListener("submit"');
  const submit = source.slice(start, source.indexOf("\n  paint();", start));
  const fields = { name: {}, price: {}, currency: {}, copies: {}, channel: {} };
  const original = [WORDS.name, WORDS.price, WORDS.payToken, WORDS.copies, WORDS.channel];
  for (const changed of [...Object.keys(fields), null]) {
    Object.values(fields).forEach((field, i) => { field.value = original[i]; });
    let send;
    const form = { addEventListener: (_, handler) => { send = handler; } };
    const sale = Promise.withResolvers();
    const apps = { sell(words) { assert.deepEqual(words, WORDS); return sale.promise; } };
    new Function("form", "apps", "state", ...Object.keys(fields), submit)(form, apps, ON, ...Object.values(fields));
    const done = send({ preventDefault() {} });
    if (changed) fields[changed].value = "new";
    const edited = Object.values(fields).map((field) => field.value);
    sale.resolve({ state: "on_sale" });
    await done;
    assert.deepEqual(Object.values(fields).map((field) => field.value),
      changed ? edited : ["", "", WORDS.payToken, "", WORDS.channel], changed);
  }
});
