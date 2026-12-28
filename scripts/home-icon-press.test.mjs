// No press on an icon gets lost. Home draws its icons anew when something happens: a payment is through, a file arrives.
// An icon that somebody is pressing at that moment still does what it says, and what is new is there right after. And
// the guard against a double press does not take the press that follows a closed window.
import assert from "node:assert/strict";
import test from "node:test";
import { savedLayout, startHome } from "./lib/home-desktop-fixture.mjs";

const NEWS = { unread_count: 1, attention_count: 1, entries: [{ id: "news", kind: "news", title: "News", source_app: "library" }] };
const FILE = { uri: "localhost://fixture/Desktop/letter.txt", name: "letter.txt", kind: "file", revision: 1 };

const PLACES = [
  { name: "the Dock", target: "marketplace", icon: '#taskbar-targets .taskbar-item[data-target="marketplace"]' },
  { name: "the apps", target: "wallet", icon: '#launcher-grid .launcher-card[data-target="wallet"]',
    before: (desktop) => desktop.locator("#launcher-toggle").click() },
  { name: "the desktop", target: "wallet", icon: '.desktop-shortcut[data-target="wallet"]', clicks: 2,
    layout: savedLayout({ wallet: { x: 300, y: 200 } }) },
  { name: "a phone's Dock", target: "library", icon: '#taskbar-targets .taskbar-item[data-target="library"]', phone: true },
  { name: "a phone's screen", target: "wallet", icon: '#phone-home .phone-home-app[data-target="wallet"]', phone: true },
];

for (const { name, target, icon, before, clicks = 1, layout, phone = false } of PLACES) {
  test(`an app opens from ${name} although Home draws its icons anew during the press`, { timeout: 60000 }, async (t) => {
    const home = await startHome(t, { layout });
    const { page, desktop, refresh, windowOf, noErrors } = await home.visit(phone ? { phone, viewport: { width: 390, height: 844 } } : {});
    await before?.(desktop);
    const shown = desktop.locator(icon);
    await shown.waitFor();
    await shown.evaluate((node) => Promise.all(node.ownerDocument.getAnimations().map((one) => one.finished.catch(() => {}))));
    await shown.hover();
    const pressed = await shown.elementHandle();
    for (let click = 1; click < clicks; click += 1) {
      await page.mouse.down({ clickCount: click });
      await page.mouse.up({ clickCount: click });
    }
    await page.mouse.down({ clickCount: clicks });
    home.state.objects = [FILE];
    await refresh(NEWS);
    assert.ok(await pressed.evaluate((node) => node.isConnected), "the pressed icon is taken away under the finger");
    await page.mouse.up({ clickCount: clicks });
    await windowOf(target).waitFor();
    // What Home held back is drawn now.
    await desktop.locator(".desktop-shortcut", { hasText: FILE.name }).waitFor({ state: "attached" });
    await noErrors();
  });
}

test("a press that ends elsewhere holds nothing back", { timeout: 60000 }, async (t) => {
  const home = await startHome(t);
  const { page, desktop, dock, refresh, windowOf, noErrors } = await home.visit();
  await dock("marketplace").hover();
  await page.mouse.down();
  home.state.objects = [FILE];
  await refresh(NEWS);
  await page.mouse.move(700, 300, { steps: 4 });
  await page.mouse.up();
  await desktop.locator(".desktop-shortcut", { hasText: FILE.name }).waitFor();
  assert.equal(await windowOf("marketplace").count(), 0, "an app opened that nobody chose");
  await dock("marketplace").click();
  await windowOf("marketplace").waitFor();
  await noErrors();
});

test("a window that was closed comes back at the next press on its icon, however quick, and a double press is one", { timeout: 60000 }, async (t) => {
  const home = await startHome(t);
  const { desktop, dock, open, windowOf, noErrors } = await home.visit();
  await open("marketplace");
  await open("library");
  // Its icon brings the window to the front, somebody closes it and presses the icon again. All at once: no machine is quicker.
  await desktop.waitForFunction(() =>
    performance.now() >= (Number(document.querySelector('.window[data-target="marketplace"]').dataset.closeGuardUntil) || 0));
  const icon = '#taskbar-targets .taskbar-item[data-target="marketplace"]';
  await desktop.evaluate((icon) => {
    document.querySelector(icon).click();
    document.querySelector('.window[data-target="marketplace"] [data-action="close"]').click();
    document.querySelector(icon).click();
  }, icon);
  await windowOf("marketplace").frameLocator("iframe.window-frame[src]").locator("textarea").waitFor();
  assert.equal(home.loads.marketplace, 2);
  // Both presses of a double press are one: the window does not go away with the second.
  await desktop.waitForTimeout(400);
  await dock("library").click();
  await desktop.evaluate((icon) => { for (let press = 0; press < 2; press += 1) document.querySelector(icon).click(); }, icon);
  assert.equal(await windowOf("marketplace").isVisible(), true, "the second press of a double press put the window away");
  await noErrors();
});
