// Saves the first Recovery Kit from the sheet where the owner sets their
// passphrase, and brings one in on the sign-in page. System saves every later one. Home asks for the same fresh check
// with the passkey for both, and writes both into the same record.
import { LATER_RECOVERY_KIT_MESSAGE, LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA, RECOVERY_KIT_SIZE_MESSAGE, readRecoveryKitFile, recoveryKitKind } from "./recovery-kit-file.js";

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

// Parts that Home may not be able to read, as it names them to a person and in a request.
const PARTS = [["Wallet keys", "wallet_keys"], ["contacts", "contacts"]];

/** Why there is no kit, in Home's words where it has some for a person, and `without`: the parts that it could not read. */
function kitNotSaved(error) {
  const said = typeof error?.detail === "string" ? error.detail.trim() : "";
  const [, unread] = /^Home cannot read your (.+) now, so this Recovery Kit would not have them\./.exec(said) || [];
  if (unread) return { why: `Home cannot read your ${unread} now. Save the kit without them? Your ${unread} would not come back with it.`, without: unread };
  // The button here has another name than the one in System.
  const plain = said.replace("select Download Recovery Kit again", "press Save the kit again").replace(/\.$/, "");
  const forPeople = plain.length <= 400 && !/^home_locked$|[<>{}]|\b(DID|[Cc]arrier|[Ii]nternet|[Nn]etwork)\b/.test(plain);
  return { why: `The kit is not saved yet.${plain && forPeople ? ` Home says: ${plain}.` : ""}`, without: "" };
}

/** The name of the file, and `saved` for when the owner says that they have it: only then the kit counts. `without` names parts that the owner agreed to leave out. */
export async function saveRecoveryKit({ homeToken, password, without = "", stepUp, fetchJson }) {
  const headers = { "x-elastos-home-token": homeToken };
  const { principal_id, localhost_root } = await fetchJson("/api/auth/recovery/status", { headers });
  const kit = { principal_id, localhost_root, label: "Recovery Kit", download_password: password || null };
  const leave_out = PARTS.filter(([words]) => without.split(" and ").includes(words)).map(([, part]) => part);
  if (leave_out.length) kit.leave_out = leave_out;
  const step_up_token = await stepUp(homeToken, OPERATION, kit);
  if (!password) delete kit.download_password;
  const made = await fetchJson("/api/auth/recovery/full-export", {
    method: "POST", headers, body: JSON.stringify({ schema: "elastos.full-recovery-bundle.export.request/v1", ...kit, step_up_token }),
  }).catch((error) => { throw Object.assign(error, kitNotSaved(error)); });
  const name = download(made);
  const saved = () => fetchJson("/api/auth/recovery/kit-saved", {
    method: "POST", headers, body: JSON.stringify({ schema: "elastos.full-recovery-bundle.saved.request/v1", bundle_id: made.bundle_id }),
  });
  // Home may have read since then what it could not read before.
  const missing = PARTS.filter(([, part]) => made.included?.left_out?.includes(part)).map(([words]) => words).join(" and ");
  return { name, saved, missing };
}

const APPROVAL_SCHEMA = "elastos.full-recovery-bundle.import.step-up-intent/v1";
const readText = (value) => typeof value === "string" ? value.trim() : "";

/** Whether a kit, or the reference to one on this Home, has a password. */
export const encryptedKit = (kit) => recoveryKitKind(kit) === "package";

/** The kit in a file, whether it has a password, and whether the file only names a kit on this Home. Any other file throws. */
export async function readRecoveryKit(file) {
  const kit = await readRecoveryKitFile(file);
  if (!recoveryKitKind(kit)) throw new Error("Choose a full Recovery Kit JSON file.");
  return { kit, encrypted: encryptedKit(kit), staged: kit.schema === LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA };
}

/** What the page says about a file that is no kit. */
export const unreadKitMessage = (error) => [RECOVERY_KIT_SIZE_MESSAGE, LATER_RECOVERY_KIT_MESSAGE].includes(error?.message) ? error.message
  : "Choose a valid full Recovery Kit JSON file.";

