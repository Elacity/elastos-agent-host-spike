import assert from "node:assert/strict";
import test from "node:test";
import {
  asksForSharedFiles, initialOf, nameAndKind, requestedShare, whatStopped, whoCanOpen, wordsOf,
} from "./home-share-file.js";

const library = { kind: "app-frame", targetId: "library", homeToken: "library-launch" };
const uri = "localhost://Users/ada/Documents/Rent contract.pdf";
const asks = (change = {}) => ({ type: "home:share-file", uri, homeToken: "library-launch", ...change });

test("only Library asks Home to share a file, and it says nothing but which", () => {
  assert.equal(requestedShare(library, asks()), uri);
  for (const context of [{ ...library, targetId: "chat-room" }, { ...library, kind: "shell-frame" }, { ...library, homeToken: "other" }]) {
    assert.equal(requestedShare(context, asks()), "", JSON.stringify(context));
  }
  for (const change of [
    { person: "did:key:z6MkMallory" }, { note: "hello" }, { uri: undefined }, { uri: 7 },
    { uri: "https://example.test/a.pdf" }, { uri: `localhost://${"x".repeat(4096)}` },
  ]) assert.equal(requestedShare(library, asks(change)), "", JSON.stringify(change).slice(0, 80));
  const list = { type: "home:shared-files", homeToken: "library-launch" };
  assert.equal(asksForSharedFiles(library, list), true);
  assert.equal(asksForSharedFiles(library, { ...list, uri }), false);
  assert.equal(asksForSharedFiles({ ...library, targetId: "browser" }, list), false);
});

test("the sheet names a file as people do", () => {
  assert.deepEqual(nameAndKind("Rent contract 2027.pdf"), { title: "Rent contract 2027", kind: "PDF" });
  assert.deepEqual(nameAndKind("photo.jpg.exe"), { title: "photo.jpg", kind: "EXE" });
  for (const name of ["README", ".profile", "Letter.of thanks", "a.verylongend"]) {
    assert.deepEqual(nameAndKind(name), { title: name, kind: "File" });
  }
  assert.equal(initialOf("jonas"), "J");
  assert.equal(initialOf("  “Äiti”"), "Ä");
  assert.equal(initialOf("\u{1F600}"), "\u{1F600}");
  assert.equal(initialOf(""), "?");
});

test("the sheet says only what is so when single people and all contacts have one file", () => {
  const jonas = { id: "j", name: "Jonas", contact: true };
  const aino = { id: "a", name: "Aino", contact: true };
  const mum = { id: "m", name: "Mum", contact: true };
  const gone = { id: "g", name: "Old friend", contact: false };
  const view = (access, everyone = null) => ({ access, everyone });
  const all = { contacts: 3 };
  const text = (parts) => parts.map((part) => part.name ?? part).join("");
  for (const [has, person, words] of [
    [view([]), jonas, "Only Jonas can open it"],
    [view([jonas, gone]), jonas, "Only Jonas can open it"],
    [view([aino]), jonas, "Jonas can open it, and so can Aino"],
    [view([aino, jonas, mum]), jonas, "Jonas can open it, and so can Aino and Mum"],
    [view([aino, mum, { ...mum, id: "n" }]), jonas, "Jonas can open it, and so can Aino and 2 more"],
    [view([], all), jonas, "Jonas can open it, and so can all your contacts"],
    [view([]), null, "Only the person you choose can open it"],
    [view([], all), null, "The person you choose can open it, and so can all your contacts"],
  ]) assert.equal(text(whoCanOpen(has, person)), words);
  const jonasLostIt = "Jonas can't open it any more. A copy that Jonas saved stays with Jonas.";
  for (const [left, person, words] of [
    [view([]), jonas, jonasLostIt],
    [view([aino]), jonas, jonasLostIt],
    [view([], all), jonas, "You took it back from Jonas, but all your contacts can still open it, and so can Jonas."],
    [view([], all), gone, "Old friend can't open it any more. A copy that Old friend saved stays with Old friend."],
    [view([gone]), null, "Your contacts can't open it any more. Copies that they saved stay with them."],
    [view([jonas]), null, "Your other contacts can't open it any more, but Jonas still can. Copies that they saved stay with them."],
  ]) assert.equal(text(whatStopped(left, person)), words);
});

test("only Home's own refusal is shown word by word", () => {
  const failed = "Home could not do this. Try again.";
  const refusal = { status: "error", code: "empty_file", message: "Empty files can't be shared." };
  assert.equal(wordsOf(new Error(`request failed: 400 Bad Request ${JSON.stringify(refusal)}`)), refusal.message);
  assert.equal(wordsOf(new Error("request failed: 502 Bad Gateway <html>{broken")), failed);
  assert.equal(wordsOf(new Error('request failed: 500 {"message":"provider unavailable: did:key:z6Mk"}')), failed);
  assert.equal(wordsOf(undefined), failed);
});
