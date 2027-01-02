// The screens of the Chat app in Home's own page, as a person meets them at a
// desk and on phones: what is there by name, that the message field is in
// reach, that nothing hangs over the edge, and that a finger finds each button.
// The app writes the screens itself: capsules/chat-room/app/screens.jsonl,
// which `cargo test` in that folder compares with what the app shows now.
//   CHAT_SCREENS_DIR=<folder>  keeps a picture of each one there
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test, { after, before } from "node:test";
import { createHome, serve } from "./lib/app-screen-fixture.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { SCREEN_PAGE } from "./lib/screen-page.mjs";

const SCREENS = new Map((await readFile(new URL("../capsules/chat-room/app/screens.jsonl", import.meta.url), "utf8"))
  .trim().split("\n").map((line) => JSON.parse(line)).map((screen) => [screen.name, screen]));
const DESK = { viewport: { width: 1200, height: 800 } };
const PHONE = { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true };
const SMALL = { viewport: { width: 320, height: 568 }, hasTouch: true, isMobile: true };

// What is on each screen, by role and name, or as text.
const THERE = {
  community: [
    ["listbox", "Conversations"], ["heading", "Community"], ["tab", "Messages"], ["tab", "People · 2"],
    ["textbox", "Message"], ["button", "Send"], ["button", "Emoji"], ["button", "Attach a file"], ["button", "More"],
    ["row", "Open the file"], ["row", "Add this ID"], ["link", /^https:\/\/a\.example/],
    ["Live"], ["report.pdf · 1.0 MB"], ["Delivery unconfirmed"], ["New message"],
    ["searchbox", "Search your chats"], ["button", "Invite someone"],
    ["Everybody in Community can read this. It cannot be taken back."],
  ],
  contact: [
    ["heading", "Ann"], ["textbox", "Message"], ["row", "Retry"], ["Direct message"],
    [/Check that both Homes are on and connected\. If your Profile is now on another computer, send from there\. Your Home keeps trying/],
  ],
  people: [["listbox", "People"], ["Active now"], ["Home online"]],
  person: [["dialog", "Ben"], ["button", "Add contact"], ["button", "Copy ID"], ["button", "Close"]],
  question: [
    ["dialog", 'Post "cat.png" in Community?'], ["button", "Post"], ["button", "Cancel"],
    ["Home keeps it in your Library. You can stop sharing it there."],
  ],
  "not-posted": [["Shared, not posted"], ["button", "Retry post"], ["button", "Open in Library"], ["textbox", "Message"]],
  "shared-file": [["dialog", "Get this file from Ben?"], ["button", "Get"], ["report.pdf · 1.0 MB"]],
  room: [
    ["img", "cat.png"], ["row", "Keep in Library"], ["row", "Save to this device"], ["On this Home"],
    ["tab", /^Access/], ["textbox", "Message"],
  ],
  access: [
    ["tab", /^Access/], ["switch", "People without a Home may ask to join"], ["button", "Copy the link"],
    ["https://home.example/apps/chat-room/"], ["heading", "Join requests"], ["heading", "Web guests"], ["heading", "Members"],
    ["row", "Answer in Inbox"], ["row", "Refuse"], ["row", "Remove"], [/^Phone wants to join\. \S/], ["switch", "Members may let guests in"], ["heading", "Open invitations"],
  ],
  start: [["Your chats will be here"], ["Invite someone, and write to each other."], ["button", "Invite someone"]],
  friend: [
    ["heading", "Ben"], ["Answer to Ben"], ["cat.png"], ["button", "Take cat.png out"], ["button", "Do not answer this message"],
    ["button", "Add photos or files"], ["row", "Show what it answers"], [/^Ben: “are you there\?”/], ["New from here"], ["Arrived"],
    ["row", "Show all 2 files"], ["img", "lake.png"], ["textbox", "Message"],
  ],
  files: [["dialog", "2 files"], ["img", "boat.png"], ["song.mp3"], ["button", "Open"], ["button", "Save to this device"], ["button", "Close"]],
  "quiet-hours": [["dialog", "Quiet hours"], ["combobox", /^From: 22:00/], ["combobox", /^Until: 07:00/], ["button", "Turn on"], ["button", "Cancel"]],
  found: [["listbox", "Messages found"], ["7 messages"], ["No conversation has this name."], ["Choose a chat from the list."]],
  searched: [["searchbox", "Search in this conversation"], ["listbox", "Messages found"], ["1 message"], ["button", "Close the search"], ["textbox", "Message"]],
  empty: [["Create your Profile first."], ["No messages yet."], ["heading", "Community"]],
  closed: [["heading", "Chat"], [/Home did not let Chat show your conversations/]],
};

