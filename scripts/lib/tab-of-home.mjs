/** The browser tab that Home opens for an app when `press` asks for it. Shortly after a press the
    browser takes the link at once. Otherwise Home shows it in a sheet, and the person presses it.
    To the browser each look of a test is a press too, so nothing looks on after the tab is there.
    `again` presses once more where an app asks for that. */
export async function tabOfHome(page, press, timeout = 60_000, again = async () => {}) {
  let tab = null;
  const opens = page.context().waitForEvent("page", { timeout }).then((opened) => (tab = opened));
  const link = page.locator("dialog.home-sheet a[target='_blank']");
  await press();
  for (const until = Date.now() + timeout; !tab && Date.now() < until;) {
    await Promise.race([opens, new Promise((resolve) => setTimeout(resolve, 700))]);
    if (!tab && await link.isVisible()) {
      await link.click();
      break;
    }
    if (!tab) await again();
  }
  await opens;
  await tab.waitForLoadState("domcontentloaded");
  await page.locator("dialog.home-sheet").waitFor({ state: "detached", timeout });
  return tab;
}
