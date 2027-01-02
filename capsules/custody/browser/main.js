// Custody's browser entry. Home serves the client of a tab at an absolute path,
// so the import lives here and custody.js stays importable in tests.
import { bootCustodyApp } from "./custody.js?v=custody-tab-1";

const opening = window.top === window ? new URLSearchParams(window.location.hash.slice(1)).get("opening") : null;
const locked = () => document.getElementById("locked-shell").classList.remove("hidden");
if (opening === null) locked();
else bootInTab(opening).catch((error) => {
  console.error("Custody could not start", error);
  locked();
});

// In a browser tab of its own. Home's page asks for the passkey and before a
// copy; the cards that were chosen stay here meanwhile.
async function bootInTab(opening) {
  const { createTabClient } = await import("/apps/home/tab-client.js");
  let app;
  const client = createTabClient({ target: "custody", stop() {}, keeps: () => app.hasDraft() });
  const ready = await client.open(() => {
    app = bootCustodyApp({
      tab: {
        opening,
        async passkey(operation, request) {
          const { ok, result } = await client.ask("home:passkey", { step: operation, request });
          if (!ok || typeof result?.step_up_token !== "string") {
            throw new Error(say.english("custody.passkey_verification_failed"));
          }
          return result.step_up_token;
        },
      },
      createClipboard: () => ({
        async writeText(text, { purpose }) {
          const { ok } = await client.ask("home:copy", { purpose, text });
          // The person said no, or Home is away: the value is there to select.
          if (!ok) throw Object.assign(new Error(say.english("custody.copy_failed_try_again")), { code: "unavailable" });
        },
      }),
    });
  });
  if (!ready) return;
  const bar = document.getElementById("custody-tab-bar");
  bar.hidden = false;
  document.getElementById("custody-refresh").addEventListener("click", () => app.refresh());
  const question = document.getElementById("custody-leave");
  let leaving = false;
  const leave = () => {
    leaving = true;
    question.close();
    return client.done();
  };
  document.getElementById("custody-back").addEventListener("click", () => (app.hasDraft() ? question.showModal() : leave()));
  document.getElementById("custody-leave-yes").addEventListener("click", leave);
  document.getElementById("custody-leave-no").addEventListener("click", () => question.close());
  window.addEventListener("beforeunload", (event) => {
    if (!leaving && app.hasDraft()) event.preventDefault();
  });
}
