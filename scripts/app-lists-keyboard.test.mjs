// What every page of Home does by itself for a person with a keyboard: the
// shared file capsules/_shared/elastos-keyboard.js on a page made for this test.
import assert from "node:assert/strict";
import test, { after, before } from "node:test";
import { openAppPages } from "./lib/app-page-fixture.mjs";

let pages;
before(async () => { pages = await openAppPages(); });
after(() => pages?.close());

async function open(body, options = {}) {
  pages.standIns.set("/apps/home/keyboard.html", `<!doctype html><html lang="en"><title>Page</title><script defer src="/apps/home/elastos-keyboard.js"></script><body>${body}</body></html>`);
  const page = await pages.browser.newPage(options);
  page.setDefaultTimeout(8000);
  await page.goto(`${pages.origin}/apps/home/keyboard.html`);
  await page.evaluate(() => {
    window.pressed = [];
    document.addEventListener("click", (event) => { const button = event.target.closest("button,[role]"); if (button) window.pressed.push(button.getAttribute("aria-label") || button.textContent); });
  });
  return {
    page,
    here: () => page.evaluate(() => { const at = document.activeElement; return at === document.body ? "nowhere" : at.getAttribute("aria-label") || at.id || at.textContent; }),
    pressed: () => page.evaluate(() => window.pressed),
    press: async (...keys) => { for (const key of keys) await page.keyboard.press(key); },
    /** Two frames later everything has been drawn and every follower has run. */
    async draw(change) {
      await page.evaluate(change);
      await page.evaluate(() => new Promise((done) => { requestAnimationFrame(() => requestAnimationFrame(done)); }));
    },
  };
}

const LIST = `<div id="list"></div><script>
  const draw = (names) => { document.querySelector("#list").innerHTML = names.map((name) => \`<button class="row" data-id="\${name}">\${name}</button>\`).join(""); };
  draw(["Anna", "Ben", "Cleo"]);
</script>`;

test("a list that is drawn anew keeps the keyboard on the same entry, and on a neighbour when that is gone", async () => {
  const { page, here, draw } = await open(LIST);
  await page.locator('[data-id="Ben"]').focus();
  await draw(() => draw(["Zoe", "Anna", "Ben", "Cleo"]));
  assert.equal(await here(), "Ben");
  await draw(() => draw(["Zoe", "Anna", "Cleo"]));
  assert.equal(await here(), "Cleo");
  await page.close();
});

test("a list that is drawn many times in a row keeps the keyboard, and one that is drawn at every focus comes to rest", async () => {
  const { page, here, draw } = await open(LIST);
  await page.locator('[data-id="Ben"]').focus();
  for (let count = 0; count < 8; count += 1) await draw(() => draw(["Anna", "Ben", "Cleo"]));
  assert.equal(await here(), "Ben");
  await page.close();
  const circle = await open(LIST);
  await circle.page.evaluate(() => {
    window.draws = 0;
    document.addEventListener("focusin", () => { window.draws += 1; draw(["Anna", "Ben", "Cleo"]); });
    document.querySelector('[data-id="Ben"]').focus();
  });
  await circle.draw(() => {});
  assert.ok(await circle.page.evaluate(() => window.draws) <= 21, "it ends");
  await circle.page.close();
});

test("a person who went away from a place is not brought back to it", async () => {
  const { page, here, draw } = await open(`${LIST}<p id="free" style="height:200px">Words</p>`);
  await page.locator('[data-id="Ben"]').focus();
  await page.locator("#free").click();
  assert.equal(await here(), "nowhere");
  await draw(() => draw(["Anna", "Ben"]));
  assert.equal(await here(), "nowhere");
  await page.close();
});

test("a field without a name is not taken for another one", async () => {
  const { page, here, draw } = await open(`<div id="box"><p><input class="field"></p><p><input class="field"></p><p><input class="field"></p></div>`);
  await page.locator("input").first().focus();
  await draw(() => document.querySelector("p").remove());
  assert.equal(await here(), "nowhere");
  await page.close();
});

