import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { openAppPages, openBrowserPage } from "./lib/app-page-fixture.mjs";

const SENTENCE = "Browser shows websites as a picture. A screen reader cannot read them.";

test("the release note names it among the known limits", () => {
  const note = readFileSync(new URL("../docs/RELEASE_3.0.md", import.meta.url), "utf8");
  assert.ok(note.split("\n## Known limits\n")[1].split("\n## ")[0].replace(/\s+/g, " ").includes(SENTENCE));
});

test("Browser says it where the keyboard stands in a website", async () => {
  const pages = await openAppPages();
  try {
    const { page } = await openBrowserPage(pages);
    const described = () => page.evaluate(() => (document.activeElement.getAttribute("aria-describedby") || "")
      .split(" ").map((id) => document.getElementById(id)?.textContent || "").join(" "));
    assert.ok((await described()).startsWith(SENTENCE));
    await page.locator("#browser-keyboard-capture").focus();
    assert.ok((await described()).startsWith(SENTENCE), "also while typing");
  } finally {
    await pages.close();
  }
});
