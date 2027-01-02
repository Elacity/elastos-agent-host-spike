import assert from "node:assert/strict";
import test from "node:test";
import { pageQuery, readScreenMessage } from "./home-screen-frames.js";

const opened = (app, start) => readScreenMessage({ type: "home:screen", homeToken: "t", ask: { open_app: { app, start } } }).ask;

test("Open keeps capital letters in an admitted app name", () => {
  for (const app of ["Notes.2_x", "7Up", "A".repeat(64)]) {
    assert.deepEqual(opened(app, null), { app, query: {} });
  }
});

test("a page of Home gets the names it always had from an app that opens it, and no other", () => {
  const of = (app, start) => pageQuery(app, opened(app, start).query);
  assert.deepEqual(of("wallet", { wallet_request: "w1" }), { wallet_request: "w1" });
  assert.deepEqual(of("system", { settings: "models", focus: "www" }), { settings: "models", focus: "www" });
  assert.deepEqual(of("chat-room", { conversation_id: "c7", home_token: "x" }), { conversation_id: "c7" });
  assert.deepEqual(of("marketplace", { category: "models", id: "x" }), { category: "models" });
  for (const [app, start] of [
    ["marketplace", { category: "../models" }],
    ["wallet", { settings: "models" }], ["wallet", null], ["wallet", {}], ["library", { uri: "localhost://Users/a" }],
    ["wallet", { wallet_request: 5 }], ["wallet", { wallet_request: "a\nb" }], ["wallet", { wallet_request: "x".repeat(513) }],
    ["constructor", { name: "x" }],
  ]) assert.deepEqual(of(app, start), {}, `${app} ${JSON.stringify(start)}`);
  assert.deepEqual(pageQuery("wallet", { start: "not json" }), {});
  assert.deepEqual(pageQuery("wallet"), {});
});

test("a page gets a model, an offer or an item only in the one form that such a name has", () => {
  const of = (app, start) => pageQuery(app, opened(app, start).query);
  const model = `bafybei${"a".repeat(52)}`, offer = `model:${"0".repeat(64)}`, mint = "f".repeat(64);
  assert.deepEqual(of("assistant", { model_cid: model, offer_id: offer }), { model_cid: model, offer_id: offer });
  assert.deepEqual(of("assistant", { offer_id: "remote:ann:qwen-3" }), { offer_id: "remote:ann:qwen-3" });
  assert.deepEqual(of("elacity-player", { mint_id: mint }), { mint_id: mint });
  assert.deepEqual(of("elacity-reader", { mint_id: mint }), { mint_id: mint });
  for (const [app, start] of [
    ["assistant", { model_cid: "bafybei" }], ["assistant", { offer_id: "../../x" }], ["assistant", { mode: "agent" }],
    ["elacity-player", { mint_id: mint.toUpperCase() }], ["elacity-player", { mint_id: `${mint}0` }],
  ]) assert.deepEqual(of(app, start), {}, JSON.stringify(start));
});

test("the Assistant page receives the saved online model selected in System", () => {
  const offer_id = "model:hosted-0123456789abcdef0123456789abcdef";
  assert.deepEqual(pageQuery("assistant", opened("assistant", { offer_id }).query), { offer_id });
});
