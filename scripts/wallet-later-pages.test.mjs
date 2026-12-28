// Receive and Create address are not part of Wallet's first picture. Each comes
// with its first press, and what comes late leads nobody away.
import assert from "node:assert/strict";
import test from "node:test";
import { runtimeView } from "./lib/wallet-runtime-browser.mjs";

const address = `0x${"1".repeat(40)}`;
const account = { account_id: "managed", chain_namespace: "eip155:20", address, proof_type: "managed_evm", label: "Main" };
const FIRST = { accounts: [account], answer: (path, input) => path === "POST /api/provider/chain/balance"
  ? { body: { status: "ok", data: { balance_hex: input.network === "esc-mainnet" ? "0xde0b6b3a7640000" : "0x0" } } } : path === "POST /api/wallet/qr" ? { body: { svg: "<svg></svg>" } } : undefined };

async function wallet(t, receive, home = {}) {
  const view = await runtimeView(t, "wallet", { ...FIRST, ...home });
  await view.page.context().route("**/wallet-receive-flow.js*", receive);
  await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
  return { ...view, receive: view.frame.getByRole("button", { name: "Receive" }).first(), send: view.frame.getByRole("button", { name: "↗ Send", exact: true }),
    shown: view.frame.getByRole("heading", { name: "Receive", exact: true }) };
}

test("Receive that comes late does not take the place of Send, and the next press opens it", async t => {
  let asked, release;
  const came = new Promise(done => { asked = done; }), held = new Promise(done => { release = done; });
  const view = await wallet(t, async route => { asked(); await held; await route.fallback(); });
  await view.receive.click();
  await came;
  await view.send.click();
  const amount = view.frame.getByLabel("Amount");
  await amount.fill("0.5");
  const loaded = view.page.waitForResponse(answer => answer.url().includes("wallet-receive-flow.js"));
  release();
  await (await loaded).finished();
  await view.page.evaluate(() => new Promise(done => setTimeout(done, 300)));
  assert.equal(await amount.inputValue(), "0.5", "what was typed stays");
  assert.equal(await view.shown.count(), 0);
  await view.frame.getByRole("button", { name: "Cancel", exact: true }).click();
  await view.receive.click();
  await view.shown.waitFor();
});

test("Receive that comes after Send was opened and closed again stays away", async t => {
  let release;
  const held = new Promise(done => { release = done; });
  const view = await wallet(t, async route => { await held; await route.fallback(); });
  const asked = view.page.waitForRequest(request => request.url().includes("wallet-receive-flow.js"));
  await view.receive.click();
  await asked;
  await view.send.click();
  await view.frame.getByRole("button", { name: "Cancel", exact: true }).click();
  const loaded = view.page.waitForResponse(answer => answer.url().includes("wallet-receive-flow.js"));
  release();
  await (await loaded).finished();
  await view.page.evaluate(() => new Promise(done => setTimeout(done, 300)));
  assert.equal(await view.shown.count(), 0);
  // Whoever still wants it presses again.
  await view.receive.click();
  await view.shown.waitFor();
});

test("Receive that comes after another account was chosen shows no address, and the next press shows the new one", async t => {
  const other = { ...account, account_id: "second", address: `0x${"2".repeat(40)}`, label: "Second" };
  // The first account is chosen, or it is the one that Wallet takes by itself.
  for (const chosen of [true, false]) {
    let release;
    const held = new Promise(done => { release = done; });
    const view = await wallet(t, async route => { await held; await route.fallback(); }, { accounts: [account, other] });
    const card = id => view.frame.locator(`#wallet-accounts [data-wallet-account-detail="${id}"] .wallet-account-name, #wallet-accounts [data-wallet-account-detail="${id}"]`).first();
    if (chosen) await card("managed").click();
    const asked = view.page.waitForRequest(request => request.url().includes("wallet-receive-flow.js"));
    await view.receive.click();
    await asked;
    await card("second").click();
    const loaded = view.page.waitForResponse(answer => answer.url().includes("wallet-receive-flow.js"));
    release();
    await (await loaded).finished();
    await view.page.evaluate(() => new Promise(done => setTimeout(done, 300)));
    assert.equal(await view.shown.count(), 0, `chosen ${chosen}`);
    await view.receive.click();
    await view.shown.waitFor();
    // The address comes with Home's answer.
    await view.frame.locator(".wallet-qr-address").filter({ hasText: other.address }).waitFor({ state: "attached" });
    assert.equal(await view.frame.locator(".wallet-qr-address").textContent(), other.address);
  }
});

