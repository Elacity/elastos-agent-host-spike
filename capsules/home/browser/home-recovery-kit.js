// Saves the first Recovery Kit from the sheet where the owner sets their
// passphrase, and brings one in on the sign-in page. System saves every later one. Home asks for the same fresh check
// with the passkey for both, and writes both into the same record.
import "./home-recovery-kit-words.js";
import { LATER_RECOVERY_KIT_MESSAGE, LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA, RECOVERY_KIT_SIZE_MESSAGE, readRecoveryKitFile, recoveryKitKind } from "./recovery-kit-file.js";

const OPERATION = "auth.full-recovery-bundle.export";

const kitName = (day = new Date()) => say("home.home_recovery_kit_to_locale_date_string_json", { toLocaleDateString: day.toLocaleDateString(elastosWords.language() === "en" ? "en-GB" : elastosWords.locale(), { day: "numeric", month: "long", year: "numeric" }) });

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

// Home names parts in English. Only the labels on the page change language.
const PARTS = [[say.english("home.wallet_keys"), "wallet_keys"], [say.english("system.contacts_of_a_kit"), "contacts"]];

function partNames(names) {
  return names.map(name => say.again(name))
    .reduce((first, second) => first ? say("home.first_and_second", { first, second }) : second, "");
}

/** Why there is no kit, in Home's words where it has some for a person, and `without`: the parts that it could not read, as its answer names them. */
function kitNotSaved(error) {
  const said = typeof error?.detail === "string" ? error.detail.trim() : "";
  const [, unread] = /^Home cannot read your (.+) now, so this Recovery Kit would not have them\./.exec(said) || [];
  if (unread) return { why: say("home.home_cannot_read_your_unread_now_save_the_kit", { unread: partNames(unread.split(" and ")) }), without: unread };
  // The button here has another name than the one in System.
  const retry = say("home.press_save_the_kit_again");
  const plain = said.replace(say.english("home.select_download_recovery_kit_again"), retry).replace(/\.$/, "");
  const forPeople = text => !/^home_locked$|[<>{}]|\b(DID|[Cc]arrier|[Ii]nternet|[Nn]etwork)\b/.test(text);
  // Check the length before translation because the same notice can take more words.
  if (!plain || plain.length > 400 || !forPeople(plain)) return { why: say("home.the_kit_is_not_saved_yet"), without: "" };
  // Keep the period with the notice so it matches the original server sentence.
  const [, notice, approval] = /^Home could not prepare your Recovery Kit: (.+\.) After that, select Download Recovery Kit again(; you will approve with your passkey again)?\.$/s.exec(said) || [];
  const detail = notice ? say(approval ? "home.kit_preparation_retry_with_passkey" : "home.kit_preparation_retry", {
    notice: say.again(notice), retry,
  }) : plain;
  return { why: forPeople(detail) ? say("home.the_kit_is_not_saved_yet_home_says_plain", { plain: detail }) : say("home.the_kit_is_not_saved_yet"), without: "" };
}

/** The name of the file, and `saved` for when the owner says that they have it: only then the kit counts. `without` names parts that the owner agreed to leave out. */
export async function saveRecoveryKit({ homeToken, password, without = "", stepUp, fetchJson }) {
  const headers = { "x-elastos-home-token": homeToken };
  const { principal_id, localhost_root } = await fetchJson("/api/auth/recovery/status", { headers });
  const kit = { principal_id, localhost_root, label: say("home.recovery_kit"), download_password: password || null };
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
  const missing = partNames(PARTS.filter(([, part]) => made.included?.left_out?.includes(part)).map(([words]) => words));
  return { name, saved, missing };
}

const APPROVAL_SCHEMA = "elastos.full-recovery-bundle.import.step-up-intent/v1";
const readText = (value) => typeof value === "string" ? value.trim() : "";

/** Whether a kit, or the reference to one on this Home, has a password. */
export const encryptedKit = (kit) => recoveryKitKind(kit) === "package";

/** The kit in a file, whether it has a password, and whether the file only names a kit on this Home. Any other file throws. */
export async function readRecoveryKit(file) {
  const kit = await readRecoveryKitFile(file);
  if (!recoveryKitKind(kit)) throw new Error(say.english("home.choose_a_full_recovery_kit_json_file"));
  return { kit, encrypted: encryptedKit(kit), staged: kit.schema === LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA };
}

/** What the page says about a file that is no kit. */
export const unreadKitMessage = (error) => [RECOVERY_KIT_SIZE_MESSAGE, LATER_RECOVERY_KIT_MESSAGE].includes(error?.message) ? error.message
  : say("home.choose_a_valid_full_recovery_kit_json_file");

/** Whether the kit names a signed Profile. With a password only Home can look. */
export function kitHasProfile(kit) {
  if (encryptedKit(kit)) return true;
  if (kit?.schema === LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA) return kit.has_profile;
  const profile = kit?.people_identity?.profile_authority_bundle;
  return Boolean(profile) && typeof profile === "object" && !Array.isArray(profile);
}

