// An imported Studio draft stays on the session after Chat opens first.
import assert from "node:assert/strict";
import test from "node:test";
import { migrateLegacyWorkspaces } from "../scripts/fixtures/former-pages/assistant/browser/workspace-transition.js";

test("an imported Studio draft is kept on the session studio record", () => {
  const doc = migrateLegacyWorkspaces({
    assistant: {
      schema: "elastos.assistant.workspace/v1",
      revision: 1,
      sessions: [],
      studioDraft: "A lighthouse at dusk",
    },
  });
  const session = doc.sessions.find((item) => item.legacyOrigin?.field === "studioDraft");
  assert.ok(session, "the Studio draft becomes a session");
  assert.equal(session.composerDraft.text, "A lighthouse at dusk");
  assert.equal(session.studio?.studioDraft, "A lighthouse at dusk");
});