test("the menu of an address that another window deleted gives that address to nobody", async t => {
  const other = { ...account, account_id: "second", address: `0x${"2".repeat(40)}`, label: "Second" };
  for (const press of ["Receive", "Copy address"]) {
    let release, accounts = [account, other];
    const held = new Promise(done => { release = done; }), asks = [];
    const view = await wallet(t, async route => { asks.push(route); await held; await route.fallback(); }, { accounts: [account, other],
      answer: (path, input) => path === "GET /api/apps/wallet/wallet/summary" && accounts.length === 1
        ? { body: { wallet_accounts: { accounts, default_accounts: [] }, wallet_approvals: { approval_requests: [] }, approval_methods: {} } } : FIRST.answer(path, input) });
    // The first account stands in the picture, and the menu is of the second.
    await view.frame.locator('#wallet-accounts [data-wallet-account-detail="managed"]').first().click();
    await view.frame.locator('#wallet-accounts [data-wallet-account-menu="second"]').first().click();
    const row = view.frame.getByRole("button", { name: press }).last();
    await row.waitFor();
    if (press === "Receive") await row.click();
    accounts = [account];
    // Home says that something in Wallet changed.
    await view.page.evaluate(() => document.getElementById("app").contentWindow.postMessage({ type: "home:wallet-signin-changed" }, "*"));
    await view.frame.locator('#wallet-accounts [data-wallet-account-menu="second"]').first().waitFor({ state: "detached" });
    release();
    if (press !== "Receive") await row.click();
    await view.frame.getByText("This address is not in Wallet any more.").waitFor();
    assert.equal(await view.frame.locator(".wallet-qr-address").filter({ hasText: other.address }).count(), 0, press);
  }
});

const UNSAID = "Home did not say if this address is still in Wallet, so Wallet does not give it out. Try again.", GONE = "This address is not in Wallet any more.";

test("nobody gets an address before Home has just said that it is still here", { timeout: 120_000 }, async t => {
  const other = { ...account, account_id: "second", address: `0x${"2".repeat(40)}`, label: "Second" };
  // The other window has deleted it, and this page has not heard of that yet.
  for (const [how, answer, said] of [
    ["deleted", { body: { wallet_accounts: { available: true, accounts: [account], default_accounts: [] }, wallet_approvals: { approval_requests: [] } } }, GONE],
    ["unavailable", { body: { wallet_accounts: { available: false }, wallet_approvals: { approval_requests: [] } } }, UNSAID],
    ["empty", { body: {} }, UNSAID],
    ["no answer", "lost", UNSAID],
  ]) for (const press of ["Receive", "Copy address", "the card"]) {
    let asked = false;
    const view = await wallet(t, route => route.fallback(), { accounts: [account, other],
      answer: (path, input) => asked && path === "GET /api/apps/wallet/wallet/summary" ? answer : FIRST.answer(path, input) });
    if (press === "the card") await view.frame.locator('#wallet-accounts [data-wallet-account-detail="second"]').first().click();
    else await view.frame.locator('#wallet-accounts [data-wallet-account-menu="second"]').first().click();
    const button = press === "the card" ? view.frame.locator(`#wallet-account-card-copy [data-wallet-copy-address="${other.address}"]`)
      : view.frame.getByRole("button", { name: press }).last();
    await button.waitFor();
    asked = true;
    await button.click();
    await view.frame.getByText(said).first().waitFor();
    assert.equal(await view.frame.locator(".wallet-qr-address").filter({ hasText: other.address }).count(), 0, `${how}: ${press}`);
    assert.doesNotMatch(await view.page.evaluate(() => JSON.stringify(window.messages)), new RegExp(other.address), `${how}: ${press}`);
  }
});