test("after a press the keyboard never goes to a button that was not there before", async () => {
  const { page, here, pressed, press, draw } = await open(`<div id="sheet"><button class="act">Cancel</button><button class="act">Go on</button></div>`);
  await page.locator("text=Go on").focus();
  await page.evaluate(() => document.querySelector("#sheet").addEventListener("click", () => {
    document.querySelector("#sheet").innerHTML = '<button class="act">Cancel</button><button class="act">Pay 3 ELA</button>';
  }, { once: true }));
  await press("Enter", "Enter");
  assert.equal(await here(), "nowhere");
  assert.deepEqual(await pressed(), ["Go on"]);
  await draw(() => { document.querySelector("#sheet").innerHTML = '<button class="act">Pay 3 ELA</button>'; });
  assert.equal(await here(), "nowhere");
  await page.close();
});

test("a chat that is read after its press keeps the keyboard, and a button with other words does not", async () => {
  for (const [part, stays] of [["nav", true], ["div", false]]) {
    const { page, here, press, draw } = await open(`<${part} id="list"><button data-chat="ben">Ben, new message</button><button data-chat="cleo">Cleo</button></${part}>`);
    await page.locator('[data-chat="ben"]').focus();
    await press("Enter");
    for (const time of ["once", "twice"]) {
      await draw(() => { document.querySelector("#list").innerHTML = '<button data-chat="cleo">Cleo</button><button data-chat="ben">Ben</button>'; });
      assert.equal(await here(), stays ? "Ben" : "nowhere", `${part}, drawn ${time}`);
    }
    await page.close();
  }
});

test("a button that comes back after its press is not pressed again by the same hand", async () => {
  const { page, here, pressed } = await open(`<div id="box"><button id="buy">Buy</button></div>`);
  await page.evaluate(() => document.querySelector("#box").addEventListener("click", () => { document.querySelector("#box").innerHTML = '<button id="buy">Buy</button>'; }));
  await page.locator("#buy").focus();
  await page.keyboard.down("Enter");
  // A slow first repeat arrives after the protection for two quick presses.
  const delayed = await page.evaluate(() => {
    const event = new KeyboardEvent("keydown", { key: "Enter", repeat: true, bubbles: true, cancelable: true });
    Object.defineProperty(event, "timeStamp", { value: performance.now() + 700 });
    return document.activeElement.dispatchEvent(event);
  });
  assert.equal(delayed, false);
  // The key is held: these are its repeats.
  for (let count = 0; count < 12; count += 1) await page.keyboard.down("Enter");
  await page.keyboard.up("Enter");
  assert.equal(await here(), "buy");
  assert.deepEqual(await pressed(), ["Buy"]);
  await page.evaluate(() => new Promise((done) => { const from = performance.now(); const wait = () => (performance.now() - from > 700 ? done() : requestAnimationFrame(wait)); wait(); }));
  await page.keyboard.press("Enter");
  assert.deepEqual(await pressed(), ["Buy", "Buy"], "later the person can press it again");
  await page.close();
});

test("a button that is switched off while it works has the keyboard again afterwards", async () => {
  const { page, here, press, draw } = await open(`<button id="refresh">Refresh</button><button>Other</button>`);
  await page.evaluate(() => document.querySelector("#refresh").addEventListener("click", (event) => { event.target.disabled = true; }));
  await page.locator("#refresh").focus();
  await press("Enter");
  await draw(() => {});
  assert.equal(await here(), "nowhere");
  await draw(() => { document.querySelector("#refresh").disabled = false; });
  assert.equal(await here(), "refresh");
  await page.close();
});

test("what closes gives the keyboard back to the button that opened it", async () => {
  const { page, here, press, draw } = await open(`<button id="one">One</button><button id="find">Find</button>
    <div id="panel" hidden><input id="words" aria-label="Words"><button id="shut">Close</button></div>`);
  await page.evaluate(() => {
    document.querySelector("#find").addEventListener("click", () => { document.querySelector("#panel").hidden = false; document.querySelector("#words").focus(); });
    document.querySelector("#shut").addEventListener("click", () => { document.querySelector("#panel").hidden = true; });
  });
  await page.locator("#find").focus();
  await press("Enter");
  assert.equal(await here(), "Words");
  await press("Tab", "Enter");
  await draw(() => {});
  assert.equal(await here(), "find");
  await page.close();
});