/** Whether the kit names a signed Profile. With a password only Home can look. */
export function kitHasProfile(kit) {
  if (encryptedKit(kit)) return true;
  if (kit?.schema === LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA) return kit.has_profile;
  const profile = kit?.people_identity?.profile_authority_bundle;
  return Boolean(profile) && typeof profile === "object" && !Array.isArray(profile);
}

// The picker is cleared then, so the page names the accepted file.
export function recoverySelectedMessage(name, encrypted, staged) {
  return (staged ? "Local archive reference selected. " : `Kit selected${name ? `: ${name}` : ""}. `) + (encrypted
    ? "Enter its password, then continue with your passkey." : "Continue with your passkey to recover this account.");
}

/** The bytes that bring a kit in. The owner's own Profile is still on this Home, so only another account needs one in the kit. */
export function recoveryImportBody({ principal_id, localhost_root }, kit, password, requireProfile) {
  const encrypted = encryptedKit(kit);
  return JSON.stringify({
    schema: "elastos.full-recovery-bundle.import.request/v1", principal_id, localhost_root,
    bundle: encrypted ? null : kit, package: encrypted ? kit : null, password: encrypted ? password : null,
    reassign_to_current_principal: true, did_recovery_proof: null,
    require_profile: requireProfile,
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
// kit has one. A reason of Home that is not for a person is still another reason.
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
  if (/invalid full recovery bundle password/.test(said) || (withPassword && (!said || said.startsWith("<")))) {
    return "Recovery could not finish. Choose your kit again, check its password, and retry.";
  }
  return `Recovery could not finish. ${reason ? `Home says: ${reason}. ` : ""}Your kit is unchanged. Choose it again to retry.`;
}

// What a full-import response still lacks, as one plain next step, or "" when
// it completed: first everything that is back, then everything that is not. Only the
// Home's own recovery record missing is not a failed recovery. `ownProfile` is for a
// kit without a Profile on the owner's own Home: what is there was not recovered.
export function recoveryImportIncompleteMessage(response, ownProfile = false) {
  const people = response?.people_identity_restore;
  if (people?.status === "absent" && !ownProfile) {
    return "Your account was recovered. This kit has no signed Profile or name. Choose a newer kit that includes your Profile.";
  }
  const [, refused] = /^the (Profile|contacts) in this Recovery Kit cannot be used/.exec(readText(people?.reason)) || [];
  const known = response?.schema === "elastos.full-recovery-bundle.import.response/v2";
  const profile = known && (people?.status === "restored" || refused === "contacts");
  const wallet = known && response.wallet_restore?.status === "complete";
  const closed = !wallet && response?.wallet_restore?.reason_code === "wallet_locked";
  const back = profile && wallet ? "account, Profile and Wallet were" : profile ? "account and Profile were"
    : wallet ? "account and Wallet were" : "account was";
  const missing = [
    refused ? `Home cannot use the ${refused} in this kit` : !profile && !ownProfile && "your Profile or contacts are not back yet",
    !wallet && (closed ? "Wallet is closed, so Home could not bring back its keys" : "Wallet is not finished yet"),
  ].filter(Boolean).join(", and ");
  if (!missing) {
    return response.runtime_audit?.status === "complete" ? ""
      : `Your ${back} recovered. ${readText(response.left_in_kit) ? "This" : "Only this"} Home's recovery record did not save. Choose the same kit again to finish it.`;
  }
  // The same kit again brings no part that Home cannot use, and nothing into a closed Wallet.
  const next = closed ? "Keep this kit. Reload this page and sign in, then open Home keys to see why."
    : !wallet || !refused ? "Choose the same kit again to finish."
      : refused === "Profile" ? "Reload this page and sign in. System then shows the next step for your Profile."
        : "Keep this kit. Reload this page and sign in.";
  return `Your ${back} recovered, but ${missing}. ${next}`;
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
