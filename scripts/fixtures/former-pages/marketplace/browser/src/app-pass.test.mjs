import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { spoken } from "../../../../../words.mjs";
import { buyPass, isOver, passView, priceText, readPass, refusalText, whatYouGet } from "./app-pass.js";
import { readFoundApps } from "./found-apps.js";

const COIN = "0x0000000000000000000000000000000000000000";
const TOKEN = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913";
const offer = { seller: "0x4444444444444444444444444444444444444444", price: "0x2386f26fc10000", quantity: "0x1",
  pay_token: COIN, payment_processor: null, currency: { symbol: "ETH", decimals: 18 } };
const inToken = { ...offer, price: "0x4c4b40", pay_token: TOKEN, currency: { symbol: "USDC", decimals: 6 } };
const app = { name: "pro-notes", announcement: { payload: { name: "pro-notes" }, signature: "s" } };
const answers = (status, body, sent = []) => async (url, options) => {
  sent.push({ url, body: JSON.parse(options.body), token: options.headers["x-elastos-home-token"] });
  return { ok: status < 300, status, json: async () => body };
};
// The word "did" is a plain one.
const PLAIN = /_|\bDIDs?\b|[Nn]etwork|[Ii]nternet|[Cc]arrier/;

test("a price is exact and has its currency's name", () => {
  assert.equal(priceText(offer), "0.01 ETH");
  assert.equal(priceText(inToken), "5 USDC");
  assert.equal(priceText({ ...offer, price: "0x1" }), "0.000000000000000001 ETH");
  assert.equal(priceText({ ...offer, price: "0x0" }), "0 ETH");
  assert.equal(priceText({ ...offer, currency: { symbol: "ONE", decimals: 0 }, price: "0xa" }), "10 ONE");
  assert.match(priceText({ ...offer, currency: null }), /^10000000000000000 of the smallest unit of 0x0/);
});

test("the details show each price with its seller and chain, and what a person gets", () => {
  const view = passView({ pass: { state: "offered", chain: "Base", offers: [offer, inToken] } });
  assert.deepEqual(view.offers.map(({ price, seller }) => [price, seller]), [
    ["0.01 ETH", "Sold by 0x444444…444444 on Base"], ["5 USDC", "Sold by 0x444444…444444 on Base"]]);
  assert.equal(view.text, "");
  assert.match(whatYouGet(app)[0], /^One pass for pro-notes\./);
  assert.match(passView({}).text, /asks the chain for the price/);
  assert.equal(passView({ pass: { state: "held" } }).text, "You have the pass for this app.");
});

test("a Home without paid apps offers its switch, and only for that", () => {
  const off = passView({ pass: { state: "refused", code: "paid_apps_off" } });
  assert.equal(off.button, "switch");
  assert.match(off.text, /^Paid apps are off in this Home/);
  assert.doesNotMatch(off.text, PLAIN);
  const pressed = passView({ pass: { state: "refused", code: "paid_apps_off" }, press: { offer, answer: { state: "refused", code: "paid_apps_off" } } });
  assert.equal(pressed.button, "switch");
  assert.notEqual(passView({ pass: { state: "refused", code: "pass_unsupported" } }).button, "switch");
});

test("Buy sends the publisher's offer and exactly the shown terms", async () => {
  const sent = [];
  const waiting = await buyPass({ fetch: answers(200, { state: "waiting", stage: "purchase_approval" }, sent), token: "t", app, offer });
  assert.deepEqual(sent, [{ url: "/api/apps/marketplace/capsules/buy", token: "t",
    body: { announcement: app.announcement, agreed: { seller: offer.seller, price: offer.price, pay_token: COIN } } }]);
  assert.equal(isOver(waiting), false);
  const view = passView({ press: { offer, answer: waiting } });
  assert.match(view.text, /amount, the receiver and the chain/);
  assert.equal(view.button, "wallet");
  // The question again goes on with what Home has recorded, and starts nothing.
  await buyPass({ fetch: answers(200, waiting, sent), token: "t", app, offer, goOn: true });
  assert.deepEqual(sent[1].body, { ...sent[0].body, go_on: true });
  const trust = { code: "publisher_trust_required" };
  assert.deepEqual(await buyPass({ fetch: answers(409, trust), token: "t", app, offer }), { state: "trust", started: false });
  assert.deepEqual(await buyPass({ fetch: answers(409, { ...trust, started: true }), token: "t", app, offer }), { state: "trust", started: true });
});

