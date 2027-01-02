// Reasoning tags count only at the start of a reply, and only with their close.
import assert from "node:assert/strict";
import test from "node:test";
import { splitThinkTaggedContent } from "../scripts/fixtures/former-pages/assistant/browser/agent-state.js";

test("an inline analysis tag stays in the reply", () => {
  const text = "Keep this <analysis>code</analysis> and the rest.";
  assert.deepEqual(splitThinkTaggedContent(text), { thinking: "", answer: text });
});

test("a leading think block with its close is split from the reply", () => {
  assert.deepEqual(splitThinkTaggedContent("<think>plan</think>\n\nHello."), {
    thinking: "plan",
    answer: "Hello.",
  });
});

test("a leading think block without a close keeps the whole reply", () => {
  const text = "<think>plan without an end and then code";
  assert.deepEqual(splitThinkTaggedContent(text), { thinking: "", answer: text });
});

test("whitespace before a complete reasoning block is part of the preamble", () => {
  assert.deepEqual(splitThinkTaggedContent("\n \t<think>plan</think> Hello."), {
    thinking: "plan", answer: "Hello.",
  });
  const text = "\n <think>unfinished</analysis>";
  assert.deepEqual(splitThinkTaggedContent(text), { thinking: "", answer: text });
});
