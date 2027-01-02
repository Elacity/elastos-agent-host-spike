#!/usr/bin/env node
// Entry of the Library layout smoke; the journey is in scripts/lib/library-screen-layout-smoke.mjs. It ends with a line
// that begins with PASS, or with an error and exit code 1.
import { main } from "./lib/library-screen-layout-smoke.mjs";

try {
  console.log(await main());
} catch (error) {
  console.error(error.stack || error.message);
  process.exit(1);
}
