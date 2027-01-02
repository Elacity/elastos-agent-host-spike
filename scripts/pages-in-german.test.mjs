// Every page of Home in a browser that speaks German: the texts that stand in its
// HTML file are said in German before the page has finished loading. English stands
// in the file, so a page that never fills them looks right to everybody else.
import assert from "node:assert/strict";
import { existsSync, readdirSync } from "node:fs";
import test from "node:test";
import { openAppPages } from "./lib/app-page-fixture.mjs";
import { catalogue } from "./words.mjs";

const capsules = new URL("../capsules/", import.meta.url);
const APPS = readdirSync(capsules).filter((app) => existsSync(new URL(`${app}/browser/index.html`, capsules))).concat("system").sort();
const german = Object.assign({}, ...Object.values(catalogue("de")));

test("the texts of every page's file are there in German", async (t) => {
  const pages = await openAppPages();
  t.after(() => pages.close());
  let seen = 0;
  for (const app of new Set(APPS)) {
    const context = await pages.browser.newContext({ locale: "de-DE" });
    const page = await context.newPage();
    // A plain script that runs before the words are there ends with such an error.
    const early = [];
    page.on("pageerror", ({ message }) => { if (/\b(?:say|elastosWords)\b/.test(message)) early.push(message); });
    await page.goto(`${pages.origin}/apps/${app}/`, { waitUntil: "load" });
    // The texts that have no value to fill in, as the page shows them now.
    const marked = await page.evaluate(() => [...document.querySelectorAll("[data-say]")]
      .filter((element) => element.childElementCount === 0 && !element.dataset.say.includes(" "))
      .map((element) => ({ key: element.dataset.say, text: element.textContent.replace(/\s+/g, " ").trim() })));
    const english = Object.assign({}, ...Object.values(catalogue("en")));
    const left = marked.filter(({ key, text }) => typeof german[key] === "string" && english[key] !== german[key] && text === english[key]);
    seen += marked.length;
    assert.deepEqual(early, [], app);
    assert.deepEqual(left.slice(0, 3), [], `${app}: ${left.length} of ${marked.length} texts are still in English`);
    await context.close();
  }
  assert.ok(seen > 300, `${seen} texts were looked at`);
});
