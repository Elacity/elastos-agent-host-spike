import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import { spoken } from "./words.mjs";

const source = spoken(readFileSync(new URL("../capsules/home/browser/settings/system.js", import.meta.url), "utf8"));

function functionBody(name) {
  const start = source.indexOf(`function ${name}(`);
  assert.notEqual(start, -1, name);
  let depth = 0;
  let seen = false;
  for (let index = source.indexOf("{", start); index < source.length; index += 1) {
    const char = source[index];
    if (char === "{") {
      depth += 1;
      seen = true;
    } else if (char === "}") {
      depth -= 1;
      if (seen && depth === 0) {
        return source.slice(start, index + 1);
      }
    }
  }
  throw new Error(`unclosed ${name}`);
}

const context = vm.createContext({});
vm.runInContext(
  [functionBody("readText"), functionBody("humanizeName"), functionBody("technicalStateText")].join("\n"),
  context,
);

function shown(state) {
  return vm.runInContext(`technicalStateText(${JSON.stringify(state)})`, context);
}

const sentence = "Users/note.bin is not readable. Make it readable or move it out of the folder, then restart.";

test("a refusal sentence stays the System state text", () => {
  assert.equal(shown(sentence), sentence);
  assert.equal(shown(`  ${sentence}  `), sentence);
});

test("a short state name is still a label", () => {
  assert.equal(shown("running"), "Running");
});

test("Local apps are off. stays as it is", () => {
  assert.equal(shown("Local apps are off."), "Local apps are off.");
});

test("device and operation names use the words on the Identity page", () => {
  vm.runInContext(functionBody("shortDid"), context);
  assert.equal(context.humanizeName("get_did"), "Get Identity");
  assert.equal(context.shortDid("did:key:z123"), "z123");
  assert.equal(context.shortDid("did:key:abcdefghijklmnopqrstuvwxyz0123456789"), "abcdefghij…23456789");
});