test("Tab goes round inside a question that covers the page", async () => {
  const { page, here, press } = await open(`<button>Before</button><div role="dialog" aria-modal="true" aria-label="Question"><button>No</button><label><input type="radio" name="a" checked aria-label="First"></label><button>Yes</button><input type="radio" name="b" checked aria-label="Third"><input type="radio" name="b" aria-label="Fourth"></div><button>After</button>`);
  await page.locator("text=No").focus();
  await press("Tab", "Tab", "Tab", "Tab");
  assert.equal(await here(), "No");
  await press("Shift+Tab");
  assert.equal(await here(), "Third");
  await page.close();
});

const OPTIONS = ["Anna", "Ben", "Berta", "Cleo"].map((name) => `<div role="option" tabindex="0" style="height:20px">${name}</div>`).join("");

test("a list is one stop for Tab, and arrows and letters go through it", async () => {
  const { page, here, press, draw } = await open(`<button>Before</button><div role="listbox" aria-label="People" id="list">${OPTIONS}</div><button>After</button>`);
  await page.locator("text=Before").focus();
  await press("Tab");
  assert.equal(await here(), "Anna");
  await press("ArrowDown", "ArrowDown");
  assert.equal(await here(), "Berta");
  await press("End");
  assert.equal(await here(), "Cleo");
  await press("ArrowDown");
  assert.equal(await here(), "Cleo", "a list ends at its end");
  await press("Home", "b");
  assert.equal(await here(), "Ben");
  await press("b");
  assert.equal(await here(), "Berta");
  await press("Tab");
  assert.equal(await here(), "After");
  await press("Shift+Tab");
  assert.equal(await here(), "Berta", "back to where the person was in the list");
  await draw(() => { document.querySelector("#list").insertAdjacentHTML("beforeend", '<div role="option" tabindex="0">Dora</div>'); });
  await press("Tab");
  assert.equal(await here(), "After", "a new entry is no stop of its own");
  await page.close();
});

test("choices, tabs and menus go round, and a page with keys of its own keeps them", async () => {
  const { page, here, pressed, press } = await open(`<div role="radiogroup"><button role="radio" aria-checked="true">Small</button><button role="radio" aria-checked="false">Large</button></div>
    <div role="tablist"><button role="tab">First</button><button role="tab">Second</button></div>
    <div role="menu"><button role="menuitem">Open</button><button role="menuitem" disabled>Share</button><button role="menuitem">Rename</button></div>
    <div role="menu" id="own"><button role="menuitem">Mine</button><button role="menuitem">Yours</button></div>`);
  await page.locator("text=Small").focus();
  await press("ArrowRight");
  assert.equal(await here(), "Large");
  await press("ArrowRight");
  assert.equal(await here(), "Small");
  assert.deepEqual(await pressed(), ["Large", "Small"], "the choice goes along");
  await page.locator("text=Second").focus();
  await press("ArrowRight");
  assert.equal(await here(), "First");
  await page.locator("text=Open").focus();
  await press("ArrowDown");
  assert.equal(await here(), "Rename");
  await press("o");
  assert.equal(await here(), "Open");
  await page.evaluate(() => document.querySelector("#own").addEventListener("keydown", (event) => event.preventDefault()));
  await page.locator("text=Mine").focus();
  await press("ArrowDown");
  assert.equal(await here(), "Mine");
  await page.close();
});

test("Shift+F10 opens the menu of the chosen place once, and leaves a text field alone", async () => {
  const { page, press } = await open(`<button id="file" style="margin:50px;width:80px;height:40px">File</button><input id="field" aria-label="Words">`);
  await page.evaluate(() => {
    window.menus = [];
    document.addEventListener("contextmenu", (event) => { event.preventDefault(); window.menus.push([event.target.id, Math.round(event.clientX - event.target.getBoundingClientRect().left)]); });
  });
  await page.locator("#file").focus();
  await press("Shift+F10");
  assert.deepEqual(await page.evaluate(() => window.menus), [["file", 40]]);
  await page.locator("#field").focus();
  assert.equal(await page.evaluate(() => {
    const key = new KeyboardEvent("keydown", { key: "F10", shiftKey: true, bubbles: true, cancelable: true });
    document.querySelector("#field").dispatchEvent(key);
    return key.defaultPrevented;
  }), false, "the web browser has its own menu for a text field");
  await page.close();
});