let engine;
let served;
before(async () => {
  const playwright = await importProductSmokePlaywright();
  engine = await playwright.chromium.launch(productSmokeLaunchOptions());
  served = await serve();
});
after(async () => {
  await engine?.close();
  served?.server.closeAllConnections();
  served?.server.close();
});

async function show(name, size, run, now) {
  const { elements, rows } = SCREENS.get(name);
  const home = createHome();
  served.current.home = home;
  home.answersRows = false;
  home.present(elements);
  for (const [list, kept] of Object.entries(rows)) if (home.rows[list]) home.put(list, kept.rows);
  const context = await engine.newContext(size);
  context.setDefaultTimeout(5_000);
  // Old messages have their whole date, which on a phone fits beside the words or not, by the font.
  if (now) await context.clock.setFixedTime(now);
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => { if (message.type() === "error") errors.push(message.text()); });
  try {
    await page.goto(`${served.origin}${SCREEN_PAGE}?app=chat&title=Chat&run=r1#home_token=t1`);
    await page.locator("#screen[aria-busy='false'], #screen:not([aria-busy])").waitFor();
    await run(page, home);
    if (name === "access" || name === "access-phone") {
      assert.equal(await page.getByRole("button", { name: /^Make (another |a )link$/ }).count(), 0);
    }
    assert.deepEqual(errors, [], name);
  } finally {
    const folder = process.env.CHAT_SCREENS_DIR;
    if (folder) await page.screenshot({ path: `${folder}/${name}-${size.viewport.width}.png` }).catch(() => {});
    await context.close();
  }
}

// The buttons of a row are for the eye, with their words as the title. Whoever
// hears the page has the same in the menu of the row.
function found(page, [role, name]) {
  const all = name === undefined ? page.getByText(role)
    : role === "row" ? page.locator(`.s-row-button[title="${name}"]`)
      : page.getByRole(role, { name, exact: typeof name === "string" });
  return all.locator("visible=true").first();
}

async function isThere(page, all) {
  for (const one of all) {
    const thing = found(page, one);
    await thing.waitFor().catch((error) => { throw new Error(`${one.join(" ")} is not there: ${error.message}`); });
  }
}

/** Nothing hangs over the edge, and on a phone a finger finds each button. */
async function fits(page, phone) {
  const met = await page.evaluate(() => {
    const screen = document.querySelector("#screen");
    const small = [...document.querySelectorAll("button, input, textarea, select")]
      .filter((node) => node.checkVisibility({ opacityProperty: true }) && !node.closest(".s-hidden"))
      .map((node) => [node, (["checkbox", "radio"].includes(node.type) ? node.closest("label") : node).getBoundingClientRect()])
      .filter(([, box]) => box.width > 0 && box.height < 43.5)
      .map(([node, box]) => `${node.outerHTML.slice(0, 90)} ${box.height}`);
    return {
      page: document.documentElement.scrollWidth - innerWidth, screen: screen.scrollWidth - screen.clientWidth, small,
    };
  });
  assert.deepEqual([met.page, met.screen], [0, 0], "nothing hangs over the edge");
  if (phone) assert.deepEqual(met.small, [], "a finger finds each button");
}

