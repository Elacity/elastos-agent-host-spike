#!/usr/bin/env node
// A person on another Home, in a real browser and with clicks only: Cleo makes her account, finds "Your copies" in
// Marketplace, gets a copy of the little book and puts it up for sale. walk.py runs this, and somebody else buys it.
import { WAIT, assert, journey } from "../../scripts/lib/journey.mjs";

const [screens, base] = process.argv.slice(2);
assert(screens && base, "usage: walk-page.mjs <folder for pictures> <address of the Home>");

await journey(screens, async ({ person, step }) => {
  const cleo = await person("Cleo", base, "desk");
  let market;

  await step("Marketplace has the page of a person's copies", async () => {
    await cleo.arrive();
    await cleo.signUp();
    await cleo.later();
    market = await cleo.open("marketplace");
    await market.locator('[data-destination="copies"]').click(WAIT);
    await market.getByText("You have 100 test coins.").waitFor(WAIT);
    await market.getByText(/2 of 3 copies left\. Made by somebody with the key /).waitFor(WAIT);
  });

  await step("Cleo gets a copy, and it has the next number", async () => {
    await market.getByRole("button", { name: "Buy for 5 test coins" }).click(WAIT);
    await market.getByText("Copy 2 of 3. Yours.").waitFor(WAIT);
    await market.getByText("You have 95 test coins.").waitFor(WAIT);
    await cleo.look("copies-yours", market);
  });

  await step("she sells it to whoever pays", async () => {
    await market.getByRole("button", { name: "View", exact: true }).click(WAIT);
    const sheet = market.locator("#detail-content");
    // She knows nobody on this Home, so a sale is all that is left.
    assert.deepEqual(await sheet.getByLabel("What").locator("option").allInnerTexts(), ["Sell it on"]);
    await sheet.getByLabel("Price in test coins").fill("7");
    // The sheet opens slowly, and the picture shall show it open.
    await market.evaluate(() => Promise.all(document.getAnimations()
      .filter((one) => one.effect.getComputedTiming().endTime !== Infinity).map((one) => one.finished.catch(() => {}))));
    await cleo.look("copies-sell", market);
    await sheet.getByRole("button", { name: "Offer it" }).click(WAIT);
    await market.getByText("Copy 2 of 3. For sale for 7 test coins.").waitFor(WAIT);
  });
});
