#!/usr/bin/env node
// The owner of an installed Home opens Sharing from System in a real browser, shares the AI model of this computer and
// stops again, at desktop and at phone size. Every step is a click. Path 18 of scripts/v3-acceptance runs this.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { openInstalledHomeKeys, readyInstalledDesktop } from "./ci-installed-home-navigation.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const base = process.argv[2];
assert(base, "usage: sharing-installed-home-browser.mjs <Home address>  (the owner's passkey on standard input)");
const owner = JSON.parse(readFileSync(0, "utf8"));
const shots = process.env.SMOKE_SCREENSHOTS || "";
const wait = { timeout: 60000 };

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}

let step = "start";
const page = await (await browser.newContext({ viewport: { width: 1440, height: 900 } })).newPage();
const told = [];
page.on("console", (message) => told.push(`${message.type()}: ${message.text()}`));

async function shot(label) {
  if (shots) await page.screenshot({ path: join(shots, `sharing-${label}.png`) });
}

async function signIn() {
  step = "sign in";
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: {
    credentialId: owner.id, isResidentCredential: true, rpId: "localhost", privateKey: owner.key, signCount: owner.count,
    userHandle: Buffer.from(owner.name).toString("base64"),
  } });
  assert((await page.goto(`${base}/home/`)).ok());
  await page.locator("#home-unlock-person").waitFor({ state: "visible", ...wait });
  await page.locator("#home-unlock-person").click();
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed", null, wait);
  return readyInstalledDesktop(page);
}

async function system(shell) {
  step = "open System";
  const live = () => page.frames().filter((frame) => frame.url().includes("/apps/system/") && !frame.isDetached());
  await shell.getByRole("button", { name: /^(Open )?System/ }).first().click();
  for (let tries = 0; tries < 300; tries += 1) {
    if (live().length) return live().at(-1);
    await page.waitForTimeout(200);
  }
  throw new Error("System never opened");
}

async function share(frame, size) {
  step = `share at ${size} size`;
  // A wide window shows the menu, a narrow one the button that opens it. System's page can be there before its window has
  // its size, so what stands there at first may be gone at the press. The size says which of the two comes.
  const press = async (one) => {
    await one.waitFor({ state: "visible", ...wait });
    await one.click();
  };
  if (size === "phone") {
    await frame.locator('#system-sidebar[data-el-drawer-state="closed"]').waitFor({ state: "attached", ...wait });
    await press(frame.locator('[data-el-drawer-toggle="system-sidebar"]'));
  }
  await press(frame.locator('[data-settings="sharing"]').first());
  await frame.locator("#sharing-mine").click();
  const app = page.locator('#home-v2-frame[data-app="services"]');
  const button = (name) => app.getByRole("button", { name, exact: true });
  // Home takes a press only for the screen that is shown, so wait until the app has looked at the list.
  const ready = async (heading) => {
    await app.getByRole("heading", { name: heading }).waitFor({ state: "visible", ...wait });
    await app.getByText("One moment…").waitFor({ state: "hidden", ...wait });
  };
  await ready("What you share");
  assert.equal(await app.locator("[data-frame-part=heading]").innerText(), "Sharing");
  await button("Share: AI model").click();
  await app.getByText("AI model: shared", { exact: true }).waitFor({ state: "visible", ...wait });
  const box = await button("Stop sharing: AI model").boundingBox();
  assert(box && box.x >= 0 && box.x + box.width <= page.viewportSize().width + 1, `the button fits: ${JSON.stringify(box)}`);
  await shot(`${size}-shared`);
  // It asks first, and Cancel leaves things as they are.
  await button("Stop sharing: AI model").click();
  const question = app.locator("dialog[open]");
  await question.getByText("Stop sharing AI model? Your contacts can no longer start to use it.").waitFor({ state: "visible", ...wait });
  await question.getByRole("button", { name: "Cancel" }).click();
  await app.getByText("AI model: shared", { exact: true }).waitFor({ state: "visible", ...wait });
  await button("Stop sharing: AI model").click();
  await question.getByRole("button", { name: "Confirm" }).click();
  await app.getByText("AI model: not shared", { exact: true }).waitFor({ state: "visible", ...wait });
  await button("What your contacts share").click();
  await ready("What your contacts share");
  await button("Close").click();
  await app.waitFor({ state: "hidden", ...wait });
  console.log(`PASS ${size}: System > Sharing shares the AI model and stops again`);
}

try {
  const shell = await signIn();
  if (await page.locator("#home-keys").isVisible().catch(() => false)) await openInstalledHomeKeys(page);
  const frame = await system(shell);
  await share(frame, "desktop");
  await page.setViewportSize({ width: 390, height: 844 });
  await share(frame, "phone");
} catch (error) {
  await shot("stopped").catch(() => {});
  console.error(`at "${step}": ${error.stack || error}\n${told.slice(-12).join("\n")}`);
  process.exitCode = 1;
} finally {
  await browser.close();
}