/** A conversation takes the whole window, with its field at the foot. */
async function atTheFoot(page) {
  const box = await page.getByRole("textbox", { name: "Message" }).boundingBox();
  const { height } = page.viewportSize();
  assert.ok(box.y > height * 0.7, `the field stands at ${box.y} of ${height}`);
}

/** The field and the newest message are in the window without scrolling it. */
async function inReach(page, newest) {
  const { height } = page.viewportSize();
  for (const thing of [page.getByRole("textbox", { name: "Message" }), page.getByText(newest).first()]) {
    const box = await thing.boundingBox();
    assert.ok(box && box.y >= 0 && box.y + box.height <= height, `${newest}: ${JSON.stringify(box)} of ${height}`);
  }
}

// These stand in the list, which a phone shows before a conversation.
const IN_THE_LIST = ["found"];

for (const [name, all] of Object.entries(THERE)) {
  test(`${name}, at a desk`, () => show(name, DESK, async (page) => {
    await isThere(page, all);
    await fits(page, false);
    if (["contact", "room"].includes(name)) await atTheFoot(page);
    if (name === "community") {
      await inReach(page, "Delivery unconfirmed");
      const opacity = page.locator(".s-row-buttons", { has: page.locator('[title="Open the file"]') });
      assert.equal(await opacity.evaluate((node) => getComputedStyle(node).opacity), "1", "without a mouse over it");
    }
    if (name === "contact") await inReach(page, "see you");
  }));
  test(`${name}, on phones`, async () => {
    // At a desk the conversation stands beside the list. A phone shows one.
    const kept = SCREENS.get(name);
    const main_shown = !IN_THE_LIST.includes(name);
    const elements = kept.elements.map((it) => it.body.split
      ? { ...it, body: { split: { ...it.body.split, main_shown } } } : it);
    SCREENS.set(`${name}-phone`, { ...kept, elements });
    const list = ([role, what]) => role === "listbox" && what === "Conversations";
    const inTheList = ["New message", "searchbox/Search your chats", "button/Invite someone"];
    const besides = all.filter((one) => !list(one) && !inTheList.includes(one.join("/")));
    for (const size of [PHONE, SMALL]) {
      await show(`${name}-phone`, size, async (page) => {
        await isThere(page, main_shown ? besides : besides.slice(0, 2));
        await fits(page, true);
        if (name === "community") await inReach(page, "Delivery unconfirmed");
      });
    }
  });
}

test("a search with no matching conversations leaves room for message results", async () => {
  await show("community", DESK, async (page, home) => {
    const chats = page.getByRole("listbox", { name: "Conversations" });
    await chats.getByRole("option").first().waitFor();
    assert.ok((await chats.boundingBox()).height > 0);
    const results = SCREENS.get("found").elements.filter(it => it.id === "found-about" || it.id === "found");
    home.present(home.elements.flatMap(it => it.id === "chats" ? [it, ...results] : [it]));
    home.put("found", SCREENS.get("found").rows.found.rows);
    home.change("chats", { version: 2, total: 0, empty: "No conversation has this name." });
    await isThere(page, [["No conversation has this name."], ["listbox", "Messages found"]]);
    assert.equal(await chats.evaluate(node => node.clientHeight), 0);
  });
});

test("a phone has the list, and a way back to it", async () => {
  await show("phone-list", PHONE, async (page, home) => {
    await isThere(page, [["heading", "Chats"], ["listbox", "Conversations"], ["New message"]]);
    assert.equal(await page.getByRole("textbox", { name: "Message" }).isVisible(), false);
    await fits(page, true);
    await page.getByRole("option", { name: /Ben/ }).click();
    const opens = () => home.of("row_opened").concat(home.of("rows_chosen"));
    await assertSoon(() => assert.deepEqual(opens()[0]?.flat(), ["chats", "direct:ben"]));
  });
  await show("phone-talk", PHONE, async (page, home) => {
    await isThere(page, [["are you there?"], ["textbox", "Message"], ["button", "Conversations"]]);
    await inReach(page, "are you there?");
    await page.getByRole("button", { name: "Conversations" }).click();
    await assertSoon(() => assert.deepEqual(home.of("left"), ["chat"]));
  });
});

