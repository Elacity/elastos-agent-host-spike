import assert from "node:assert/strict";

// Wall time on the CI host, independent of any virtual clock in the page.
export const STATE_WAIT_MS = 30_000;
// Two 30 s waits plus 30 s for setup and cleanup. A 90 s test finishes
// before run-node-tests.mjs stops a file after 120 s without progress.
export const BROWSER_TEST_MS = 3 * STATE_WAIT_MS;

export async function waitForBrowserState(label, wait, timeout = STATE_WAIT_MS) {
  try {
    return await wait(timeout);
  } catch (error) {
    if (error.name !== "TimeoutError") throw error;
    assert.fail(`Timeout waiting for ${label} after ${timeout} ms: ${error.message}`);
  }
}
