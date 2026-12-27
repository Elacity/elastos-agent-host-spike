// Saves the first Recovery Kit from the sheet where the owner sets their
// passphrase, and brings one in on the sign-in page. System saves every later one. Home asks for the same fresh check
// with the passkey for both, and writes both into the same record.
const OPERATION = "auth.full-recovery-bundle.export";

const kitName = (day = new Date()) => `Home Recovery Kit ${day.toLocaleDateString("en-GB", { day: "numeric", month: "long", year: "numeric" })}.json`;

function download(kit) {
  const name = kitName();
  const address = URL.createObjectURL(new Blob([JSON.stringify(kit, null, 2)], { type: "application/json" }));
  const link = Object.assign(document.createElement("a"), { href: address, download: name });
  document.body.append(link);
  link.click();
  link.remove();
  URL.revokeObjectURL(address);
  return name;
}

/** The name of the file, and `saved` for when the owner says that they have it: only then the kit counts. */
export async function saveRecoveryKit({ homeToken, password, stepUp, fetchJson }) {
  const headers = { "x-elastos-home-token": homeToken };
  const { principal_id, localhost_root } = await fetchJson("/api/auth/recovery/status", { headers });
  const kit = { principal_id, localhost_root, label: "Recovery Kit", download_password: password || null };
  const step_up_token = await stepUp(homeToken, OPERATION, kit);
  if (!password) delete kit.download_password;
  const made = await fetchJson("/api/auth/recovery/full-export", {
    method: "POST", headers, body: JSON.stringify({ schema: "elastos.full-recovery-bundle.export.request/v1", ...kit, step_up_token }),
  });
  const name = download(made);
  const saved = () => fetchJson("/api/auth/recovery/kit-saved", {
    method: "POST", headers, body: JSON.stringify({ schema: "elastos.full-recovery-bundle.saved.request/v1", bundle_id: made.bundle_id }),
  });
  return { name, saved };
}

const APPROVAL_SCHEMA = "elastos.full-recovery-bundle.import.step-up-intent/v1";
const readText = (value) => typeof value === "string" ? value.trim() : "";

const MAX_BYTES = 8 * 1024 * 1024;
const encryptedKit = (kit) => kit?.schema === "elastos.full-recovery-bundle.package/v1";

/** The kit in a file, and whether it has a password. Any other file throws. */
export async function readRecoveryKit(file) {
  if (file.size > MAX_BYTES) throw new Error("Recovery Kit exceeds the 8 MB limit.");
  const kit = JSON.parse(await file.text());
  const encrypted = encryptedKit(kit);
  if (!encrypted && kit?.schema !== "elastos.full-recovery-bundle/v1") throw new Error("Choose a full Recovery Kit JSON file.");
  return { kit, encrypted };
}

// The picker is cleared then, so the page names the accepted file.
export function recoverySelectedMessage(name, encrypted) {
  return `Kit selected${name ? `: ${name}` : ""}. ` + (encrypted
    ? "Enter its password, then continue with your passkey." : "Continue with your passkey to recover this account.");
}

/** The bytes that bring a kit in. */
export function recoveryImportBody({ principal_id, localhost_root }, kit, password) {
  const encrypted = encryptedKit(kit);
  return JSON.stringify({
    schema: "elastos.full-recovery-bundle.import.request/v1", principal_id, localhost_root,
    bundle: encrypted ? null : kit, package: encrypted ? kit : null, password: encrypted ? password : null,
    reassign_to_current_principal: true, did_recovery_proof: null,
  });
}

/** What the passkey approves: exactly these bytes. */
export async function recoveryImportApproval(body) {
  const subtle = globalThis.crypto?.subtle;
  if (!subtle) throw new Error("This browser cannot verify the Recovery Kit import.");
  const bytes = new TextEncoder().encode(body);
  const digest = await subtle.digest("SHA-256", bytes);
  const requestSha256 = [...new Uint8Array(digest)]
    .map((byte) => byte.toString(16).padStart(2, "0"))
    .join("");
  return {
    schema: APPROVAL_SCHEMA,
    request_sha256: `sha256:${requestSha256}`,
  };
}