test("a payment that is out says so, asks nobody for more, and can be left alone", () => {
  for (const [stage, words] of [["access_evidence", /^Your payment is confirmed\. Home is checking for your pass\./],
    // Nobody saw this one yet, so it is not called sent. It can be the allowance, so it is not called a payment.
    ["chain_settlement", /handed your request to the chain, and the chain has not confirmed it yet\./]]) {
    const view = passView({ press: { offer, answer: { state: "waiting", stage } } });
    assert.match(view.text, words);
    assert.match(view.text, /You can close this page\. Home never pays twice\.$/);
    assert.deepEqual([view.button, view.offers], ["wait", []]);
  }
});

test("while nobody knows what became of a payment, Marketplace warns as Wallet does and promises nothing", () => {
  const activity = spoken(readFileSync(new URL("../../../../../../capsules/wallet/browser/wallet-activity.js", import.meta.url), "utf8"));
  const [, got, twice] = /"(Your wallet got a request[^."]*\.) (If it was a payment[^."]*\.)"/.exec(activity);
  const { text } = passView({ press: { offer, answer: { state: "waiting", stage: "external_wallet_result" } } });
  assert.equal(text, `${got} Look in your wallet. ${twice} If it was not sent, say so in Wallet under Activity. Until then this purchase stays open.`);
  // Every other page has the same sentence, and so has Home.
  const page = readFileSync(new URL("../marketplace.js", import.meta.url), "utf8");
  assert.match(page, /buyState\.stage === "external_wallet_result"\) \{\s*return NOBODY_KNOWS;/);
  const home = spoken(readFileSync(new URL("../../../../../../elastos/crates/elastos-server/src/protected_content_runtime/creator_progress.rs", import.meta.url), "utf8"));
  assert.ok(home.includes(`"${text}"`));
  // These can stand for such a payment too: the page has no newer answer.
  for (const view of [{ pass: { state: "buying", mine: true, paid: false, offer } }, { press: { offer, answer: { state: "unknown" } } },
    { press: { offer, answer: { state: "refused", code: "unavailable", started: true } } }]) {
    assert.doesNotMatch(passView(view).text, /never pays/);
  }
  assert.doesNotMatch(refusalText({ code: "not_enough_money", started: true }, offer), /never pays/);
});

test("after a closed page the same purchase goes on, and no second one is offered", () => {
  const pass = { state: "buying", mine: true, paid: false, chain: "Base", offer };
  const view = passView({ pass });
  assert.match(view.text, /You started to buy this pass for 0\.01 ETH\. Home starts no second purchase\./);
  assert.deepEqual([view.button, view.offer, view.offers], ["continue", offer, []]);
  assert.equal(passView({ pass: { ...pass, paid: true } }).text, "Your payment is confirmed. Home is checking for your pass. Home starts no second purchase.");
  assert.equal(passView({ pass: { ...pass, mine: false } }).button, "");
});

test("a pending purchase can reload its currency without a new purchase", () => {
  const pass = { state: "buying", mine: true, paid: false };
  for (const pending of [null, { ...inToken, currency: null }]) {
    const view = passView({ pass: { ...pass, offer: pending } });
    assert.deepEqual([view.button, view.offers], ["look", []]);
  }
  const view = passView({ pass: { ...pass, offer: inToken } });
  assert.deepEqual([view.button, view.offer, view.offers], ["continue", inToken, []]);
  assert.match(view.text, /5 USDC/);
});

