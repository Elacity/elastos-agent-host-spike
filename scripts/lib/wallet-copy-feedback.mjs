// Observe transient product feedback before the action that produces it.
//
// pulseCopied sets title and aria-label to "Copied" only after Home Clipboard
// answers. That round-trip can take longer than a local 5 s guess on a loaded
// CI runner, while the pulse itself lasts only 1.2 s. Capture the pulse with a
// MutationObserver, then wait on that latch with the shared browser deadline.
// A button that already says Copied when armed is a previous pulse, so the
// latch waits for a mutation after arming.
import { browserWaitTimeoutMs } from "./browser-wait-timeout.mjs";

export async function observeCopiedFeedback(frame, selector) {
  const observation = await frame.evaluateHandle((selector) => {
    const state = { seen: false };
    const markIfCopied = () => {
      const button = document.querySelector(selector);
      if (
        button &&
        (button.textContent === "Copied" ||
          (button.getAttribute("title") === "Copied" &&
            button.getAttribute("aria-label") === "Copied"))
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
