import assert from "node:assert/strict";
import test, { after, before } from "node:test";
import { json, openAppPages } from "./lib/app-page-fixture.mjs";

let pages;
before(async () => { pages = await openAppPages(); });
after(() => pages?.close());

// A web browser at 200 % leaves a page half of the screen's width and height.
for (const [name, width, height, touch] of [
  ["a laptop at 200 %", 720, 394, false],
  ["a phone held sideways", 844, 340, true],
  ["a small laptop at 200 %", 640, 325, false],
]) {
  test(`on ${name} the sign-in picture shows why sign-in failed, and both buttons can be reached`, async () => {
    const context = await pages.browser.newContext({ viewport: { width, height }, hasTouch: touch, isMobile: touch });
    const page = await context.newPage();
    await page.route("**/api/**", (route) => {
      const path = new URL(route.request().url()).pathname;
      if (path === "/api/auth/passkey/status") return json(route, { registered: true, guest_registration_enabled: true });
      if (path.startsWith("/api/auth/passkey/")) return json(route, { error: "busy" }, 429, { "retry-after": "30" });
      return json(route, { error: "unauthorized" }, 401);
    });
    await page.goto(`${pages.origin}/apps/home/`);
    await page.locator("#home-unlock-create").waitFor();
    // Wholly on the screen, and nothing of it is covered.
    const seen = (id) => page.evaluate((target) => {
      const { left, right, top, bottom, width: wide } = document.getElementById(target).getBoundingClientRect();
      const met = document.elementFromPoint((left + right) / 2, (top + bottom) / 2);
      return wide > 0 && top >= 0 && bottom <= innerHeight + 0.5 && Boolean(met?.closest(`#${target}`));
    }, id);

    const status = page.locator("#home-unlock-face-status");
    await page.locator("#home-unlock-person").click();
    await status.filter({ hasText: "Sign-in is busy. Try again in 30 seconds." }).waitFor();
    assert.equal(await seen("home-unlock-face-status"), true, "the reason is on the screen by itself");

    for (const id of ["home-unlock-create", "home-recover-owner"]) {
      await page.mouse.move(width / 2, height / 2);
      if (touch) await page.evaluate(() => document.querySelector("#home-unlock").scrollBy(0, 10_000));
      else await page.mouse.wheel(0, 10_000);
      await page.waitForFunction((target) => document.getElementById(target).getBoundingClientRect().bottom <= innerHeight + 0.5, id, { timeout: 5000 });
      assert.equal(await seen(id), true, `${id} can be reached`);
    }
    await context.close();
  });
}
