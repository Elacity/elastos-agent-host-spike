// What the documents say about Home, held against the code that does it. Each
// test reads the fact in the source first. When that fact changes, the test
// says so, and the sentence has to be read again.
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { spoken } from "./words.mjs";
import test from "node:test";

const read = (path) => spoken(readFileSync(new URL(`../${path}`, import.meta.url), "utf8"));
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
    "Model run records": "the latest AI answers",
    Notifications: "your notices",
    "Community history": "the Community messages",
    Spaces: "the files in Spaces",
  };
  const table = read("SECURITY.md").split("| Data and storage path |")[1].split("\n\n")[0];
  const plain = table.split("\n").map((row) => row.split("|").map((cell) => cell.trim()))
    .filter((cells) => /^No\b/.test(cells[2])).map((cells) => cells[1].split(":")[0]);
  assert.deepEqual(plain.sort(), Object.keys(words).sort(), "a new row needs its words in the note");

  const limit = entry(RELEASE, "**The lock does not hide everything.**");
  for (const said of [...Object.values(words), "the titles of your documents", "the records of Wallet requests"]) {
    assert.ok(limit.includes(said), `the note does not say that a reader of the disk gets ${said}`);
  }
  // What the lock covers since it covers every secret, in rows that say so too.
  for (const [name, said] of Object.entries({ "Browser profile": "your sign-ins to websites in Browser",
    "Model provider credentials": "your keys for online AI", "Publisher key and app catalog": "the key that signs the apps you publish" })) {
    assert.ok(limit.split("Somebody who can read your disk")[0].includes(said), said);
    assert.match(table, new RegExp(`\\n\\| ${name}: [^|]+\\| [^|]*from the first unlock with a Home passphrase; until then plain`), name);
  }
  assert.match(limit, /Turn on the disk encryption of your computer/);
  assert.match(limit, /\(\.\.\/SECURITY\.md#stored-keys-and-recovery\)/);
});

test("the notes that System shows before the update say what the lock does not hide, as the release note does", () => {
  const known = entry("elastos/CHANGELOG.md", "Known issue: the lock does not hide everything.");
  const limit = entry(RELEASE, "**The lock does not hide everything.**");
  for (const said of ["the latest AI answers", "your notices", "the titles of your documents", "the files in Spaces", "files you share from Library"]) {
    assert.ok(known.includes(said) && limit.includes(said), said);
  }
  // What the lock covers is no longer among the things that a reader of the disk gets.
  assert.doesNotMatch(known, /sign-ins to websites|keys for online AI/);
});