const RECOVERY_NEEDS_ADMIN = "Only an admin of this Home can bring another account here. "
  + "Ask an admin to make this account an admin too. Then import your kit in System.";

// Why Home did not take the kit, in its own words where it has some for a person.
// The password is named when it is the cause, or when Home gave no reason and the
// kit has one.
export function recoveryRefusedMessage(error, withPassword) {
  const said = readText(error?.detail);
  let refusal = null;
  try { refusal = JSON.parse(said); } catch (_) { /* Most refusals are plain text. */ }
  if (refusal?.code === "declared_plaintext_objects") {
    const count = Number(refusal.plaintext_object_count) || 1;
    return `Recovery did not start: ${count} file(s) in this account's folder on this Home are not encrypted. Stop Home and move the Users folder out of Home's data folder. Start Home and choose your kit again. After that, stop Home and copy back what is missing.`;
  }
  if (/admin passkey required for full recovery bundle/.test(said)) return RECOVERY_NEEDS_ADMIN;
  const reason = !refusal && said.length <= 400 && !/[<>{}]|\b(DID|[Cc]arrier|[Ii]nternet|[Nn]etwork)\b/.test(said)
    ? said.replace(/\.$/, "") : "";
  if (/invalid full recovery bundle password/.test(said) || (withPassword && !reason)) {
    return "Recovery could not finish. Choose your kit again, check its password, and retry.";
  }
  return `Recovery could not finish. ${reason ? `Home says: ${reason}. ` : ""}Your kit is unchanged. Choose it again to retry.`;
}

// What a full-import response still lacks, as one plain next step, or "" when
// it completed. Only the Home's own recovery record missing is not a failed
// recovery: the account, Profile and Wallet are back, and the same kit finishes
// the record.
export function recoveryImportIncompleteMessage(response) {
  const people = response?.people_identity_restore?.status;
  if (response?.schema === "elastos.full-recovery-bundle.import.response/v2"
    && response.wallet_restore?.status === "complete"
    && people === "restored") {
    return response.runtime_audit?.status === "complete" ? ""
      : `Your account, Profile and Wallet were recovered. ${readText(response.left_in_kit) ? "This" : "Only this"} Home's recovery record did not save. Choose the same kit again to finish it.`;
  }
  return people === "absent"
    ? "Your account was recovered. This kit has no signed Profile or name. Choose a newer kit that includes your Profile."
    : "Your account was recovered, but your Profile or Wallet is not back yet. Choose the same kit again to finish.";
}

// What this Home already had, so the kit did not replace it, and what this version
// could not take from the kit, or "".
export function recoveryKeptMessage(response) {
  const people = response?.people_identity_restore;
  const kept = [people?.profile_kept && "Profile", people?.contact_store_kept && "contacts"].filter(Boolean);
  return [
    kept.length ? `Recovery finished. Home kept the ${kept.join(" and ")} already on it. Only what was missing came from the kit.` : "",
    readText(response?.left_in_kit),
  ].filter(Boolean).join(" ");
}

// Whatever stops Home after the import, the person also reads what stayed in the kit.
export function withWhatStayed(response, error, whenToTryAgain) {
  const left = readText(response?.left_in_kit);
  if (!left) return error;
  const said = error?.status === 429 ? whenToTryAgain("recover an account", error) : error;
  return new Error(`${said?.message || said} ${left}`);
}

// What to do when the kit is in and Home does not name the person yet, or "".
export function recoveryUnconfirmedMessage(summary, response, ownProfile) {
  if (summary?.authority?.signed_in === true
    && (ownProfile || readText(response.people_identity_restore?.profile_did))
    && summary?.identity?.profile_readiness?.status === "ready"
    && readText(summary?.identity?.profile?.display_name)) return "";
  return ownProfile
    ? "Your new passkey opens this Home. Home could not confirm your Profile, and this kit holds none. Reload this page and sign in; System then shows the next step for your Profile."
    : "Recovery finished, but Home could not confirm your signed Profile and name. Choose the same kit again to retry.";
}
