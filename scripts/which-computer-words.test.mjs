import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import test from "node:test";

const capsules = new URL("../capsules/", import.meta.url);

// "This device" is the one in the person's hand: it holds the passkey, the
// clipboard, the files to choose and the screen. Home often runs on another
// computer, and a Recovery Kit kept there would be lost together with it.
const BOTH_CLOCKS = /Check the clock of this device and of the computer that runs Home, then try again\./;
const IN_THE_HAND = {
  "_shared/model-management.js": BOTH_CLOCKS,
  "assistant/browser/agent-live.js": BOTH_CLOCKS,
  "assistant/browser/agent-stream.js": BOTH_CLOCKS,
  "assistant/browser/assistant.js": BOTH_CLOCKS,
  "marketplace/browser/model-management.js": BOTH_CLOCKS,
  "system/browser/model-management.js": BOTH_CLOCKS,
  "home/browser/home-clipboard-host.js": /this device(?:'s)? clipboard/i,
  "home/browser/home-copied.js": /may still be on this device's clipboard\./,
  "home/browser/shell-auth.js": /This device already has this passkey\./,
  "assistant/browser/index.html": /Choose files on this device…/,
  "browser/browser/browser-remote-display.js": /but this device has no secure display relay|Remote display is unavailable on this device\./,
  "wallet/browser/wallet-render.js": /requires passkey signing on this device\./,
  "elacity-reader/browser/render.js": /This device cannot show 3D\./,
};

function pageFiles(directory) {
  return readdirSync(new URL(directory, capsules), { withFileTypes: true }).flatMap((entry) => {
    if (entry.isDirectory()) return entry.name === "vendor" ? [] : pageFiles(`${directory}${entry.name}/`);
    return /(?<!\.test)\.(?:js|mjs|html|json)$/.test(entry.name) ? [`${directory}${entry.name}`] : [];
  });
}

test("a page says this device only for the one in the person's hand", () => {
  const files = readdirSync(capsules, { withFileTypes: true }).filter((entry) => entry.isDirectory()).flatMap(({ name }) => {
    if (name === "_shared") return pageFiles("_shared/");
    try { return pageFiles(`${name}/browser/`); } catch (error) { if (error.code === "ENOENT") return []; throw error; }
  });
  assert.ok(files.length > 100, "the page files were read");
  const unclear = files.flatMap((path) => readFileSync(new URL(path, capsules), "utf8").split("\n")
    .filter((line) => /this device/i.test(line) && !/^\s*(?:\/\/|\*|\/\*)/.test(line) && !IN_THE_HAND[path]?.test(line))
    .map((line) => `${path}: ${line.trim()}`));
  assert.deepEqual(unclear, []);
});

test("the Recovery Kit is kept away from the computer that runs Home", () => {
  const sheet = readFileSync(new URL("home-gui/browser/shell-setup-sheet.js", capsules), "utf8");
  assert.match(sheet, /keep it off the computer that runs Home\. It restores your identity and wallet keys if you lose that computer\./);
});
