import assert from 'node:assert/strict';
import {randomUUID} from 'node:crypto';

export async function refreshWalletWindow(frame, expected = {applied: true}) {
  const snapshot = await frame.evaluate(id => new Promise((resolve, reject) => {
    const eventName = 'elastos-walletconnect-connection-settled';
    let attempt = 0, requestId;
    function focus() {
      requestId = `${id}:${++attempt}`;
      window.dispatchEvent(new CustomEvent('focus', {detail: {requestId}}));
    }
    function cleanup() {
      clearTimeout(timer);
      document.removeEventListener(eventName, settled);
    }
    function settled({detail}) {
      if (detail?.requestId !== requestId) return;
      // A background read can supersede both product attempts. That ID is
      // finished, so request a fresh snapshot within the same deadline.
      if (detail.applied === false && attempt < 3) return focus();
      cleanup();
      resolve(detail);
    }
    const timer = setTimeout(() => {
      cleanup();
      reject(new Error(`Timed out waiting for ${eventName}`));
    }, 5000);
    document.addEventListener(eventName, settled);
    focus();
  }), randomUUID());
  for (const [key, value] of Object.entries(expected)) {
    assert.equal(snapshot[key], value, `WalletConnect refresh: expected ${key}=${value}`);
  }
}
