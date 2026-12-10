#!/usr/bin/env node

// Executable entry for the people layout smoke; the journey itself lives in
// scripts/lib/people-product-layout-smoke.mjs so the unit tests can import
// runLayoutSmokeAttempt without running the journey. There is no main-guard
// on purpose: a guard comparing the module URL with the argv path stops
// matching when the script runs through a symlinked path (macOS /tmp,
// symlinked checkouts or worktrees), and the silent exit 0 would skip every
// layout and identity-leak assertion on the lab Macs. This entry calls
// main() unconditionally instead. main() resolves only after every scenario
// has run, so a nonzero exit or a missing PASS line always means a failed
// smoke, never a skipped one.

import { main } from "./lib/people-product-layout-smoke.mjs";

try {
  const passMessage = await main();
  if (typeof passMessage !== "string" || passMessage.trim() === "") {
    throw new Error("People layout smoke finished without a PASS message");
  }
  console.log(passMessage);
} catch (error) {
  console.error(error.stack || error.message);
  process.exit(1);
}
