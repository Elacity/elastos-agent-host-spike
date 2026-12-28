#!/usr/bin/env node
// Maya and a paid app of somebody she does not know, in a real browser and with clicks only: she makes a wallet, finds the
// app in Marketplace with its price, is told that she needs its pass, buys it in Wallet, and opens the app. On the way she
// has no money, refuses the payment once, and closes Marketplace while she buys. The chain is one that only the test has.
// Path 22 of scripts/v3-acceptance runs this, and counts on that chain what really left her wallet.
import { pressTopPageControl } from "./lib/home-top-page-press.mjs";
import { WAIT, ask, assert, journey } from "./lib/journey.mjs";

const [screens, base, about] = process.argv.slice(2);
assert(screens && base && about, "usage: journey-paid-app.mjs <folder for pictures> <Home URL> <{name,key,seller}>");
const { name, key, seller } = JSON.parse(about);
const NEEDED = "You need the pass for this app.";
const PRICE = "0.01 ETH";

await journey(screens, async ({ person, step }) => {
  const maya = await person("Maya", base, "desk");
  let market, row;
  const detail = () => market.locator("#detail-content");
  const price = () => detail().locator("#found-pass");

  // Marketplace, with the details of the app open.
  const offer = async () => {
    market = await maya.open("marketplace");
    row = market.locator("#found-apps .store-row", { hasText: name });
    await row.waitFor({ timeout: 120000 });
    if (!await detail().isVisible()) await row.locator(".store-row-title").click(WAIT);
    await detail().getByText("What it asks for").waitFor(WAIT);
  };
  // The one request that waits in Wallet, as Maya reads it.
  const request = async () => {
    await price().getByRole("button", { name: "Open Wallet" }).click(WAIT);
    const wallet = await maya.window("wallet");
    const card = wallet.locator(".wallet-request", { has: wallet.getByRole("button", { name: "Approve" }) });
    await card.getByText("Purchase", { exact: true }).waitFor(WAIT);
    assert.equal(await card.count(), 1, "more than one request waits in Wallet");
    return card;
  };

  await step("another person's paid app is in Marketplace, with what it asks", async () => {
    await maya.arrive();
    await maya.signUp();
    await maya.later();
    // Home made her address when she set her passphrase.
    const wallet = await maya.open("wallet");
    await wallet.locator("#wallet-receive:enabled").click(WAIT);
    // Until Home has said that it is still here, zeros hold its place, and nothing can be copied.
    const copy = wallet.locator(".wallet-qr ~ [data-wallet-copy-address]");
    await copy.waitFor({ state: "visible", ...WAIT });
    const address = await copy.getAttribute("data-wallet-copy-address");
    await ask("wallet", { address });
    await maya.close("wallet");
    // This chain is on an address that Home does not know. The owner allows it, as System offers it.
    const system = await maya.system("models");
    await system.locator("#www-open").click(WAIT);
    await system.locator("#www .system-switch").click(WAIT);
    await system.locator("#www select").selectOption("listed");
    await system.locator("#www-hosts").fill("127.0.0.1");
    await system.locator("#www button").click(WAIT);
    await system.getByText("Web access saved.").waitFor(WAIT);
    await maya.close("system");

    await offer();
    const text = await detail().innerText();
    assert(text.includes(key) && text.includes("New publisher"), `the details show: ${text}`);
  });

  await step("its price, its currency and what one gets stand there", async () => {
    await price().getByText(PRICE).waitFor(WAIT);
    const text = await detail().innerText();
    for (const words of [`Sold by ${seller.slice(0, 8)}…${seller.slice(-6)} on Base`, `One pass for ${name}.`]) {
      assert(text.includes(words), `the details do not say "${words}": ${text}`);
    }
    await maya.look("1-offer", market);
  });

  await step("without the pass it is not installed, and Home says why", async () => {
    await detail().getByRole("button", { name: "Install" }).click(WAIT);
    const card = maya.page.locator("#home-publisher-trust-prompt");
    await card.waitFor({ state: "visible", ...WAIT });
    assert((await card.innerText()).includes(key), "Home's card shows another key than Marketplace");
    await pressTopPageControl(card.getByRole("button", { name: "Trust publisher" }), WAIT);
    await market.getByText(NEEDED).first().waitFor(WAIT);
    if (await card.isVisible()) await card.getByRole("button", { name: /Close|Not now|Dismiss|Done/ }).first().click();
    await maya.look("2-no-pass", market);
    await ask("not installed", {});
  });

  await step("without the money, and after a no in Wallet, nothing is paid", async () => {
    await offer();
    const buy = () => price().getByRole("button", { name: `Buy for ${PRICE}` });
    await buy().click(WAIT);
    await price().getByText("Your wallet has less than the price and the fee. Nothing was paid.").waitFor(WAIT);
    await ask("money", {});
    await buy().click(WAIT);
    const card = await request();
    await card.getByRole("button", { name: "Reject" }).click(WAIT);
    // Home brings Marketplace to the front by itself. A press on its icon that comes after that would put it away.
    await (await maya.desktop()).locator('section.window.window-active[data-target="marketplace"]').waitFor(WAIT);
    await offer();
    await price().getByText("You declined this in your wallet. Nothing was paid.").waitFor(WAIT);
    await maya.look("3-refused", market);
    await ask("payments", { sent: 0, confirmed: 0 });
  });

  await step("Buy hands Wallet one request, with the amount, the receiver and the chain", async () => {
    await price().getByRole("button", { name: `Buy for ${PRICE}` }).click(WAIT);
    const card = await request();
    const shown = await card.locator("dl").first().evaluate((list) => Object.fromEntries(
      [...list.querySelectorAll("dt")].map((label) => [label.innerText, label.nextElementSibling.innerText])));
    assert.deepEqual([shown["You pay"], shown.Receiver, shown.Chain, shown["You get"]], [PRICE, seller, "Base", `One pass for ${name}`]);
    assert.match(shown["Highest fee, without Base's extra charge"], /^0\.0001 ETH /);
    const text = await card.innerText();
    assert(text.includes(`Buy the pass of ${name}`), `Wallet does not say what this is for: ${text}`);
    assert.doesNotMatch(text, /\b(Internet|network|Carrier|DID)\b/i);
    await card.scrollIntoViewIfNeeded();
    await maya.page.screenshot({ path: `${screens}/4-wallet-desk.png` });
  });

  await step("a page closed in between and a second press pay nothing more", async () => {
    // She closes Marketplace, and only then says yes in Wallet.
    await maya.close("marketplace");
    const wallet = await maya.window("wallet");
    await wallet.locator(".wallet-request").getByRole("button", { name: "Approve" }).click(WAIT);
    await wallet.getByText("Request signed.").first().waitFor(WAIT);
    await maya.close("wallet");
    await offer();
    await price().getByText(`You started to buy this pass for ${PRICE}. Home starts no second purchase.`).waitFor(WAIT);
    await price().getByRole("button", { name: "Continue" }).click(WAIT);
    await price().getByText("Home handed your request to the chain, and the chain has not confirmed it yet.").waitFor(WAIT);
    await maya.look("5-sent", market);
    await ask("payments", { sent: 1, confirmed: 0 });
    // Again: the payment is out, and nobody knows its end yet.
    await maya.close("marketplace");
    await offer();
    await price().getByText(`You started to buy this pass for ${PRICE}. Home starts no second purchase.`).waitFor(WAIT);
    assert.equal(await price().getByRole("button", { name: /^Buy/ }).count(), 0, "a second purchase is offered");
    await price().getByRole("button", { name: "Continue" }).click(WAIT);
    await price().getByText("You can close this page.").waitFor(WAIT);
    await ask("payments", { sent: 1, confirmed: 0 });
  });

  await step("with the pass it is installed and opens, and the app itself checks the pass", async () => {
    // The next block has the payment. Marketplace sees it by itself, and the app comes.
    await ask("block", {});
    await market.getByText(`You have the pass. ${name} is installed.`).waitFor({ timeout: 120000 });
    await ask("payments", { sent: 1, confirmed: 1 });
    const mine = market.locator(".store-row[data-app^='installed:']").first();
    await mine.getByRole("button", { name: "Open" }).click(WAIT);
    const app = maya.page.locator("#home-v2-frame");
    await app.getByText("paid-content-unlocked").waitFor(WAIT);
    await maya.look("6-open");
    await ask("pass", { held: false });
    await app.getByRole("button", { name: "Check again" }).click(WAIT);
    await app.getByText(/^Locked:/).waitFor(WAIT);
    assert.equal(await app.getByText("paid-content-unlocked").count(), 0, "the app shows what it sells without the pass");
    await ask("pass", { held: true });
    // One press. Home takes it before the app has its next screen, so whoever looks at once sees the old one.
    await app.getByRole("button", { name: "Check again" }).click(WAIT);
    await app.getByText("paid-content-unlocked").waitFor(WAIT);
    const waiting = await maya.open("wallet");
    await waiting.locator("#wallet-receive:enabled").waitFor(WAIT);
    assert.equal(await waiting.locator(".wallet-request").getByRole("button", { name: "Approve" }).count(), 0, "Wallet asks for more money");
    await ask("payments", { sent: 1, confirmed: 1 });
  });
});