test("the security page lists at its top what is open, and README and the release note lead there", () => {
  const security = read("SECURITY.md");
  const top = line(security.split("\n## Open today\n")[1].split("\n## ")[0]);
  const findings = security.split("\n## Open Findings\n")[1].split("\n## ")[0].split("\n### ").slice(1)
    .map((text) => [text.split("\n")[0], text.match(/\*\*Severity:\*\* (\w+)/)[1]]);
  const listed = [...top.matchAll(/\[([^\]]+)\]\(#[\w-]+\) \((Critical|High|Medium|Low)\)/g)].map((found) => found.slice(1));
  assert.deepEqual(listed, findings, "the list has each open finding and no other");
  assert.match(line(security), /No such signed review exists yet\./);
  assert.match(line(security), /Home can currently obtain every app's capability, so a compromised Home can reach those apps' authority\. The target/);
  for (const [path, link] of [["README.md", "SECURITY.md#open-today"], [RELEASE, "../SECURITY.md#open-today"]]) {
    const text = line(read(path));
    assert.ok(text.includes(`](${link})`), path);
    assert.match(text, /[Nn]o independent security review exists yet/, path);
    assert.match(text, /Home itself is trusted\./, path);
  }
  assert.match(entry("elastos/CHANGELOG.md", "Known issue: Home itself is trusted."), /No independent security review exists yet\./);
});

test("the release note says what is new in Chat, Search and Library as the code does it", () => {
  const direct = `${server}collaboration_direct_messages`;
  assert.match(read(`${direct}/content.rs`), /pub\(crate\) const MAX_FILE_BYTES: u64 = 100_000_000;/);
  assert.match(read(`${direct}/waiting.rs`), /is delivered however long the friend's Home is\n\/\/! off\./);
  assert.match(line(read("docs/SEARCH.md")), /It never looks into chats: it opens Chat with the words/);
  for (const [path, mark] of [[RELEASE, "**"], ["elastos/CHANGELOG.md", ""]]) {
    const start = path === RELEASE ? [`${mark}Search${mark} finds`, `${mark}In a chat with a friend${mark} you`, `${mark}In Library${mark} you`]
      : ["Search finds your files, people", "In a chat with a friend you can send photos and files, up to 100 MB each. A message", "In Library you can share a file with one person. The"];
    const [search, chat, share] = start.map((text) => entry(path, text));
    assert.match(search, /It never looks into your chats: it opens Chat with your words\.$/);
    assert.match(chat, /up to 100 MB each\. A message waits until your friend's Home has it/);
    assert.match(share, /A copy that somebody saved stays with them\.$/);
  }
});

test("the release note says that a file shared in 2.0.2 stays readable on the disk", () => {
  // The storage table: what Library publishes is plain. The record of a share
  // from 2.0.2 does not name its copy, so stopping it leaves the copy there.
  assert.match(read("SECURITY.md"), /^\| Library files and records [^\n]* published bytes in `ipfs-repo` \|[^\n]*published bytes and shared index are plain/m);
  assert.match(read(`${server}library.rs`), /let \(Some\(root\), Some\(id\)\) = \(copy\.root, copy\.id\) else \{\s*let note = if shared \{/);
  const limit = entry(RELEASE, "**The lock does not hide everything.**");
  assert.match(limit, /They can also see [^.]*the files you share from Library\./);
  assert.match(limit, /A file that you shared in 2\.0\.2 stays readable there after you stop sharing it\./);
});

test("the release note says how long a delivered message from an app waits, and how many can", () => {
  // The message is on the disk before the queue has it, and the sender hears `delivered` after both.
  const inbox = read(`${server}collaboration_direct_messages/app_inbox.rs`);
  assert.match(inbox, /\n {8}self\.store_received\([^;]*\)\?;\n {8}self\.messages\.push_back\(message\);\n {8}Ok\(\(\)\)\n/);
  assert.match(inbox, /\nconst MAX_QUEUED: usize = 64;/);
  assert.match(inbox, /\nconst MAX_FROM_ONE: usize = MAX_QUEUED \/ 4;/);
  const bus = line(read("docs/BUS_V2.md"));
  assert.match(bus, /stores a message on its disk before it says `delivered`/);
  assert.match(bus, /Up to 64 messages wait for each person, at most 16 of them from one contact, [^.]*\. No message is dropped to make room/);

  const limits = read(RELEASE).split("\n## Known limits\n")[1];
  assert.doesNotMatch(limits, /can be lost\.\*\*/);
  const limit = entry(RELEASE, "**Messages between apps wait until an app takes them.**");
  assert.match(limit, /Your Home keeps up to 64 for you, also when it starts again, and at most 16 of them from one contact\./);
  assert.match(limit, /After that the apps of your contacts hear that there is no room\./);
});

test("the release note and the install guide say how a guest who lost every passkey comes back", () => {
  // Home takes a kit of another account from an admin only.
  assert.match(read(`${server}api/auth_gateway.rs`), /admin passkey required for full recovery bundle reassignment/);
  const system = read("capsules/home/browser/settings/system.js");
  const limits = read(RELEASE).split("\n## Known limits\n")[1];
  assert.match(limits, /\*\*A guest who lost every passkey needs an admin first\.\*\*/);
  const guide = line(read("docs/INSTALL.md").split("\nA guest who lost every passkey ")[1].split("\n## ")[0]);
  for (const text of [entry(RELEASE, "**A guest who lost every passkey needs an admin first.**"), guide]) {
    assert.match(text, /creates a new guest account\. An admin (?:then )?chooses \*\*Make admin\*\* for it in \**This Home > Accounts/);
    assert.match(text, /(?:Then|After that) the guest imports the Recovery Kit of the old account in \**This Home > Security/);
    for (const button of ["Make admin", "Make guest"]) {
      assert.ok(text.includes(`**${button}**`), `${button}: ${text}`);
      assert.ok(system.includes(`textContent = "${button}"`), button);
    }
  }
});

test("the update guide ends with what to do with the copy that opens without the passphrase", () => {
  const copy = entry(UPGRADE, "**Make a copy.**");
  assert.match(copy, /cp -Rp "\$HOME\/Library\/Application Support\/elastos" "\$HOME\/elastos-2\.0\.2"/);
  // Home wraps the two key files of its own folder. Those in a copy stay as they were.
  assert.match(line(read("SECURITY.md")), /with its existing `recovery-archive\.key` and `wallet-key\.hex`, without the protection of a passphrase/);
  assert.match(line(read(UPGRADE)), /The copy opens your private files and your Wallet accounts without a passphrase\./);

  const update = read(UPGRADE).split("\n## The update\n")[1].split("\n### ")[0];
  const last = line(update.split(/\n(?=\d+\. )/).at(-1).split("\n\n")[0]);
  assert.match(last, /^\d+\. \*\*When 3\.0 works, move the copy away or delete it\.\*\*/);
  assert.match(last, /without your passphrase/);
  assert.match(last, /an encrypted disk/);
  assert.match(last, /Without the copy you cannot go back to 2\.0\.2\./);
});

test("the first install command follows the copy instructions and publisher check", () => {
  const signer = read("docs/INSTALL.md").split("## Compare and change the release signer")[1].match(/did:key:\w+/)[0];
  for (const path of ["README.md", "docs/INSTALL.md"]) {
    const text = read(path);
    const command = text.indexOf("curl -fsSL https://elastos.elacitylabs.com/install.sh | bash");
    assert.ok(command > 0, path);
    const before = line(text.slice(0, command));
    assert.match(before, /2\.0\.2.*version 3.*cannot go back to version 2/i, path);
    assert.match(before, /Stop Home.*copy the whole data folder and the program/i, path);
    assert.ok(before.includes("UPGRADE_FROM_2.0.2.md#before-the-update"), path);
    assert.match(before, /Compare .*Maintainer key:.*Ctrl\+C/i, path);
    assert.ok(before.includes(signer), path);
  }
});

test("the advice after theft puts the renewal file beside the key exchange", () => {
  for (const path of ["README.md", "docs/INSTALL.md"]) {
    const advice = entries(path).find(text => text.includes("exchange your identity key"));
    assert.match(advice, /renewal file.*before the theft/i, path);
    assert.match(advice, /never confirmed one.*24 digits/, path);
  }
});

test("the 2.0.2 version check has its own retry advice", () => {
  const guide = entry("docs/INSTALL.md", "**Did the version check time out?**");
  assert.match(guide, /slow or busy computer.*first start.*version check timed out/);
  for (const text of [guide, entry(RELEASE, "**Install it, or update.**")]) {
    assert.match(text, /2\.0\.2.*5 seconds.*Home stays on 2\.0\.2\. Try the update again\./);
  }
});

test("the update guide says what to do when a slow line sends Home back to 2.0.2", () => {
  // The updater of 2.0.2 says it, so the words are those of the released program. This version's own say the same.
  const said = "The update could not start";
  assert.ok(read(`${server}update_controller.rs`).includes('"The updated Home could not start. Your previous release is ready.'));
  // What arrived stays outside the folders that the updater puts back.
  assert.match(read(`${server}release_closure.rs`), /const ARRIVED: &str = "release-archives";/);
  const slow = entries(UPGRADE).find((text) => text.includes(`"${said}"`));
  assert.ok(slow, "the guide does not name the message of a start that took too long");
  assert.match(slow, /Home keeps what already arrived, so choose \*\*Update and restart Home\*\* again/);
  assert.match(slow, /in a terminal, which has no such limit: run `elastos update`, then `elastos home --browser`/);
});

test("the update guide names the way on when an update in a terminal has no way back", () => {
  const program = read(`${server}first_update.rs`);
  // The keeper copies the parts beside the update. Its no stops the update, a slow disk alone does not.
  assert.match(program, /fn wait_for_keeper\([^]*?cannot: Some\(why\), \.\.\s*\}\) => anyhow::bail!\(why\),[^]*?if Instant::now\(\) >= deadline \{\s*return Ok\(\(\)\);/);
  assert.match(program, /before_the_first_change\(\)\s*\.context\([^;]*"Home could not prepare recovery\. [^"]*unchanged\. Start Home and update in System > About\."/);
  const slow = entries(UPGRADE).find((text) => text.includes('"Home could not prepare recovery"'));
  assert.ok(slow, "the guide does not name the message of an update without a way back");
  assert.match(slow, /the disk is full, or it did not answer in time\. A disk that is only slow does not stop the update\. Nothing has changed, and 2\.0\.2 is still there\. Make room if the disk is full\. Then start Home and update in \*\*System > About\*\*/);
  assert.match(slow, /use the install command, which has no such limit: `curl -fsSL https:\/\/elastos\.elacitylabs\.com\/install\.sh \| bash`/);
});

test("who saves a kit or a copy for 3.0 reads what the kit leaves out and what the copy opens", () => {
  // System shows the bullets of the changelog before the update, and nothing else.
  const NOTES = "elastos/CHANGELOG.md", INSTALL = "docs/INSTALL.md";
  assert.match(read(`${server}library.rs`), /A Recovery Kit does not contain your files\./);
  for (const text of [
    entry(NOTES, "Nobody can reset a forgotten passphrase."),
    entry(RELEASE, "**Back up your files.**"),
    entry(UPGRADE, "**Save a Recovery Kit.**"),
  ]) {
    assert.match(text, /(?:does not contain your documents and photos|documents and photos are not in it), so back them up separately[.:]/);
  }
  for (const text of [
    entry(NOTES, "Before you update: you cannot go back to 2.0.2"),
    entry(INSTALL, "The copy holds your keys, wallets and files"),
    entry(UPGRADE, "**Make a copy.**"),
  ]) {
    assert.match(text, /\bThe copy (?:opens|holds) .*without a passphrase\b.*(?:[Kk]eep it private|Protect it)/);
  }
});

test("whoever updates from 2.0.2 reads before it to keep the computer on until Home is back", () => {
  // System of 2.0.2 shows the bullets of the changelog above its button. Its updater can stop where only a command goes on.
  for (const text of [
    entry("elastos/CHANGELOG.md", "While this update runs"),
    entry(RELEASE, "**Install it, or update.**"),
    entry(UPGRADE, "Start Home with `elastos home --browser`. Open **System > About**"),
    entry("docs/INSTALL.md", "Have at least 5 GB free"),
  ]) {
    assert.match(text, /[Kk]eep the computer powered and do not close it until Home is back/);
  }
  assert.match(entry(RELEASE, "**Install it, or update.**"), /UPGRADE_FROM_2\.0\.2\.md#the-update/);
  const halfway = entry(UPGRADE, "Did the update stop halfway?");
  assert.match(halfway, /sign in to this computer again and wait a minute\. Then run `elastos home --browser`/);
  // The new program leaves the entry, and it can only do so where the system has such a sign-in.
  assert.match(read(`${server}first_update.rs`), /Library\/LaunchAgents[^]*systemd\/user/);
  assert.match(halfway, /one entry that runs at your next sign-in and then removes itself/);
  const entries202 = read(`${server}first_update.rs`).match(/org\.elastos\.first-update\.plist|elastos-first-update\.service/g);
  for (const file of new Set(entries202)) assert.ok(read("docs/INSTALL.md").includes(file), `the install guide does not name ${file}`);
  assert.equal(new Set(entries202).size, 2);
  assert.match(halfway, /without `systemd` has no such sign-in: if 2\.0\.2 tells you there to run `elastos update`, do that/);
});

test("whoever updates from 2.0.2 reads before it how much room it needs", () => {
  // Before Home loads Browser's engine it wants room for the download (1 GB), the unpacked engine and what it keeps free.
  const number = (path, pattern) => read(path).match(pattern).slice(1).reduce((product, part) => product * Number(part), 1);
  const engine = number(`${server}setup/browser_vm_image.rs`, /const UNPACKED_SET_BYTES: u64 = (\d+) \* (\d+) \* (\d+);/);
  const kept = number("elastos/crates/elastos-common/src/free_space.rs", /pub const FREE_SPACE_RESERVE_BYTES: u64 = (\d+) \* GIB as u64;/) * 2 ** 30;
  // The update itself adds less than 2 GB: it stays below 5 with what is kept free, and below 10 with the engine.
  assert.ok(kept + 2e9 <= 5e9 && 1e9 + engine + kept + 2e9 <= 10e9);
  for (const text of [
    entry("elastos/CHANGELOG.md", "Have at least 5 GB free"),
    entry(RELEASE, "**Install it, or update.**"),
    entry(UPGRADE, "**Have at least 5 GB free when the copy is made**"),
    entry("docs/INSTALL.md", "Have at least 5 GB free"),
  ]) {
    assert.match(text, /[Hh]ave at least 5 GB free.*, or 10 GB if you use Browser/);
  }
  const recovery = read("scripts/update-hop-compare.py");
  assert.match(recovery, /cli_interrupt_update\(process, directory, manifest, stop, existing\)[^]*?digest\(binary\) == before\["binary"\][^]*?cli_home_snapshot\(manifest, home_path\) == before/);
  for (const text of [
    entry("elastos/CHANGELOG.md", "Have at least 5 GB free"),
    entry(RELEASE, "**Install it, or update.**"),
    entry(UPGRADE, "Did the update stop halfway?"),
  ]) {
    assert.match(text, /make room.*elastos home --browser/);
    assert.match(text, /test.*program and the data it tracks stay unchanged/);
    assert.match(text, /go back to 2\.0\.2.*copy/);
    assert.doesNotMatch(text, /Nothing is lost/i);
  }
  assert.match(entry(UPGRADE, "`elastos update --rollback-to`"), /What you did after the copy is not in it\./);
});

test("the install page shows the Undo message for both 2.1 test releases", () => {
  const guide = line(read("docs/INSTALL.md").split("### A Home that ran 2.1")[1].split("### ")[0]);
  const message = JSON.parse(read("words/en/cli.json"))["cli.this_home_cannot_go_back_from_installed"];
  for (const version of ["2.1.0-rc.4", "2.1.0-rc.5"]) {
    const first = message.split(" {reason}")[0].replace("{installed_version}", "3.0.0").replace("{version}", version);
    assert.ok(guide.includes(first), first);
  }
});

test("the install page distinguishes the desktop pins from the phone Dock", () => {
  const guide = line(read("docs/INSTALL.md"));
  const places = read("capsules/home-desk/src/places.rs");
  const pins = places.match(/const FIRST_PINS: [^=]+ = (\[[^;]+\]);/)[1];
  assert.deepEqual(JSON.parse(pins.replace(/,\s*\]/, "]")), ["chat-room", "people", "browser", "library", "wallet", "marketplace", "system"]);
  assert.match(guide, /Chat, People, Browser \(if available\), Library, Wallet, Marketplace and System beside Assistant and Apps/);
  assert.match(places, /PHONE_DOCK: usize = 4;[^]*dock\.truncate\(PHONE_DOCK\)/);
  assert.match(guide, /On a phone, the Dock shows Assistant and the first four available apps/);
});

test("the changelog, the release note and the install guide say the same of a Home that ran 2.1", () => {
  // These tests open what 2.1 itself wrote. Without them, read the three texts again.
  assert.match(read(`${server}update.rs`), /fn installer_takes_a_home_that_ran_2_1_and_keeps_its_payments\(/);
  assert.match(read(`${server}api/gateway_tests/recovery.rs`), /fn a_kit_of_2_1_brings_creators_keys_back\(/);
  const news = entry("elastos/CHANGELOG.md", "A Home that ran the test version 2.1");
  const guide = line(read("docs/INSTALL.md").split("\n### A Home that ran 2.1\n")[1].split("\n### ")[0]);
  for (const text of [news, guide]) {
    assert.match(text, /payments that are not finished/);
    assert.match(text, /A Recovery Kit of 2\.1 also brings back the keys of what you published in Creator\./);
  }
  assert.match(entry(RELEASE, "**Install it, or update.**"), /3\.0 reads what 2\.1 saved/);
  // No update stops because of what 2.1 wrote, and no kit of 2.1 leaves a part out.
  const unreleased = read("elastos/CHANGELOG.md").split("\n## [Unreleased]\n")[1].split("\n## ")[0];
  for (const text of [...unreleased.split("\n"), ...entries(RELEASE), ...entries("docs/INSTALL.md")]) {
    if (!/(?<![\d.])2\.1(?!\.?\d)/.test(text)) continue;
    assert.doesNotMatch(text, /cannot read|update stops|did not come back/);
  }
});

test("the files of an app for 2.0.2 come along under its name, and nobody is told to move them by hand", () => {
  // The label on a protected file names its place. A moved one stays closed.
  assert.match(line(read(`${server}auth.rs`)), /is labelled for \{label_path\}, so Home will not open it here/);
  for (const text of [
    entry(UPGRADE, "**Did you write an app for 2.0.2?**"),
    entry(RELEASE, "**Apps you wrote yourself for 2.0.2 keep their files.**"),
  ]) {
    assert.match(text, /\[(?:the )?same name\]\((?:UPGRADE_FROM_2\.0\.2\.md)?#if-you-made-an-app-for-202\)/);
    assert.match(text, /Do not move (?:them|the files) by hand/);
    assert.doesNotMatch(text, /Move (?:them|the files)/);
  }
  // The guide names each folder that Home looks in, and no other.
  const looked = read(`${server}old_app_files/files.rs`).match(/const HOME_PLACES: \[&str; \d+\] = \[([^\]]*)\];/)[1];
  const places = [".AppData", ...[...looked.matchAll(/"([A-Za-z]+)"/g)].map((found) => found[1])];
  const keeps = entry(UPGRADE, "`.AppData/<app name>` now leads to a new folder");
  assert.match(keeps, /a card in \*\*Inbox\*\* asks you whether it gets the files that an app with this name saved in 2\.0\.2/);
  const told = keeps.split("the folder with the app's name in ")[1].split(". ")[0];
  assert.deepEqual([...told.matchAll(/`([^`]+)`/g)].map((found) => found[1]).sort(), places.sort());
});

test("the note and the changelog say that Documents only reads, and how to change a text", () => {
  // The app asks Home for this one thing. An app that writes needs new sentences.
  const asked = [...read("capsules/documents/src/lib.rs").matchAll(/\boperation: "(\w+)"/g)].map((found) => found[1]);
  assert.deepEqual(asked, ["read"]);
  const news = read("elastos/CHANGELOG.md").split("\n## [Unreleased]\n")[1].split("\n## ")[0];
  for (const text of [
    entry(RELEASE, "**Documents shows text and does not change it.**"),
    news.split("\n").find((said) => said.startsWith("- Documents shows your text files and does not change them any more.")),
  ]) {
    assert.match(text ?? "", /Your files stay as they are/);
    assert.match(text, /download it in Library, edit it on your computer and upload it again\./);
  }
});

test("the release note says what a VPN app that makes up addresses stops", () => {
  const names = read(`${server}named_addresses.rs`);
  assert.match(names, /matches!\(ip\.octets\(\), \[198, 18 \| 19, \.\.\]\)/);
  // One sentence, in the words of the note, in both apps.
  const says = names.match(/const TEXT: &'static str =\s*"([^"]+)"/)[1];
  assert.match(says, /VPN app .* Turn off its fake-IP mode\.$/);
  for (const page of ["wallet/browser/wallet.js", "browser/browser/browser-status.js"]) {
    assert.ok(read(`capsules/${page}`).includes(says), `${page} says: ${says}`);
  }
  const limit = entry(RELEASE, "**With some VPN apps, Wallet cannot check balances and Browser opens no websites.**");
  assert.match(limit, /fake-IP mode/);
  assert.match(limit, /Turn off that mode in the VPN app\./);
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
  const sees = "The update server can see the address your Home connects from and when it checks. The check does not say your name or installed version.";
  for (const said of [
    `${first / 60} to ${(first + spread / 20) / 60} minutes after it starts`,
    `about every ${every / 3600} to ${(every + spread) / 3600} hours`,
    `**${text("SWITCH_LABEL")}** in **This Home > About**`,
    sees,
    `"${text("NOTICE_TITLE")}"`,
  ]) {
    assert.ok(guide.includes(said), `the guide does not say: ${said}`);
  }
  assert.ok(text("ON_TEXT").includes(sees), "the switch below the update card says something else than the guide");
  assert.doesNotMatch(guide, /only while its System page is open|does not check when the Runtime starts|no update badge/);
});

test("the pages say that the Community server gets the name of a person who is hidden", () => {
  const source = read(`${server}collaboration_discovery_runtime.rs`);
  const body = (name) => source.split(new RegExp(`\\n    (?:pub\\(crate\\) )?(?:async )?fn ${name}\\(`))[1].split("\n    }\n")[0];
  // Each question for the mailbox carries the signed Profile, and that has the name.
  assert.match(body("prepare_profile_mailbox_poll"), /signed_profile: profile\.signed_envelope\(\)\.clone\(\)/);
  // Home asks before it looks at the Public setting. Only Leave Community ends it.
  const pass = body("refresh_joined");
  const [asks, publicOff] = ["self.sync_profile_contacts(store, profile, now)", "if !enabled"].map((text) => pass.indexOf(text));
  assert.ok(asks > 0 && publicOff > asks, "the mailbox is read whatever the Public setting");
  assert.match(body("refresh"), /if !\*joined\.borrow_and_update\(\) \{\s*return self\.local_status/);
  const seconds = (name) => source.match(new RegExp(`const ${name}: u64 = (\\d+);`))[1];

  const security = line(read("SECURITY.md").split("### Contact requests by DID")[1].split("\n## ")[0]);
  for (const said of [
    `asks the node for new requests every ${seconds("DISCOVERY_SYNC_IDLE_CADENCE_SECS")} seconds, and every ${seconds("DISCOVERY_SYNC_ENABLED_CADENCE_SECS")} seconds while Public is on`,
    "so the node gets their name, handle and Profile DID",
    "This also happens when Public is off or they are hidden in Community. Leave Community ends these questions.",
  ]) assert.ok(security.includes(said), `the security page does not say: ${said}`);
  assert.doesNotMatch(security, /learns nothing more about the recipient/);
  const network = line(read("docs/COLLABORATION_NETWORK_PROFILE.md"));
  assert.doesNotMatch(network, /Later and Never announce nothing\./);
  assert.match(network, /The Community node still gets the signed Profile, with the name, of each person who is signed in/);
  assert.match(line(read("docs/PEOPLE_CONVERSATIONS.md")), /The Community node also gets your signed Profile, with your name, each time your Home reads your mailbox/);

  // The person reads it where they choose: in the Inbox question and in System.
  const said = "Also when you are hidden, the Community server gets your name and your Home's address while you are signed in. Leave Community stops sending your name.";
  const question = read(`${server}api/gateway_collaboration_presence.rs`)
    .match(/const COMMUNITY_PRESENCE_REQUEST_BODY: &str =\s*"([^"]*)";/)[1].replace(/\\\n\s*/g, "");
  assert.ok(question.endsWith(said), question);
  const row = read("capsules/home/browser/settings/index.html").split('id="community-presence-row"')[1].split("</div>\n                <div id=")[0];
  assert.ok(row.endsWith(said), row);
});

test("Leave Community says what stays on: the news of published apps", () => {
  // The choice moves the Community topic. Every Home joins this other one at its start.
  assert.match(read(`${server}collaboration_startup.rs`), /\(false, false\) => Some\(link\.leave\(\)\.await\)/);
  assert.match(read(`${server}carrier.rs`), /let known = community_bootstrap_node_ids\.iter\(\);\s*state\.meeting_points = known[\s\S]{0,400}for id in &state\.meeting_points \{[\s\S]{0,400}join_gossip_topic_direct\(&mut state, TOPIC, peers\)/);
  const system = read("capsules/home/browser/settings/system.js").match(/"(Community and Public stopped on this Home\.[^"]*)"/)[1];
  assert.equal(system, "Community and Public stopped on this Home. Home still exchanges news of published apps with other Homes, and they can see its address.");
  assert.match(line(read("docs/COLLABORATION_NETWORK_PROFILE.md")), /joins it through the same Community node, and stays in it after \*\*Leave Community\*\*/);
  assert.match(line(read("SECURITY.md")), /Homes also pass on news of published apps\. They meet for that through the Community node, also after Leave Community/);
});

test("the security page and the release note name the server that Home stays connected to", () => {
  // The release brings the address of its meeting point. Only this start setting leaves it out.
  assert.match(read(`${server}carrier_relay.rs`), /if network == Some\("direct"\) \{[^}]*return Ok\(Self \{\s*relay: None,/);
  assert.match(read(`${server}carrier_relay.rs`), /option_env!\("ELASTOS_RELEASE_RELAY_URL"\)/);
  const host = new URL(read("docs/CARRIER.md").match(/The deployed origin is `([^`]+)`/)[1]).hostname;

  const page = line(read("SECURITY.md").split("\n## Connection to the publisher's server\n")[1]?.split("\n## ")[0] || "");
  for (const said of [
    "From every start, and also while it is locked, an installed Home stays connected to the meeting point of its release.",
    `This is the publisher's server, \`${host}\`.`,
    "`elastos setup --isolated` and Leave Community do not end this connection.",
    "the address it connects from and the hours it runs",
    "set `ELASTOS_CARRIER_NETWORK=direct` in Runtime's environment before starting it",
    "messages, files, shared models and Community posts then do not arrive",
  ]) assert.ok(page.includes(said), `the security page does not say: ${said}`);

  const chapter = line(read(RELEASE).split("\n## You decide which web addresses Home uses\n")[1].split("\n## ")[0]);
  assert.ok(chapter.includes(`Home stays connected to the publisher's server, \`${host}\``), chapter);
  assert.match(chapter, /also while it is locked/);
  assert.match(chapter, /\(\.\.\/SECURITY\.md#connection-to-the-publishers-server\)/);
  assert.doesNotMatch(chapter, /network|internet|carrier|\bdid\b/i);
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
  assert.match(source, /async fn give_key_here\([^}]*HomeKeyVault::passphrase_kek\(dir\)\?;[^}]*\};\s*let opened = ask_managed\(coords, "unlock-home", body\)/);
  // The process that keeps the keys gives this one its key, when there is one.
  assert.match(source, /async fn give_key\([^}]*return give_key_here\(dir, coords\)\.await;/);
  const paragraph = read("SECURITY.md").split("\n\n").map(line)
    .find((text) => text.startsWith("In an installed Home, a second Runtime process"));
  assert.ok(paragraph, "the security page has its paragraph on that process");
  assert.ok(paragraph.endsWith("While Home is unlocked, this process also holds the key that opens everybody's private files and the Wallet accounts that Home made. The apps themselves do not get it."), paragraph);
});

test("the documents say that a Home is started on its own computer after a power cut", () => {
  // Home answers on this computer's own name, and the installer adds nothing that starts it.
  assert.match(read(`${server}gateway_entry.rs`), /pub async fn run_browser_home\([^]*?format!\("localhost:\{port\}"\)/);
  assert.match(line(read("docs/INSTALL.md")), /ElastOS adds no login items, launch agents or desktop entries\./);

  assert.match(entry(RELEASE, "A Home with a passphrase is locked after every start."),
    /After a restart or a power cut, start Home on its computer and unlock it\.$/);
  const matrix = line(read("docs/COMMAND_MATRIX.md"));
  assert.match(matrix, /After a restart or power cut, start Home on its computer; it then waits until the owner unlocks it\./);
  assert.match(matrix, /`elastos home --browser` answers only on its own computer\. Another one reaches it through an \[SSH tunnel\]\(INSTALL\.md#set-up-home-on-a-board-without-a-passkey\)\./);
  assert.match(read("docs/INSTALL.md"), /\n## Set up Home on a board without a passkey\n/);
  for (const text of [line(read(RELEASE)), matrix]) assert.doesNotMatch(text, /from another device/);
});

test("the release note says when a Home with a passphrase locks by itself", () => {
  const [, hours] = read(`${server}auth.rs`).match(/AUTH_SESSION_TTL_SECS: u64 = (\d+) \* 60 \* 60;/);
  const custody = read(`${server}home_key_custody.rs`);
  // The time runs from an owner's last renewed session, and only an owner's counts.
  assert.match(custody, /let default = crate::auth::AUTH_SESSION_TTL_SECS;/);
  assert.match(custody, /let last_activity = expires_at\.saturating_sub\(crate::auth::AUTH_SESSION_TTL_SECS\);/);
  assert.match(custody, /\n    crate::auth::reads::owner_session_remains\(dir, \|session, now\| \{/);
  assert.match(read(`${server}auth/reads.rs`), /fn owner_session_remains\([^]{0,1800}?\.is_some_and\(\|person\| person\.retired_at\.is_none\(\) && is_admin\(person\)\)/);
  assert.match(read(`${server}wallet_key_custody.rs`), /let stays = \|\| !by_hand && crate::home_key_custody::active_session\(&home, &auth\);\s*if !passphrase_set\(&home\) \|\| stays\(\) \{\s*return Ok\(\(\)\);/);
  const auth = read(`${server}api/auth_gateway.rs`);
  assert.match(auth, /pub async fn sign_out_session\([^{]*\{[^]{0,400}?after_sign_out\(&state, &principal, &response\.session_id, by_hand\)\.await/);
  // Only an owner's Lock Screen goes past an owner who is active, and only where nobody has to be there.
  assert.match(auth, /let by_hand = owner_locks_by_hand\(&state, &headers, &body\);/);
  assert.match(auth, /chose\.lock\s*&& crate::home_opens_itself::is_on\(dir\)\s*&& super::home_lock_gateway::owner_session\(dir, headers, false\)\.is_ok\(\)/);
  assert.match(auth, /\nasync fn after_sign_out\([^{]*\{[^}]*lock_after_sign_out\(state, principal, by_hand\)\.await/);
  assert.match(auth, /\nasync fn lock_after_sign_out\([^{]*\{[^}]*Some\(principal\.to_owned\(\)\);[^}]*lock_for_sign_out\(&state\.data_dir, registry, who, by_hand\)\s*\.await\?/);
  assert.match(read(`${server}wallet_key_custody.rs`), /async fn lock_for_sign_out\([^{]*\{[^}]*if by_hand \{[^}]*\}\s*let mut lock =\s*tokio::spawn\(async move \{ lock_unless_active\(&home, registry, who, by_hand, held\)\.await/);
  assert.match(line(read("SECURITY.md")), /Home locks when its last signed-in owner signs out or uses Lock Screen\./);

  const text = entry(RELEASE, "Such a Home also locks by itself:");
  assert.match(text, /when the last owner signs out or uses \*\*Lock Screen\*\*/);
  assert.ok(text.includes(`and ${hours} hours after an owner last had Home open.`), text);
  assert.match(text, /Everybody's apps end then, also while somebody else is working\. Only an owner can unlock Home\.$/);
});

test("the documents say that Home opens a port, and what other Homes learn", () => {
  // Port opening is on in the library, and Home turns it off only for an address of this computer alone.
  assert.match(read("elastos/crates/elastos-server/Cargo.toml"), /\niroh = \{ version = "=1\.4\.1", [^\n]*"portmapper"/);
  const carrier = read(`${server}carrier.rs`);
  assert.match(carrier, /requested_bind_addr\.ip\(\)\.is_loopback\(\) \{\s*requested\s*\.clear_ip_transports\(\)\s*\.portmapper_config\(iroh::endpoint::PortmapperConfig::Disabled\)/);
  const [, port] = carrier.match(/DEFAULT_CARRIER_BIND_ADDR: &str = "0\.0\.0\.0:(\d+)";/);
  // Members hand on the addresses of those they know. Leaving Community gives the
  // place there back. Nothing in Home gives back the one among the published apps.
  // With a meeting point they learn only the public ones.
  assert.match(read("elastos/vendor/iroh-gossip/src/net.rs"), /self\.shared_addr_filter\.apply\(&own\)\.into_owned\(\);\s*let shared = EndpointAddr::from_parts\(endpoint_addr\.id, shared\);\s*let peer_data = encode_peer_data\(&shared\.into\(\)\);\s*self\.handle_in_event\(InEvent::UpdatePeerData/);
  assert.match(read(`${server}collaboration_carrier.rs`), /async fn leave\(&self\) [^}]*"op": "gossip_leave", "topic": self\.topic \}/);
  assert.equal(read(`${server}collaboration_carrier.rs`).split('"op": "gossip_leave"').length, 2, "Home leaves the Community topic and no other");
  for (const file of ["startup", "core", "product", "release_network"]) {
    assert.doesNotMatch(read(`${server}collaboration_${file}.rs`).split("\nmod tests {")[0], /gossip_leave/, file);
  }

  const page = line(read("SECURITY.md").split("\n## How other Homes reach this Home\n")[1].split("\n## ")[0]);
  for (const said of [
    `Home listens for other Homes on UDP port ${port}.`,
    "It asks the router, by UPnP, PCP or NAT-PMP, to pass that port on to it",
    "turn off automatic port opening in the router",
    "the Homes connected there pass each other's addresses on",
    "**Leave Community** ends the messages, presence and Discovery, and with the connection there also this exchange of addresses. A restart does not join again.",
    "The Homes that pass on news of published apps are a second such meeting place, and your Home stays there after Leave Community. A Home stays out of both only when",
    "`--isolated` for the installer or for `elastos setup` before its first start",
  ]) {
    assert.ok(page.includes(said), `the security page does not say: ${said}`);
  }
  const limit = entry(RELEASE, "**Other Homes learn the address of yours.**");
  assert.match(limit, /Home asks your router to open a port/);
  assert.match(limit, /Homes in Community learn each other's addresses until you choose \*\*Leave Community\*\*\. The Homes that pass on news of published apps learn them too, also after that\./);
  assert.match(limit, /install it with the option `--isolated`/);
  assert.match(limit, /\(\.\.\/SECURITY\.md#how-other-homes-reach-this-home\)/);
  assert.doesNotMatch(limit, /\b(?:Internet|network|Carrier|DID)\b/i);
  assert.match(read("scripts/install.sh"), /\n        --isolated\) ISOLATED=true; shift ;;/);
});

test("the release note says where an update asks for the passkey, and where online AI models work", () => {
  // The command in a terminal asks for a y, and with --yes for nothing.
  assert.match(read(`${server}update.rs`), /if !auto_confirm && std::io::stdin\(\)\.is_terminal\(\) \{\s*eprint!\("\\n  Proceed\? \[y\/N\] "\);/);
  const updates = read(RELEASE).split("\n## Updates\n")[1].split("\n## ")[0];
  assert.match(line(updates), /^- In This Home, you approve each update with your passkey\. The command `elastos update` in a terminal does not ask for one\./);

  // Both systems start the helper with the socket for online models. Where this Home cannot, System says so, with the reason that it knows.
  const online = line(read(RELEASE).split("\n## Online AI models\n")[1].split("\n## ")[0]);
  assert.match(online, /^- Online AI models now work on Linux too, as on a Mac\./);
  assert.doesNotMatch(line(read(RELEASE)), /[Oo]nline AI models do not work/);
  assert.match(read(`${server}api/gateway_home_system_ai_provider.rs`), /"consent_required"\s*\} else \{\s*"paused"\s*\};\s*result\["hosted_external_https"\] = serde_json::json!\(mode\);/);
  assert.match(read("capsules/home/browser/settings/system.js"), /egressNote\.hidden = latestStatus\.hosted_external_https !== "paused";\s*egressNote\.textContent = egressNote\.hidden \? ""\s*: hostedSetupRefusal\(latestStatus\.hosted_external_https_reason\) \|\| "Online AI models do not work on this Home yet\.";/);
});

test("the audit protocol page includes both parts of the scope digest", () => {
  const record = read(`${server}audit_record.rs`);
  assert.match(record, /type ScopeLists = \(\[Vec<String>; 6\], Outside\);/);
  assert.match(record, /type Outside = BTreeMap<String, Vec<String>>;/);
  assert.match(record, /outside\.values_mut\(\)\.for_each\(\|files\| files\.sort_unstable\(\)\)/);
  assert.match(line(read("docs/security-audit/PROTOCOL.md")), /`\[surfaces, outside\]`.*sorted by reason.*sorted by path/);
});

test("the review's list says why it leaves out the agents, and the security page how many files", () => {
  const { outside } = JSON.parse(read("docs/security-audit/SCOPE.json"));
  // The program has the agents, and a Home without an answer of its owner has them off.
  assert.match(read("elastos/crates/elastos-server/Cargo.toml"), /\ndefault = \[[^\]]*"agents"[^\]]*\]/);
  assert.match(read(`${server}agents.rs`), /\/\/\/ Who turned agents on for this Home, and when\. Null while they are off\.\s*enabled: Option<Enabled>,/);
  assert.match(read(`${server}agents.rs`), /\n\s*enabled: None,/);
  const [reason, ...more] = Object.keys(outside).filter((text) => /\bagents\b/.test(text));
  assert.deepEqual([reason, more], ["agents, off until the owner turns them on", []]);
  assert.ok(outside[reason].includes(`${server}agent_signing_key.rs`));

  const files = Object.values(outside).flat().length;
  assert.ok(line(read("SECURITY.md")).includes(`It also leaves out ${files} trusted files that the scope lists as \`outside\``), `${files} files`);
});

test("README and the guides say what a Home passphrase protects on the disk and in a copy", () => {
  // Setting a passphrase wraps both keys, and the page on security says what stays plain.
  assert.match(line(read("SECURITY.md")), /Setting the passphrase wraps both keys and keeps only the wrapped files\./);
  const said = "The Runtime account and root can read the files on the disk also while Home is locked. Once the owner has set a Home passphrase, the keys to private files and to the Wallet accounts that Home made are encrypted with it; until then, an updated Home keeps them readable beside the data.";
  for (const path of ["README.md", "docs/ARCHITECTURE.md", "docs/CAPSULE_MODEL.md", "docs/CAPSULE_AUTHORING.md", "docs/INSTALL.md"]) {
    const text = line(read(path));
    assert.ok(text.includes(said), path);
    assert.match(text, /\]\((?:\.\.\/)?SECURITY\.md#stored-keys-and-recovery\) says which data stays plain\./, path);
    assert.doesNotMatch(text, /stored data and keys remain accessible|retain access to stored data and keys/i, path);
  }
  for (const path of ["SECURITY.md", "docs/INSTALL.md"]) {
    const text = line(read(path));
    assert.match(text, /A complete data-folder copy contains the keys needed to read the protected data\. Once a Home passphrase is set, these keys are encrypted with it, and a copy made since then needs that passphrase to open the protected data\. That includes your website sign-ins in Browser, your keys for online AI and the publisher key\. The (?:table above|\[storage table\]\(\.\.\/SECURITY\.md#stored-keys-and-recovery\)) says which data stays plain\./, path);
    assert.doesNotMatch(text, /opens only with (?:that|the|your) passphrase/, path);
  }
  // Browser's disk goes under the lock beside other work, and a lock does not end that (sealed_disk.rs).
  assert.match(line(read("docs/INSTALL.md")), /Home needs a moment to put your website sign-ins under it\. Make the copy when \*\*System > Security\*\* no longer says that something can be read\./);
  assert.match(line(read("SECURITY.md")), /A lock or a sign-out in that time does not end it:/);
  // The page says the same after a change (home-passphrase-change.test.mjs).
  for (const path of ["SECURITY.md", "docs/INSTALL.md", "docs/RELEASE_3.0.md"]) {
    assert.match(line(read(path)), /from before the change still opens with the old/, path);
  }
  // The three that the sentence names are rows that the storage table marks as covered.
  for (const name of ["Browser profile", "Model provider credentials", "Publisher key and app catalog"]) {
    assert.match(read("SECURITY.md"), new RegExp(`\\n\\| ${name}: [^|]+\\| [^|]*from the first unlock with a Home passphrase; until then plain`), name);
  }
});

test("every page that tells of a stolen key names what the exchange needs", () => {
  // Home makes the file, and an exchange counts by it: SECURITY.md, "A stolen identity key".
  for (const path of ["README.md", "SECURITY.md", "docs/ARCHITECTURE.md", "docs/CAPSULE_MODEL.md", "docs/CAPSULE_AUTHORING.md", "docs/INSTALL.md"]) {
    const text = line(read(path)).replaceAll("*", "");
    assert.match(text, /exchange your identity key/, path);
    assert.ok(text.includes("If you made and confirmed a renewal file before the theft, you need that file now. If you never confirmed one, each contact must call you and enter your 24 digits."), path);
  }
  assert.ok(line(read("website/elastos/index.html")).includes("exchange your identity key in System. Make a renewal file there before you need it."));
});

test("README names the box of the model provider as the code starts it", () => {
  assert.match(read("elastos/crates/elastos-runtime/src/provider/model_plan.rs"), /"\(version 1\)\\n\(deny default\)\\n\(deny network\*\)/);
  assert.match(read("elastos/crates/elastos-runtime/src/provider/engine_plan.rs"), /"\(deny default\)"\.into\(\),\s*"\(deny network\*\)"\.into\(\),/);
  const text = line(read("README.md"));
  assert.match(text, /The model provider and the local AI engine start in boxes of their own: on macOS under Seatbelt profiles that begin with `\(deny default\)` and `\(deny network\*\)`, on Linux x86_64 and aarch64 with Landlock and seccomp\./);
  assert.doesNotMatch(text, /\(allow default\)/);
});

test("the first steps speak of this version and not of 2.0.0", () => {
  const text = line(read("docs/GETTING_STARTED.md"));
  assert.doesNotMatch(text, /\b2\.0\.\d/);
  assert.match(text, /On some Linux ARM64 computers you can \[turn Browser on\]\(INSTALL\.md#jetson\); on Linux x86-64 choose a remote Browser Engine\./);
  assert.match(line(read("docs/INSTALL.md")), /## Jetson .*Home lists Browser on supported Linux ARM64 computers; .*Linux x86-64 .*local Browser Engine.*More.*Settings.*Pages are shown by.*Pages go out through/);
  const setup = read("words/en/cli.json");
  assert.match(setup, /local Browser Engine.*More.*Settings.*Pages are shown by/);
  assert.doesNotMatch(setup, /Browser is not available on this computer yet/);
  // Both guides name the same apps, and Documents opens only a text that somebody chose in Library.
  const apps = [text, line(read("docs/INSTALL.md"))].map((guide) => guide.match(/The current default Home exposes (.*?)\. On Apple Silicon Macs it also exposes Browser\./)?.[1]);
  assert.equal(apps[0], apps[1]);
  assert.match(apps[0], /, Library, .*\. Documents has no icon: it shows a text that you open in Library$/);
  assert.doesNotMatch(text, /Open Documents\b/);
  // A save replaces only the file that was looked at, and a move takes only that one away. Both look again where no other
  // save of Home can come between. An app may leave out which version it has read.
  assert.match(read(`${server}library.rs`), /let seen = see_revision\(data_dir, context, &target, if_revision\)\?;[^]{0,700}Some\(seen\) => context\.replace_seen\(data_dir, uri, path, bytes, seen\),/);
  assert.match(read(`${server}library/moving.rs`), /match old\.remove_as_marked\(mark\) \{/);
  assert.match(read("elastos/crates/elastos-common/src/held_path.rs"), /self\.alone\(\|\| \{\s*stays = !still\(\)\?;\s*match stays \{\s*true => Err\([^)]*\)\),\s*false => rename_over_at\(/);
  assert.match(read(`${server}resource_bridge.rs`), /None => crate::auth::write_principal_root_object\(/);
  assert.match(text, /Two windows can work on the same file\. If both save it, or one renames, moves or deletes it while the other saves, the one that comes too late changes nothing and says so\. Open the file again there\. An app that does not say which version it has read can still replace a newer one\./);
  assert.doesNotMatch(text, /can lose a save/);
});

test("the documents say what looking at files leaves in Home's record", () => {
  const proxy = read(`${server}api/gateway_provider_proxy.rs`);
  const body = (source, name) => source.split(`fn ${name}(`)[1].split("\n}\n")[0];
  // Library's page asks for folders, properties and previews with these alone.
  assert.match(body(proxy, "library_operation_only_looks"),
    /matches!\(op, "roots" \| "list" \| "stat" \| "read" \| "status" \| "events"\)/);
  // An app that opens a file leaves an entry: a viewer page this one, Documents the one of the Bus.
  assert.match(body(read(`${server}api/viewer_gateway.rs`), "viewer_object_request"),
    /append_viewer_library_audit\([^;]*"library\.viewer\.requested",[^;]*\)\?;\s*let answer = /);
  assert.match(read(`${server}resource_bridge.rs`),
    /emit_component_invoke_audit\(bridge_ctx, &audit_id, &dispatch, "requested", None\);\s*if !manifest_allows_resource\(/);
  // So does a download.
  assert.match(body(read(`${server}api/gateway_provider_proxy/library_transfer.rs`), "gateway_library_download"),
    /append_provider_effect_audit\([^;]*"object\.provider\.requested",[^;]*operation download"/);
  // The owner's list leaves out these four kinds, and what apps ask on the Bus stays in.
  const left = [...body(read(`${server}auth/owner_audit.rs`), "is_the_owners")
    .matchAll(/_ if event\.event_type[^"]*"([^"]+)"\)? => false/g)].map((found) => found[1]);
  assert.deepEqual(left, ["auth.session.refreshed", "object.provider.", "library.viewer.", "browser.chain_read."]);

  const [security, chain] = ["SECURITY.md", "docs/AUTH_AUDIT_CHAIN.md"].map((path) => line(read(path)));
  assert.match(security, /\(without mere extensions of a sign-in, without Library's work on files and without what pages in Browser read from a chain\)/);
  assert.match(security, /Folders, properties and previews in Library leave no entry\. A file opened in an app, a download and a change to a file do\./);
  assert.match(chain, /`auth\.session\.refreshed`, `object\.provider\.\*`, `library\.viewer\.\*` and `browser\.chain_read\.\*` do not go there: they would push out the rest\. What an app asks on the Bus \(`component\.invoke\.\*`\) does\./);
  assert.match(chain, /Folders, properties and previews in Library leave no event at all\. A file opened in an app, a download and a change to a file do\./);
});

test("the release note marks what is still on a branch, and only that", () => {
  const note = read(RELEASE);
  assert.doesNotMatch(line(note), /comes with the next merge/);
  // Wallet has these words, so the note's Wallet part carries no mark.
  assert.match(read("capsules/wallet/browser/wallet-signing-review.js"), /Wallet cannot explain what it does\. Approve only if you trust the site\./);
  assert.match(read("capsules/wallet/browser/wallet-requests.js"), /Wallet cannot show what this would sign\. [^"]*you can only reject it\./);
  // Until System has a button that ends a share, the note marks that line. The
  // mark and the line that explains it go when System has the button.
  const joined = /"Stop sharing"/.test(read("capsules/home/browser/settings/system.js"));
  const marked = entries(RELEASE).filter((text) => text.includes("(comes with claude/"));
  assert.deepEqual(marked.map((text) => text.split("**")[1]), joined ? [] : [undefined, "System > Models"],
    "one line of the note explains the mark, and the shared models carry it");
  // A person starts a share in System > Sharing, and every Home has that app.
  assert.match(read("capsules/home/browser/settings/index.html"), /<h1 id="sharing-title" class="pc2-section-title">Sharing<\/h1>/);
  const apps = JSON.parse(read("components.json")).profiles.home.components;
  assert.ok(apps.includes("system") && !apps.includes("services"));
  assert.match(read("capsules/system/src/view.rs"), /"What you share"/);
  assert.match(line(note), /You can share such a model with your contacts in \*\*System > Sharing\*\*\. It goes on answering them while your Home is locked\./);
  // A person who holds the pass installs a paid app, and Marketplace sells the
  // pass. Only Buy looks at an app without asking for its pass.
  assert.match(read(`${server}third_party_install.rs`), /fetch_offered\(runtime, endpoint, home, p, false\)/);
  assert.match(read("scripts/fixtures/former-pages/marketplace/browser/src/app-pass.js"), /post\("buy", /);
  assert.match(read(`${server}runtime.rs`), /match self\.installer\.get\(\) \{\s*_ if unbought => \{\}\s*Some\(person\) => \{\s*let held = self\.check_pass\(manifest, Some\(person\.as_str\(\)\)\)\.await;/);
  assert.match(line(note), /\*\*Paid apps are off until the owner turns them on\.\*\* In Marketplace, open \*\*Paid apps\*\* and press \*\*Turn on paid apps\*\*\. Marketplace then shows the price of a paid app, and the app installs when the pass is in your Wallet\. There you also put the pass of your own app up for sale\./);
  // The place, the button and what they ask of Home. No guide sends a person to a terminal for it.
  assert.match(read("scripts/fixtures/former-pages/marketplace/browser/index.html"), /id="open-paid-apps"[^]*?<span class="store-nav-label-text">Paid apps<\/span>/);
  const sheet = read("scripts/fixtures/former-pages/marketplace/browser/src/paid-apps.js");
  assert.match(sheet, /"Turn on paid apps"/);
  assert.match(sheet, /ask\("paid-apps", \{ on \}\)/);
  assert.match(sheet, /ask\("passes\/sell", body\)/);
  assert.match(read(`${server}paid_apps.rs`), /Ok\(Some\(word\)\) => word,\s*Ok\(None\) => \{\s*protected_content_enabled\(data_dir\)/);
  assert.doesNotMatch(line(note), /config set protected_content/);
  // Each pass is sold once, for good, in a channel that the maker names.
  const selling = read(`${server}api/gateway_marketplace_sell.rs`);
  assert.match(selling, /const BUY_ONCE: u16 = 1;/);
  assert.match(line(note), /\*\*A pass that is on sale stays as it is\.\*\* Home cannot change its price or number, and does not make a second pass for the same app\. You need a channel on the chain where your wallet may publish; Home does not make one\./);
});

test("the release note says how long an app keeps a right and where to take it back, and how many apps run", () => {
  // Inbox says how long a yes holds, and System takes one right back.
  const lasts = read(`${server}api/gateway_inbox.rs`).match(/const YES_LASTS: &str = "([^"]+)";/)[1];
  assert.equal(lasts, "This lasts until you take it back in System under Security, the app ends, Home locks or you sign out everywhere. Closing its window does not end it.");
  assert.match(read("capsules/home/browser/settings/index.html"), /<h2 id="app-rights-title"[^>]*>What apps may do<\/h2>[^]*?You can take back one right, and the app keeps the others\.[^<]* What it has already read, it keeps\./);
  assert.match(read("capsules/home/browser/settings/app-rights-section.js"), /fetchJson\(`\$\{PATH\}\/withdraw`/);
  const right = entry(RELEASE, "**You can take back one right that you gave an app.**");
  assert.match(right, /\*\*This Home > Security\*\* shows what each app that runs now may do\./);
  assert.match(right, /keeps its other rights, and what it has already read\./);
  assert.match(right, /lasts until the app ends, Home locks or you sign out everywhere\. Closing the window does not end the app\.$/);

  const apps = read("elastos/crates/elastos-compute/src/providers/component.rs");
  const [, most] = apps.match(/const V2_RESIDENT_CAP_PRODUCTION: usize = (\d+);/);
  assert.match(read("capsules/home/browser/gui/desk/contents.js"), /Too many apps are open\. Close one that you do not need\. One that nobody looks at makes room: yours after 2 minutes, somebody else's after an hour\./);
  const many = entry(RELEASE, `**Home runs at most ${most} installed apps at once, for everybody together.**`);
  assert.match(many, /so does an app whose window is closed/);
  // An app at rest is not ended. Signing out ends no app while an owner is signed in, or in a Home without a passphrase, so
  // that is not named as a way to close them.
  assert.match(many, /rests, and goes on where it was when you come back or when something arrives for it\./);
  assert.match(read("elastos/crates/elastos-compute/src/providers/component/places.rs"), /own \+ PROCESS <= left \/ 2/);
  assert.match(many, /An app on a screen or at work does not rest\./);
  assert.match(many, /One person can keep about 40 small apps open\. Large apps need more room, so fewer may fit\./);
  const change = entry("elastos/CHANGELOG.md", "You can open more apps than Home runs at once.");
  assert.match(change, /If you have no app running, one app of a person with several can rest for you, even if it is on a screen or at work\./);
  assert.doesNotMatch(change, /One person cannot take the places of the others/);
  assert.match(many, /late with what it wanted to do at a set time, and no app runs while this computer sleeps\./);
  const refusal = entry(RELEASE, "**When Home does not open one more app, it says why.**");
  assert.match(refusal, /close the window of one or wait a moment, and try again\. You lose nothing\./);
  assert.match(refusal, /as many open as Home keeps for one person, the one that nobody has looked at for longest closes for the next: your own after 2 minutes, somebody else's after an hour\. It is told first, so that it can save\.$/);
  // Busy also means the apps had no time to rest. The sentence must not claim
  // that they are on a screen or at work.
  assert.doesNotMatch(refusal, /If the open apps are on a screen or at work/);
  assert.doesNotMatch(
    read("capsules/home/browser/gui/desk/contents.js"),
    /The apps that run now are on a screen or at work/,
  );
  assert.match(read("capsules/home/browser/gui/desk/contents.js"), /Close the window of one, or wait a moment\./);
  assert.match(entry(RELEASE, "**People, Documents and some other apps have one page for all windows.**"),
    /stays in the window where you typed it, and is there again when the app shows that field\. It is gone when you reload Home's page, sign out or start Home again\.$/);
  assert.match(read("capsules/home/browser/gui/desk/contents.js"), /You have as many apps open as this Home keeps for one person\. Close the window of one that you do not need\. After 2 minutes it makes room for another one\./);
  // Home's own sealed apps take a place too.
  for (const app of ["documents", "people", "archive-manager"]) {
    const manifest = JSON.parse(read(`capsules/${app}/capsule.json`));
    assert.ok(manifest.execution === "component" && manifest.wit_interfaces, app);
  }
  // Each start of an app has its own room for reading files, so no note says that they share one.
  assert.match(apps, /\n {16}reads: super::bus2_stream::ReadBudget::new\(\),\n/);
  assert.match(apps, /\n {12}reads: instance\.reads\.clone\(\),\n/);
  assert.doesNotMatch(apps, /read_budget:/);
  assert.doesNotMatch(read(RELEASE), /share the room for reading/);
});

test("the release note says what two agents, or two windows, can do to each other", () => {
  // Handing in a plan and turning agents on are several steps each. One that does them as a whole needs no such sentence.
  assert.match(read(`${server}api/gateway_inspect_actions/agent_plan.rs`),
    /let open = super::store::load_agent_plan_records\(data_dir\)\?;[^]{0,300}?drop_closed_plan_authorities\(data_dir, &open_ids\);/);
  assert.match(read(`${server}api/gateway_agents.rs`),
    /agent_plane::bring_up_for_enable\([^{]*\.await\s*\{[^}]*\}\s*let enabled = \(\|\|[^{]*\{\s*let enabled = crate::agents::set_enabled\(/);
  assert.match(entry(RELEASE, "**When two agents hand in a plan at the same moment, one plan can fail.**"), /Start that agent again\.$/);
  assert.match(entry(RELEASE, "**Turn agents on or off in one window only.**"), /Then turn agents off and on again\.$/);
});

test("the release note says that Home trusts the programs of its own computer account", () => {
  assert.match(line(read("SECURITY.md")), /The Runtime account, software running as that host account, root and the hosting operator can read files in the Home data folder even while Home is locked\./);
  assert.match(entry(RELEASE, "**Home trusts the other programs in your computer account.**"),
    /They can read and change its files, also while it is locked\./);
});

test("the release note says when a paid app stays closed", () => {
  // A check that got no answer is no yes, and Marketplace asks for all the addresses together.
  assert.match(read(`${server}access_gate.rs`), /unwrap_or_else\(\|_\| Err\(AccessDenial::Unavailable\("it took too long"\.into\(\)\)\)\)/);
  assert.match(entry(RELEASE, "**A paid app opens only while Home can check your pass.**"), /Without a connection it stays closed\.$/);
  assert.match(read(`${server}api/gateway_web_access.rs`), /for host in chain_hosts\(state, None\)\.await \{\s*add\(Some\(host\), "purchases", None\);/);
  assert.match(read("scripts/fixtures/former-pages/marketplace/browser/web-access.js"), /const hosts = \[\.\.\.new Set\(\[\.\.\.items, \.\.\.purchases, \.\.\.apps\]\)\];/);
  assert.match(entry(RELEASE, "**To check a pass, Home needs all of several web addresses.**"),
    /Open Marketplace: it names them, and the owner allows them together\.$/);
});

test("the release note describes the current limits for app developers", () => {
  const limits = line(read(RELEASE).split("\n## Limits for app developers\n")[1].split("\n## ")[0]);
  // A program of its own holds the keys here, so the note no longer names that as something to come.
  assert.doesNotMatch(limits, /\bkeys?\b/);
  assert.match(read("docs/V3_WIRING_STATUS.md"), /\| CORE-2 keeps the keys of a Home in a process of their own \| wired `start` at/);
  assert.match(limits, /Marketplace does not install an app from another person that brings one\./);
  assert.match(read(`${server}app_install.rs`), /This app needs a helper program of its own\. Home cannot install such apps yet\./);
  assert.match(limits, /Today an app asks an app of one of your contacts and gets the answer while that app is open\./);
  assert.match(read(`${server}collaboration_direct_messages/app_calls.rs`), /if !calls\.is_answered\(&question\.service\) \{\s*return Err\(NOT_ACCEPTED\);/);
  const packages = readdirSync(new URL("../elastos/wit/packages/", import.meta.url)).map((name) => name.replace(/-[\d.]+$/, ""));
  assert.deepEqual([...new Set(packages)].sort(), ["access", "carrier", "commands", "core", "home-view", "messaging", "modules", "ui", "webspace"], "a new interface needs its words in the note");
  assert.match(limits, /eight versioned interfaces \(core, screen, parts of an app, messages, files, connections, commands, the pass of a paid app\)/);
  assert.match(line(read("docs/CAPSULE_AUTHORING.md")), /its own copy of the app library in `lib\/`, so it builds without this repository and without a package registry entry for it\./);
  assert.match(read("elastos/crates/elastos-capsule-os/Cargo.toml"), /\npublish = false\n/);
  assert.match(limits, /There is no separate app library to download\. Each \[new project\]\(CAPSULE_AUTHORING\.md#create-and-build\) includes a copy\. The preview test runs a script\. It measures the steps on a prepared computer, not the time a new developer needs\./);
  assert.doesNotMatch(read(RELEASE), /\b(?:Internet|network|Carrier|DID)\b/i);
});

test("the command guide says what the idle lock can see", () => {
  // An open page renews its session by its own timer, whoever is there, and the
  // idle lock reads the time of the last renewal and nothing else.
  const page = read("capsules/home/browser/home-shell-host.js");
  const [, minutes] = page.match(/const SESSION_REFRESH_MS = (\d+) \* 60 \* 1000;/);
  assert.match(page, /window\.setInterval\(\(\) => \{\s*refreshSignedHomeSession\(\);\s*\}, SESSION_REFRESH_MS\);/);
  assert.match(read(`${server}home_key_custody.rs`), /let last_activity = expires_at\.saturating_sub\(crate::auth::AUTH_SESSION_TTL_SECS\);/);
  const [, hours] = read(`${server}auth.rs`).match(/AUTH_SESSION_TTL_SECS: u64 = (\d+) \* 60 \* 60;/);

  const guide = read("docs/COMMAND_MATRIX.md").split("\n\n").map(line)
    .find((text) => text.includes("`ELASTOS_HOME_LOCK_IDLE_SECS`"));
  for (const said of [
    `Home cannot see whether somebody is there: an open page renews its session every ${minutes} minutes by itself, and each renewal restarts the timer.`,
    "Home stays open while an owner's page is open",
    "Home can lock while an owner works, and that stops the running apps.",
    `Use at least ${2 * minutes * 60} (${2 * minutes} minutes)`,
    `Anything but a number from 1 to ${hours * 3600} (${hours} hours) counts as ${hours} hours.`,
  ]) {
    assert.ok(guide.includes(said), `the guide does not say: ${said}`);
  }
  assert.doesNotMatch(guide, /when all owners are idle/);
});

test("the command guide says that a passkey belongs to one address", () => {
  const auth = read(`${server}auth.rs`);
  // System adds a passkey only for the address of the one that approves it.
  assert.match(auth, /pub\(crate\) fn complete_passkey_add[^]{0,2600}?is_none_or\(\|passkey\| passkey\.rp_id != client\.rp_id\)\s*\{\s*return enrollment_denied\(\);/);
  // The recovery code is made for one address, and the new passkey is the only one left.
  assert.match(auth, /pub fn arm_owner_recovery\([^]*?origin: origin\.into\(\),\s*rp_id: rp_id\.into\(\),/);
  assert.match(auth, /principal\.proof_binding_id != proof_binding_id\s*&& \(principal\.principal_id == recovered_principal_id/);
  assert.match(read("docs/INSTALL.md"), /\n## Data, keys and backups\n[^]*If you lose every passkey, use your Recovery Kit[^]*arm-owner-recovery --origin/);

  const guide = read("docs/COMMAND_MATRIX.md").split("\n\n").map(line)
    .find((text) => text.includes("set gateway_allowed_hosts"));
  for (const said of [
    "A passkey works only at the address where it was made",
    "This Home cannot add one for another address",
    "The owner moves with their Recovery Kit, as [after losing every passkey](INSTALL.md#data-keys-and-backups), with the new address in the command.",
    "That ends the owner's older passkeys and wallet sign-in methods, also at the first address.",
  ]) {
    assert.ok(guide.includes(said), `the guide does not say: ${said}`);
  }
});

test("the app guide says how to publish an app for other people, with the numbers of the code", () => {
  const guide = read("docs/CAPSULE_AUTHORING.md").split("\n## Publish an app for other people\n")[1]?.split("\n## ")[0];
  assert.ok(guide, "the guide has its part on publishing an app");
  const publish = read(`${server}main.rs`).split('#[command(about = "Publish a capsule through the content availability provider")]')[1].split("\n    },")[0];
  assert.match(publish, /#\[arg\(long\)\]\s+bundle: bool,[^}]*requires = "bundle"[^}]*key: Option<PathBuf>/);
  assert.match(guide, /^elastos publish dist\/bundle --bundle$/m);
  for (const command of ["elastos catalog revoke <bundle_cid> --reason <text>", "elastos catalog refresh --publisher"]) {
    assert.ok(line(guide).includes(command), command);
  }
  const names = read(`${server}marketplace_capsule_discovery.rs`).match(/const MAX_NAMES: usize = (\d+);/)[1];
  const versions = read(`${server}carrier_bundle_transfer.rs`).match(/const MAX_PUBLISHED: usize = (\d+);/)[1];
  assert.ok(line(guide).includes(`Other Homes show ${names} apps of one publisher`), names);
  assert.ok(read(`${server}marketplace_capsule_publish.rs`).includes(`Other Homes show ${names} apps of one publisher, and you offer ${names} already.`));
  // An earlier version keeps the name of its app in use, so both say when an app makes room.
  for (const told of [line(guide), read(`${server}marketplace_capsule_publish.rs`)]) {
    assert.ok(told.includes("An app makes room when you have withdrawn every version of it that you offer. `elastos catalog revoke` withdraws one version and lists what you still offer."));
  }
  // One version of each app is on the list, so eight apps never fill it.
  assert.ok(line(guide).includes("Your Home offers one version of an app, the one that you published last."));
  assert.ok(line(guide).includes("After that your Home offers no version of the app until you publish one again."));
  assert.match(read(`${server}carrier_bundle_transfer.rs`), /fn offer_in_place\([^]*?self\.cids\.retain\(/);
  assert.ok(Number(versions) > Number(names), versions);
  const reserved = read(`${server}runtime.rs`).split("fn reserved_resident_name(")[1].split("\n}")[0];
  assert.deepEqual([...reserved.matchAll(/starts_with\("(\w+)"\)/g)].map((found) => found[1]), ["home", "wallet"]);
  assert.match(line(guide), /Home keeps the names that start with `home` or `wallet`/);
  // The command that only stores files does not look like this one.
  assert.match(line(guide), /Without `--bundle` the command only stores the files under a content ID/);
  assert.match(read("docs/COMMAND_MATRIX.md"), /^\| `elastos publish <folder> --bundle` \|/m);
});

test("the guides do not describe the policy file, and the update guide says who answers now", () => {
  // Nothing that starts a Runtime sets or reads the names of the old helper.
  const names = /(?<![\w-])policy\.json|ELASTOS_POLICY_FILE|ELASTOS_SHELL_MODE/;
  for (const path of ["main.rs", "serve_cmd.rs", "server_infra.rs", "server_infra/from_environment.rs", "supervisor.rs", "supervisor_capsule_launch.rs", "share_cmd.rs"]) {
    assert.doesNotMatch(read(`${server}${path}`), names, `${path} uses it again: read the update guide again`);
  }
  const docs = readdirSync(new URL("../docs/", import.meta.url), { recursive: true })
    .filter((path) => path.endsWith(".md")).map((path) => `docs/${path.replaceAll("\\", "/")}`);
  assert.ok(docs.includes("docs/INSTALL.md") && docs.includes(UPGRADE));
  assert.deepEqual(docs.filter((path) => names.test(read(path))), [UPGRADE]);

  const said = line(read(UPGRADE).split("\n## If a policy file answered for you\n")[1].split("\n## ")[0]);
  assert.match(said, /3\.0 does not read this file any more, nor the settings `ELASTOS_POLICY_FILE` and `ELASTOS_SHELL_MODE`\./);
  assert.match(said, /In Home, answer it in \*\*Inbox\*\*\./);
  // The commands of a preview, and the time a request waits, as the program has them.
  assert.match(read(`${server}main.rs`), /Review access requests with elastos inbox\./);
  assert.match(read(`${server}api/gateway_inbox.rs`), /Use elastos inbox --approve ID or elastos inbox --deny ID\./);
  assert.match(said, /`elastos inbox` lists the requests, and `elastos inbox --approve ID` allows one\./);
  const wait = read("elastos/crates/elastos-runtime/src/capability/pending.rs")
    .match(/const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = (\d+);/)[1];
  assert.ok(said.includes(`The request ends after ${wait / 60} minutes`), said);
});

test("the documents promise no microVM capsule while the release publishes no guest kernel", () => {
  // The supervisor refuses a start unless both programs are published for the computer.
  const supervisor = read(`${server}supervisor.rs`);
  assert.match(supervisor, /\["crosvm", "vmlinux"\]/);
  assert.match(supervisor, /"microVM capsules are not available on \{platform\} in this release/);
  const { crosvm, vmlinux } = JSON.parse(read("components.json")).external;
  const published = Object.keys(crosvm.platforms).filter((platform) => vmlinux.platforms[platform]);
  assert.deepEqual(published, [], "a computer can run them now: read these sentences again");

  // A passage is a paragraph, a list entry or one row of a table.
  const passages = ["README.md", ...readdirSync(new URL("../docs/", import.meta.url))
    .filter((name) => name.endsWith(".md")).map((name) => `docs/${name}`)]
    .flatMap((path) => read(path).split(/\n\s*\n|\n(?=\||\s*- |\d+\. )/).map((text) => [path, line(text)]))
    .filter(([, text]) => /microVM/i.test(text) && /`(?:elastos )?run\b[^`]*`/.test(text));
  assert.ok(passages.length >= 6, "the passages about `elastos run` and microVMs were found");
  assert.deepEqual(passages.filter(([, text]) => !/not available in this release/i.test(text)), []);
});

test("Sell an app follows the paid starter and the refusal on a new Home", () => {
  const guide = read("docs/developers/paid.md");
  const starter = read(`${server}init/starter_paid.rs.in`);
  for (const call of ["Pass::of(MANIFEST)", "pass.check(home).await"]) {
    assert.ok(starter.includes(call) && guide.includes(call), call);
  }
  assert.doesNotMatch(guide, /export_paid_app!|pass::check::/);
  assert.doesNotMatch(read("docs/developers/index.md"), /cannot install \[paid apps\]/);
  const refusal = JSON.parse(read("words/en/server.json"))["server.this_home_cannot_check_the_pass_for_this_app"];
  assert.ok(guide.includes(`Error: Home declined. ${refusal}`));
});

test("the members example uses the chain name that Home looks up", () => {
  const chain = read(`${server}protected_content_config.rs`).match(/fn base_mainnet\(\) -> Self \{\s*Self \{\s*id: "([^"]+)"/)[1];
  assert.equal(JSON.parse(read("examples/developers/members/capsule.json")).access.chain, chain);
  assert.ok(read("docs/developers/paid.md").includes("`" + chain + "`"));
});

test("the paid app guide distinguishes the preview from the starter test", () => {
  const paid = line(read("docs/CAPSULE_AUTHORING.md").split("#### A paid app")[1].split("####")[0]);
  assert.match(paid, /`elastos capsule dev` stops before the paid app starts/);
  const testName = "without_a_pass_the_content_stays_away";
  assert.ok(read(`${server}init/starter_paid.rs.in`).includes(`fn ${testName}()`));
  assert.ok(paid.includes(`cargo test ${testName}`));
});

for (const [path, heading] of [
  ["docs/GETTING_STARTED.md", "## Create a capsule"],
  ["docs/CAPSULE_AUTHORING.md", "### A new app with the installed program"],
]) {
  test(`${path} uses the release preview worker without a setup step`, () => {
    assert.match(read("scripts/prepare-release-platform.sh"), /assert_runtime_brings_preview_worker "\$RUNTIME"/);
    const guide = line(read(path).split(heading + "\n")[1].split("\n##")[0]);
    assert.doesNotMatch(guide, /elastos setup/);
    assert.match(guide, /release [^.]*worker/i);
  });
  test(`${path} lists the Linux compiler before the first app build`, () => {
    const beforeBuild = read(path).split(heading + "\n")[1].split("elastos capsule build")[0];
    assert.match(line(beforeBuild), /Linux[^.]*`cc`/);
  });
}

test("the guides make a new app with the one command whose printed steps work", () => {
  const steps = read(`${server}init.rs`).replaceAll("\\n", "\n").match(/const BUS2_NEXT_STEPS: &str =\s*"((?:  elastos capsule \w+\n)+)/)[1]
    .trim().split(/\n\s*/);
  assert.deepEqual(steps, ["build", "sign", "dev"].map((step) => `elastos capsule ${step}`));
  const start = read("docs/GETTING_STARTED.md").split("\n## Create a capsule\n")[1].split("\n## ")[0];
  const block = start.match(/```bash\n([^`]+)```/)[1].trim().split("\n");
  assert.deepEqual(block, ["elastos capsule init my-capsule", "cd my-capsule", ...steps]);
  // The command matrix lists every command, so it alone names the plain one.
  const guides = readdirSync(new URL("../docs/", import.meta.url))
    .filter((name) => name.endsWith(".md") && name !== "COMMAND_MATRIX.md").map((name) => `docs/${name}`);
  for (const path of ["README.md", "templates/capsules/README.md", ...guides]) {
    assert.doesNotMatch(read(path), /elastos init (?:<name>|[a-z][\w-]*)(?! --type content)(?![\w-])/, path);
  }
});

for (const [guide, heading] of [
  ["GETTING_STARTED.md", "## Create a capsule"],
  ["CAPSULE_AUTHORING.md", "### A new app with the installed program"],
]) {
  test(`${guide} explains the standalone preview`, () => {
    assert.match(read("scripts/prepare-release-platform.sh"), /^assert_runtime_brings_preview_worker "\$RUNTIME" "\$PLATFORM"/m);
    assert.match(read("scripts/build-glibc-runtime.sh"), /^assert_runtime_brings_preview_worker "\$BUILT" "\$PLATFORM second"$/m);
    const section = line(read(`docs/${guide}`).split(`\n${heading}\n`)[1].split(/\n#+ /)[0]);
    assert.doesNotMatch(section, /`elastos setup`/);
    assert.match(section, /without setting up Home/);
    assert.match(section, /preview worker/);
  });
}

test("the wiring status names the speed check that the installed run starts", () => {
  const [, named] = read("docs/V3_WIRING_STATUS.md").match(/PERF-1 measures performance \(`(scripts\/[\w.-]+)`\)/);
  assert.ok(read("scripts/v3-installed-binary-acceptance.sh").includes(`exec python3 "$tree/${named}"`), named);
});

test("the guides for people name the Linux that Home's helpers need", () => {
  // The helpers' file rule needs Landlock version 3, which came with Linux 6.2.
  assert.match(read("elastos/crates/elastos-runtime/src/provider/landlock_plan.rs"), /\} else if STORAGE & \(1 << 14\) != 0 \{\s*3\s*\}/);
  assert.match(read(`${server}install_transaction.rs`), /const HELPERS_LANDLOCK: libc::c_long = 3;/);
  assert.match(read("scripts/install.sh"), /< 6002 \)\); then\s*die "ElastOS needs Linux 6\.2 or newer/);

  const install = read("docs/INSTALL.md");
  for (const [name, text] of Object.entries({
    "the install guide": install.split("\n## Install from the publisher\n")[1].split("\n## ")[0],
    "its part on Jetson": install.split("\n## Jetson\n")[1].split("\n## ")[0],
    "the update guide": read(UPGRADE).split("\n## Before the update\n")[1].split("\n1. ")[0],
    "the release note": entry(RELEASE, "**On Linux, 3.0 needs Linux 6.2 or newer.**"),
  })) {
    assert.match(line(text), /Linux 6\.2 or newer/, name);
    assert.match(line(text), /`uname -r`/, name);
  }
});

test("a person on Ubuntu finds the step that lets a model start", () => {
  // Home names the block, and the page and the failed message lead to one part of the guide.
  assert.match(read(`${server}api/gateway_capsule_catalog.rs`), /\/proc\/sys\/kernel\/apparmor_restrict_unprivileged_userns/);
  const lead = "docs/INSTALL.md#models-on-linux";
  for (const path of ["capsules/_shared/model-management.js", "capsules/model-provider/src/adapters.rs"]) {
    assert.ok(read(path).includes(lead), path);
  }
  const part = read("docs/INSTALL.md").split("\n## Models on Linux\n")[1].split("\n## ")[0];
  assert.match(part, /sudo tee \/etc\/apparmor\.d\/elastos/);
  assert.match(part, /\nprofile elastos @\{HOME\}\/\.local\/bin\/elastos flags=\(unconfined\) \{\n {2}userns,\n/);
  assert.match(part, /\nsudo apparmor_parser -r \/etc\/apparmor\.d\/elastos\n/);
  assert.match(line(part), /Then stop Home and start it again/);
  assert.match(entry(RELEASE, "AI models on your computer work on Mac and on Linux."), /On Ubuntu 24\.04 and later an admin of the computer has to allow it once/);
  assert.match(entry(RELEASE, "**On Ubuntu, a model on your computer needs one step first.**"), /\(INSTALL\.md#models-on-linux\)/);
  assert.match(read("docs/MODEL_PROVIDER.md"), /\(INSTALL\.md#models-on-linux\)/);
});

test("a Linux with another rule than Ubuntu's is not sent to the steps for Ubuntu", () => {
  const messages = read("capsules/model-provider/src/adapters.rs")
    .match(/LocalLlamaFault::UserNamespacesRestricted \{ apparmor \} => [^\n]*\n\s*if apparmor \{\s*("[^\n]*")\s*\} else \{\s*("[^\n]*")\s*\}/).slice(1).map((text) => JSON.parse(text));
  assert.match(messages[0], /^Ubuntu .*INSTALL\.md#models-on-linux$/);
  assert.match(messages[1], /An admin of this computer has to allow unprivileged user namespaces/);
  assert.doesNotMatch(messages[1], /INSTALL|Ubuntu|AppArmor/);
  // The log of Home leads to this part, which speaks of every Linux.
  assert.match(read("elastos/crates/elastos-runtime/src/provider/engine_plan.rs"), /USERNS_REFUSAL: &str = "engine start refused: this Linux blocks unprivileged user namespaces; [^"]*see docs\/MODEL_PROVIDER\.md/);
  const part = line(read("docs/MODEL_PROVIDER.md").split("\n### Linux user namespaces\n")[1].split("\n#")[0]);
  assert.match(part, /Another Linux can forbid these namespaces by a rule of its own, [^.]*`kernel\.unprivileged_userns_clone=0`[^.]*\. The steps above do not lift that rule\./);
});

test("no example keeps a developer's Home apart by a name that a Mac does not read", () => {
  // Home asks this package for its data folder. On a Mac it answers from HOME alone.
  assert.match(read(`${server}sources.rs`), /pub fn default_data_dir\(\) -> PathBuf \{\s*dirs::data_dir\(\)/);
  let checked = 0;
  for (const name of readdirSync(new URL("../docs/", import.meta.url)).filter((file) => file.endsWith(".md"))) {
    for (const block of read(`docs/${name}`).matchAll(/\n```(?:bash|sh)\n([\s\S]*?)\n```/g)) {
      for (const command of block[1].replace(/\\\n\s*/g, " ").split("\n")) {
        if (!/^(?:\w+=\S* +)*XDG_DATA_HOME=\S+ +\S/.test(command)) continue;
        checked += 1;
        assert.match(command, /(?:^| )HOME=/, `${name}: ${command}`);
      }
    }
  }
  assert.ok(checked >= 8, `only ${checked} commands were read`);
});

test("the app guide shows the one field in which an app names what it may ask for", () => {
  const manifest = read("elastos/crates/elastos-common/src/manifest.rs");
  const actions = [...manifest.split("pub fn as_str(self) -> &'static str {\n        match self {\n            AskAction::")[1]
    .split("\n        }")[0].matchAll(/=> "(\w+)"/g)].map((found) => found[1]);
  assert.equal(actions.length, 7);
  const keys = read(`${server}bundle_admission.rs`).split("pub const BUNDLE_MANIFEST_KEYS")[1].split("];")[0];
  assert.match(keys, /"asks"/);
  assert.doesNotMatch(keys, /"(?:capabilities|permissions)"/);

  const guide = read("docs/CAPSULE_AUTHORING.md");
  assert.match(line(guide), /`description` and `author` are optional at the base-schema layer\. So are [^.]*`asks`/);
  assert.match(line(guide), /`capabilities` and `permissions\.storage` are the upper bounds of the capsules that come with a Home release; a signed app may contain neither\./);
  const part = guide.split("\n## What your app may ask for\n")[1].split("\n## ")[0];
  const named = line(part).match(/at least one of seven actions: ([^.]*)\./)[1];
  assert.deepEqual([...named.matchAll(/`(\w+)`/g)].map((found) => found[1]), actions);
  const { asks } = JSON.parse(part.match(/```json\n([\s\S]*?)\n```/)[1]);
  assert.equal(asks[0].resource, "localhost://Users/self/.AppData/my-app/*");
  // Only this ending covers more than the name itself.
  assert.match(read("elastos/crates/elastos-runtime/src/capability/token.rs"), /if pattern_norm\.ends_with\("\/\*"\) \{[\s\S]*?\} else \{\s*resource_norm == pattern_norm\s*\}/);
  assert.match(line(part), /\. A `\/\*` at the end stands for everything below that name; a `\*` in any other place does not\. /);
  for (const ask of asks) {
    assert.deepEqual(Object.keys(ask), ["resource", "actions"]);
    assert.ok(ask.actions.length && ask.actions.every((action) => actions.includes(action)), ask.resource);
  }
});

test("the app guide gives the limits of a screen and of a part as they are in the code", () => {
  const number = (path, name) => {
    const found = read(path).match(new RegExp(`const ${name}: \\w+ = ([\\d_* ]+);`));
    assert.ok(found, `${path} has ${name}`);
    return found[1].replaceAll("_", "").split("*").reduce((product, factor) => product * Number(factor), 1);
  };
  const screen = (name) => number("elastos/crates/elastos-frame-rules/src/lib.rs", name);
  const part = (name) => number("elastos/crates/elastos-compute/src/providers/module_instantiate.rs", name);
  assert.match(read("elastos/crates/elastos-compute/src/providers/module_instantiate.rs"), /at 10 ms per tick[^\n]*\nconst PART_TICKS/);
  assert.equal(part("MAX_CHILD_INPUT_BYTES"), part("MAX_CHILD_OUTPUT_BYTES"));

  const library = read("docs/CAPSULE_AUTHORING.md").split("\n#### The app library\n")[1].split("\n#### ")[0];
  const rows = library.split("\n").filter((row) => row.startsWith("| ")).slice(2)
    .map((row) => row.split("|").map((cell) => cell.trim())).map((cells) => [cells[1], cells[2]]);
  const table = (start) => {
    const found = rows.filter(([what]) => what.startsWith(start));
    assert.equal(found.length, 1, `one row begins with "${start}"`);
    return found[0][1];
  };
  assert.equal(table("Blocks on a screen"), `${screen("MAX_BLOCKS")}`);
  assert.equal(table("Buttons on a screen"), `${screen("MAX_BUTTONS")}`);
  assert.equal(table("Entries on a screen"), `${screen("MAX_ITEMS")}`);
  assert.equal(table("Pieces of text"), `${screen("MAX_SPANS")}`);
  assert.equal(table("One text"), `${screen("MAX_TEXT_BYTES").toLocaleString("en-US")} bytes`);
  assert.equal(table("All texts of a screen"), `${screen("MAX_DOCUMENT_BYTES") / 1024} KiB`);
  assert.equal(table("A table"), `${screen("MAX_ROWS")} rows and ${screen("MAX_COLUMNS")} columns`);
  assert.equal(table("Options of one choice"), `${screen("MAX_OPTIONS")}`);
  assert.equal(table("One call of a part"), `${part("PART_TICKS") * 10 / 1000} seconds`);
  assert.equal(table("Memory of a part"), `${part("PART_LINEAR_MEMORY") / 1024 / 1024} MiB`);
  assert.equal(table("What a part gets"), `${part("MAX_CHILD_INPUT_BYTES") / 1024 / 1024} MiB each`);
  assert.equal(rows.length, 11);
});

test("every setting that the documents name is one that the code has", () => {
  const root = new URL("../", import.meta.url);
  const skipped = new Set(["docs", "handoff", "node_modules", "target", ".git"]);
  const code = new Set();
  const walk = (folder) => {
    for (const found of readdirSync(new URL(folder, root), { withFileTypes: true })) {
      if (found.isDirectory()) {
        if (!skipped.has(found.name) && !found.name.startsWith("target")) walk(`${folder}${found.name}/`);
      } else if (/\.(?:rs|sh|py|mjs|js|yml|toml|service|in)$|^justfile$/.test(found.name) && !found.name.startsWith("document-facts")) {
        for (const name of spoken(readFileSync(new URL(`${folder}${found.name}`, root), "utf8")).match(/\bELASTOS_[A-Z0-9_]+/g) || []) code.add(name);
      }
    }
  };
  for (const folder of ["elastos/", "capsules/", "scripts/", "tools/", ".github/"]) walk(folder);
  for (const name of read("justfile").match(/\bELASTOS_[A-Z0-9_]+/g) || []) code.add(name);
  assert.ok(code.size > 200, `only ${code.size} names were read in the code`);

  const unknown = [];
  for (const file of readdirSync(new URL("docs/", root)).filter((name) => name.endsWith(".md"))) {
    const text = read(`docs/${file}`);
    for (const name of new Set(text.match(/\bELASTOS_[A-Z0-9_]+/g) || [])) {
      // `ELASTOS_SOMETHING_*` stands for the names that begin so. A name that an
      // example sets for itself and then uses is its own.
      const known = name.endsWith("_") ? [...code].some((whole) => whole.startsWith(name)) : code.has(name);
      if (!known && !new RegExp(`\\$\\{?${name}\\b`).test(text)) unknown.push(`${file}: ${name}`);
    }
  }
  assert.deepEqual(unknown, []);
});

test("the site guides say on which system the site programs are there", () => {
  const { external } = JSON.parse(read("components.json"));
  for (const name of ["site-provider", "tunnel-provider", "cloudflared"]) {
    // With a program for the Mac here, take "Linux only" out of the guides and the message.
    assert.deepEqual(Object.keys(external[name].platforms).filter((platform) => !platform.startsWith("linux-")), [], name);
  }
  const install = read("docs/INSTALL.md").split("\n## Optional components\n")[1].split("\n## ")[0];
  assert.match(line(install), /Add site-serving tools when operating a website\. They are there for Linux only\./);
  assert.match(entry("docs/SITES.md", "Linux only for `elastos site serve`"), /^- Linux only/);
  assert.match(read(`${server}site_cmd.rs`), /is there for Linux only, so this command does not work on this computer/);
  // Every place that misses one of these programs asks for that sentence.
  const programs = ["site_cmd.rs", "main.rs"].map((file) => read(`${server}${file}`)).join("\n");
  assert.doesNotMatch(programs, /"(?:site|tunnel)-provider not found/);
  assert.equal(programs.match(/missing_site_program\(\s*std::env::consts::OS/g).length, 3);
});

test("the release page names the screen of the People package that Home installs", () => {
  const card = JSON.parse(read("capsules/_next/people/capsule.json"));
  assert.equal(card.name, "people");
  assert.match(read("scripts/setup-source-home.sh"), /people\) printf .*capsules\/_next\/people"/);
  assert.match(read("scripts/publish-release.sh"), /wallet\|people\) echo "capsules\/_next\/\$\{capsule\}"/);
  const profile = JSON.parse(read("components.json")).profiles.home.components;
  for (const folder of ["_next/people", "chat-room/app", "inbox/sealed"]) {
    const app = JSON.parse(read(`capsules/${folder}/capsule.json`));
    assert.ok(profile.includes(app.name), app.name);
    assert.ok(app.wit_interfaces["elastos:ui@0.3"], app.name);
  }
  assert.ok(JSON.parse(read("capsules/documents/capsule.json")).wit_interfaces["elastos:ui@0.2"]);
  const row = read("docs/V3_TRUTH_IN_LABELING.md").split("\n").find(text => text.startsWith("| TIL-03 |"));
  assert.match(row, /Documents uses typed frames \(`ui@0\.2`\)/);
  assert.match(row, /The release ships [^.]*People, Chat, Inbox and Browser as sealed `ui@0\.3` components/);
});

test("the wiring page separates the former People frame from the release screen", () => {
  const list = read("docs/V3_WIRING_STATUS.md");
  assert.match(list, /APP-2 selects typed frames .*capsules\/_next\/people\/capsule.json/);
  assert.match(list, /APP-2 sends People's and Chat's calls .*People, Chat and Inbox use the larger screen/);
  assert.doesNotMatch(list, /still installs the pages of People and Chat/);
});

test("the wiring list cites main.rs by a checked line or by a name", () => {
  // demo-truth-matrix.test.mjs checks the lines that stand behind a full path.
  const list = read("docs/V3_WIRING_STATUS.md");
  assert.doesNotMatch(list, /(?<!\/)main\.rs:\d/);
  const names = [...list.matchAll(/`([\w:]+)` in `main\.rs`/g)].map(([, name]) => name);
  assert.ok(names.length, "the list names a part of main.rs");
  const source = read(`${server}main.rs`);
  for (const name of names) assert.ok(source.includes(name), `main.rs has no ${name}`);
});

test("the install guide follows Home's instructions for an interrupted update", () => {
  const installer = read("scripts/install.sh");
  const words = JSON.parse(read("words/en/cli.json"));
  const first = words["cli.update_finish_first"];
  assert.ok(first.startsWith(words["cli.a_home_update_is_already_in_progress"] + " {open} and do what it says, then try again."));
  assert.ok(installer.includes(JSON.stringify(first)));
  assert.match(installer, /open="Run " \+ shlex\.quote\(str\(binary\)\) \+ " home --browser"/);
  assert.match(installer, /run install\.sh again to restore it/);
  const guide = read("docs/INSTALL.md");
  const restart = line(guide.split("computer loses power while Home restarts")[1].split("**Terminal.**")[0]);
  const remove = line(guide.split("## Remove ElastOS")[1].split("\n## ")[0]);
  assert.match(restart, /`elastos home --browser`.*follow Home's instructions/i);
  assert.doesNotMatch(restart, /it finishes the update or goes back/);
  assert.match(remove, /\bqueued\b.*`elastos home --browser`.*follow Home's instructions/i);
  assert.match(remove, /run `install\.sh` again/i);
});

test("what a person reads about updates has no technical words", () => {
  const avoid = /\b(?:[Ii]nternet|[Nn]etworks?|[Cc]arrier|DID)\b/;
  // What ends with a full stop is for a person; the rest is for the log.
  const sentences = (file) => [...read(file).matchAll(/"((?:[^"\\\n]|\\.)* (?:[^"\\\n]|\\.)*)"/g)].map(([, text]) => text)
    .filter((text) => text.endsWith("."));
  const files = ["update_controller.rs", "update_controller/archive_repair.rs", "api/gateway_home_update.rs", "api/gateway_update_notice.rs"].map((file) => `${server}${file}`);
  const found = files.flatMap(sentences);
  assert.ok(found.some((text) => text.includes("can see the address your Home connects from")), "the sentences are read");
  // The page has other settings too, so only its sentences about updates count.
  const page = sentences("capsules/home/browser/settings/system.js").filter((text) => /\bupdate\b/i.test(text));
  assert.ok(page.some((text) => text.includes("could not reach the update source")), "and those of the page");
  assert.deepEqual([...found, ...page].filter((text) => avoid.test(text)), []);
});

test("System gives Linux users with an existing engine a separate installer command to copy", () => {
  const guide = read(UPGRADE).split("\n### With a model on Linux\n")[1];
  const command = guide.match(/^ +(curl .*install\.sh \| bash)$/m)[1];
  const notes = entries("elastos/CHANGELOG.md");
  const engine = entry("elastos/CHANGELOG.md", "Do you use Linux with an Intel or AMD processor");
  assert.match(engine, /2\.0\.2.*button.*elastos update.*Ctrl\+C/);
  const next = notes.indexOf(engine) + 1;
  assert.equal(notes[next], `- For this AI engine, copy the text inside the quotes into the terminal and press Enter. "${command}".`);
  assert.match(notes[next + 1], /elastos home --browser/);
});

test("automatic recovery after an early power cut has a Linux systemd requirement", () => {
  // The only entry on Linux that repairs at the next sign-in is a unit of systemd.
  assert.match(read(`${server}first_update.rs`), /let unit = \|settings: PathBuf\| settings\.join\("systemd\/user\/elastos-first-update\.service"\);/);
  for (const step of [
    entry("elastos/CHANGELOG.md", "While this update runs"),
    entry(RELEASE, "**Install it, or update.**"),
    entry(UPGRADE, "Did the update stop halfway?"),
  ]) {
    assert.match(step, /Linux without `?systemd`?.*2\.0\.2.*elastos update.*elastos home --browser/);
  }
});

test("the update texts include a Home that removed its last model and still has the engine", () => {
  // The engine folder decides whether 2.0.2 tries to replace it. Removing a
  // model leaves that folder, so a Home with no model now still meets the old updater.
  assert.match(read(`${server}setup.rs`), /if name == "llama-server"[\s\S]*?if !bundle\.exists\(\) \{\s*return InstallState::Missing;/);
  const reclaim = read(`${server}api/capsule_inventory/preparation.rs`).split("inventory.remove_admitted(&retirement.admission_id)?;")[1].split("state.retirement = None;")[0];
  assert.doesNotMatch(reclaim, /llama\.cpp|llama-server|remove_protected_tree/);
  for (const text of [
    line(read(UPGRADE).split("\n## Before the update\n")[1].split("\n1. ")[0]),
    line(read(UPGRADE).split("\n### With a model on Linux\n")[1].split("\n## ")[0]),
    entry(RELEASE, "**Install it, or update.**"),
    entry("elastos/CHANGELOG.md", "Do you use Linux with an Intel or AMD processor"),
  ]) {
    assert.match(text, /last model/, text);
    assert.match(text, /engine/, text);
  }
});

test("the speed promise does not cover every Intel and AMD processor", () => {
  // The first library needs no more than any x86-64 processor has. On that
  // library the notes of this branch measured writing at 6 to 7 tokens a
  // second, against 6.5 to 7.3 of the old engine.
  for (const text of [
    line(read(UPGRADE)),
    line(read(RELEASE)),
    entry("elastos/CHANGELOG.md", "Do you use Linux with an Intel or AMD processor"),
    entry(RELEASE, "On Linux with an Intel or AMD processor"),
  ]) {
    assert.doesNotMatch(text, /many times faster/, text);
  }
  assert.match(entry(RELEASE, "On Linux with an Intel or AMD processor"), /about as fast/);
  assert.match(line(read(UPGRADE)), /about as fast/);
  assert.match(
    entry("elastos/CHANGELOG.md", "Do you use Linux with an Intel or AMD processor"),
    /about as fast/,
  );
});

test("the changelog promises no way to take a person out of a room while Chat has no control for it", () => {
  // With a control in Chat, say in the changelog what ends for that person, and read this again.
  assert.doesNotMatch(read("capsules/chat-room-ui/src/lib.rs"), /members\/remove/);
  const news = read("elastos/CHANGELOG.md").split("\n## [Unreleased]\n")[1].split("\n## ")[0];
  assert.doesNotMatch(news, /out of (?:a|the) room/);
});

test("a document names a local service by its present name", () => {
  // Home still takes the old `elastos://` spelling from an installed app; nobody should learn it. docs/audits keeps
  // what was written on its day.
  const list = read("elastos/crates/elastos-common/src/localhost.rs").match(/LOCAL_SERVICE_NAMES: &\[&str\] = &\[([^\]]*)\]/)[1];
  const services = [...list.matchAll(/"([\w-]+)"/g)].map(([, name]) => name);
  assert.ok(services.length > 20, "the list of local services was not read");
  const old = new RegExp(`elastos://(?:${[...services, "picker"].join("|")})(?![\\w:-])[^\\s\`|,)]*`, "g");
  const files = [...readdirSync(new URL("../docs", import.meta.url), { recursive: true }).map((name) => `docs/${name}`),
    ...readdirSync(new URL("../elastos/wit", import.meta.url), { recursive: true }).map((name) => `elastos/wit/${name}`)]
    .filter((name) => /\.(?:md|wit)$/.test(name) && !name.startsWith("docs/audits/"));
  assert.ok(files.includes("docs/NAMESPACES.md") && files.includes("elastos/wit/packages/core-0.1/package.wit"));
  // What Home itself does for an app has these exact names, and they have no other spelling. So has the right to show who
  // is in Community, which people gave under this name.
  const own = read("elastos/crates/elastos-common/src/localhost.rs").match(/HOME_SERVICE_NAMES: &\[&str\] = &\[([^\]]*)\]/)[1];
  const exact = new RegExp(`^elastos://home/(?:<service>|${[...own.matchAll(/"([\w-]+)"/g)].map(([, name]) => name).join("|")})"?$`);
  const presence = "elastos://chat/presence";
  assert.ok(read(`${server}collaboration_presence.rs`).includes(`const PRESENCE_RESOURCE: &str = "${presence}";`));
  const found = files.flatMap((name) => (read(name).match(old) ?? [])
    .filter((uri) => !exact.test(uri) && !uri.startsWith(`${presence}/`)).map((uri) => `${name}: ${uri}`));
  // The Exit of another person's Home is not local, and has this name. A saved yes for WalletConnect carries its name
  // as it was first written.
  const grant = "elastos://wallet/walletconnect/internet";
  assert.ok(read(`${server}api/gateway_walletconnect.rs`).includes(`const RESOURCE: &str = "${grant}";`));
  assert.deepEqual(found.sort(), ["docs/CARRIER.md: elastos://exit/open_stream", "docs/NAMESPACES.md: elastos://exit/open_stream",
    `docs/WALLET_SIGNIN.md: ${grant}`]);
});

test("combining service programs puts the bundle in a new folder", () => {
  const kit = read(server + "service_kit.rs");
  assert.match(kit, /!out\.try_exists\(\)\?/);
  const guide = entry("docs/CAPSULE_AUTHORING.md", "**Several kinds of computers.**");
  const command = guide.match(/`elastos service build weather --add ([^\s`]+) --out ([^\s`]+)`/);
  assert.ok(command, "give the combined bundle its own output folder");
  assert.notEqual(command[2], command[1]);
  assert.notEqual(command[2], "weather/dist/0.1.0");
});
