// Browser smokes wait until a readiness signal says the state they need is true.
// A fixed delay is not that signal.

export function whenReady(ready, subscribe) {
  if (ready()) return Promise.resolve();
  return new Promise((resolve, reject) => {
    let settled = false;
    let unsubscribe = () => {};
    const finish = () => {
      if (settled || !ready()) return;
      settled = true;
      unsubscribe();
      resolve();
    };
    try {
      const stop = subscribe(finish);
      unsubscribe = typeof stop === "function" ? stop : () => {};
    } catch (error) {
      settled = true;
      reject(error);
      return;
    }
    if (settled) unsubscribe();
    else finish();
  });
}

export function closeSmokeServer(server) {
  if (!server) return Promise.resolve();
  let closed = false;
  return whenReady(
    () => closed,
    (notify) => {
      const mark = () => {
        closed = true;
        notify();
      };
      server.once("close", mark);
      server.close(mark);
      server.closeAllConnections?.();
      return () => server.removeListener("close", mark);
    },
  );
}

const READY_TIMEOUT = 5000;

export function waitForVisible(anchor, selector, label, act, { text, timeout = READY_TIMEOUT } = {}) {
  return browserSignal(anchor, null, selector, act, timeout, label, { text });
}

let nextSignalId = 0;
async function browserSignal(root, eventName, selector, act, timeout, label, { text, detail, requestId } = {}) {
  const id = ++nextSignalId;
  try {
    await root.evaluate((anchor, options) => {
      const signals = window.__browserSmokeSignals ??= new Map();
      let finish, timer, settled = false;
      const result = new Promise(resolve => {
        let observer;
        const ready = () => {
          if (!options.selector) return true;
          const node = options.selector.startsWith("+ ")
            ? anchor.nextElementSibling?.matches(options.selector.slice(2)) && anchor.nextElementSibling
            : document.querySelector(options.selector);
          return Boolean(node && !node.hidden && node.getClientRects().length &&
            getComputedStyle(node).visibility === "visible" &&
            (options.text === undefined || node.textContent === options.text));
        };
        const onEvent = event => {
          const matchesDetail = options.detail === undefined ||
            (typeof options.detail === "object" && options.detail !== null
              ? Object.entries(options.detail).every(([key, value]) => event.detail?.[key] === value)
              : event.detail === options.detail);
          if (matchesDetail && (options.requestId === undefined || event.detail?.requestId === options.requestId) && ready()) {
            finish("ready");
          }
        };
        finish = status => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          if (options.eventName) document.removeEventListener(options.eventName, onEvent);
          observer?.disconnect();
          resolve(status);
        };
        if (options.eventName) {
          document.addEventListener(options.eventName, onEvent);
          if (!options.next && options.selector && ready()) finish("ready");
        } else {
          // A visibility wait must observe a transition, not accept old feedback.
          let wasReady = ready();
          observer = new MutationObserver(() => {
            const isReady = ready();
            if (isReady && !wasReady) finish("ready");
            wasReady = isReady;
          });
          observer.observe(document.documentElement, {
            subtree: true, attributes: true, childList: true, characterData: true,
          });
        }
      });
      signals.set(options.id, {
        result, finish,
        armTimeout() {
          if (!settled) timer = setTimeout(() => finish("timeout"), options.timeout);
        },
      });
    }, { id, eventName, selector, text, detail, requestId, next: Boolean(act), timeout }, { timeout });
    if (act) await act();
    const result = await root.evaluate((_root, id) => {
      const signal = window.__browserSmokeSignals?.get(id);
      signal?.armTimeout();
      return signal?.result;
    }, id, { timeout: timeout + 1000 });
    if (result === "timeout") throw new Error(`Timed out waiting for ${label}`);
    if (result !== "ready") throw new Error(`Lost readiness signal ${label} before it settled`);
  } finally {
    await root.evaluate((_root, id) => {
      const signals = window.__browserSmokeSignals;
      signals?.get(id)?.finish("cancelled");
      signals?.delete(id);
    }, id, { timeout }).catch(() => {});
  }
}

export function waitForBrowserSignal(target, eventName, selector, { timeout = READY_TIMEOUT } = {}) {
  return browserSignal(target.locator(":root"), eventName, selector, null, timeout, eventName);
}

export function afterBrowserSignal(target, eventName, selector, act, { timeout = READY_TIMEOUT, detail, requestId } = {}) {
  return browserSignal(target.locator(":root"), eventName, selector, act, timeout, eventName, { detail, requestId });
}
