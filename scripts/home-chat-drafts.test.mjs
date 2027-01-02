// What is written in Chat and not sent goes to the Chat that opens next, and to
// no other app. Home's own page and desktop in a real browser; Chat's own side is
// in chat-online-behavior.test.mjs.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { spoken } from "./words.mjs";
import vm from "node:vm";

const LEAVES = (host) => host.slice(host.indexOf("let reloads = "), host.indexOf("\n", host.indexOf("const leaves = ")) + 1);

// The desktop passes a press on, so it can come when Home has answered the one before it. It
// would end the sign-in that the same person has made in another tab meanwhile.
test("A press on Sign Out or Lock Screen that comes after the sign-in is over ends no other one", async () => {
  const host = spoken(readFileSync(new URL("../capsules/home/browser/home-shell-host.js", import.meta.url), "utf8"));
  const from = (start) => host.slice(host.indexOf(start), host.indexOf("\n}\n", host.indexOf(start)) + 3);
  for (const [first, notice, asked] of [["signOutFromRootShell", "", false], ["signOutFromRootShell", "", true],
    ["signOutFromRootShell", "Signed out.", true], ["lockScreen", "", false], ["lockScreen", "", true]]) {
    let sent = 0, said = notice, answers = [];
    const context = vm.createContext({ document: { body: { dataset: {} } }, homeSignsOut: false, homeHostLocked: false, shellState: {}, chatDrafts: null,
      reloadHomeShellHost() {}, clearLaunchedAppContexts() {}, takeBackCopies: async () => {}, shownPerson: () => "anna", showShellHostRecovery() {},
      agreesToLeave: () => asked ? new Promise((resolve) => answers.push(resolve)) : Promise.resolve(true),
      showHostAuthGate: async () => { context.homeHostLocked = true; },
      signOutHome: async () => { sent += 1; if (said instanceof Error) throw said; return said; }, console: { error() {} } });
    vm.runInContext(`${LEAVES(host)}${from("async function signOutFromRootShell(")}${from("async function lockScreen(")}`, context);
    // Home did not take the first one: the next press counts.
    said = new Error("no");
    const failed = context[first]();
    answers.shift()?.(true);
    await failed;
    assert.equal(sent, 1);
    said = notice;
    // The question of the second press stands open while the first one goes.
    const presses = [context[first](), ...(asked ? [context.signOutFromRootShell(), context.lockScreen()] : [])];
    for (const answer of answers.splice(0)) { answer(true); await new Promise(setImmediate); }
    await Promise.all(presses);
    for (const late of ["signOutFromRootShell", "lockScreen"]) { void context[late](); await new Promise(setImmediate); answers.shift()?.(true); await new Promise(setImmediate); }
    assert.equal(sent, 2, `${first} ${notice} ${asked}`);
    // Signed in again on the same page.
    if (!notice && first === "signOutFromRootShell") continue;
    context.homeHostLocked = false;
    const again = context.signOutFromRootShell();
    answers.shift()?.(true);
    await again;
    assert.equal(sent, 3);
  }
});

// home-person-switch.test.mjs has the one for a person who signs in elsewhere.
test("What was written in Chat ends with the person's sign-out", async () => {
  const host = spoken(readFileSync(new URL("../capsules/home/browser/home-shell-host.js", import.meta.url), "utf8"));
  const from = (start) => host.slice(host.indexOf(start), host.indexOf("\n}\n", host.indexOf(start)) + 3);
  let said = "";
  const context = vm.createContext({ OPAQUE_FRAME_TARGET: "*", reloadHomeShellHost() {}, showHostAuthGate: async () => {},
    document: { body: { dataset: {} } }, homeSignsOut: false, homeHostLocked: false, shellState: {}, agreesToLeave: async () => true, clearLaunchedAppContexts() {}, takeBackCopies: async () => {},
    shownPerson: () => "anna", signOutHome: async () => said, console: { error(_, error) { throw error; } } });
  vm.runInContext(`${from("let chatDrafts = ")}${from("function chatTextLeft(")}${LEAVES(host)}${from("async function signOutFromRootShell(")}`, context);
  const chat = () => ({ closed: false, given: [], postMessage({ drafts }) { this.given.push(JSON.stringify(drafts)); } });
  // Without a word from Home the page loads again, so that one is the last.
  for (const notice of ["Signed out.", ""]) {
    const [old, next] = [chat(), chat()];
    context.keepChatDrafts("anna", old, [["direct:ben", "Dear Ben"]]);
    old.closed = true;
    said = notice;
    await context.signOutFromRootShell();
    assert.equal(context.chatTextLeft(), false, "nobody else is asked about it");
    context.keepChatDrafts("anna", next, null);
    assert.deepEqual(next.given, ["[]"]);
  }
});
