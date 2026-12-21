// Observe transient product feedback before the action that produces it.
//
// pulseCopied sets title and aria-label to "Copied" only after Home Clipboard
// answers. That round-trip can take longer than a local 5 s guess on a loaded
// CI runner, while the pulse itself lasts only 1.2 s. Capture the pulse with a
// MutationObserver, then wait on that latch with the shared browser deadline.
// A button that already says Copied when armed is a previous pulse. A later
// mutation counts only when it touches that button or inserts it. A mutation
// of any other node leaves the latch unset.
import { browserWaitTimeoutMs } from "./browser-wait-timeout.mjs";

export async function observeCopiedFeedback(frame, selector) {
  const observation = await frame.evaluateHandle((selector) => {
    const state = { seen: false };
    const mutationTouchesButton = (records, button) => {
      for (const record of records) {
        const target = record.target;
        if (target === button || button.contains(target)) {
          return true;
        }
        for (const node of record.addedNodes) {
          if (
            node === button ||
            (typeof node.contains === "function" && node.contains(button))
          ) {
            return true;
          }
        }
      }
      return false;
    };
    const markIfCopied = (records) => {
      const button = document.querySelector(selector);
      if (!button || !records || !mutationTouchesButton(records, button)) {
        return;
      }
      if (
        button.textContent === "Copied" ||
        (button.getAttribute("title") === "Copied" &&
          button.getAttribute("aria-label") === "Copied")
      ) {
        state.seen = true;
        observer.disconnect();
      }
    };
    const observer = new MutationObserver(markIfCopied);
    observer.observe(document, {
      subtree: true,
      attributes: true,
      childList: true,
      characterData: true,
      attributeFilter: ["title", "aria-label"],
    });
    return { state, stop: () => observer.disconnect() };
  }, selector);
  return {
    wait: (timeout = browserWaitTimeoutMs()) =>
      frame.waitForFunction(
        (observation) => observation.state.seen,
        observation,
        { timeout },
      ),
    close: async () => {
      try {
        await observation.evaluate((observation) => observation.stop());
      } finally {
        await observation.dispose();
      }
    },
  };
}
