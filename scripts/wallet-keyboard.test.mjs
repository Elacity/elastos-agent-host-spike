import assert from "node:assert/strict";
import test from "node:test";
import { runtimeView } from "./lib/wallet-runtime-browser.mjs";

// Wallet with the keyboard, in the real page. Only Home's answers are a fixture.
const accounts = ["1", "2"].map((digit) => ({ account_id: `managed-${digit}`, chain_namespace: "eip155:20",
  address: `0x${digit.repeat(40)}`, proof_type: "managed_evm", label: `Address ${digit}` }));
const focused = (frame) => frame.locator("body").evaluate(() => document.activeElement?.textContent || "");

test("Create makes one address, however often it is pressed", async (t) => {
  let answer;
  const answered = new Promise((resolve) => { answer = resolve; });
  const state = { accounts, answer: (route) => (route === "POST /api/apps/wallet/wallet/managed" ? answered : undefined) };
  const { frame, calls } = await runtimeView(t, "wallet", state);
  await frame.locator("#wallet-create-cta, [data-wallet-create-account]").filter({ visible: true }).first().click();
  await frame.getByRole("button", { name: /^EVM/ }).click();
  const create = frame.getByRole("button", { name: "Create", exact: true });
  await frame.getByLabel("Name").fill("Savings");
  await create.click();
  assert.equal(await create.isDisabled(), true, "Create waits for Home's answer");
  await frame.getByLabel("Name").press("Enter");
  answer({ body: {} });
  await frame.getByRole("heading", { name: "Save a new Recovery Kit" }).waitFor();
  assert.equal(calls.filter(({ path }) => path === "/api/apps/wallet/wallet/managed").length, 1);
});

test("an address card answers Enter and Space as it answers a click", async (t) => {
  const { page, frame } = await runtimeView(t, "wallet", { accounts });
  const card = frame.locator('#wallet-accounts [data-wallet-account-detail="managed-2"]');
  const chosen = frame.locator('#wallet-accounts .wallet-account.is-selected[data-wallet-account-detail="managed-2"]');
  await card.focus();
  await page.keyboard.press("Enter");
  await chosen.waitFor();
  await page.keyboard.press("Space");
  await chosen.waitFor({ state: "detached" });
  // Its own button still does its own thing.
  await card.getByRole("button", { name: /^Address actions/ }).focus();
  await page.keyboard.press("Enter");
  await frame.getByRole("button", { name: /^Rename/ }).waitFor();
  assert.equal(await chosen.count(), 0);
});

test("the question before removing an address is a dialog with the focus, and gives it back", async (t) => {
  const { page, frame, calls } = await runtimeView(t, "wallet", { accounts });
  await frame.getByRole("button", { name: "Open settings" }).click();
  const remove = frame.locator('[data-wallet-remove-account="managed-1"]');
  await remove.focus();
  await page.keyboard.press("Enter");
  const question = frame.getByRole("dialog", { name: /^Remove .+\?$/ });
  await question.waitFor();
  assert.match(await focused(frame), /^Remove .+\?$/);
  await page.keyboard.press("Tab");
  assert.equal(await focused(frame), "Cancel");
  await page.keyboard.press("Enter");
  await question.waitFor({ state: "hidden" });
  assert.equal(await remove.evaluate((node) => node === document.activeElement), true);
  assert.equal(calls.some(({ method }) => method === "DELETE"), false);
});
