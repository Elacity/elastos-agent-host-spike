import assert from "node:assert/strict";
export const STATE_WAIT_MS = 30_000;
// 30 s per state, 360 s per journey. Report each step before 120 s of silence.
export const BROWSER_TEST_MS = 12 * STATE_WAIT_MS;
export async function waitForBrowserState(label, wait, timeout = STATE_WAIT_MS) {
  try { return await wait(timeout); } catch (error) {
    if (error.name !== "TimeoutError") throw error;
    assert.fail(`Timeout waiting for ${label} after ${timeout} ms: ${error.message}`);
  }
}
