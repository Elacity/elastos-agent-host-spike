#!/usr/bin/env node
// Maya buys a pass through the release Marketplace and Wallet. Path 22 checks what she paid.
import { WAIT, ask, assert, journey, until } from "./lib/journey.mjs";

import { answer, closeMarket, front, openSheet, review, start } from "./lib/paid-app-home.mjs";

const [screens, base, about, size] = process.argv.slice(2);
assert(screens && base && about && ["desk", "phone"].includes(size), "usage: journey-paid-app.mjs <folder for pictures> <Home URL> <{name,key,seller,gateway}> <desk|phone>");
const { name, key, seller, gateway } = JSON.parse(about);
const PRICE = "0.01 ETH";
// The words of the starter that `elastos capsule init --paid` writes.
const OPEN = "Thank you. This is what you paid for.";
const LONG = { timeout: 120000 };
const STARTED = `You started to buy this pass for ${PRICE}. Home starts no second purchase.`;

await journey(screens, async ({ person, step }) => {
  const maya = await person("Maya", base, size);
  let market, transaction;
  const sheet = () => market.getByRole("dialog", { name, exact: true });
  const says = (text) => sheet().getByText(text).first().waitFor(LONG);
  const button = (label) => sheet().getByRole("button", { name: label, exact: true });

  // The same, with the sheet of the paid app open.
  const offer = async () => {
    market = await openSheet(maya, (page) => page.getByRole("dialog", { name, exact: true }), (page) =>
      page.getByRole("group", { name: "Published by other people", exact: true })
        .getByRole("option", { name: new RegExp(`^${name}`) }).getByRole("button", { name: "View", includeHidden: true }));
  };
  const request = () => review(maya, sheet(), "Purchase", `Buy the pass of ${name}`,
    { "You pay": PRICE, Chain: "Base", "You get": `One pass for ${name}`, ...transaction });

  await step("another person's paid app is in Marketplace, with what it asks", async () => {
    transaction = { From: await start(maya), Receiver: seller, "Through the contract": gateway };
    await offer();
    const text = await sheet().innerText();
    assert(text.includes(key) && text.includes("New publisher") && text.includes("What it asks for"), `the sheet shows: ${text}`);
  });

  await step("its price, its currency and what one gets stand there", async () => {
    const screenshot = sheet().getByRole("img", { name: /Screenshot 1/ });
    await screenshot.waitFor(LONG);
    await until("the screenshot to load", () => screenshot.evaluate(node => (node.matches("img") ? node : node.querySelector("img"))?.naturalWidth > 0));
    await button("Turn on paid apps").click(LONG);
    await button(`Buy for ${PRICE}`).waitFor(LONG);
    const text = await sheet().innerText();
    for (const words of [`Sold by ${seller.slice(0, 8)}...${seller.slice(-6)} on Base`, `One pass for ${name}.`]) {
      assert(text.includes(words), `the sheet does not say "${words}": ${text}`);
    }
    await maya.look("1-offer", market);
  });

  await step("without the pass it is not installed, and Home says why", async () => {
    assert.equal(await button("Install").count(), 0, "an app without its pass can be installed");
    // Home asks about the publisher before it asks for money.
    await button(`Buy for ${PRICE}`).click(WAIT);
    const card = maya.page.locator("#home-publisher-trust-prompt");
    await card.waitFor({ state: "visible", ...WAIT });
    assert((await card.innerText()).includes(key), "Home's card shows another key than Marketplace");
    await says("Home asks if you trust this publisher. You can pay when you agree.");
    await card.getByRole("button", { name: "Trust publisher" }).click(WAIT);
    await card.getByText("Publisher approved.").waitFor(LONG);
    await card.getByRole("button", { name: "Close" }).click(WAIT);
    await ask("not installed", {});
  });

  await step("without the money, and after a no in Wallet, nothing is paid", async () => {
    await says("Your wallet has less than the price and the fee. Nothing was paid.");
    await maya.look("2-no-money", market);
    await ask("money", {});
    await button(`Buy for ${PRICE}`).click(LONG);
    const card = await request();
    await answer(maya, card, false);
    await offer();
    await says("You declined this in your wallet. Nothing was paid.");
    await maya.look("3-refused", market);
    await ask("payments", { sent: 0, confirmed: 0 });
  });

  await step("Buy hands Wallet one request, with the amount, the receiver and the chain", async () => {
    await button(`Buy for ${PRICE}`).click(LONG);
    const card = await request();
    await maya.look("buy-wallet", card, { transaction });
  });

  await step("a page closed in between and a second press pay nothing more", async () => {
    const wallet = await closeMarket(maya);
    await answer(maya, wallet, true, "Purchase");
    await offer();
    await says(STARTED);
    assert.equal(await sheet().getByRole("button", { name: /^Buy/ }).count(), 0, "a second purchase is offered");
    await button("Continue").click(WAIT);
    await says("Home handed your request to the chain, and the chain has not confirmed it yet.");
    await maya.look("4-sent", market);
    await ask("payments", { sent: 1, confirmed: 0 });
    // Again: the payment is out, and nobody knows its end yet.
    await maya.close("marketplace");
    await offer();
    await says(STARTED);
    await button("Continue").click(WAIT);
    await says("You can close this window.");
    await ask("payments", { sent: 1, confirmed: 0 });
  });

  await step("with the pass it is installed and opens, and the app itself checks the pass", async () => {
    await ask("block", {});
    const question = market.locator(".s-home-sheet").filter({ hasText: `Install “${name}”` });
    await question.waitFor({ state: "visible", ...LONG });
    await question.getByRole("button", { name: "Install", exact: true }).click(WAIT);
    await market.getByText(`${name} is installed.`).waitFor(LONG);
    await ask("payments", { sent: 1, confirmed: 1 });
    const mine = () => market.getByRole("group", { name: "Installed", exact: true })
      .getByRole("option", { name: new RegExp(`^${name.replaceAll("-", "[- ]")}`, "i") }).first();
    await mine().getByRole("button", { name: "Open", includeHidden: true }).click(WAIT);
    const app = (await maya.desktop()).locator(".window-active .desk-screen");
    await app.getByText(OPEN).waitFor(WAIT);
    await maya.look("5-open", await maya.desktop());
    const check = app.getByRole("button", { name: "Check again" });
    await ask("pass", { held: false });
    await check.click(WAIT);
    await app.getByText("This app stays closed until Home finds your pass.").waitFor(WAIT);
    assert.equal(await app.getByText(OPEN).count(), 0);
    await ask("pass", { held: true });
    await check.click(WAIT);
    await app.getByText(OPEN).waitFor(WAIT);
    await ask("payments", { sent: 1, confirmed: 1 });
    // A second request could still be waiting without a second payment.
    const wallet = await front(maya, "wallet");
    await wallet.getByRole("tab", { name: "Activity" }).click(WAIT);
    await wallet.locator('[data-id="activity.rows"]').getByRole("option").first().waitFor(WAIT);
    assert.equal(await wallet.locator('[data-id="activity.unread"]').count(), 0);
    await wallet.getByRole("tab", { name: "Balance" }).click(WAIT);
    await wallet.locator('[data-id="receive"]').waitFor(WAIT);
    assert.equal(await wallet.locator('[data-id="waiting"]').count(), 0);
    assert.equal(await wallet.getByRole("button", { name: "Approve", exact: true }).count(), 0);
  });
});