test("every unlucky end has a true sentence about the money", () => {
  const said = (answer, pressed = offer) => refusalText({ state: "refused", ...answer }, pressed);
  assert.equal(said({ code: "declined" }), "You declined this in your wallet. Nothing was paid.");
  // The fee for allowing a token can be spent already.
  assert.equal(said({ code: "declined" }, inToken), "You declined this in your wallet. The price was not paid.");
  assert.equal(said({ code: "not_enough_money" }), "Your wallet has less than the price and the fee. Nothing was paid.");
  assert.equal(said({ code: "terms_changed", current: offer }), "The price changed. Look at the new price before you buy. Nothing was paid.");
  assert.match(said({ code: "terms_changed", current: null }), /This offer has ended\. Nothing was paid\./);
  assert.match(said({ code: "no_wallet" }), /Make one in Wallet\. Nothing was paid\./);
  assert.match(said({ code: "bought_before" }), /does not buy it a second time\.$/);
  // It ended in another window, so nobody here knows what became of the money.
  assert.equal(said({ code: "purchase_ended" }), "This purchase has ended. Look in your wallet before you buy again.");
  assert.match(said({ code: "chain_refused" }), /The price was not paid\. The fee was\.$/);
  assert.equal(said({ code: "approval_rejected" }), said({ code: "declined" }));
  assert.equal(said({ code: "approval_expired" }), "This request expired before you answered it in your wallet. Try again. Nothing was paid.");
  // It may have been sent, so nobody says that nothing was paid.
  assert.equal(said({ code: "maybe_sent", message: "Check your wallet." }), "Check your wallet.");
  assert.match(said({ code: "app_refused", install: { code: "install_store_full" } }), /no room for another app\. Remove one first\. Nothing was paid\./);
  assert.equal(said({ code: "unavailable" }), "The purchase did not finish. Nothing was paid.");
  // Home has a record, so nobody can say that nothing was paid.
  const kept = said({ code: "unavailable", started: true });
  assert.match(kept, /Your purchase is kept\. Home starts no second one\./);
  assert.doesNotMatch(kept, /Nothing was paid/);
  for (const code of ["pass_unsupported", "pass_unchecked", "pass_not_sold", "pass_other_currency", "not_enough_money", "bought_before",
    "already_owned", "chain_refused", "own_offer", "attempt_in_progress", "declined", "no_wallet", "not_owner", "no_publisher", "unavailable", "new_one"]) {
    for (const started of [false, true]) assert.doesNotMatch(said({ code, started }), PLAIN, code);
  }
  for (const line of whatYouGet(app)) assert.doesNotMatch(line, PLAIN);
});

test("the last answer to a press stands beside what is so now, once", () => {
  const refused = (code, more = {}) => ({ offer, answer: { state: "refused", code, ...more } });
  const again = passView({ press: refused("declined"), pass: { state: "offered", chain: "Base", offers: [offer] } });
  assert.equal(again.text, "You declined this in your wallet. Nothing was paid.");
  assert.equal(again.offers.length, 1);
  const twice = passView({ press: refused("bought_before"), pass: { state: "refused", code: "bought_before" } });
  assert.equal(twice.text.match(/You bought this pass before/g).length, 1);
  // A silent chain does not end a purchase that Home has kept.
  assert.equal(isOver(refused("unavailable", { started: true }).answer), false);
  assert.equal(isOver(refused("unavailable").answer), true);
  assert.match(passView({ press: refused("unavailable", { started: true }) }).text, /Home asks again, and starts no second purchase/);
  assert.equal(isOver({ state: "held" }), true);
});

test("an answer that this page cannot read is never a price or a pass", async () => {
  const read = (status, body) => readPass({ fetch: answers(status, body), token: "t", app });
  assert.equal((await read(200, { state: "held" })).state, "held");
  assert.equal((await read(200, { state: "offered", chain: "Base", offers: [offer, { price: "1" }, null] })).offers.length, 1);
  for (const body of [{}, null, { state: "offered", offers: [] }, { state: "something" }]) {
    assert.deepEqual(await read(200, body), { state: "refused", code: "pass_unchecked" });
  }
  assert.equal((await buyPass({ fetch: answers(403, {}), token: "t", app, offer })).code, "not_owner");
  const message = "Sign in with your passkey first.";
  const signedIn = await buyPass({ fetch: answers(403, { code: "passkey_sign_in", message }), token: "t", app, offer });
  assert.equal(refusalText(signedIn), message);
  // A question that only goes on with a recorded purchase still says so when
  // Home refuses the owner.
  const kept = await buyPass({ fetch: answers(403, {}), token: "t", app, offer, goOn: true });
  assert.equal(kept.started, true);
  assert.doesNotMatch(refusalText(kept, offer), /Nothing was paid/);
  const keptPasskey = await buyPass({
    fetch: answers(403, { code: "passkey_sign_in", message }),
    token: "t", app, offer, goOn: true,
  });
  assert.equal(keptPasskey.started, true);
  assert.doesNotMatch(refusalText(keptPasskey, offer), /Nothing was paid/);
  assert.equal((await buyPass({ fetch: answers(400, { code: "offer_ended" }), token: "t", app, offer })).code, "app_refused");
  const lost = await buyPass({ fetch: answers(500, {}), token: "t", app, offer });
  assert.equal(isOver(lost), false);
  assert.doesNotMatch(passView({ press: { offer, answer: lost } }).text, /Nothing was paid/);
});

