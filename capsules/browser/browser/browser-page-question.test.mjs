import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

import { createPageQuestion } from "./browser-page-question.js";
import { spoken } from "../../../scripts/words.mjs";

function element() {
  const listeners = new Map();
  return {
    hidden: false, textContent: "", value: "", focused: 0,
    focus() { this.focused += 1; },
    addEventListener: (type, listener) => listeners.set(type, listener),
    fire: (type, init = {}) => listeners.get(type)({ type, preventDefault() {}, ...init }),
  };
}

function panel({ deliver = async () => {} } = {}) {
  const parts = Object.fromEntries(["form", "heading", "message", "field", "no", "yes"].map((name) => [name, element()]));
  const root = { ...element(), hidden: true,
    querySelector: (selector) => parts[selector === "form" ? "form" : selector.match(/^\[data-question-(\w+)\]$/)[1]] };
  const sent = [], errors = [];
  const question = createPageQuestion({ panel: root, isPersonHere: () => true, onError: (error) => errors.push(error.message),
    sendAnswer: (answer) => { sent.push(answer); return deliver(answer); } });
  return { ...parts, root, sent, errors, ...question };
}

const ask = (id, kind, extra = {}) => ({ schema: "elastos.browser.page-question/v1", id, kind,
  site: "shop.example", message: "Delete everything?", default_text: "", ...extra });

test("a website's question is shown and the person's answer is sent once", () => {
  const browser = panel();
  browser.show(ask("one", "confirm"));
  assert.equal(browser.root.hidden, false);
  assert.equal(browser.heading.textContent, "shop.example asks:");
  assert.equal(browser.message.textContent, "Delete everything?");
  assert.deepEqual([browser.field.hidden, browser.no.hidden, browser.yes.textContent], [true, false, "OK"]);
  assert.equal(browser.yes.focused, 1);
  browser.show(ask("one", "confirm"));
  assert.equal(browser.yes.focused, 1, "the same question does not take the focus again");

  browser.form.fire("submit");
  assert.deepEqual(browser.sent, [{ type: "page_answer", question_id: "one", accept: true, text: "" }]);
  assert.equal(browser.root.hidden, true);
  browser.show(ask("one", "confirm"));
  assert.equal(browser.isOpen(), false, "a state from before the answer does not ask again");
  browser.show(ask("two", "confirm"));
  browser.no.fire("click");
  assert.deepEqual(browser.sent[1], { type: "page_answer", question_id: "two", accept: false, text: "" });
});

test("a question for a word has a field, a notice has one button, and leaving has its own words", () => {
  const browser = panel();
  browser.show(ask("name", "prompt", { default_text: "nobody" }));
  assert.deepEqual([browser.field.hidden, browser.field.value, browser.field.focused], [false, "nobody", 1]);
  browser.field.value = "Zoë";
  browser.form.fire("submit");
  assert.equal(browser.sent[0].text, "Zoë");

  browser.show(ask("notice", "alert", { site: "" }));
  assert.deepEqual([browser.heading.textContent, browser.no.hidden], ["This page says:", true]);
  browser.root.fire("keydown", { key: "Escape" });
  assert.equal(browser.sent[1].accept, true);

  browser.show(ask("leave", "beforeunload", { message: "" }));
  assert.deepEqual([browser.heading.textContent, browser.message.textContent, browser.no.textContent, browser.yes.textContent],
    ["Leave this page?", "What you typed there may be lost.", "Stay", "Leave"]);
  browser.root.fire("keydown", { key: "Escape" });
  assert.equal(browser.sent[2].accept, false, "Escape stays on the page");
});

test("an answer that is not delivered leaves the question open", async () => {
  const browser = panel({ deliver: async () => { throw new Error("not delivered"); } });
  browser.show(ask("one", "confirm"));
  browser.form.fire("submit");
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(browser.errors, ["not delivered"]);
  browser.show(ask("one", "confirm"));
  assert.equal(browser.isOpen(), true);
});

test("Browser takes the question from every state of the page, and from no other answer", () => {
  const source = spoken(readFileSync(new URL("./browser.js", import.meta.url), "utf8"));
  const body = source.slice(source.indexOf("function syncViewFromResponse("), source.indexOf("\nfunction syncDisplayInputFromSession("));
  const shown = [], messages = [];
  const state = vm.createContext({ pageQuestion: { show: (question) => shown.push(question?.id ?? null) },
    showStatus: (message) => messages.push(message), updateNavState() {}, currentView: null, canGoBack: false, canGoForward: false });
  vm.runInContext(body, state);
  state.syncViewFromResponse({ page_question: ask("one", "confirm") });
  state.syncViewFromResponse({ width: 1280, height: 720 });
  state.syncViewFromResponse({ accepted: false, page_question: ask("one", "confirm") });
  state.syncViewFromResponse({ accepted: true, page_question: null });
  assert.deepEqual(shown, ["one", "one", null]);
  assert.deepEqual(messages, ["Answer the question on this page first."]);
});
