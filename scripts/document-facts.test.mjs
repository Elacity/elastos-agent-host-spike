// What the documents say about Home, held against the code that does it. Each
// test reads the fact in the source first. When that fact changes, the test
// says so, and the sentence has to be read again.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
const line = (text) => text.replace(/\s+/g, " ").trim();
const server = "elastos/crates/elastos-server/src/";
const RELEASE = "docs/RELEASE_3.0.md";
const UPGRADE = "docs/UPGRADE_FROM_2.0.2.md";

/** The steps and entries of a document, each with the lines that belong to it. */
const entries = (path) => read(path).split(/\n(?=- |\d+\. |#+ )|\n\n(?=\S)/).map(line);

function entry(path, start) {
  const found = entries(path).filter((text) => text.replace(/^(- |\d+\. )/, "").startsWith(start));
  assert.equal(found.length, 1, `${path} has one entry that begins with "${start}"`);
  return found[0];
}

test("the release note names what stays readable on the disk of a locked Home", () => {
  // Each row of the storage table that says "No", in the words of the note.
  // storage-documentation.test.mjs asks for the exact cells of that table.
  const words = {
    "Browser profile": "your sign-ins to websites in Browser",
    "Model provider credentials": "your keys for online AI",
    "Model run records": "the latest AI answers",
    Notifications: "your notices",
    "Community history": "the Community messages",
    "Publisher key and app catalog": "the key that signs the apps you publish",
  };
  const table = read("SECURITY.md").split("| Data and storage path |")[1].split("\n\n")[0];
  const plain = table.split("\n").map((row) => row.split("|").map((cell) => cell.trim()))
    .filter((cells) => /^No\b/.test(cells[2])).map((cells) => cells[1].split(":")[0]);
  assert.deepEqual(plain.sort(), Object.keys(words).sort(), "a new row needs its words in the note");

  const limit = entry(RELEASE, "**The lock does not hide everything.**");
  for (const said of [...Object.values(words), "the titles of your documents", "the records of Wallet requests"]) {
    assert.ok(limit.includes(said), `the note does not say that a reader of the disk gets ${said}`);
  }
  assert.match(limit, /Turn on the disk encryption of your computer/);
  assert.match(limit, /\(\.\.\/SECURITY\.md#stored-keys-and-recovery\)/);
});

test("the update guide ends with what to do with the copy that opens without the passphrase", () => {
  const copy = entry(UPGRADE, "**Make a copy.**");
  assert.match(copy, /cp -Rp "\$HOME\/Library\/Application Support\/elastos" "\$HOME\/elastos-2\.0\.2"/);
  // Home wraps the two key files of its own folder. Those in a copy stay as they were.
  assert.match(line(read("SECURITY.md")), /with its existing `recovery-archive\.key` and `wallet-key\.hex`, without the protection of a passphrase/);
  assert.match(line(read(UPGRADE)), /The copy opens your private files and your Wallet accounts without a passphrase\./);

  const update = read(UPGRADE).split("\n## The update\n")[1].split("\n## ")[0];
  const last = line(update.split(/\n(?=\d+\. )/).at(-1).split("\n\n")[0]);
  assert.match(last, /^\d+\. \*\*When 3\.0 works, move the copy away or delete it\.\*\*/);
  assert.match(last, /without your passphrase/);
  assert.match(last, /an encrypted disk/);
  assert.match(last, /Without the copy you cannot go back to 2\.0\.2\./);
  // The folder that an app gets now has the publisher's key in its name, so no
  // app opens the files that stayed in the old one. The copy still opens them.
  assert.match(read(`${server}app_data.rs`), /folder: format!\("\{\}\.\{\}", name\.to_ascii_lowercase\(\), &key\[\.\.32\]\)/);
  assert.match(last, /The copy still opens files of step 2 that you did not save again\. If there are any, move the copy and do not delete it\./);
});

test("the old app saves its files again, and nobody is told to move them by hand", () => {
  // The label on a protected file names its place. A moved one stays closed.
  assert.match(line(read(`${server}auth.rs`)), /is labelled for \{label_path\}, so Home will not open it here/);
  for (const text of [
    entry(UPGRADE, "**Let your own apps save their files again.**"),
    entry(RELEASE, "**Some files of apps you wrote yourself for 2.0.2 are not opened.**"),
  ]) {
    assert.match(text, /let it save a copy in Documents/);
    assert.match(text, /Do not move the files by hand/);
    assert.doesNotMatch(text, /Move (?:them|the files)/);
  }
});

test("the install guide says when Home looks for updates by itself", () => {
  const source = read(`${server}api/gateway_update_notice.rs`);
  const seconds = (name) => source.match(new RegExp(`const ${name}: u64 = ([\\d* ]+);`))[1]
    .split("*").reduce((product, factor) => product * Number(factor), 1);
  const text = (name) => JSON.parse(source.match(new RegExp(`const ${name}: &str =\\s*("[^"\\n]*");`))[1]);
  assert.match(source, /fn default\(\) -> Self \{\s*Self \{\s*schema: SCHEMA\.into\(\),\s*background_checks: true,/);
  assert.match(source, /FIRST_WAIT \+ spread\(\)\.min\(MAX_SPREAD\) \/ 20/);
  assert.match(source, /CHECK_INTERVAL \+ spread\(\)\.min\(MAX_SPREAD\)/);
  assert.match(read(`${server}api/gateway_server.rs`), /gateway_update_notice::start\(data_dir\.clone\(\)\)/);
  const [first, spread, every] = ["FIRST_WAIT", "MAX_SPREAD", "CHECK_INTERVAL"].map(seconds);

  const guide = line(read("docs/INSTALL.md").split("\n## How updates reach your Home\n")[1].split("\n## ")[0]);
  for (const said of [
    `${first / 60} to ${(first + spread / 20) / 60} minutes after it starts`,
    `about every ${every / 3600} to ${(every + spread) / 3600} hours`,
    `**${text("SWITCH_LABEL")}** in **System > About**`,
    "The update server can see the address your Home connects from and when it checks, but not your name or installed version.",
    `"${text("NOTICE_TITLE")}"`,
  ]) {
    assert.ok(guide.includes(said), `the guide does not say: ${said}`);
  }
  assert.match(text("ON_TEXT"), /The update server can see your internet address and when you check, but not your name or installed version\./);
  assert.doesNotMatch(guide, /only while its System page is open|does not check when the Runtime starts|no update badge/);
});

test("the documents say who can run apps on a Home and that each app has its own process", () => {
  // Every Runtime of a Home gets this provider, and it has no other way to run an app.
  assert.match(read(`${server}main.rs`), /fn app_component_provider[^}]*worker_load_home::app_provider\(data_dir\);/);
  assert.match(read(`${server}worker_load_home.rs`), /ComponentProvider::in_workers\(self\.launcher\(\)\)/);
  // An app of a publisher that the owner did not approve waits for that approval.
  assert.match(read(`${server}third_party_install.rs`), /approved_publishers\(\)\) \{\s*return Ok\(InstallOutcome::PublisherTrustRequired/);

  const [security, model] = ["SECURITY.md", "docs/CAPSULE_MODEL.md"].map((path) => line(read(path)));
  const row = read("docs/V3_TRUTH_IN_LABELING.md").split("\n").find((text) => text.startsWith("| TIL-03 |"));
  for (const [name, text] of Object.entries({ security, model, row })) {
    assert.match(text, /in a closed worker process of its own/, name);
    assert.match(text, /publishers? (?:that )?the owner approved/, name);
    assert.doesNotMatch(text, /inside the Runtime process|Components in-process|Runtime threads for these launches|does not launch that worker/, name);
  }
  assert.doesNotMatch(security, /Installed Homes admit only|before they are admitted|apps run in a second Runtime process/);
  assert.doesNotMatch(security, /The app and the key are in the same operating system process/);
});

test("the security page says what the process that starts the apps holds", () => {
  const source = read(`${server}api/home_lock_gateway.rs`);
  // At unlock Home hands this process the key made from the passphrase.
  assert.match(source, /async fn give_key\([^}]*HomeKeyVault::passphrase_kek\(dir\)\?;[^}]*"unlock-home"/);
  const paragraph = read("SECURITY.md").split("\n\n").map(line)
    .find((text) => text.startsWith("In an installed Home, a second Runtime process"));
  assert.ok(paragraph, "the security page has its paragraph on that process");
  assert.ok(paragraph.endsWith("While Home is unlocked, this process also holds the key that opens everybody's private files and the Wallet accounts that Home made. The apps themselves do not get it."), paragraph);
});

test("the release note marks what is still on a branch, and only that", () => {
  const note = read(RELEASE);
  assert.doesNotMatch(line(note), /comes with the next merge/);
  // Wallet has these words, so the note's Wallet part carries no mark.
  assert.match(read("capsules/wallet/browser/wallet-signing-review.js"), /Wallet cannot explain what it does\. Approve only if you trust the site\./);
  assert.match(read("capsules/wallet/browser/wallet-requests.js"), /Wallet cannot show what this would sign\. [^"]*you can only reject it\./);
  // Until System has a button that ends a share, the note marks that line. The
  // mark and the line that explains it go when System has the button.
  const joined = /"Stop sharing"/.test(read("capsules/system/browser/system.js"));
  const marked = entries(RELEASE).filter((text) => text.includes("(comes with claude/"));
  assert.deepEqual(marked.map((text) => text.split("**")[1]), joined ? [] : [undefined, "System > Models"],
    "one line of the note explains the mark, and the shared models carry it");
  // A person starts a share in System > Sharing, and every Home has that app.
  assert.match(read("capsules/system/browser/index.html"), /<h1 id="sharing-title" class="pc2-section-title">Sharing<\/h1>/);
  assert.ok(JSON.parse(read("components.json")).profiles.home.components.includes("services"));
  assert.match(line(note), /You can share such a model with your contacts in \*\*System > Sharing\*\*\. It goes on answering them while your Home is locked\./);
  // A person who holds the pass installs a paid app. Home itself sells none.
  assert.match(read(`${server}runtime.rs`), /match self\.installer\.get\(\) \{\s*Some\(person\) => \{\s*let held = self\.check_pass\(manifest, Some\(person\.as_str\(\)\)\)\.await;/);
  assert.match(line(note), /Home sells no pass for a paid app yet\.\*\* You get the pass outside Home\. With the pass in your Wallet you can install the app in Marketplace\./);
});