test("Receive shows an address only with Home's word, keeps its size meanwhile, and a closed sheet stays closed", async t => {
  let hold = null;
  const view = await wallet(t, route => route.fallback(), { answer: async (path, input) => {
    if (hold && path === "GET /api/apps/wallet/wallet/summary") await hold;
    return FIRST.answer(path, input);
  } });
  for (const closes of [false, true]) {
    let release;
    hold = new Promise(done => { release = done; });
    await view.receive.click();
    const done = view.frame.getByRole("button", { name: "Done", exact: true });
    await done.waitFor();
    const text = () => view.frame.locator(".wallet-qr-address").evaluate(node => node.textContent);
    assert.notEqual(await text(), address);
    assert.equal(await view.frame.locator(`.wallet-qr ~ [data-wallet-copy-address="${address}"]`).count(), 0);
    await view.page.evaluate(() => new Promise(done => setTimeout(done, 700)));
    const before = await done.boundingBox();
    if (closes) await done.click();
    release();
    hold = null;
    if (closes) {
      await view.shown.waitFor({ state: "detached" });
      await view.page.evaluate(() => new Promise(done => setTimeout(done, 300)));
      assert.equal(await view.shown.count(), 0);
      continue;
    }
    await view.frame.locator(`.wallet-qr ~ [data-wallet-copy-address="${address}"]`).waitFor();
    assert.equal(await text(), address);
    assert.deepEqual(await done.boundingBox(), before, "Done stays under the finger");
    await done.click();
    await view.shown.waitFor({ state: "detached" });
  }
});

test("two quick presses open Receive once, and a page that did not come is asked for again", async t => {
  let failures = 0;
  const view = await wallet(t, route => failures++ === 0 ? route.abort() : route.fallback());
  await view.receive.click();
  await view.frame.getByText("Home did not answer. Try again.", { exact: true }).waitFor();
  assert.equal(await view.shown.count(), 0);
  await view.receive.dblclick();
  await view.shown.waitFor();
  assert.equal(await view.shown.count(), 1);
  assert.equal(failures, 2, "one page for both presses");
});

const summary = (accounts) => ({ body: { wallet_accounts: { available: true, accounts, default_accounts: [] }, wallet_approvals: { approval_requests: [] }, approval_methods: {} } });
const changed = (view) => view.page.evaluate(() => document.getElementById("app").contentWindow.postMessage({ type: "home:wallet-signin-changed" }, "*"));
const SUMMARY = "GET /api/apps/wallet/wallet/summary", soon = (view) => view.page.evaluate(() => new Promise(done => setTimeout(done, 300)));

test("an answer from before the address was deleted gives it to nobody", { timeout: 180_000 }, async t => {
  const other = { ...account, account_id: "second", address: `0x${"2".repeat(40)}`, label: "Second" };
  for (const press of ["Receive", "Copy address", "the card"]) {
    let look = "", asked, release;
    const came = new Promise(done => { asked = done; }), held = new Promise(done => { release = done; });
    const view = await wallet(t, route => route.fallback(), { accounts: [account, other], answer: async (path, input) => {
      if (path !== SUMMARY || !look) return FIRST.answer(path, input);
      if (look === "deleted") return summary([account]);
      // Home has looked, and its answer is on the way.
      look = "deleted";
      asked();
      await held;
      return summary([account, other]);
    } });
    if (press === "the card") await view.frame.locator('#wallet-accounts [data-wallet-account-detail="second"]').first().click();
    else await view.frame.locator('#wallet-accounts [data-wallet-account-menu="second"]').first().click();
    const button = press === "the card" ? view.frame.locator(`#wallet-account-card-copy [data-wallet-copy-address="${other.address}"]`)
      : view.frame.getByRole("button", { name: press }).last();
    await button.waitFor();
    look = "press";
    await button.click();
    await came;
    // The other window deletes it, and this page hears of that first.
    await changed(view);
    await view.frame.locator('#wallet-accounts [data-wallet-account-menu="second"]').first().waitFor({ state: "detached" });
    release();
    await view.frame.getByText(GONE).first().waitFor();
    assert.equal(await view.frame.locator(".wallet-qr-address").filter({ hasText: other.address }).count(), 0, press);
    assert.doesNotMatch(await view.page.evaluate(() => JSON.stringify(window.messages)), new RegExp(other.address), press);
  }
});

