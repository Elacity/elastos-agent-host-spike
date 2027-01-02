// Path 22 shares the release Desktop, the sealed Wallet and Home's passkey question.
import { WAIT, ask, assert, until } from "./journey.mjs";
import { isGone } from "./home-place.mjs";

const activeWindow = async (person, target) =>
  (await person.desktop()).locator(`section.window.window-active[data-target="${target}"]`);

export async function front(person, target = "marketplace") {
  const active = await activeWindow(person, target);
  if (!await active.isVisible()) await person.press(target);
  await active.waitFor({ state: "visible", ...WAIT });
  return person.window(target, { screen: true });
}

// Marketplace with one of its sheets open. After a decision Wallet leads back here by itself, and then the sheet opens
// without a press: what one would press stands behind it.
export async function openSheet(person, sheet, button) {
  let market = await front(person), pressed = false;
  await until("the sheet in Marketplace", async () => {
    if (await isGone(market)) [market, pressed] = [await front(person), false];
    if (await sheet(market).isVisible()) return true;
    if (pressed || !await button(market).isVisible()) return false;
    await button(market).click({ timeout: 3000 });
    pressed = true;
    return false;
  });
  return market;
}

export async function closeMarket(person) {
  await front(person);
  await person.close("marketplace");
  return front(person, "wallet");
}

export async function start(person) {
  await person.arrive();
  const desktop = await person.signUp();
  assert.equal(desktop.parentFrame(), null, "the desktop stands in Home's own page");
  await person.later();
  const wallet = await front(person, "wallet");
  await wallet.locator('[data-id="receive"]').click(WAIT);
  const address = (await wallet.locator('[data-id="receive.address"]').innerText(WAIT)).trim();
  assert.match(address, /^0x[0-9a-f]{40}$/i);
  await ask("wallet", { address });
  await person.page.keyboard.press("Escape");
  await person.close("wallet");

  const system = await person.system("models");
  await system.locator("#www-open").click(WAIT);
  await system.locator("#www .system-switch").click(WAIT);
  await system.locator("#www select").selectOption("listed");
  await system.locator("#www-hosts").fill("127.0.0.1");
  await system.locator("#www button").click(WAIT);
  await system.getByText("Web access saved.").waitFor(WAIT);
  await person.close("system");
  return address;
}

export async function review(person, sheet, heading, reason, facts) {
  // After too little money Marketplace also offers Open Wallet. Only this sentence says that a request waits there.
  await sheet.getByText("Wallet waits for your answer.").first().waitFor(WAIT);
  await sheet.getByRole("button", { name: "Open Wallet" }).click(WAIT);
  const wallet = await person.window("wallet", { screen: true });
  const requests = wallet.locator('[data-id="waiting"]').getByRole("option");
  const card = wallet.locator('[data-id="review"]');
  // The review of the request before may stand there for a moment longer, and the list comes behind it.
  const wanted = card.getByText(heading, { exact: true });
  await until("Wallet to show the request", async () => {
    if (await wanted.isVisible()) return true;
    if (await card.isVisible() || !await requests.count()) return false;
    assert.equal(await requests.count(), 1);
    await requests.first().click({ timeout: 1000 });
    return false;
  });
  await wanted.waitFor(WAIT);
  assert.equal(await wallet.locator('[data-id="next"]').count(), 0);
  await wallet.getByText(reason, { exact: true }).waitFor(WAIT);
  const text = await card.innerText();
  assert.doesNotMatch(text, /\b(Internet|network|Carrier|DID)\b/i);
  for (const [label, value] of Object.entries(facts)) {
    await card.getByText(`${label}: ${value}`, { exact: true }).waitFor(WAIT);
  }
  await card.getByText("Highest fee, without Base's extra charge: 0.0001 ETH (100000 units at 1000000000 wei)", { exact: true }).waitFor(WAIT);
  return wallet;
}

export async function answer(person, wallet, yes, heading) {
  if (yes) {
    await wallet.getByRole("button", { name: "Approve", exact: true }).click(WAIT);
    const question = person.page.locator("dialog.home-question");
    await question.getByText(heading, { exact: true }).waitFor(WAIT);
    await question.getByRole("button", { name: "Approve", exact: true }).click(WAIT);
    await question.waitFor({ state: "detached", ...WAIT });
  } else {
    await wallet.getByRole("button", { name: "Reject", exact: true }).click(WAIT);
  }
  const result = wallet.getByText(yes ? "Request signed." : "Request rejected.", { exact: true });
  await result.first().waitFor({ state: "attached", ...WAIT });
  // Wallet opens Marketplace or offers a Back button with the result. A Dock press during the return can hide it.
  const back = wallet.locator('[data-id="asker"]');
  if (await back.isVisible()) await back.click(WAIT);
  await (await activeWindow(person, "marketplace")).waitFor({ state: "visible", ...WAIT });
}
