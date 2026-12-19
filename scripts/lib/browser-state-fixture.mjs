import assert from "node:assert/strict";

// Wall time on the CI host, independent of any virtual clock in the page.
export const STATE_WAIT_MS = 30_000;

export async function waitForBrowserState(label, wait, timeout = STATE_WAIT_MS) {
  try {
    return await wait(timeout);
  } catch (error) {
    if (error.name !== "TimeoutError") throw error;
    assert.fail(`Timeout waiting for ${label} after ${timeout} ms: ${error.message}`);
  }
}