// The picker is cleared then, so the page names the accepted file.
export function recoverySelectedMessage(name, encrypted, staged) {
  return (staged ? `${say("home.local_archive_reference_selected")} ` : `${say("home.kit_selected_value", { value: name ? `: ${name}` : "" })} `) + (encrypted
    ? say("home.enter_its_password_then_continue_with_your") : say("home.continue_with_your_passkey_to_recover_this"));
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
  if (!subtle) throw new Error(say.english("home.this_browser_cannot_verify_the_recovery_kit"));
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

const RECOVERY_NEEDS_ADMIN = say("home.only_an_admin_of_this_home_can_bring_another");

// Why Home did not take the kit, in its own words where it has some for a person.
// The password is named when it is the cause, or when Home gave no reason and the
// kit has one. A reason of Home that is not for a person is still another reason.
export function recoveryRefusedMessage(error, withPassword) {
  const said = readText(error?.detail);
  let refusal = null;
  try { refusal = JSON.parse(said); } catch (_) { /* Most refusals are plain text. */ }
  if (refusal?.code === "declared_plaintext_objects") {
    const count = Number(refusal.plaintext_object_count) || 1;
    return say("home.recovery_did_not_start_count_file_s_in_this", { count });
  }
  if (/admin passkey required for full recovery bundle/.test(said)) return RECOVERY_NEEDS_ADMIN;
  const reason = !refusal && said.length <= 400 && !/[<>{}]|\b(DID|[Cc]arrier|[Ii]nternet|[Nn]etwork)\b/.test(said)
    ? said.replace(/\.$/, "") : "";
  if (/invalid full recovery bundle password/.test(said) || (withPassword && (!said || said.startsWith("<")))) {
    return say("home.recovery_could_not_finish_choose_your_kit");
  }
  return (reason ? say("home.recovery_could_not_finish_home_says_reason", { reason }) : say("home.recovery_could_not_finish_your_kit_is"));
}

// What a full-import response still lacks, as one plain next step, or "" when
// it completed: first everything that is back, then everything that is not. Only the
// Home's own recovery record missing is not a failed recovery. `ownProfile` is for a
// kit without a Profile on the owner's own Home: what is there was not recovered.
export function recoveryImportIncompleteMessage(response, ownProfile = false) {
  const people = response?.people_identity_restore;
  if (people?.status === "absent" && !ownProfile) {
    return say("home.your_account_was_recovered_this_kit_has_no");
  }
  const [, refused] = /^the (Profile|contacts) in this Recovery Kit cannot be used/.exec(readText(people?.reason)) || [];
  const known = response?.schema === "elastos.full-recovery-bundle.import.response/v2";
  const profile = known && (people?.status === "restored" || refused === "contacts");
  const wallet = known && response.wallet_restore?.status === "complete";
  const closed = !wallet && response?.wallet_restore?.reason_code === "wallet_locked";
  const back = profile && wallet ? say("home.account_profile_and_wallet_were") : profile ? say("home.account_and_profile_were")
    : wallet ? say("home.account_and_wallet_were") : say("home.account_was");
  const missing = [
    refused ? say("home.home_cannot_use_the_refused_in_this_kit", { refused: say.again(refused) }) : !profile && !ownProfile && say("home.your_profile_or_contacts_are_not_back_yet"),
    !wallet && (closed ? say("home.wallet_is_closed_so_home_could_not_bring_back") : say("home.wallet_is_not_finished_yet")),
  ].filter(Boolean).join(`${say("home.and")} `);
  if (!missing) {
    return response.runtime_audit?.status === "complete" ? ""
      : (readText(response.left_in_kit) ? say("home.your_back_recovered_this_homes_recovery", { back }) : say("home.your_back_recovered_only_this_homes_recovery", { back }));
  }
  // The same kit again brings no part that Home cannot use, and nothing into a closed Wallet.
  const next = closed ? say("home.keep_this_kit_reload_this_page_and_sign_in")
    : !wallet || !refused ? say("home.choose_the_same_kit_again_to_finish")
      : refused === say.english("home.profile") ? say("home.reload_this_page_and_sign_in_system_then")
        : say("home.keep_this_kit_reload_this_page_and_sign_in_2");
  return say("home.your_back_recovered_but_missing_next", { back, missing, next });
}

// What this Home already had, so the kit did not replace it, and what this version
// could not take from the kit, or "".
export function recoveryKeptMessage(response) {
  const people = response?.people_identity_restore;
  const kept = [people?.profile_kept && say("home.profile"), people?.contact_store_kept && say("system.contacts_of_a_kit")].filter(Boolean);
  return [
    kept.length ? say("home.recovery_finished_home_kept_the_kept_already", { kept: kept.reduce((first, second) => say("home.first_and_second", { first, second })) }) : "",
    readText(response?.left_in_kit),
  ].filter(Boolean).join(" ");
}

// Whatever stops Home after the import, the person also reads what stayed in the kit.
export function withWhatStayed(response, error, whenToTryAgain) {
  const left = readText(response?.left_in_kit);
  if (!left) return error;
  const said = error?.status === 429 ? whenToTryAgain(say("home.recover_an_account"), error) : error;
  return new Error(`${said?.message || said} ${left}`);
}

// What to do when the kit is in and Home does not name the person yet, or "".
export function recoveryUnconfirmedMessage(summary, response, ownProfile) {
  if (summary?.authority?.signed_in === true
    && (ownProfile || readText(response.people_identity_restore?.profile_did))
    && summary?.identity?.profile_readiness?.status === "ready"
    && readText(summary?.identity?.profile?.display_name)) return "";
  return ownProfile
    ? say("home.your_new_passkey_opens_this_home_home_could")
    : say("home.recovery_finished_but_home_could_not_confirm");
}
