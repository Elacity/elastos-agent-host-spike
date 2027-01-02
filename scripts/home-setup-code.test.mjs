// The first person at an https address types a code. The page says in plain words which one, and the words stand with their field.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const read = (path) => readFile(new URL(`../${path}`, import.meta.url), "utf8");

test("the words of a field on Home's first page stand with it, clear of the field above", async (t) => {
  const { chromium } = await importProductSmokePlaywright();
  const browser = await chromium.launch(productSmokeLaunchOptions({ headless: true }));
  t.after(() => browser.close());
  const card = (await read("capsules/home/browser/index.html")).match(/<div class="home-unlock-card"[\s\S]*?<div class="home-unlock-actions">/)[0];
  const css = `${await read("capsules/home/browser/elastos-ui.css")}\n${await read("capsules/home/browser/style.css")}`;
  for (const [width, height] of [[1440, 900], [390, 664]]) {
    const page = await browser.newPage({ viewport: { width, height } });
    await page.setContent(`<style>${css}</style><section class="home-unlock">${card}</div></div></section>`);
    for (const [above, field] of [["#home-unlock-name", "#home-owner-token"], ["#home-recovery-file", "#home-recovery-password"]]) {
      const [over, under] = await page.evaluate(([above, field]) => {
        const words = document.querySelector(`label[for="${field.slice(1)}"]`);
        for (const node of [document.querySelector(above), document.querySelector(field), words, words.parentElement]) node.hidden = false;
        const box = (node) => node.getBoundingClientRect();
        return [box(words).top - box(document.querySelector(above)).bottom, box(document.querySelector(field)).top - box(words).bottom];
      }, [above, field]);
      assert.ok(over >= 12, `${field} at ${width}: ${over} px below the field above`);
      assert.ok(under >= 0 && under < over, `${field} at ${width}: its words stand ${under} px over it and ${over} px under the other`);
    }
    await page.close();
  }
});

test("a person knows the code by the name that its words give it", async () => {
  for (const language of ["en", "de"]) {
    const home = JSON.parse(await read(`words/${language}/home.json`));
    const cli = JSON.parse(await read(`words/${language}/cli.json`));
    const name = language === "en" ? /setup code/i : /Einrichtungscode/;
    for (const words of [home["home.operator_enrollment_token"], home["home.home_did_not_accept_this_setup_check_the"],
      cli["cli.enter_this_one_use_token_in_homes_owner_setup"]]) {
      assert.match(words, name);
      assert.doesNotMatch(words, /token|enrol|operator|betreiber/i);
    }
  }
});
