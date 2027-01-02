import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { spoken } from "../../../scripts/words.mjs";

const source = spoken(readFileSync(new URL("./home-shell-host.js", import.meta.url), "utf8"));
const exportSource = source
  .slice(
    source.indexOf("export function passkeyStepUpResultErrorPayload"),
    source.indexOf("function isBoundedStepUpRequest"),
  )
  .replace("export function passkeyStepUpResultErrorPayload", "function passkeyStepUpResultErrorPayload");
const passkeyStepUpResultErrorPayload = vm.runInContext(
  `${exportSource}; passkeyStepUpResultErrorPayload;`,
  vm.createContext({ Error, String }),
);

test("passkey step-up error replies keep the three-key contract", () => {
  assert.equal(passkeyStepUpResultErrorPayload(new Error("Denied")).error, "Denied");
  assert.equal(
    passkeyStepUpResultErrorPayload(
      Object.assign(new Error("https://www.w3.org/TR/webauthn-2/#sctn-op-make-cred"), {
        name: "NotAllowedError",
      }),
    ).error,
    "Passkey verification was cancelled.",
  );
  assert.equal(
    passkeyStepUpResultErrorPayload(new Error("Passkey verification was cancelled.")).error,
    "Passkey verification was cancelled.",
  );
  for (const payload of [
    passkeyStepUpResultErrorPayload(new Error("Denied")),
    passkeyStepUpResultErrorPayload(
      Object.assign(new Error("cancelled"), { name: "AbortError" }),
    ),
  ]) {
    assert.deepEqual(Object.keys(payload).sort(), ["error"]);
  }
});

test("onPainted posts shownHomeV2App to /api/apps/home/frame/shown", () => {
  const start = source.indexOf("onPainted:");
  const end = source.indexOf("...frameTimers", start);
  assert.ok(start > 0 && end > start, "found onPainted handler in home-shell-host.js");
  const calls = [];
  const { onPainted } = vm.runInContext(
    `({ ${source.slice(start, end)} })`,
    vm.createContext({
      shownHomeV2App: () => "opening-1",
      homeAuthorityToken: "token-1",
      JSON,
      fetch: (url, init) => {
        calls.push({ url, init });
        return Promise.resolve();
      },
    }),
  );
  onPainted('["documents","opening-1","1"]');
  assert.equal(calls.length, 1);
  assert.equal(calls[0].url, "/api/apps/home/frame/shown");
  assert.equal(calls[0].init.method, "POST");
  assert.equal(calls[0].init.headers["x-elastos-home-token"], "token-1");
  assert.deepEqual(JSON.parse(calls[0].init.body), { app: "opening-1" });
});