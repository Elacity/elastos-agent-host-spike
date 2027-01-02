#!/usr/bin/env node
// The owner of an installed Home uses System in a real browser, at desktop and at phone size: the sealed app that Home
// draws, and Home's own page that it leads to for the careful steps. Every step is a click. Path 30 of
// scripts/v3-acceptance runs this.
import assert from "node:assert/strict";
import { contentOf, inside, isSettings, narrow, openScreen, screensOf } from "./lib/home-place.mjs";
import { inInstalledHome, wait } from "./lib/installed-home-browser.mjs";

await inInstalledHome("system", async ({ page, shell, step, shot }) => {
  // Home's own page for System, for the careful steps, in a window beside the app.
  const ownPage = async () => {
    const holder = shell.locator('section.window[data-target="system"] .window-frame[data-frame="settings"]');
    await holder.waitFor({ state: "visible", ...wait });
    const own = await contentOf(holder, wait);
    assert(isSettings(own));
    return own;
  };
  const windows = shell.locator('.window[data-target="system"]');
  const title = (frame, name) => frame.getByRole("heading", { name, exact: true, level: 1 }).waitFor({ state: "visible", ...wait });
  const section = async (app, name) => {
    await app.getByRole("option", { name: new RegExp(`^${name}`) }).click(wait);
    await title(app, name);
    await app.getByText("One moment…").first().waitFor({ state: "hidden", ...wait });
  };

  step("open System");
  let app;
  // The icon of an app in front would put its window away.
  const openSystem = async () => { app = await openScreen(shell, "system", { wait }); };
  const closeOwnPage = async () => {
    const own = windows.filter({ has: shell.locator('[data-frame="settings"]') });
    for (let tries = 0; await own.count() > 0 && tries < 100; tries += 1) {
      await own.locator("[data-action='close']").click({ timeout: 2000 }).catch(() => {});
      await page.waitForTimeout(100);
    }
    assert.equal(await own.count(), 0, "Home's own page stays open");
  };
  await openSystem();
  await title(app, "Accounts");
  await app.getByText(/^You sign in with/).waitFor({ state: "visible", ...wait });
  await shot("accounts");

  step("choose another theme");
  await section(app, "Appearance");
  for (const theme of ["Light", "Dark"]) {
    await app.getByRole("radio", { name: theme }).click(wait);
    // Nobody tells the desktop. It sees the change of its Home by itself.
    await shell.waitForFunction((theme) => (document.documentElement.dataset.elTheme || "dark") === theme, theme.toLowerCase(), wait);
    await shot(`theme-${theme}`);
  }

  step("share and stop");
  await section(app, "Sharing");
  const model = app.getByRole("switch", { name: "AI model" });
  const is = async (on) => {
    for (let tries = 0; tries < 300; tries += 1) {
      if (await model.isChecked() === on && await model.isEnabled()) return;
      await page.waitForTimeout(200);
    }
    throw new Error(`the AI model is not ${on ? "shared" : "private"}`);
  };
  await is(false);
  await model.click(wait);
  await is(true);
  // While Home saves it the switch cannot be used. A press in that moment changes nothing, and the switch shows so.
  await app.getByText("Your contacts can now ask for: AI model.").first().waitFor({ state: "visible", ...wait });
  await is(true);
  await model.click(wait);
  const question = app.locator("dialog[open]");
  await question.waitFor({ state: "visible", ...wait });
  await shot("question");
  await question.getByRole("button", { name: "Cancel" }).click();
  await question.waitFor({ state: "hidden", ...wait });
  await is(true);
  await model.click(wait);
  await question.locator("button").last().click(wait);
  await is(false);
  console.log("PASS desktop: System changes how Home looks and what is shared");

  // The things below were told apart from the old page of System one by one. Each is pressed here once.
  const shown = async (what, name) => {
    await app.getByText(what).first().waitFor({ state: "visible", ...wait })
      .catch(async (error) => { throw new Error(`${name}: ${await app.locator("body").innerText()}`, { cause: error }); });
  };
  const search = app.getByRole("searchbox", { name: "Search settings" });

  step("look for something");
  await search.fill("wallpaper");
  await title(app, "Appearance");
  await search.fill("write the line down");
  await title(app, "About this Home");
  await app.locator("strong, .s-strong", { hasText: "write the line down" }).first().waitFor({ state: "visible", ...wait });
  await shot("search");
  await search.fill("");
  await app.getByRole("option", { name: /^Accounts/ }).waitFor({ state: "visible", ...wait });
  await app.getByRole("option", { name: /^About this Home/ }).click(wait);
  await page.keyboard.press("ArrowUp");
  await title(app, "Storage");
  await page.keyboard.press("Enter");
  await title(app, "Storage");
  console.log("PASS desktop: the search opens the first place and marks the words");

  step("pull a colour and the shade");
  await section(app, "Appearance");
  const accent = app.getByRole("combobox", { name: "Accent colour" }).or(app.getByRole("button", { name: /Accent colour/ })).first();
  await accent.click(wait);
  await app.getByRole("option", { name: "Your own" }).click(wait);
  const bright = app.getByRole("slider", { name: "How bright, in percent" });
  // While Home saves the choice before, a slider is there and grey. It takes no keyboard then, and nobody can pull it.
  const usable = (slider) => slider.click({ trial: true, ...wait });
  await usable(bright);
  const colour = app.getByRole("textbox", { name: "Your own colour" });
  const before = await colour.inputValue();
  await bright.focus();
  for (let steps = 0; steps < 30; steps += 1) await page.keyboard.press("ArrowLeft");
  const wanted = await bright.inputValue();
  await shell.waitForFunction((old) => {
    const now = getComputedStyle(document.documentElement).getPropertyValue("--el-accent").trim();
    return now && now !== old;
  }, before, wait);
  await page.waitForTimeout(3000);
  assert.equal(await bright.inputValue(), wanted, "the slider stands where the person let go");
  assert.notEqual(await colour.inputValue(), before);
  const veil = app.getByRole("switch", { name: "Darken the picture for contrast" });
  if (!await veil.isChecked()) await veil.click(wait);
  const dark = app.getByRole("slider", { name: "How dark, in percent" });
  await usable(dark);
  await dark.focus();
  await page.keyboard.press("Home");
  for (let steps = 0; steps < 6; steps += 1) await page.keyboard.press("ArrowRight");
  await page.waitForTimeout(3000);
  assert.equal(await dark.inputValue(), "30", "the last place is the one that stays");
  await section(app, "Home view");
  await section(app, "Appearance");
  assert.equal(await dark.inputValue(), "30", "also for whoever comes back");
  await shot("colour");
  console.log("PASS desktop: a colour and the shade stay where the person let go");

  step("make an agent and go to start it");
  if (await app.getByRole("option", { name: /^Agents/ }).count()) {
    const page_ = async () => {
      const own = await ownPage();
      await own.locator('.settings-content[data-settings="agents"].active').waitFor({ state: "visible", ...wait });
      return own;
    };
    const back = async () => {
      await closeOwnPage();
      await openSystem();
      await section(app, "Agents");
      await app.getByRole("textbox", { name: "Name" }).waitFor({ state: "visible", ...wait });
    };
    await section(app, "Agents");
    const allow = app.getByRole("button", { name: "Allow agents on this Home" });
    // What stands in the section comes a moment after its name.
    await allow.or(app.getByRole("textbox", { name: "Name" })).or(app.getByText("No agent app is installed yet.")).first().waitFor({ state: "visible", ...wait });
    if (await allow.count()) {
      await allow.click(wait);
      const own = await page_();
      await own.locator("#agent-allow").click(wait);
      await own.locator("#agent-form").waitFor({ state: "visible", ...wait });
      await shot("agents-allowed");
      await back();
    }
    if (await app.getByRole("textbox", { name: "Name" }).count()) {
      for (const name of ["Ada", "Bob"]) {
        await app.getByRole("textbox", { name: "Name" }).fill(name);
        await app.getByRole("button", { name: "Create agent" }).click(wait);
        await app.getByRole("heading", { name, exact: true, level: 3 }).waitFor({ state: "visible", ...wait });
      }
      const cardOf = (name) => app.locator("[data-id$='.card']", { has: inside(app).getByRole("heading", { name, exact: true }) });
      let bob = cardOf("Bob");
      await bob.getByRole("button", { name: "Turn on" }).click(wait);
      await bob.getByRole("button", { name: "Start", exact: true }).waitFor({ state: "visible", ...wait });
      await shot("agents");
      await bob.getByRole("button", { name: "Start", exact: true }).click(wait);
      const own = await page_();
      const at = own.locator(".pc2-card-row", { hasText: "Bob" }).getByRole("button", { name: "Start", exact: true });
      await at.waitFor({ state: "visible", ...wait });
      for (let tries = 0; tries < 100 && !await at.evaluate((node) => node.matches(":focus")); tries += 1) await page.waitForTimeout(100);
      assert(await at.evaluate((node) => node.matches(":focus")), "the page stands at the agent that was pressed");
      await shot("agent-start");
      // The agent does what stands in the open box, and not what stood there before.
      const row = own.locator(".pc2-card-row", { hasText: "Bob" });
      await row.getByRole("button", { name: "Task and documents" }).click(wait);
      const task = own.locator("#agent-task");
      for (let tries = 0; tries < 100 && !await task.isEnabled(); tries += 1) await page.waitForTimeout(100);
      await task.fill("Write a packing list for Lisbon into packing.md");
      await row.getByRole("button", { name: "Start", exact: true }).click(wait);
      await row.getByText("Running", { exact: true }).waitFor({ state: "visible", ...wait });
      await shot("agent-runs");
      await back();
      // The app says it as well, and ends it.
      bob = cardOf("Bob");
      await bob.getByText(/^Running/).waitFor({ state: "visible", ...wait });
      await shot("agent-in-the-app");
      await bob.getByRole("button", { name: "Stop", exact: true }).click(wait);
      await bob.getByText(/^Running/).waitFor({ state: "hidden", ...wait });
      await bob.getByRole("button", { name: "Turn off" }).click(wait);
      await bob.getByText("Off until you turn it on").waitFor({ state: "visible", ...wait });
    } else await shown("No agent app is installed yet.", "Agents");
  }
  console.log("PASS desktop: an agent is made in System, and Start leads to that agent");

  step("read every other section");
  await section(app, "Home view");
  // The choices stand there at once. The mark comes with Home's word.
  await app.getByRole("button", { name: /^Desktop\s*Current$/ }).waitFor(wait);
  await section(app, "Recovery and backup");
  await shown("Nobody from ElastOS ever asks for your Recovery Kit", "Recovery");
  await section(app, "Security");
  await shown("Lock Home or change the passphrase", "Security").catch(() => shown(/Set a passphrase|Home needs a passphrase/, "Security"));
  await section(app, "Models");
  await shown("These models run on the computer that runs Home.", "Models");
  await section(app, "Updates");
  await shown(/^ElastOS/, "Updates");
  await section(app, "About this Home");
  await shown("Built-in connection", "About this Home");
  await shown("elastos home --browser", "About this Home");
  await shown(/runtime\.log/, "About this Home");
  await app.getByRole("button", { name: "Copy", exact: true }).click(wait);
  await app.getByText(/^Copied/).first().waitFor({ state: "attached", ...wait });
  const chain = app.getByRole("button", { name: "Ask again" }).first();
  if (await chain.count()) await chain.click(wait);
  await shot("about");
  await section(app, "Technical details");
  await shown(/apps and services$/, "Technical details");
  await app.getByRole("option").nth(12).or(app.getByRole("listitem").first()).first().waitFor({ state: "attached", ...wait });
  await shot("details");
  await section(app, "Accounts");
  await shown("Who can sign in", "Accounts");
  await shown(/^You\b/, "Accounts");
  console.log("PASS desktop: every section of System says how this Home is");

  step("go to the passkeys");
  await section(app, "Accounts");
  await app.getByRole("button", { name: "Passkeys, wallets and accounts" }).click(wait);
  const own = await ownPage();
  await own.locator("#passkey-add").waitFor({ state: "visible", ...wait });
  assert.equal(await screensOf(shell, "system").count(), 2, "Home's page and the app stand open once each");
  await shot("passkeys");
  await closeOwnPage();
  await openSystem();
  await title(app, "Accounts");
  console.log("PASS desktop: System leads to Home's own page for the passkeys");

  step("use it on a phone");
  await page.setViewportSize({ width: 390, height: 844 });
  await narrow(app, wait);
  // A phone shows one half at a time: the section that was read, or the list of them.
  const back = app.getByRole("button", { name: "Sections" });
  await back.or(app.getByRole("option", { name: /^Accounts/ })).first().waitFor({ state: "visible", ...wait });
  if (await back.isVisible()) await back.click(wait);
  await section(app, "Recovery and backup");
  const save = app.getByRole("button", { name: /Recovery Kit/ }).first();
  const box = await save.boundingBox();
  assert(box && box.x >= 0 && box.x + box.width <= 391, `the button fits: ${JSON.stringify(box)}`);
  await shot("phone-recovery");
  await save.click(wait);
  const kit = await ownPage();
  await kit.locator("#recovery-download, #recovery-profile-name").filter({ visible: true }).first().waitFor({ state: "visible", ...wait });
  await shot("phone-kit");
  console.log("PASS phone: System leads to Home's own page for the Recovery Kit");
});