test("with less motion the keyboard can go at once to what has just appeared", async () => {
  const { page, here } = await open(`<link rel="stylesheet" href="/apps/home/elastos-ui.css"><div id="box" style="visibility: hidden"><input id="field"></div>`, { reducedMotion: "reduce" });
  await page.evaluate(() => { document.querySelector("#box").style.visibility = "visible"; document.querySelector("#field").focus(); });
  assert.equal(await here(), "field");
  await page.close();
});

test("in Games a key saves or loads, or it is a key of Home, and never both", async () => {
  // The real page of Games in a frame. Only the engine is a stand-in, and it writes down what it was told.
  pages.standIns.set("/apps/gba-emulator/mgba.js", `export default async () => {
    const files = new Map(), told = window.told = [], path = (slot) => [...files.keys()].find((name) => name.endsWith(".ss" + slot));
    return { FS: { analyzePath: () => ({ exists: true }), writeFile: (name, bytes) => files.set(name, bytes), readFile: (name) => files.get(name) || window.state, unlink: (name) => files.delete(name) },
      loadGame: () => true, saveState: (slot) => { told.push("save " + slot); window.state = new Uint8Array([9]); return true; }, loadState: (slot) => { told.push("load " + slot); return true; },
      getSave: () => null, pauseGame() {}, resumeGame() {}, setVolume() {}, setFastForwardMultiplier() {}, buttonPress: (name) => told.push("press " + name), buttonUnpress() {} };
  };`);
  pages.standIns.set("/apps/home/games.html", `<!doctype html><html lang="en"><title>Home</title><body><script>
    window.keys = [];
    addEventListener("message", ({ data }) => { if (data === "now") window.now(); else if (data?.type === "elastos:home-key") keys.push(data.key); });
  </script><iframe id="app" title="Games" style="width:900px;height:640px"></iframe></body></html>`);
  const page = await pages.browser.newPage();
  page.setDefaultTimeout(8000);
  const stored = [], etag = `"${"a".repeat(64)}"`;
  await page.route("**/api/viewers/**", (route) => {
    const path = new URL(route.request().url()).pathname;
    if (route.request().method() === "PUT") {
      stored.push(path.slice(-3));
      return route.fulfill({ status: 204, headers: { etag } });
    }
    if (path.endsWith("/library")) return route.fulfill({ status: 200, contentType: "application/json", body: `{"items":[]}` });
    if (path.includes("/content/") || path.includes("/state/")) return route.fulfill({ status: 200, headers: { etag }, body: "game" });
    return route.fulfill({ status: 404 });
  });
  const games = async (query, ready) => {
    await page.goto(`${pages.origin}/apps/home/games.html`);
    await page.evaluate((search) => { document.querySelector("#app").src = `/apps/gba-emulator/${search}#home_token=fixture`; }, query);
    const app = page.frameLocator("#app");
    await app.locator(ready).waitFor();
    await app.locator("#drop-zone:visible, #canvas:visible").last().focus();
    return {
      app,
      /** What Home and the engine were told since the last time. */
      async told(...keys) {
        for (const key of keys) await page.keyboard.press(key);
        return page.evaluate(() => new Promise((done) => {
          // A message sent now arrives after those of the keys.
          const app = document.querySelector("#app").contentWindow;
          window.now = () => done([window.keys.splice(0), (app.told || []).splice(0)]);
          app.eval(`parent.postMessage("now", "*")`);
        }));
      },
    };
  };
  const empty = await games("", "#drop-zone:visible");
  assert.deepEqual(await empty.told("F3", "F6"), [["overview", "next-area"], []], "without a game");

  const { app, told } = await games("?capsule=demo", "#btn-load3:enabled");
  await page.keyboard.press("F3");
  await app.locator("#status").filter({ hasText: "State 3 saved" }).waitFor();
  assert.deepEqual(await told(), [[], ["save 3"]]);
  await page.keyboard.press("F6");
  await app.locator("#status").filter({ hasText: "State 2 loaded" }).waitFor();
  assert.deepEqual(await told(), [[], ["load 2"]]);
  assert.deepEqual(await told("ArrowRight"), [[], ["press right"]]);
  assert.deepEqual(await told("Shift+F6", "Control+Alt+ArrowLeft"), [["previous-area", "window-left"], []], "these are Home's alone");
  assert.deepEqual(stored, ["ss3"]);
  await page.close();
});
