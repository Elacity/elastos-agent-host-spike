import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

// What a person needs before they have to ask somebody: each text stands where
// that person looks for it.
const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8").replace(/\s+/g, " ");

test("every text that asks for a backup of the files says how to make one", () => {
  for (const [path, before] of [
    ["capsules/system/browser/index.html", /Your files are not in it: to back them up, open/],
    ["capsules/system/browser/system.js", /Your files are not in it\. Back them up in/],
    ["capsules/system/browser/system.js", /Keep copies of important files elsewhere: in/],
    ["capsules/home-gui/browser/shell-setup-sheet.js", /Your files need their own backup: in/],
    ["docs/RELEASE_3.0.md", /Your documents and photos are not in it, so back them up separately: in/],
  ]) {
    assert.match(read(path), new RegExp(`${before.source} (\\*\\*)?Library.{0,40}\\bDownload\\b`), path);
  }
  for (const path of ["capsules/system/browser/index.html", "docs/RELEASE_3.0.md"]) {
    assert.match(read(path), /up to 1 GB at a time\. Files (that you )?cop(ied|y) out of Home's data folder do not open/, path);
  }
});

test("the kit, the Wallet key and the way to help say that nobody asks for them", () => {
  assert.match(read("capsules/system/browser/index.html"),
    /Nobody from ElastOS ever asks for your kit, its password, your passphrase or a Wallet key\./);
  assert.match(read("capsules/wallet/browser/wallet-account-actions.js"),
    /Nobody from ElastOS ever asks for it, for your Recovery Kit, its password or your passphrase\..*\[note, never, key, /);
  assert.match(read("docs/INSTALL.md"),
    /Ask for help in \[GitHub issues\].{0,250}Nobody from ElastOS ever asks for your Recovery Kit, its password, your passphrase or a Wallet key: send them to nobody\./);
});

test("Chat and the release note say that a Community message stays", () => {
  assert.match(read("capsules/chat-room/browser/index.html"),
    /<p class="detail community-public">Everybody in Community can read this\. It cannot be taken back\.<\/p> <form id="composer-form"/);
  assert.match(read("docs/RELEASE_3.0.md"),
    /What you write in Community cannot be taken back\.\*\* Everybody in Community can read it, and you cannot hide a person yet\./);
});

test("Welcome, System and the release note say that Home does not start with its computer", () => {
  // Welcome is gone after the first press. System keeps the line, and says that it goes with Home.
  assert.match(read("capsules/system/browser/index.html"),
    /data-settings="about".*Start Home<\/div> <p class="pc2-card-sublabel">Home does not start with its computer\. After a restart, open a terminal there and run: <code>elastos home --browser<\/code><\/p> <p class="pc2-card-sublabel">This page is not there while Home is stopped, so write the line down\.<\/p>/);
  assert.match(read("capsules/home-gui/browser/home-gui-template.html"),
    /Home does not start with its computer\. After a restart, open a terminal there and run: <code>elastos home --browser<\/code>/);
  assert.match(read("docs/RELEASE_3.0.md"),
    /Home does not start with your computer\.\*\* After a restart, open a terminal and run `elastos home --browser`\./);
});

test("a person who cannot go on alone learns where to ask, and what not to send", () => {
  const server = "elastos/crates/elastos-server/src/";
  const [, address] = read(`${server}lib.rs`).match(/macro_rules! help_address \{ \(\) => \{ "(https:[^"]+)" \}; \}/);
  assert.equal(address, "https://github.com/elastos/elastos-runtime/issues");
  const about = read("capsules/system/browser/index.html").match(/data-field="help">.*?<\/div> <p(.*?)<\/div>/)[1];
  assert(about.includes(`Ask at ${address}. Everybody can read what you write there.`), about);
  assert(about.includes("Home's log is the file update-controller/runtime.log in Home's data folder."), about);
  assert(about.includes("do not post it in public"), about);
  assert(about.includes("Nobody from ElastOS ever asks for your Recovery Kit, its password, your passphrase or a Wallet key."), about);
  // The reader of these sentences is the operator, so none of them sends the
  // reader to an operator.
  let named = 0;
  for (const path of ["installed_release.rs", "install_transaction.rs", "install_transaction/support.rs", "update_controller.rs"]) {
    const source = read(server + path);
    assert.doesNotMatch(source, /operator repair|repair by hand|ask the operator/, path);
    const asks = source.match(/ask for help at ", help_address!\(\)/gi) || [];
    assert.equal((source.match(/ask for help at/gi) || []).length, asks.length, path);
    named += asks.length;
  }
  assert(named >= 12, `${named} sentences name the address`);
});