test("coming and going is one small quiet line in the middle, and no bubble", async () => {
  for (const size of [DESK, PHONE]) {
    const { elements } = SCREENS.get("room");
    SCREENS.set("room-main", { ...SCREENS.get("room"), elements: elements.map((it) => it.body.split
      ? { ...it, body: { split: { ...it.body.split, main_shown: true } } } : it) });
    await show("room-main", size, async (page) => {
      const message = await page.locator(".s-bubble .s-said-text").first().evaluate((node) => parseFloat(getComputedStyle(node).fontSize));
      for (const words of ["Ben joined the room", "owner left the room"]) {
        const line = page.getByRole("article", { name: words });
        await line.waitFor();
        assert.equal(await line.locator(".s-bubble, button").count(), 0, `${words} is no message`);
        const seen = await line.evaluate((row) => {
          const range = document.createRange();
          range.selectNodeContents(row);
          const [own, text] = [row.getBoundingClientRect(), range.getBoundingClientRect()];
          const word = row.querySelector(".s-said-text");
          return { beside: Math.abs(text.left + text.right - own.left - own.right) / 2, high: own.height,
            size: parseFloat(getComputedStyle(word).fontSize), back: getComputedStyle(word.parentElement).backgroundColor };
        });
        assert.ok(seen.beside < 2 && seen.high < 40, `${words}: ${JSON.stringify(seen)}`);
        assert.ok(seen.size < message, "smaller than what people say");
        assert.equal(seen.back, "rgba(0, 0, 0, 0)");
      }
    }, new Date("2025-12-23T15:00:00Z"));
  }
});

test("a person writes, chooses from the menus and hears what others wrote", () => show("community", DESK, async (page, home) => {
  await page.getByRole("textbox", { name: "Message" }).fill("hello all");
  await page.getByRole("button", { name: "Send" }).click();
  await assertSoon(() => {
    const [form, values] = home.of("form_sent")[0];
    assert.match(form, /^write-\d+$/);
    assert.match(JSON.stringify(values), /hello all/);
  });
  await page.getByRole("button", { name: "Emoji" }).click();
  await page.getByRole("menuitem").first().click();
  await assertSoon(() => assert.match(home.of("pressed").at(-1), /^emoji-/));
  await page.locator('.s-row-button[title="Open the file"]').click();
  await assertSoon(() => assert.match(home.of("row_pressed").at(-1).join(" "), /^messages-\d+ m12 lead-0$/));
  await page.getByRole("tab", { name: "People · 2" }).click();
  await assertSoon(() => assert.deepEqual(home.of("page_shown").at(-1), ["pages", "people"]));
}));

