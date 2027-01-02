// What the windows of apps ask of Home when they stand in Home's own page.
//
//   const requests = createRequests({ does, passkey, wallet, renew, openLink, share, stands });
//   const screen = mountScreen(identity, { token, title, home: requests.of(identity) });
//   requests.joins(screen);
//
// Each window has its own `home`, so an answer goes to the window that asked and
// to no other one. What came from an app is checked here once more, although
// Home's server checked it: from here on it acts with the rights of Home's page.
//   does(identity, { kind, ask })   windows, other apps, settings, files
//   passkey(identity, operation, request, { signal })   the person's passkey
//   wallet(identity, number, { signal })   Home's own question about a payment
//   renew(identity)            a new launch for the run
//   openLink(url), share(identity, uri)
//   stands()                   whether Home itself has a question open
import { readScreenMessage, SCREEN_MESSAGE } from "../home-screen-frames.js?v=home-20261227b";

const WALLET_NUMBER = /^[0-9a-f]{32}$/;
const refused = (why) => Object.assign(new Error(why), { name: "NotAllowedError" });

function isWebAddress(link) {
  try {
    const url = new URL(link);
    return ["https:", "http:"].includes(url.protocol) && url.hostname !== "" && !url.username && !url.password;
  } catch {
    return false;
  }
}

export function createRequests({ does, passkey, wallet, renew, openLink, share, stands = () => false }) {
  // What stands over all windows stands there alone. The next one waits.
  let line = Promise.resolve();
  let standing = 0;
  function inLine(signal, act) {
    if (signal?.aborted) return Promise.reject(signal.reason);
    let over;
    // Nobody waits for this answer any more: not here, and not in the line.
    const ended = new Promise((_, no) => {
      over = () => no(signal.reason);
      signal?.addEventListener("abort", over, { once: true });
    });
    const turn = line.then(async () => {
      signal?.throwIfAborted();
      standing += 1;
      try {
        return await Promise.race([act(), ended]);
      } finally {
        standing -= 1;
      }
    });
    line = turn.catch(() => {});
    return Promise.race([turn, ended]).finally(() => signal?.removeEventListener("abort", over));
  }

  const windows = new Set();
  /** News for the windows of a run, or for all of them. */
  function tell(news, run = null) {
    for (const mount of windows) {
      if (!mount.live()) windows.delete(mount);
      else if (run === null || mount.identity.run === run) mount.update(news);
    }
  }

  // One new launch for a run, however many of its windows ask.
  const renewing = new Map();
  function renewed(identity) {
    const { run } = identity;
    if (!renewing.has(run)) {
      renewing.set(run, Promise.resolve().then(() => renew(identity)).then((token) => {
        if (typeof token !== "string" || token === "") throw refused("no_launch");
        tell({ token }, run);
        return token;
      }).finally(() => renewing.delete(run)));
    }
    return renewing.get(run);
  }

  return {
    tell,
    /** The window hears news from now on, and until it ends. */
    joins(mount) {
      windows.add(mount);
      return mount;
    },
    of(identity) {
      return {
        ask(kind, what = {}) {
          const said = readScreenMessage({ type: SCREEN_MESSAGE, homeToken: "", ask: { [kind]: what } });
          // A window may ask to be closed or renewed, and for nothing of another one.
          if (said) does(identity, said);
          else console.warn("home took nothing from a screen", identity.app, kind);
        },
        renew: () => renewed(identity),
        passkey(operation, request, { signal } = {}) {
          if (typeof operation !== "string" || operation === "" || operation.length > 128
            || !request || typeof request !== "object" || Array.isArray(request)) return Promise.reject(refused("no_request"));
          return inLine(signal, () => passkey(identity, operation, request, { signal }));
        },
        wallet(number, signal) {
          if (identity.app !== "wallet" || !WALLET_NUMBER.test(number)) return Promise.reject(refused("no_question"));
          return inLine(signal, () => wallet(identity, number, { signal }));
        },
        openLink(url) {
          if (isWebAddress(url)) openLink(url);
        },
        share(uri) {
          if (identity.app === "library" && typeof uri === "string" && uri.startsWith("localhost://")) share(identity, uri);
        },
        // The app closes the window that it was opened in, as a press on Close does.
        close: () => does(identity, { kind: "close", ask: { window: identity.window } }),
        covered: () => standing > 0 || stands(),
      };
    },
  };
}
