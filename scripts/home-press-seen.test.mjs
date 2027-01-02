// The press that the page tests make: it lands on a button that is drawn anew,
// and says so when the pointer never got there.
import assert from "node:assert/strict";
import test from "node:test";
import { pressSeen } from "./lib/home-pages-fixture.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

test("a press finds a button that is drawn anew, and ends when the pointer never reaches it", { timeout: 90_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setContent(`<button onclick="document.title = 'pressed'">Go</button><script>
    addEventListener("pointerover", (event) => { event.target.replaceWith(event.target.cloneNode(true)); }, { once: true });
  </script>`);
  await pressSeen(page.getByRole("button"));
  assert.equal(await page.title(), "pressed");
  // It has no size yet when it is measured first, and a round button does not hear its own corner.
  await page.setContent(`<button style="width: 72px; height: 72px; border-radius: 99px" onclick="document.title = 'round'">Go</button><script>
    const button = document.querySelector("button"), box = button.getBoundingClientRect.bind(button);
    button.getBoundingClientRect = () => { delete button.getBoundingClientRect; return { ...box().toJSON(), width: 0, height: 0 }; };
  </script>`);
  await pressSeen(page.getByRole("button"), { timeout: 10_000 });
  assert.equal(await page.title(), "round");
  await page.setContent(`<button>Go</button><script>
    addEventListener("pointermove", (event) => event.stopPropagation(), true);
  </script>`);
  await assert.rejects(pressSeen(page.getByRole("button"), { timeout: 1000 }), /the pointer never reached/);
});