async function assertSoon(check) {
  let last;
  for (const until = Date.now() + 5_000; Date.now() < until;) {
    try {
      return check();
    } catch (error) {
      last = error;
    }
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  throw last;
}

// The part of the window that is about a conversation is another one for each.
const others = () => {
  const { elements } = SCREENS.get("friend");
  const main = elements.find(({ id }) => /^main-\d+$/.test(id)).id;
  const next = JSON.parse(JSON.stringify(elements).replaceAll(`"${main}"`, '"main-99"'));
  next.find(({ id }) => id === "title").body.text.spans[0].text = "Somebody else";
  return next;
};
const somebodyElse = (page) => page.getByRole("heading", { name: "Somebody else" }).waitFor();

// What stands beside both stays where it is, so the keyboard stays too, and a reader of the screen hears a line that changes.
test("the keyboard stays where it was when another conversation comes", async () => {
  await show("friend", DESK, async (page, home) => {
    const more = page.getByRole("button", { name: "More", exact: true });
    await more.focus();
    await more.evaluate((node) => {
      globalThis.takenOut = 0;
      new MutationObserver((all) => {
        for (const { removedNodes } of all) for (const gone of removedNodes) globalThis.takenOut += gone === node || gone.contains(node);
      }).observe(node.closest(".s-split"), { childList: true, subtree: true });
    });
    home.present(others());
    await somebodyElse(page);
    assert.equal(await more.evaluate((node) => node.getRootNode().activeElement === node), true);
    assert.equal(await page.evaluate(() => globalThis.takenOut), 0, "nothing was taken out for a moment");
    // The buttons of a choice go into another group. That takes them out, and the keyboard comes back.
    const group = JSON.stringify(others()).replaceAll('"head"', '"head-99"').replace("Somebody else", "Somebody new");
    home.present(JSON.parse(group));
    await page.getByRole("heading", { name: "Somebody new" }).waitFor();
    assert.ok(await page.evaluate(() => globalThis.takenOut) > 0);
    assert.equal(await more.evaluate((node) => node.getRootNode().activeElement === node), true);
  });
});

test("an open menu goes when another conversation comes", async () => {
  await show("friend", DESK, async (page, home) => {
    const menu = page.getByRole("menu", { name: "More" });
    await page.getByRole("button", { name: "More", exact: true }).click();
    await menu.waitFor();
    // Something new in the same conversation takes nothing away.
    const { text } = SCREENS.get("friend").elements.find(({ id }) => id === "title").body;
    home.change("title", { spans: text.spans.map((span) => ({ ...span, text: `${span.text} again` })) });
    await page.getByRole("heading", { name: /again$/ }).waitFor();
    assert.equal(await menu.count(), 1);
    home.present(others());
    await somebodyElse(page);
    assert.equal(await menu.count(), 0);
    assert.deepEqual(home.of("pressed"), []);
  });
});

// The same Home can be open on two devices. A menu says "Delete" about what is chosen, and not which one that is.
test("an open menu goes when something else is chosen from elsewhere", async () => {
  await show("friend", DESK, async (page, home) => {
    const menu = page.getByRole("menu", { name: "More" });
    await page.getByRole("button", { name: "More", exact: true }).click();
    await menu.waitFor();
    const { chosen, label } = SCREENS.get("friend").elements.find(({ id }) => id === "chats").body.rows;
    home.change("chats", { chosen: [...chosen], label: `${label} again` });
    await page.getByRole("listbox", { name: `${label} again` }).waitFor();
    assert.equal(await menu.count(), 1, "the same choice takes nothing away");
    // Something else comes and goes, as a file on its way does.
    const { elements } = SCREENS.get("friend");
    const title = elements.find(({ id }) => id === "title");
    const span = { ...title.body.text.spans[0], text: "On its way, for the test" };
    const note = { ...title, id: "note-of-the-test", body: { text: { role: "paragraph", spans: [span] } } };
    for (const all of [[...elements, note], elements]) {
      home.present(all);
      await page.getByText(span.text).waitFor({ state: all === elements ? "detached" : "visible" });
      assert.equal(await menu.count(), 1, "what comes and goes elsewhere takes nothing away");
    }
    home.change("chats", { chosen: ["somebody-else"], label: `${label} now` });
    await page.getByRole("listbox", { name: `${label} now` }).waitFor();
    assert.equal(await menu.count(), 0);
    assert.deepEqual(home.of("pressed"), []);
  });
});

test("what is chosen in a menu belongs to the screen on which it was opened", async () => {
  await show("friend", DESK, async (page, home) => {
    await page.getByRole("button", { name: "More", exact: true }).click();
    const item = page.getByRole("menuitem").first();
    await item.waitFor();
    const opened = home.revision;
    const { text } = SCREENS.get("friend").elements.find(({ id }) => id === "title").body;
    home.change("title", { spans: text.spans.map((span) => ({ ...span, text: `${span.text} again` })) });
    await page.getByRole("heading", { name: /again$/ }).waitFor();
    await item.click();
    await assertSoon(() => assert.equal(home.of("pressed").length, 1));
    assert.equal(home.lookedAt.find(([what]) => what.pressed)[1], opened);
  });
});