test("a numbered copy is bought with test coins, and its refusal is the register's own sentence", () => {
  const numbered = { ...app, name: "four-seasons", numbered: true };
  const coins = { ...offer, price: "0x5", currency: { symbol: "test coins", decimals: 0 } };
  const [shown] = passView({ pass: { state: "offered", chain: "the test register", offers: [coins] } }).offers;
  assert.deepEqual([shown.price, shown.seller], ["5 test coins", "Sold by 0x444444…444444 on the test register"]);
  const lines = whatYouGet(numbered);
  assert.match(lines[0], /^One numbered copy of four-seasons\. You find it under Your copies\.$/);
  assert.match(lines.join(" "), /not money/);
  for (const line of lines) assert.doesNotMatch(line, PLAIN);
  const refused = { state: "refused", started: false, code: "copy_refused", message: "This costs 5 test coins and you have 3." };
  assert.equal(refusalText(refused, coins), refused.message, "no word about a fee or a wallet");
  assert.equal(isOver(refused), true);
  // No sentence speaks of a pass, a chain or Wallet, whatever Home answers.
  const says = (pass, press) => passView({ pass, press, numbered: true }).text;
  const gone = { state: "refused", started: false, code: "pass_not_sold" };
  const unread = { state: "refused", started: false, code: "pass_unchecked" };
  const all = [says(null), says({ state: "held" }), says(gone), says(unread), says(null, { offer: coins, answer: null }),
    says(gone, { offer: coins, answer: refused }), says(gone, { offer: coins, answer: gone }), says(unread, { offer: coins, answer: unread })];
  assert.equal(all[1], "You have a copy of this app.");
  assert.equal(all[5], `${refused.message} ${all[2]}`);
  assert.equal(all[6], all[2], "the same reason once is enough");
  for (const text of all) {
    assert.match(text, /\.$/);
    assert.doesNotMatch(text, /\bpass\b|chain|wallet|payment/i);
  }
});

test("a Home that stays silent holds up no question about a pass and no list", async (t) => {
  const limits = [];
  t.mock.method(AbortSignal, "timeout", (ms) => { limits.push(ms); return AbortSignal.abort(); });
  const silent = async (_, { signal }) => { signal?.throwIfAborted(); return { ok: true, status: 200, json: async () => ({ state: "held" }) }; };
  for (const ask of [readPass, readFoundApps]) {
    await assert.rejects(ask({ fetch: silent, token: "t", app }), { name: "AbortError" }, ask.name);
  }
  // Buy fetches the whole app first, so the page says how long it waits.
  await assert.rejects(buyPass({ fetch: silent, token: "t", app, offer, signal: AbortSignal.abort() }), { name: "AbortError" });
  assert.deepEqual(limits, [60_000, 60_000]);
});

test("a purchase that finishes during another install gets its turn", async () => {
  const page = readFileSync(new URL("../marketplace.js", import.meta.url), "utf8");
  const install = page.slice(page.indexOf("const PUBLISHER_WAIT_MS"), page.indexOf("async function installOffer("));
  const buy = page.slice(page.indexOf("async function buyFoundPass("), page.indexOf("let shownInstallation"));
  const pending = Promise.withResolvers();
  const started = [];
  const shown = [];
  const scope = {
    state: { foundBusy: "", passPresses: new Map(), passes: new Map() },
    BUY_POLL_BUDGET_MS: 10000, asHome: (args) => args, isOver, hasCopies: () => false,
    buyPass: async () => ({ state: "held" }), newest: () => () => {}, paintPass() {},
    foundApp: (id) => ({ id }), shownFound: "", closeDetail() {}, render() {}, missingServices: () => [],
    installOffer: async ({ id }) => {
      started.push(id);
      if (id === "first") await pending.promise;
      return { done: true, message: id };
    },
    sayInstalled: async (answer, bought) => shown.push(bought + answer.message),
  };
  const [installFound, buyFoundPass] = new Function(...Object.keys(scope),
    `${install}\n${buy}\nreturn [installFound, buyFoundPass];`)(...Object.values(scope));
  const first = installFound("first");
  await new Promise(setImmediate);
  const second = buyFoundPass("second", offer);
  await new Promise(setImmediate);
  assert.deepEqual(started, ["first"]);
  assert.equal(scope.state.passes.get("second").state, "held");
  pending.resolve();
  await Promise.all([first, second]);
  assert.deepEqual(started, ["first", "second"]);
  assert.deepEqual(shown, ["first", "You have the pass. second"]);
});