test("Receive names the chains and the name that the account has now, not those of the press", { timeout: 180_000 }, async t => {
  const contract = { address: `0x${"3".repeat(40)}`, proof_type: "siwe_erc1271", connector_id: "wallet-walletconnect", wallet_display_name: "Safe", label: "Ours" };
  const esc = { ...contract, account_id: "esc", chain_namespace: "eip155:20" }, base = { ...contract, account_id: "base", chain_namespace: "eip155:8453" };
  // The other window has removed Base, whichever of the two hears of it first. Then it gave a new name.
  for (const [how, left, name] of [["the list has heard of it", [esc], "Ours"], ["only Home knows", [esc], "Ours"],
    ["the first account was removed", [base], "Ours"], ["the account has a new name", [{ ...esc, label: "Theirs" }, { ...base, label: "Theirs" }], "Theirs"]]) {
    let gone = false;
    const view = await wallet(t, route => route.fallback(), { accounts: [esc, base],
      answer: (path, input) => gone && path === SUMMARY ? summary(left) : FIRST.answer(path, input) });
    await view.frame.locator('#wallet-accounts [data-wallet-account-menu="esc"]').first().click();
    const button = view.frame.getByRole("button", { name: "Receive" }).last();
    await button.waitFor();
    gone = true;
    if (how !== "only Home knows") {
      await changed(view);
      if (left[0] === base) await view.frame.locator('#wallet-accounts [data-wallet-account-menu="base"]').first().waitFor();
      else if (name === "Theirs") await view.frame.locator("#wallet-accounts").getByText("Theirs").first().waitFor();
      else await view.frame.locator("#wallet-account-card-network").filter({ hasText: /^(?!.*Base)/s }).first().waitFor();
    }
    await button.click();
    await view.frame.locator(`.wallet-qr ~ [data-wallet-copy-address="${contract.address}"]`).waitFor();
    const said = await view.frame.locator(".wallet-qr ~ .wallet-flow-hint").innerText();
    const chains = left.length > 1 ? "Elastos Smart Chain and Base" : left[0] === base ? "Base" : "Elastos Smart Chain";
    assert.equal(said, `This is a contract wallet. It exists only on ${chains}. Coins sent to this address on another chain may be lost.`, how);
    const sheet = view.shown.locator("xpath=..");
    assert.match(await sheet.innerText(), new RegExp(name), how);
    if (name === "Theirs") assert.doesNotMatch(await sheet.innerText(), /Ours/);
  }
});

test("the picture of an address that is deleted while it is made does not come", async t => {
  const other = { ...account, account_id: "second", address: `0x${"2".repeat(40)}`, label: "Second" };
  let gone = false, release;
  const held = new Promise(done => { release = done; });
  const view = await wallet(t, route => route.fallback(), { accounts: [account, other], answer: async (path, input) => {
    if (path === "POST /api/wallet/qr") await held;
    return gone && path === SUMMARY ? summary([account]) : FIRST.answer(path, input);
  } });
  await view.frame.locator('#wallet-accounts [data-wallet-account-menu="second"]').first().click();
  await view.frame.getByRole("button", { name: "Receive" }).last().click();
  await view.frame.locator(`.wallet-qr ~ [data-wallet-copy-address="${other.address}"]`).waitFor();
  gone = true;
  await changed(view);
  await view.frame.locator('#wallet-accounts [data-wallet-account-menu="second"]').first().waitFor({ state: "detached" });
  release();
  await view.frame.getByText(GONE).first().waitFor();
  assert.equal(await view.frame.locator(".wallet-qr svg").count(), 0);
});

test("a copy that is refused late says nothing over what the copy pressed after it said", async t => {
  const other = { ...account, account_id: "second", address: `0x${"2".repeat(40)}`, label: "Second" };
  let looks = 0, watched = false, release, asked;
  const held = new Promise(done => { release = done; }), came = new Promise(done => { asked = done; });
  const view = await wallet(t, route => route.fallback(), { accounts: [account, other], answer: async (path, input) => {
    if (path !== SUMMARY || !watched) return FIRST.answer(path, input);
    looks += 1;
    if (looks > 1) return summary([other]);
    asked();
    await held;
    return { body: {} };
  } });
  await view.frame.locator('#wallet-accounts [data-wallet-account-detail="second"]').first().click();
  const copy = (of) => view.frame.locator(`#wallet-account-card-copy [data-wallet-copy-address="${of}"]`);
  await copy(other.address).waitFor();
  watched = true;
  await copy(other.address).click();
  await came;
  await view.frame.locator('#wallet-accounts [data-wallet-account-detail="managed"]').first().click();
  await copy(address).click();
  await view.frame.getByText(GONE).first().waitFor();
  release();
  await soon(view);
  assert.equal(await view.frame.getByText(UNSAID).count(), 0);
  assert.notEqual(await view.frame.getByText(GONE).count(), 0);
});
