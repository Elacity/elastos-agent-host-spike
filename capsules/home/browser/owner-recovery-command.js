// The exact command the owner runs on the Home computer to arm recovery for
// this page. The passkey rp id is the page's host name. Both values are
// single-quoted so a pasted command never runs anything else.
import "./words.js";
const shellQuote = (value) => `'${String(value).replaceAll("'", "'\\''")}'`;

export function ownerRecoveryCommand({ origin, hostname }) {
  return say("home.elastos_identity_arm_owner_recovery_origin", { shellQuote: shellQuote(origin), shellQuote2: shellQuote(hostname) });
}
