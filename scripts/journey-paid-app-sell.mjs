#!/usr/bin/env node
// Dora and the pass of the app that she makes, in a real browser and with clicks only: she turns paid apps on in her Home,
// writes a price, is told twice why it cannot work yet, says no in Wallet once and yes once, closes Marketplace in between,
// and reads which item her pass is. The chain is one that only the test has. Path 22 of scripts/v3-acceptance runs this
// before Maya buys (journey-paid-app.mjs), and looks on that chain at what Dora's wallet really sent.
import { WAIT, ask, assert, journey } from "./lib/journey.mjs";

import { answer, closeMarket, openSheet, review, start } from "./lib/paid-app-home.mjs";

const [screens, base, about, size] = process.argv.slice(2);
assert(screens && base && about && ["desk", "phone"].includes(size), "usage: journey-paid-app-sell.mjs <folder for pictures> <Home URL> <{name,price,copies,channel}> <desk|phone>");
const { name, price, copies, channel } = JSON.parse(about);

await journey(screens, async ({ person, step }) => {
  const dora = await person("Dora", base, size);
  let sheet, transaction;
  const open = async () => {
    const its = (page) => page.getByRole("dialog", { name: "Paid apps", exact: true });
    const market = await openSheet(dora, its, (page) => page.getByRole("button", { name: "Paid apps", exact: true }));
    sheet = its(market);
    return market;
  };
  const press = () => sheet.getByRole("button", { name: "Put up for sale" }).click(WAIT);
  const says = (words) => sheet.getByText(words).first().waitFor(WAIT);
  // The one request that waits in Wallet, as Dora reads it.
  const request = () => review(dora, sheet, "Put a pass up for sale", `Put the pass of ${name} up for sale`,
    { App: name, "Price of one pass": `${price} ETH`, "Number of passes": copies, Chain: "Base", ...transaction });

  await step("one press turns paid apps on, without a command and without a new start", async () => {
    transaction = { From: await start(dora), "In the channel": channel };
    await open();
    await says("Paid apps are off.");
    assert.equal(await sheet.getByLabel("Name of the app").isVisible(), false, "a Home without paid apps offers to sell one");
    await sheet.getByRole("button", { name: "Turn on paid apps" }).click(WAIT);
    await says("Paid apps are on.");
    await sheet.getByText("Sell the pass of your app").waitFor(WAIT);
  });

  await step("the publisher makes the pass and sets its price in Home", async () => {
    await sheet.getByLabel("Name of the app").fill(name);
    await sheet.getByLabel("Price of one pass").fill(price);
    await sheet.getByLabel("Number of passes").fill(copies);
    await sheet.getByLabel("Channel").fill(channel);
    await press();
    await says("The chain would refuse this, so nothing was sent.");
    await ask("allow", {});
    await press();
    await says("Your wallet has less than the fee of the chain.");
    // What she typed is still there, also after she closed the sheet.
    await sheet.getByRole("button", { name: "Close" }).click(WAIT);
    // Marketplace answers the press a moment later. Until then the sheet still stands there, and nobody opens it again.
    await sheet.waitFor({ state: "hidden", ...WAIT });
    await open();
    assert.equal(await sheet.getByLabel("Price of one pass").inputValue(), price, "the price that she typed is gone");
    await ask("sent", { count: 0 });
    await ask("money", {});
    await press();
    let wallet = await request();
    await dora.look("sell-1-wallet", wallet, { transaction }); // she compares the channel with her own
    await answer(dora, wallet, false);
    await open();
    await says("You declined this in your wallet.");
    assert.equal(await sheet.getByText(`${name}: On sale`).count(), 0, "a pass that she refused stands in the list");
    await ask("sent", { count: 0 });
    await press();
    wallet = await request();
    wallet = await closeMarket(dora);
    await answer(dora, wallet, true, "Put a pass up for sale");
    await open();
    await sheet.getByRole("button", { name: "Continue", exact: true }).click(WAIT);
    await says("The chain has not confirmed the pass yet.");
    await ask("sent", { count: 1 });
    await ask("blocks", {});
    await sheet.getByText(`${name}: On sale`).waitFor({ timeout: 120000 });
    await dora.look("sell-2-on-sale", await dora.window("marketplace", { screen: true }));
    const sold = await sheet.innerText();
    assert(sold.includes(`${price} ETH for one pass. ${copies} passes in all.`), `the list says: ${sold}`);
    await ask("on sale", { text: sold });
    const frame = await ask("preview");
    // Home's renderer draws exactly the frame the starter gave the preview Home.
    const picture = await dora.context.newPage();
    try {
      await picture.goto(base + "/apps/home/home-frame.js");
      await picture.evaluate(async frame => {
        const { paintFrame } = await import("/apps/home/home-frame.js");
        const root = document.createElement("main");
        root.style.cssText = "width:320px;padding:16px;background:white;color:black;font:16px system-ui";
        document.body.replaceChildren(root);
        paintFrame(root, frame);
      }, frame);
      const preview = picture.locator("main");
      await preview.getByText("Thank you. This is what you paid for.").waitFor(WAIT);
      await preview.screenshot({ path: `${screens}/starter-${size}.png` });
    } finally {
      await picture.close();
    }
    assert.equal(await sheet.getByLabel("What to run in the app's folder").inputValue(), "elastos capsule pass");
    await ask("sent", { count: 1 });
  });
});
