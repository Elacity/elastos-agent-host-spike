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
    finish();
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
      server.closeAllConnections?.();
      server.close(mark);
      return () => server.removeListener("close", mark);
    },
  );
}

export function waitForVisible(locator) {
  return locator.waitFor({ state: "visible", timeout: 0 });
}

async function installBrowserSignal(target, eventName, selector, next) {
  await target.locator(":root").evaluate((options) => {
    window.__browserSmokeReady = new Promise((resolve) => {
      const ready = () => {
        if (!options.selector) return true;
        const node = document.querySelector(options.selector);
        return Boolean(node && !node.hidden && node.getClientRects().length);
      };
      let accept = !options.next;
      const finish = () => {
        if (!accept || !ready()) return;
        document.removeEventListener(options.eventName, onEvent);
        resolve();
      };
      const onEvent = () => {
        accept = true;
        finish();
      };
      document.addEventListener(options.eventName, onEvent);
      finish();
    });
  }, { eventName, selector, next });
}

export async function waitForBrowserSignal(target, eventName, selector) {
  await installBrowserSignal(target, eventName, selector, false);
  await target.locator(":root").evaluate(() => window.__browserSmokeReady);
}

export async function afterBrowserSignal(target, eventName, selector, act) {
  await installBrowserSignal(target, eventName, selector, true);
  await act();
  await target.locator(":root").evaluate(() => window.__browserSmokeReady);
}
