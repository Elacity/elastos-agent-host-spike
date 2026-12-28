// What is written in Chat and not sent goes to the Chat that opens next, and to
// no other app. Home's own page and desktop in a real browser; Chat's own side is
// in chat-online-behavior.test.mjs.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { savedLayout, startHome } from "./lib/home-desktop-fixture.mjs";

test("Home gives what a closed Chat left to the next Chat, and only to Chat", { timeout: 60000 }, async (t) => {
  const home = await startHome(t, { layout: { ...savedLayout(), taskbar: ["chat-room", "library"] } });
  const visitor = await home.visit();
  const open = async (target) => {
    const page = await visitor.open(target);
    await page.evaluate((homeToken) => {
      window.tell = (message) => top.postMessage({ ...message, homeToken }, "*");
      window.given = [];
      addEventListener("message", ({ data }) => { if (data?.type === "home:chat-drafts") window.given.push(data.drafts); });
      window.tell({ type: "home:app-ready" });
    }, `fixture-${target}-token`);
    return page;
  };
  const tell = (page, drafts) => page.evaluate((drafts) => window.tell({ type: "home:chat-drafts", drafts }), drafts);
  const given = async (page) => {
    await page.waitForFunction(() => window.given.length > 0);
    return page.evaluate(() => window.given.splice(0));
  };
  const written = [["direct:anna", "Dear Anna"], [null, "Hello all"]];

  const first = await open("chat-room");
  await tell(first, null);
  assert.deepEqual(await given(first), [[]]);
  await tell(first, written);
  // What is no list of texts replaces nothing.
  for (const wrong of ["text", [["direct:anna"]], [["direct:anna", 5]], [[7, "text"]]]) await tell(first, wrong);
  await visitor.press("chat-room", "close");

  const library = await open("library");
  await tell(library, null);
  const second = await open("chat-room");
  await tell(second, null);
  assert.deepEqual(await given(second), [written]);
  assert.deepEqual(await library.evaluate(() => window.given), []);
  await tell(second, []);
  await visitor.press("chat-room", "close");
  const third = await open("chat-room");
  await tell(third, null);
  assert.deepEqual(await given(third), [[]]);
  await visitor.noErrors();
});

test("What was written in Chat ends with the person's sign-out", async () => {
  const host = readFileSync(new URL("../capsules/home/browser/home-shell-host.js", import.meta.url), "utf8");
  const from = (start) => host.slice(host.indexOf(start), host.indexOf("\n}\n", host.indexOf(start)) + 3);
  let said = "";
  const context = vm.createContext({ OPAQUE_FRAME_TARGET: "*", reloadHomeShellHost() {}, showHostAuthGate: async () => {},
    document: { body: { dataset: {} } }, homeSignsOut: false, shellState: {}, agreesToLeave: async () => true, clearLaunchedAppContexts() {}, takeBackCopies: async () => {},
    shownPerson: () => "anna", signOutHome: async () => said, console: { error(_, error) { throw error; } } });
  vm.runInContext(`${from("let chatDrafts = ")}${from("async function signOutFromRootShell(")}`, context);
  const chat = () => ({ closed: false, given: [], postMessage({ drafts }) { this.given.push(JSON.stringify(drafts)); } });
  for (const notice of ["", "Signed out."]) {
    const [old, next] = [chat(), chat()];
    context.keepChatDrafts("anna", old, [["direct:ben", "Dear Ben"]]);
    old.closed = true;
    said = notice;
    await context.signOutFromRootShell();
    context.keepChatDrafts("anna", next, null);
    assert.deepEqual(next.given, ["[]"]);
  }
});
