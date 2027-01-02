import "./words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";
// Notes: docs/CREATOR_PAGE.md, "The whole page".

// Notes: docs/CREATOR_PAGE.md, "PENDING_POLL_INTERVAL_MS".
const PENDING_POLL_INTERVAL_MS = 3000;
const PENDING_PERSON_BUDGET_MS = 5 * 60 * 1000;
const PENDING_CHAIN_BUDGET_MS = 2 * 60 * 1000;
const PENDING_FINALITY_BUDGET_MS = 30 * 60 * 1000;

const CHUNKED_UPLOAD_THRESHOLD_BYTES = 512 * 1024;
const CHUNKED_UPLOAD_BYTES = 512 * 1024;
const CHUNKED_UPLOAD_TRANSPORT = "http-chunk-session";
// This Home's public metadata sharing status (read-only; consent and Stop
// live in Inbox).
const PUBLIC_IPFS_API = "/api/apps/creator/public-ipfs";
const CREATOR_RECOVERY_API = "/api/apps/creator/recovery";
const DEFAULT_POOL_CONNECT_API = "/api/protected-content/default-pool/connect";
const DEFAULT_POOL_CONNECT_OPERATION = "protected_content.default_pool.connect";
const DEFAULT_POOL_CONNECT_SCHEMA = "elastos.protected-content.default-pool.connect/v1";

const MAX_UINT256 = (1n << 256n) - 1n;
const POSITIVE_DECIMAL_INTEGER_RE = /^[0-9]+$/;
const CONTROL_CHAR_RE = /[\x00-\x1f\x7f]/;

// Media types for the endings that a browser often does not know. The names are
// those of the public list: https://www.iana.org/assignments/media-types/
const MEDIA_TYPE_OF = new Map(Object.entries({
  "text/plain": "txt",
  "text/markdown": "md",
  "image/svg+xml": "svg",
  "application/json": "json",
  "application/pdf": "pdf",
  "application/epub+zip": "epub",
  "application/vnd.comicbook+zip": "cbz",
  "model/gltf+json": "gltf",
  "model/gltf-binary": "glb",
  "model/obj": "obj",
  "model/stl": "stl",
}).map(([type, ending]) => [ending, type]));

// Notes: docs/CREATOR_PAGE.md, "RUNTIME_PROTECTABLE_EXTENSIONS".
const OBJECT_EXTENSIONS = ["md", "txt", "html", "json", "png", "jpg", "jpeg", "gif", "pdf", "tar", "zip"];
const MEDIA_EXTENSIONS = new Set([
  "mp4", "m4v", "mov", "3gp", "3g2", "mkv", "mk3d", "webm", "ogv", "asf", "avi",
  "flv", "f4v", "mpg", "mpeg", "vob", "ts", "m2t", "m2ts", "mts", "wmv",
  "mp3", "mp2", "m2a", "mpa", "m4a", "m4b", "aac", "wav", "flac", "ogg", "oga",
  "opus", "mka", "wma",
]);
export const RUNTIME_PROTECTABLE_EXTENSIONS = new Set([...OBJECT_EXTENSIONS, ...MEDIA_EXTENSIONS]);

// Of those, the ones that no app shows to a buyer: Elacity Reader has no view
// for them and Elacity Player does not play them. creator.test.mjs asks Reader.
const EXTENSIONS_NOBODY_CAN_OPEN = new Set(["html", "tar", "zip"]);
const NOBODY_CAN_OPEN_MESSAGE =
  say("creator.nobody_could_open_this_file_after_buying_it");

// The largest cover Home takes (RUNTIME_CUSTODY_THUMBNAIL_MAX_BYTES in library.rs).
const COVER_MAX_BYTES = 2 * 1024 * 1024;

const UNSUPPORTED_TYPE_MESSAGE =
  say("creator.this_file_type_cannot_be_protected_yet_use_an");

// The real default primary-sale split applied when an asset is listed: the
// creator receives 950 of 1000 royalty units and the protocol owner 50. The
// rows show both so the running total means something; only the creator's own
// rows are ever sent, and only when they name real addresses.
const DEFAULT_CREATOR_ROYALTY_PERCENT = 95;
const DEFAULT_PROTOCOL_ROYALTY_PERCENT = 5;
const ROYALTY_TOTAL_TARGET_PERCENT = 100;

// The creator's whole share in ERC-1155 ROYALTY_SHARE units: 950 of the 1000
// that exist per asset, the protocol's 50 being minted by the contracts. One
// unit is 0.1% of the sale.
const CREATOR_ROYALTY_UNITS = 950;
const EVM_ADDRESS_RE = /^0x[0-9a-f]{40}$/;

// Decimal places for the currencies this page can name on its own, used by the
// symbol-taking scaler and its tests. The form does not choose from this: the
// host offers the tokens a mint may settle in, each stating its own decimals,
// and those are what a price is scaled by.
const CURRENCY_DECIMALS = {
  ELA: 18,
  ETH: 18,
  USDC: 6,
};

// Notes: docs/CREATOR_PAGE.md, "NATIVE_PRICE_DECIMALS".
const NATIVE_PRICE_DECIMALS = 18;


// The channel option that reveals a typed address. A directory can only offer
// what it knows, and the chain is what decides: a creator who knows a channel
// the list has not surfaced should not be stopped by the list.
const MANUAL_CHANNEL_VALUE = "__manual__";

export const RECOVERY_BUNDLE_NUDGE_STORAGE_KEY = "elastos.creator.recovery-bundle-nudge.dismissed/v1";
export const RECOVERY_COVERAGE_NUDGE_STORAGE_KEY = "elastos.creator.recovery-coverage-nudge.dismissed/v1";

export function creatorRecoveryCoverageNotice(coverage) {
  if (!coverage || typeof coverage !== "object") {
    return null;
  }
  const status = String(coverage.status || "").trim();
  const missingCount = Number(coverage.missing_count) || 0;
  const finalizedCount = Number(coverage.finalized_count) || 0;
  const unavailableCount = Number(coverage.unavailable_count) || 0;
  if (status === "outdated") {
    const items = say("creator.missing_count_minted_items", { missingCount });
    return {
      fingerprint: `outdated:${missingCount}:${finalizedCount}:${unavailableCount}`,
      eyebrow: say("creator.update_recovery_kit"),
      text: say("creator.recovery_records_for_items_are_missing_from", { items }),
    };
  }
  if (status === "unknown" && finalizedCount > 0) {
    return {
      fingerprint: `unknown:${missingCount}:${finalizedCount}:${unavailableCount}`,
      eyebrow: say("creator.update_recovery_kit"),
      text: say("creator.home_cannot_verify_which_creator_recovery"),
    };
  }
  if (status === "unavailable") {
    const text = unavailableCount > 0
      ? say("creator.recovery_records_for_unavailable_count_minted", { unavailableCount })
      : say("creator.home_could_not_check_creator_recovery_kit");
    return {
      fingerprint: `unavailable:${missingCount}:${finalizedCount}:${unavailableCount}`,
      eyebrow: say("creator.recovery_kit_check"),
      text,
    };
  }
  return null;
}

const MINT_ID_HEX_RE = /^[0-9a-f]{64}$/;
const LOCALHOST_LIBRARY_URI_PREFIX = "localhost://";
const LOCALHOST_LIBRARY_URI_MAX_LEN = 512;
const LOCALHOST_HANDOFF_CONTROL_CHARS = /[\x00-\x1F\x7F-\u009F]/;
const LISTING_URI_RE = /^(?:elastos|ipfs):\/\//i;

/** Total Library handoff URI length including the `localhost://` prefix (max 512). */
export function creatorHandoffUriWithinBounds(uri) {
  if (typeof uri !== "string" || uri.length > LOCALHOST_LIBRARY_URI_MAX_LEN) {
    return false;
  }
  if (uri.length <= LOCALHOST_LIBRARY_URI_PREFIX.length) {
    return false;
  }
  if (!uri.startsWith(LOCALHOST_LIBRARY_URI_PREFIX)) {
    return false;
  }
  if (LOCALHOST_HANDOFF_CONTROL_CHARS.test(uri)) {
    return false;
  }
  const path = uri.slice(LOCALHOST_LIBRARY_URI_PREFIX.length);
  if (!path || path.startsWith("/") || /(?:^|\/)\.\.(?:\/|$)/.test(path)) {
    return false;
  }
  return true;
}

/** Merge unfinished-protection answers from multiple Library folders. */
export function mergeUnfinishedProtectionAnswers(answers) {
  const seen = new Set();
  const unfinished = [];
  for (const answer of answers || []) {
    const entries = answer && Array.isArray(answer.unfinished) ? answer.unfinished : [];
    for (const entry of entries) {
      const uri = typeof entry?.uri === "string" ? entry.uri : "";
      if (!uri || seen.has(uri)) continue;
      seen.add(uri);
      unfinished.push(entry);
    }
  }
  return { unfinished };
}

const UNFINISHED_FOLDER_MAX_DEPTH = 3;
const UNFINISHED_FOLDER_MAX_DIRS = 32;

function libraryListObjectIsDirectory(object) {
  return object && object.kind === "directory";
}

/** Discover Library folder URIs for unfinished-protection scans (bounded BFS). */
export async function collectUnfinishedProtectionFolderUris(roots, listFolder) {
  const folders = new Set();
  const queue = [];
  let listedDirs = 0;

  for (const root of roots || []) {
    const uri = typeof root === "string" ? root : root?.uri;
    if (!uri) continue;
    const trimmed = String(uri).replace(/\/+$/, "");
    folders.add(trimmed);
    folders.add(`${trimmed}/Creator`);
    queue.push({ uri: trimmed, depth: 0 });
  }

  while (queue.length > 0 && listedDirs < UNFINISHED_FOLDER_MAX_DIRS) {
    const { uri, depth } = queue.shift();
    if (depth >= UNFINISHED_FOLDER_MAX_DEPTH) continue;
    listedDirs += 1;
    let data;
    try {
      data = await listFolder(uri);
    } catch {
      continue;
    }
    const objects = Array.isArray(data?.objects) ? data.objects : [];
    for (const object of objects) {
      if (!libraryListObjectIsDirectory(object) || !object.uri) continue;
      const child = String(object.uri).replace(/\/+$/, "");
      if (folders.has(child)) continue;
      folders.add(child);
      queue.push({ uri: child, depth: depth + 1 });
    }
  }
  return [...folders];
}

export const LIBRARY_HANDOFF_BUSY_MESSAGE =
  say("creator.finish_the_current_publish_before_opening");

export function libraryHandoffApplyPlan({ submitting, listed }) {
  if (submitting) {
    return { action: "refuse", message: LIBRARY_HANDOFF_BUSY_MESSAGE };
  }
  if (listed) {
    return { action: "reset" };
  }
  return { action: "apply" };
}

/** Copy text inside the sandboxed frame via hidden-field selection. */
export async function copyTextToClipboard(text, doc = document) {
  const value = String(text ?? "");
  if (!value) return false;
  try {
    const area = doc.createElement("textarea");
    area.value = value;
    area.setAttribute("readonly", "");
    area.style.position = "fixed";
    area.style.left = "-9999px";
    doc.body.append(area);
    area.select();
    const ok = doc.execCommand("copy");
    area.remove();
    return ok;
  } catch {
    return false;
  }
}

/** Use the server's typed failure to name the step that needs attention. */
export function creatorPublicErrorMessage(message, error) {
  if (error?.handoffRecovery) {
    return say("creator.your_mint_settled_ask_the_custody_pool", { handoffRecovery: error.handoffRecovery });
  }
  switch (error?.poolNodeRefused?.code) {
    case "provisioning_refused":
      return say("creator.a_custody_home_in_this_hosting_pool_declined");
    case "storage_full":
      return say("creator.a_custody_home_in_this_hosting_pool_has_run");
    case "storage_max_unset":
      return say("creator.a_custody_home_in_this_hosting_pool_needs_a");
  }
  if (error?.walletDefault) {
    return say("creator.open_wallet_and_check_the_default_account_for");
  }
  if (error?.walletDrift) {
    return say("creator.this_file_was_started_with_a_different");
  }
  const text = String(message || "").trim();
  if (!text || /\beip155:\d+/i.test(text) || /\bruntime custody\b/i.test(text)) {
    return say("creator.this_home_could_not_protect_the_file");
  }
  return text;
}

// ---------------------------------------------------------------------------
// Pure helpers — exported and covered by creator.test.mjs with `node --test`.
// ---------------------------------------------------------------------------

/**
 * Build the Library object URI a chosen file uploads to. Rejects file names
 * that could escape the Creator folder: this is a security boundary, not a
 * display nicety.
 */
export function targetUriFor(rootUri, fileName) {
  const name = String(fileName ?? "");
  if (!name || name === "." || name === "..") {
    throw new Error(say.english("creator.choose_a_file_with_a_name"));
  }
  if (name.includes("/") || name.includes("..")) {
    throw new Error(say.english("creator.file_name_must_not_contain_a_path_separator"));
  }
  if (CONTROL_CHAR_RE.test(name)) {
    throw new Error(say.english("creator.file_name_must_not_contain_control_characters"));
  }
  const root = String(rootUri || "").replace(/\/+$/, "");
  return `${root}/Creator/${name}`;
}

/**
 * "media" for video/audio (plays in Elacity Player once protected); "object"
 * for everything else (opens in Elacity Reader once protected).
 */
export function classifyProtection(mime) {
  const value = String(mime || "");
  if (value.startsWith("video/") || value.startsWith("audio/")) {
    return "media";
  }
  return "object";
}

/** Read localStorage safely in sandboxed Home iframes where the getter throws SecurityError. */
export function safeLocalStorage(win = globalThis) {
  try {
    return win?.localStorage ?? null;
  } catch {
    return null;
  }
}

/** Whether the Recovery Kit nudge (or outdated coverage warning) should show. */
export function recoveryBundleNudgeVisible(
  storage,
  { listed = false, recoveryConfigured = false, creatorKitCoverage = null } = {},
) {
  const coverageNotice = creatorRecoveryCoverageNotice(creatorKitCoverage);
  if (coverageNotice) {
    try {
      return storage?.getItem(RECOVERY_COVERAGE_NUDGE_STORAGE_KEY) !== coverageNotice.fingerprint;
    } catch {
      return true;
    }
  }
  if (listed || recoveryConfigured) {
    return false;
  }
  try {
    return storage?.getItem(RECOVERY_BUNDLE_NUDGE_STORAGE_KEY) !== "1";
  } catch {
    return true;
  }
}

export function dismissRecoveryBundleNudge(storage, creatorKitCoverage = null) {
  try {
    const coverageNotice = creatorRecoveryCoverageNotice(creatorKitCoverage);
    if (coverageNotice) {
      storage?.setItem(RECOVERY_COVERAGE_NUDGE_STORAGE_KEY, coverageNotice.fingerprint);
      return;
    }
    storage?.setItem(RECOVERY_BUNDLE_NUDGE_STORAGE_KEY, "1");
  } catch {
    // localStorage may be unavailable in some frames.
  }
}

/** Parse a Library → Creator launch handoff from URL search params. */
export function libraryHandoffFromSearchParams(params) {
  const source = params && typeof params.get === "function" ? params : null;
  if (!source) {
    return null;
  }
  const uri = String(source.get("library_uri") || source.get("objectUri") || "").trim();
  if (!creatorHandoffUriWithinBounds(uri)) {
    return null;
  }
  const nameRaw = String(source.get("library_name") || "").trim() || uri.split("/").pop() || say("creator.file");
  if (nameRaw.length > 256) {
    return null;
  }
  const revision = String(source.get("library_revision") || "").trim();
  if (!revision || revision.length > 128) {
    return null;
  }
  return { uri, name: nameRaw, revision };
}

/** Plain message when a Library handoff revision no longer matches the object. */
export function libraryHandoffRevisionRefusal(handoffRevision, currentRevision) {
  const expected = String(handoffRevision || "").trim();
  const actual = String(currentRevision || "").trim();
  if (!expected) {
    return say("creator.this_library_handoff_has_no_revision_open_the");
  }
  if (expected === actual) {
    return "";
  }
  return say("creator.this_library_file_changed_after_you_opened_it");
}

/** Stat revision to publish, or throws when the handoff revision drifted. */
export function statRevisionForLibraryHandoff(handoffRevision, statRevision) {
  const refusal = libraryHandoffRevisionRefusal(handoffRevision, statRevision);
  if (refusal) {
    throw new Error(refusal);
  }
  return statRevision;
}

/** Revision passed to publish: enforce Library handoff binding only when that flow is active. */
export function revisionForPublish(libraryHandoffActive, handoffRevision, statRevision) {
  if (libraryHandoffActive) {
    return statRevisionForLibraryHandoff(handoffRevision, statRevision);
  }
  return statRevision;
}

/** Shareable listing link once a mint is sealed (prefers published listing_uri). */
export function listingShareLink(contentSecurity, published) {
  const direct = String(published?.listing_uri || published?.published?.listing_uri || "").trim();
  if (LISTING_URI_RE.test(direct)) {
    return direct;
  }
  const mintId = String(contentSecurity?.mint_id || published?.content_security?.mint_id || "").trim().toLowerCase();
  if (MINT_ID_HEX_RE.test(mintId)) {
    return `elastos://${mintId}`;
  }
  return "";
}

/** Submit control while finality is still pending (wallet or chain wait included). */
export function protectSubmitDisabled({
  submitting = false,
  finalityPending = false,
  listed = false,
  sourceReady = false,
  termsValid = true,
  resellerValid = true,
  royaltiesValid = true,
  poolReady = true,
  fileRefusal = false,
} = {}) {
  return Boolean(
    submitting ||
    finalityPending ||
    listed ||
    fileRefusal ||
    !sourceReady ||
    !termsValid ||
    !resellerValid ||
    !royaltiesValid ||
    !poolReady,
  );
}

export function defaultPoolConnectIntent() {
  return { schema: DEFAULT_POOL_CONNECT_SCHEMA };
}

/** The number of copies in the form that the chain takes. */
export function decimalIntegerToHexQuantity(value) {
  const text = String(value ?? "").trim();
  if (!POSITIVE_DECIMAL_INTEGER_RE.test(text)) {
    throw new Error(say.english("creator.enter_a_positive_whole_number"));
  }
  const parsed = BigInt(text);
  if (parsed <= 0n || parsed > MAX_UINT256) {
    throw new Error(say.english("creator.enter_a_whole_number_from_1_to_2_256_1"));
  }
  return `0x${parsed.toString(16)}`;
}

// Notes: docs/CREATOR_PAGE.md, "settledFrom".
export function settledFrom(contentSecurity) {
  if (!contentSecurity || contentSecurity.settled_before_this_request !== true) {
    return null;
  }
  return {
    before: true,
    at: contentSecurity.settled_at,
    transactionHash: contentSecurity.transaction_hash || "",
    sellerAddress: contentSecurity.settled_seller_address || "",
  };
}

/** Describes how a file of this size will upload, for the status copy. */
export function uploadPlan(size) {
  const bytes = Number(size) || 0;
  if (bytes <= CHUNKED_UPLOAD_THRESHOLD_BYTES) {
    return { mode: "single" };
  }
  return { mode: "chunked" };
}

/** Renders a byte count as a short human-readable size, e.g. "512.0 KB". */
export function humanSize(bytes) {
  const value = Number(bytes) || 0;
  if (value < 1024) {
    return `${value} B`;
  }
  if (value < 1024 * 1024) {
    return say("creator.value_kb", { value: (value / 1024).toFixed(1) });
  }
  return say("creator.value_mb", { value: (value / (1024 * 1024)).toFixed(1) });
}

const endingOf = (file) => /\.([^.]*)$/.exec(file?.name || "")?.[1].toLowerCase();

/** The media type of a chosen file: by its ending, or else what the browser says. */
export function mediaTypeOfFile(file) {
  return MEDIA_TYPE_OF.get(endingOf(file)) || file?.type || "application/octet-stream";
}

/** "media" for what Player plays, else "object". Home goes by the name alone, and a browser often does not know the type. */
export function protectionOfFile(file) {
  const ending = endingOf(file);
  if (RUNTIME_PROTECTABLE_EXTENSIONS.has(ending)) return MEDIA_EXTENSIONS.has(ending) ? "media" : "object";
  return classifyProtection(mediaTypeOfFile(file));
}

/**
 * The refusal to show when Runtime cannot protect a file with this name, or ""
 * when it can. Decided at pick time so an unsupported file never reaches the
 * upload or the mint. Mirrors `mime_for_name`, two-part suffix included.
 */
export function fileTypeRefusal(fileName) {
  const lower = String(fileName || "").toLowerCase();
  if (lower.endsWith(".tar.gz") || lower.endsWith(".tgz")) {
    return NOBODY_CAN_OPEN_MESSAGE;
  }
  const dot = lower.lastIndexOf(".");
  const ext = dot >= 0 ? lower.slice(dot + 1) : "";
  if (EXTENSIONS_NOBODY_CAN_OPEN.has(ext)) return NOBODY_CAN_OPEN_MESSAGE;
  return RUNTIME_PROTECTABLE_EXTENSIONS.has(ext) ? "" : UNSUPPORTED_TYPE_MESSAGE;
}

// What the reseller gets of a resale, in tenths of a percent, as the contract
// reads it: 90 in the field is 900 there, and nothing is rounded. The rest goes
// to the royalty holders of the item, as its contract shares it. The contract
// takes no more than 950 (docs/CREATOR_PAGE.md says how it was asked).
// An empty field means the default, and the sentence beside it names what goes.
const RESELLER_CUT_DEFAULT = 900;
const RESELLER_CUT_MAX = 950;

export function resellerCutFits(cut) {
  return Number.isInteger(cut) && cut >= 0 && cut <= RESELLER_CUT_MAX;
}

// What stands in the field, exactly or not at all: nobody gets a rounded share.
export function resellerCutOf(text) {
  if (text === "") return RESELLER_CUT_DEFAULT;
  return /^\d+(\.\d)?$/.test(text) ? Math.round(Number(text) * 10) : NaN;
}

// An earlier version took up to 100%, and such a mint can only fail. Whoever can
// starts over; else Resume still finds out what became of it.
const shareIsTooLarge = (entry) => entry.resume === "recorded_terms"
  && entry.terms?.access_method === "buy_and_resell" && Number(entry.terms.reseller_cut) > RESELLER_CUT_MAX;

export function resaleSharesText(cut) {
  if (!resellerCutFits(cut)) return say("creator.enter_a_share_from_0_to_95_with_one_decimal");
  const locale = elastosWords.locale() || elastosWords.language();
  return say("creator.of_each_resale_reseller_goes_to_the_person_who", { reseller: (cut / 10).toLocaleString(locale) });
}

// Notes: docs/CREATOR_PAGE.md, "summarizeRoyaltyRows".
export function summarizeRoyaltyRows(rows) {
  const sum = (rows || []).reduce((total, row) => total + (Number(row?.royalty) || 0), 0);
  const ok = Math.abs(sum - ROYALTY_TOTAL_TARGET_PERCENT) < 0.01;
  const overLimit = sum > ROYALTY_TOTAL_TARGET_PERCENT + 0.01;
  return { sum, target: ROYALTY_TOTAL_TARGET_PERCENT, ok, overLimit };
}

export function royaltySplitValidation(rows) {
  const entries = Array.isArray(rows) ? rows : [];
  const creatorRows = entries.filter((row) => row?.protocol !== true);
  const protocolRows = entries.filter((row) => row?.protocol === true);
  const untouched =
    creatorRows.length === 1 &&
    creatorRows[0]?.address === say("creator.you") &&
    Number(creatorRows[0]?.royalty) === DEFAULT_CREATOR_ROYALTY_PERCENT &&
    protocolRows.length === 1 &&
    protocolRows[0]?.address === "Elacity" &&
    Number(protocolRows[0]?.royalty) === DEFAULT_PROTOCOL_ROYALTY_PERCENT;
  if (untouched) {
    return { ok: true, royalties: null, message: "" };
  }
  if (!creatorRows.length) {
    return { ok: false, royalties: null, message: say("creator.add_at_least_one_royalty_payee") };
  }
  const royalties = [];
  for (let index = 0; index < creatorRows.length; index += 1) {
    const row = creatorRows[index] || {};
    const address = String(row.address || "").trim().toLowerCase();
    const percentText = String(row.royalty ?? "").trim();
    const percent = Number(percentText);
    if (!EVM_ADDRESS_RE.test(address)) {
      return {
        ok: false,
        royalties: null,
        message: say("creator.payee_index_needs_a_valid_0x_address", { index: index + 1 }),
      };
    }
    const units = percent * 10;
    if (!percentText || !Number.isInteger(units) || units <= 0) {
      return {
        ok: false,
        royalties: null,
        message: say("creator.payee_index_needs_a_percentage_in_0_1_steps", { index: index + 1 }),
      };
    }
    royalties.push({ address, units });
  }
  const total = royalties.reduce((sum, row) => sum + row.units, 0);
  if (total !== CREATOR_ROYALTY_UNITS) {
    return {
      ok: false,
      royalties: null,
      message: say("creator.creator_and_collaborator_split_is_total_of", { total, creator_royalty_units: CREATOR_ROYALTY_UNITS }),
    };
  }
  return { ok: true, royalties, message: "" };
}

// Notes: docs/CREATOR_PAGE.md, "scalePriceToBaseUnits".
export function scalePriceToBaseUnits(amount, currency) {
  const decimals = CURRENCY_DECIMALS[currency];
  if (decimals === undefined) {
    throw new Error(say.english("creator.unknown_currency_currency", { currency }));
  }
  return scaleAmountToBaseUnits(amount, decimals, currency);
}

/**
 * The same scaling, told the decimals rather than asked to look them up.
 *
 * The host states each offered token's decimals, because that is what gives a
 * price its meaning and what the mint is checked against. Taking the number
 * directly means a token this page has never heard of still prices correctly,
 * where a symbol lookup would refuse it or -- worse -- fall back to a
 * different scale.
 */
export function scaleAmountToBaseUnits(amount, decimals, label = say("creator.this_token")) {
  if (!Number.isInteger(decimals) || decimals < 0 || decimals > 36) {
    throw new Error(say.english("creator.unknown_price_scale"));
  }
  const currency = label;
  const text = String(amount ?? "").trim();
  if (!/^[0-9]+(\.[0-9]+)?$/.test(text)) {
    throw new Error(say.english("creator.enter_a_positive_amount_e_g_0_001"));
  }
  const [wholePart, fractionalPart = ""] = text.split(".");
  if (fractionalPart.length > decimals) {
    throw new Error(say.english("creator.currency_supports_at_most_decimals_decimal", { decimals, currency }));
  }
  const combinedDigits = `${wholePart}${fractionalPart.padEnd(decimals, "0")}`;
  const scaled = combinedDigits.replace(/^0+/, "") || "0";
  if (scaled === "0") {
    throw new Error(say.english("creator.enter_an_amount_greater_than_zero"));
  }
  return scaled;
}

export function resolveOfferedPayToken(payTokens, displayedSymbol) {
  const list = Array.isArray(payTokens) ? payTokens : [];
  const selected = String(displayedSymbol || "");
  if (!selected) return null;
  return list.find((token) => token && token.symbol === selected) || null;
}

export function nextCurrencyAfterReset(payTokens, currentSymbol) {
  const list = Array.isArray(payTokens) ? payTokens : [];
  const existing = resolveOfferedPayToken(list, currentSymbol);
  if (existing) return existing.symbol;
  return list[0]?.symbol || "";
}

export function displayedCurrencyMatchesTerms(payTokens, displayedSymbol, terms) {
  const token = resolveOfferedPayToken(payTokens, displayedSymbol);
  if (!token || !terms) return false;
  return String(terms.payToken || "").toLowerCase() === String(token.address || "").toLowerCase();
}

// Notes: docs/CREATOR_PAGE.md, "buildPublishBody".
export function buildPublishBody({
  uri,
  ifRevision,
  copies,
  price,
  channel,
  payToken,
  listing,
  newAttempt,
  poolDid,
}) {
  const protection = {
    mode: "runtime_custody",
    copies,
    // The amount a buyer pays for one copy, as the creator typed it. The host
    // scales it into the pay token's base units, because that is where the
    // token's decimals are known -- a page that scaled it first could only
    // declare which decimals it had used, and a wrong declaration priced a
    // sale a million-fold under.
    price,
    // The chain terms of the mint, beside copies and price rather than inside
    // the optional listing: a mint with no marketplace listing still has to
    // settle somewhere, in something.
    channel,
  };
  // Omitted when the creator did not choose one, which means the mint source's
  // own first offered token.
  if (payToken) {
    protection.pay_token = payToken;
  }
  // Omitted rather than sent empty: absent means "no Elacity listing folder",
  // which is a different thing from a listing whose every field is blank.
  if (listing) {
    protection.listing = listing;
  }
  // A new mint of this file, as opposed to a retry or a poll of the one in
  // flight: the host sets any unfinished attempt at it aside first, so an
  // earlier attempt never stands in the way. Sent only on a fresh protect.
  if (newAttempt) {
    protection.new_attempt = true;
  }
  // Plan B POOL-MINT: the chosen custody pool. Omitted takes this Home's
  // own pool, else the only pool it uses.
  if (poolDid) {
    protection.pool_did = poolDid;
  }
  return {
    uri,
    if_revision: ifRevision,
    protection,
  };
}

/**
 * The publish request that resumes the mint already recorded for `uri`.
 *
 * It carries no terms on purpose: a resume continues what was agreed, at the
 * terms the server recorded, and the person types nothing. The server refuses
 * a resume that names any.
 */
export function buildResumeBody({ uri, ifRevision }) {
  return {
    uri,
    if_revision: ifRevision,
    protection: { mode: "runtime_custody_resume" },
  };
}

// Notes: docs/CREATOR_PAGE.md, "stagesFromProgress".
export function stagesFromProgress(progress) {
  const stages = progress && Array.isArray(progress.stages) ? progress.stages : [];
  const byServerId = {
    escrow: "encrypt",
    publish: "publish",
    public_metadata: "public_metadata",
    listing: "assemble",
  };
  // The server's vocabulary is pending/active/done/failed; this page's is the
  // CSS class on the row. They are mapped rather than shared so that a state
  // this page cannot draw is dropped instead of being written into `className`,
  // where it would silently render as nothing at all.
  const byServerState = {
    pending: "pending",
    active: "active",
    done: "done",
    failed: "err",
  };
  const mapped = [];
  for (const stage of stages) {
    const name = byServerId[stage && stage.id];
    const state = byServerState[String((stage && stage.state) || "")];
    if (!name || !state) continue;
    mapped.push({ name, state });
  }
  return mapped;
}

// Notes: docs/CREATOR_PAGE.md, "creatorMintFrom".
export function creatorMintFrom(envelope) {
  const blocked = envelope && envelope.creator_mint;
  if (!blocked || typeof blocked !== "object") {
    return null;
  }
  return {
    state: String(blocked.state || ""),
    mintId: String(blocked.mint_id || ""),
    recordedCopies: String(blocked.recorded_copies || ""),
    recordedPrice: String(blocked.recorded_price || ""),
    canStartOver: blocked.can_start_over === true,
    canResume: blocked.can_resume === true,
    // How far the recorded attempt got, and which of its terms this attempt
    // would have changed -- so the refusal can say which, not only that.
    stage: String(blocked.stage || ""),
    differingTerms: Array.isArray(blocked.differing_terms)
      ? blocked.differing_terms.filter((term) => typeof term === "string")
      : [],
  };
}

/**
 * Reads the refusal of an earlier attempt that cannot continue as it stands:
 * the file changed, the account or deployment it started under changed, a
 * request it sent has an unknown outcome, or its media preparation failed.
 * Each stays refused, and each is answered by Start over.
 */
export function attemptConflictFrom(envelope) {
  const conflict = envelope && envelope.attempt_conflict;
  if (!conflict || typeof conflict !== "object") {
    return null;
  }
  const read = {
    reason: String(conflict.reason || ""),
    canStartOver: conflict.can_start_over === true,
  };
  // Only where the server says so: an earlier approval that cannot be
  // confirmed closed is finished by Resume.
  if (conflict.can_resume === true) read.canResume = true;
  if (typeof conflict.cause === "string" && conflict.cause) read.cause = conflict.cause;
  if (typeof conflict.connector === "string" && conflict.connector) {
    read.connector = conflict.connector;
  }
  return read;
}

/** Read the share refusal the pool adapter reported to Creator. */
export function poolNodeRefusedFrom(envelope) {
  const refused = envelope?.pool_node_refused;
  if (refused?.code === "provisioning_refused") return { code: refused.code };
  if (refused?.code !== "storage_full" && refused?.code !== "storage_max_unset") return null;
  return { code: refused.code, poolDid: textOf(refused.pool_did), action: textOf(refused.action) };
}

/**
 * What a failed protect may offer. An earlier attempt the server kept --
 * its transaction was sent or mined, or it is listed -- is resumed, never
 * started over. Start over is offered only on a refusal the server says it
 * can set aside. Anything else (the network, the wallet's default account) is
 * not the earlier attempt's doing and offers neither.
 */
export function recoveryActionsFor(error) {
  // The metadata stage raised no approval, so the same publish is asked for
  // again.
  if (error?.publicMetadata?.retry) {
    return ["retry"];
  }
  // STAB-33: nothing was minted; once the pool node's host has room, the same
  // publish goes through.
  if (error?.poolNodeRefused?.action === "host_storage") {
    return ["retry"];
  }
  if (error?.creatorMint) {
    return error.creatorMint.canResume ? ["resume"] : [];
  }
  const conflict = error?.attemptConflict;
  if (conflict) {
    if (["custody_saved", "custody_holder_update_required", "remote_seal_shares_pending"].includes(conflict.reason) && conflict.canResume) return ["retry"];
    const actions = [];
    if (conflict.canResume) actions.push("resume");
    if (conflict.canStartOver) actions.push("start_over");
    return actions;
  }
  return [];
}

export function custodyMintReadinessText(redundancy) {
  if (redundancy?.acknowledged !== 2 || redundancy.total !== 3 ||
      redundancy.state !== "reduced" || redundancy.observed_at !== "mint") return "";
  const atMint = say("creator.2_of_3_custody_homes_confirmed_their_shares");
  switch (redundancy.catch_up) {
    case "delivered": return say("creator.at_mint_the_third_home_confirmed_delivery_of", { atMint });
    case "pending": return say("creator.at_mint_delivery_to_the_third_home_is_pending", { atMint });
    case "recovery_reported": return say("creator.at_mint_one_custody_home_reports_an_expired", { atMint });
    case "recovery_required": return say("creator.at_mint_contact_the_pool_operator_to_recover", { atMint });
    case "unknown": return say("creator.at_mint_the_latest_delivery_status_is", { atMint });
    default: return atMint;
  }
}

// Notes: docs/CREATOR_PAGE.md, "effectPendingFrom".
export function effectPendingFrom(envelope) {
  const pending = envelope && envelope.effect_pending;
  if (!pending || typeof pending !== "object") {
    return null;
  }
  const effectId = pending.fee_replacement?.effect_id;
  return {
    reason: String(pending.reason || ""),
    awaitsPerson: pending.awaits_person === true,
    connectorId: pending.connector_id ? String(pending.connector_id) : "",
    ...(typeof effectId === "string" && /^transaction-effect:sha256:[0-9a-f]{64}$/.test(effectId)
      ? { feeReplacementEffectId: effectId }
      : {}),
    // A confirmed transaction waiting for finality, with the server's
    // estimate (unix seconds) of when the listing completes, when it has one.
    finality: pending.wait === "finality",
    readyAt:
      Number.isSafeInteger(pending.ready_at) && pending.ready_at > 0 ? pending.ready_at : null,
  };
}

export const FEE_REPLACEMENT_GENERIC_COPY =
  say("creator.runtime_could_not_verify_this_replacement");

/** Safe copy for `/api/apps/protected-content/fee-replacement` without upstream text. */
export function feeReplacementStatusCopy(body) {
  if (body?.status === "verified") return "";
  const typed = body?.status;
  if (
    (typed === "awaiting_confirmation" || typed === "rejected_candidate" || typed === "unavailable")
    && typeof body?.message === "string"
    && body.message
  ) {
    return body.message;
  }
  return FEE_REPLACEMENT_GENERIC_COPY;
}

/**
 * What a finality wait says: the transaction is confirmed, the network is
 * finalizing it, and roughly when the listing completes on its own.
 */
export function finalityWaitText(pending, nowMs) {
  const readyAt = pending && pending.readyAt;
  let when = say("creator.usually_about_15_min");
  if (readyAt) {
    const leftMs = readyAt * 1000 - nowMs;
    when =
      leftMs <= 0
        ? say("creator.any_moment_now")
        : leftMs < 60_000
          ? say("creator.under_a_minute_left")
          : say("creator.about_round_min_left", { round: Math.round(leftMs / 60_000) });
  }
  return say("creator.confirmed_on_chain_the_network_is_finalizing", { when });
}

// Notes: docs/CREATOR_PAGE.md, "pendingPhase".
export function pendingPhase(previous, pending, nowMs) {
  const reason = pending?.awaitsPerson ? "person"
    : pending?.reason === "handoff_listing" ? "handoff_listing"
    : pending?.finality ? "finality" : "chain";
  const startedAt = previous && previous.reason === reason ? previous.startedAt : nowMs;
  return { reason, startedAt, waitedMs: Math.max(0, nowMs - startedAt) };
}

/**
 * How long this page will keep asking, for the wait it is actually in.
 */
export function pendingBudgetMs(phase) {
  if (phase && phase.reason === "person") {
    return PENDING_PERSON_BUDGET_MS;
  }
  return phase && phase.reason === "finality" ? PENDING_FINALITY_BUDGET_MS : PENDING_CHAIN_BUDGET_MS;
}

// Notes: docs/CREATOR_PAGE.md, "CHANNEL_BLOCKER_HINTS".
// What a creator does when the host had nobody to ask the channel list about.
// The host answers with a stable reason code, and this page says the one step
// that fixes it: approving the list fixes none of them, so the page offers
// Check again instead of the approval.
const CHANNEL_BLOCKER_HINTS = {
  mint_source_unavailable:
    say("creator.this_homes_base_connection_isnt_ready_restart"),
  no_transaction_default_for_chain_namespace:
    say("creator.create_an_evm_account_in_wallet_or_set_one_as"),
  default_account_not_in_wallet_for_chain_namespace:
    say("creator.your_default_account_is_no_longer_in_wallet"),
  ambiguous_transaction_default:
    say("creator.set_one_evm_account_as_the_default_in_wallet"),
  default_account_signing_unavailable:
    say("creator.your_default_accounts_wallet_isnt_connected"),
  default_account_address_invalid:
    say("creator.your_default_account_cant_be_used_on_base_set"),
};

/**
 * Plan B POOL-MINT: the pools the host offers (this Home's own and the pools
 * it uses), as the picker shows them, each with its DID and label. A row the
 * page cannot read is left out.
 */
export function mintPoolChoices(pools) {
  if (!Array.isArray(pools)) {
    return [];
  }
  return pools
    .filter((pool) => pool && typeof pool.pool_did === "string" && pool.pool_did.startsWith("did:key:"))
    .map((pool) => ({
      poolDid: pool.pool_did,
      label: typeof pool.label === "string" && pool.label ? pool.label : pool.pool_did,
    }));
}

export function poolRowHidden(pools) {
  return !Array.isArray(pools) || pools.length === 0;
}

export function channelBlockerHint(reason) {
  return Object.hasOwn(CHANNEL_BLOCKER_HINTS, reason)
    ? CHANNEL_BLOCKER_HINTS[reason]
    : say("creator.channel_list_unavailable_type_the_address");
}

// The server's names for mint terms, as a creator reads them.
const TERM_NAMES = {
  account: "account",
  copies: "copies",
  price: "price",
  royalties: say("creator.royalty_split"),
  access_method: say("creator.access_method"),
  reseller_cut: say("creator.the_resellers_share_2"),
  channel: "channel",
  pay_token: "currency",
};

// The server's `public_metadata` refusal codes, as a creator reads them.
const PUBLIC_METADATA_FAILURES = {
  disabled: say("creator.public_metadata_sharing_is_off"),
  not_ready: say("creator.your_public_ipfs_node_is_not_ready"),
  export_failed: say("creator.the_metadata_could_not_be_read_from_your_home"),
  invalid_car: say("creator.the_metadata_package_was_not_valid"),
  import_failed: say("creator.your_public_ipfs_node_could_not_store_the"),
  pin_failed: say("creator.your_public_ipfs_node_could_not_keep_the"),
  announce_failed: say("creator.your_public_ipfs_node_could_not_announce_the"),
};

export function failureDetailRows(error) {
  const rows = [];
  const push = (label, value) => {
    const text = value == null ? "" : String(value).trim();
    if (text) rows.push({ label, value: text });
  };

  push(say("creator.reported"), error?.message);
  // The stable message is the same across many causes; the detail is the
  // sentence written for this one. Showing both is only noise when they agree.
  if (error?.detail && String(error.detail) !== String(error?.message || "")) {
    push(say("creator.cause"), error.detail);
  }

  const stages = stagesFromProgress(error?.progress);
  if (stages.length) {
    const naming = {
      encrypt: say("creator.encrypt_and_protect_access"),
      publish: say("creator.store_on_your_home"),
      public_metadata: say("creator.publish_metadata_on_ipfs"),
      assemble: say("creator.assemble_listing"),
    };
    const reading = { pending: say("creator.not_started"), active: say("creator.in_progress"), done: "done", err: "failed" };
    push(
      say("creator.progress"),
      stages
        .map((stage) => {
          const label = Object.hasOwn(naming, stage.name) ? naming[stage.name] : say("creator.publishing_step");
          const status = Object.hasOwn(reading, stage.state) ? reading[stage.state] : say("creator.not_complete");
          return `${label}: ${status}`;
        })
        .join(", "),
    );
  }

  const publicMetadata = error?.publicMetadata;
  if (publicMetadata) {
    const reading = Object.hasOwn(PUBLIC_METADATA_FAILURES, publicMetadata.code)
      ? PUBLIC_METADATA_FAILURES[publicMetadata.code]
      : say("creator.the_metadata_could_not_be_published");
    push(say("creator.public_metadata"), `${reading}. No approval was raised, so you can try again`);
  }

  const poolNodeRefused = error?.poolNodeRefused;
  if (poolNodeRefused?.action === "host_storage") {
    const why =
      poolNodeRefused.code === "storage_full"
        ? say("creator.its_host_storage_is_full")
        : poolNodeRefused.code === "storage_max_unset"
          ? say("creator.its_host_has_no_storage_maximum_set")
          : say("creator.its_storage_needs_attention");
    push(
      say("creator.custody_home"),
      say("creator.a_custody_home_in_this_items_hosting_pool", { why }),
    );
    push(say("creator.hosting_pool"), poolNodeRefused.poolDid);
  }

  const mint = error?.creatorMint;
  if (mint) {
    const states = {
      recorded_only: say("creator.terms_recorded_nothing_sent_to_the_chain"),
      approval_outstanding: say("creator.waiting_for_a_wallet_approval_already_raised"),
      already_minted: say("creator.already_minted_and_listed"),
    };
    push(say("creator.existing_attempt"), Object.hasOwn(states, mint.state) ? states[mint.state] : say("creator.recorded_on_this_home"));
    push(say("creator.its_listing_id"), mint.mintId);
    if (mint.recordedCopies || mint.recordedPrice) {
      push(say("creator.its_recorded_terms"), say("creator.recorded_copies_copies_at_recorded_price", { recordedCopies: mint.recordedCopies, recordedPrice: mint.recordedPrice }));
    }
    if (mint.differingTerms && mint.differingTerms.length) {
      push(
        say("creator.differs_in"),
        mint.differingTerms
          .map((term) => (Object.hasOwn(TERM_NAMES, term) ? TERM_NAMES[term] : "terms"))
          .join(", "),
      );
    }
  }

  const pending = error?.pending;
  if (pending) {
    push(
      say("creator.waiting_for"),
      pending.reason === "handoff_listing"
        ? say("creator.custody_homes_to_retain_the_listing_for")
        : pending.finality
        ? say("creator.the_network_to_finalize_the_confirmed")
        : pending.reason === "chain_settlement"
        ? say("creator.the_network_to_confirm_the_transaction")
        : (pending.connectorId ? say("creator.a_wallet_approval_in_connector_id", { connectorId: pending.connectorId }) : say("creator.a_wallet_approval")),
    );
  }

  if (error?.walletDrift) {
    push(say("creator.wallet"), say("creator.the_mint_is_bound_to_an_account_your_wallet"));
  }
  if (error?.walletDefault) {
    push(say("creator.wallet"), say("creator.no_usable_default_account_for_this_chain"));
  }
  const conflict = error?.attemptConflict;
  if (conflict) {
    const reasons = {
      source_changed: say("creator.this_file_is_not_the_one_it_started_from"),
      authority_changed: say("creator.it_started_under_another_account_or_setup"),
      dispatch_uncertain: say("creator.a_request_it_sent_has_an_unknown_outcome"),
      approval_handoff_expired: say("creator.a_request_it_sent_has_an_unknown_outcome"),
      custody_saved: say("creator.this_attempt_is_saved_while_custody_homes"),
      transaction_reverted: say("creator.the_chain_finalized_the_failed_transaction"),
      transaction_cannot_land: say("creator.its_wallet_nonce_was_already_used"),
      approval_open: say("creator.its_approval_is_still_open_decline_it_in"),
      listing_unreadable: say("creator.its_listing_could_not_be_read_so_it_is_kept"),
      media_preparation_failed: say("creator.its_media_preparation_failed"),
    };
    // Why an approval could not be confirmed closed changes what helps.
    const causes = {
      wallet_unreachable: say("creator.wallet_could_not_be_reached_to_confirm_its"),
      not_on_record: say("creator.its_approval_is_not_on_record_here_resume_it"),
    };
    let why = Object.hasOwn(reasons, conflict.reason)
      ? reasons[conflict.reason]
      : say("creator.a_previous_protection_attempt_exists_for_this");
    if (conflict.reason === "approval_open" && Object.hasOwn(causes, conflict.cause)) {
      why = causes[conflict.cause];
    }
    if (conflict.reason === "approval_in_connector") {
      why = say("creator.its_approval_went_to_connector_which_may_have", { connector: conflict.connector || say("creator.an_external_wallet") });
    }
    const summary = conflict.reason === "custody_saved"
      ? (conflict.canStartOver
        ? say("creator.why_or_start_over_to_protect_it_again", { why })
        : why)
      : (conflict.canStartOver
        ? say("creator.cannot_continue_why_start_over_to_protect_it", { why })
        : say("creator.cannot_continue_why", { why }));
    push(say("creator.earlier_attempt"), summary);
  }
  // One that may have been sent can still settle: its message says what to do.
  if (error?.approvalClosed && error.approvalClosed.reason !== "maybe_sent") {
    push(say("creator.approval"), say("creator.closed_without_completing_so_this_attempt_can"));
  }

  return rows;
}

// Start over: retry only after Runtime confirms it set this exact source
// object's attempt aside.
export async function discardProtectionAndRetry(uri, request, retry) {
  const receipt = await request("discard_protection", { uri });
  if (receipt?.schema !== "elastos.library.protection-discarded/v1" ||
      receipt.uri !== uri || typeof receipt.discarded !== "boolean") {
    throw new Error(say.english("creator.runtime_did_not_confirm_that_the_earlier"));
  }
  await retry();
}

// Where an unfinished mint stopped, in the names this page's own progress
// list uses, so "stopped at" points at a row the creator can see.
const UNFINISHED_STAGE_LABELS = {
  escrow_incomplete: say("creator.encrypt_and_protect_access"),
  publish_incomplete: say("creator.store_on_your_home"),
  approval_pending: say("creator.wallet_approval"),
  approval_in_connector: say("creator.wallet_approval"),
  approval_handoff_expired: say("creator.wallet_request_expired"),
  transaction_sent: say("creator.chain_confirmation"),
  transaction_unconfirmed: say("creator.chain_confirmation"),
  transaction_mined: say("creator.assemble_listing"),
  transaction_reverted: say("creator.transaction_failed"),
  transaction_cannot_land: say("creator.transaction_cannot_land"),
  listing_not_assembled: say("creator.assemble_listing"),
};

/**
 * The recoverable unfinished mints in the server's answer, normalised.
 *
 * Which attempts are recoverable is the server's rule, and the ones that are
 * not were dropped on its side; this page only refuses to show an entry it
 * could not describe.
 */
export function unfinishedMintsFrom(answer) {
  const entries = answer && Array.isArray(answer.unfinished) ? answer.unfinished : [];
  return entries
    .filter((entry) =>
      entry && entry.recoverable === true &&
      typeof entry.uri === "string" && entry.uri &&
      typeof entry.name === "string" && entry.name)
    .map((entry) => ({
      uri: entry.uri,
      name: entry.name,
      mintId: String(entry.mint_id || ""),
      stage: String(entry.stage || ""),
      resume: entry.resume === "recorded_terms" ? "recorded_terms" : "enter_terms",
      canStartOver: entry.can_start_over === true,
      terms: entry.terms && typeof entry.terms === "object" ? entry.terms : null,
    }));
}

// A base-unit integer as a decimal amount of a token with `decimals` places.
function formatBaseUnits(value, decimals) {
  const units = BigInt(value);
  const scale = 10n ** BigInt(decimals);
  const whole = units / scale;
  const fraction = (units % scale).toString().padStart(decimals, "0").replace(/0+$/, "");
  return fraction ? `${whole}.${fraction}` : `${whole}`;
}

/**
 * The recorded terms as the creator entered them: copies, and the price in
 * the token it was priced in. The server records base units, so the token's
 * own decimals turn them back; a token this page was not offered is shown in
 * base units rather than guessed at.
 */
export function formatRecordedTerms(terms, payTokens) {
  if (!terms || typeof terms !== "object") return "";
  if (terms.access_method === "free") return say("creator.free");
  try {
    const copies = BigInt(terms.copies);
    const copiesText = `${copies} ${copies === 1n ? "copy" : "copies"}`;
    const tokens = Array.isArray(payTokens) ? payTokens : [];
    const wanted = String(terms.pay_token || "").toLowerCase();
    const token = wanted
      ? tokens.find((candidate) => String(candidate.address || "").toLowerCase() === wanted)
      : tokens[0];
    const price = token && Number.isInteger(token.decimals)
      ? `${formatBaseUnits(terms.price, token.decimals)} ${token.symbol}`
      : say("creator.big_int_base_units", { bigInt: BigInt(terms.price) });
    return say("creator.copies_text_at_price", { copiesText, price });
  } catch {
    return "";
  }
}

/**
 * Recorded terms as the form holds them, so a creator who starts over reviews
 * what they entered last time instead of typing it again. Returns null when
 * nothing was recorded. A price in a token this page was not offered is left
 * blank rather than guessed at.
 */
export function formTermsFrom(terms, payTokens) {
  if (!terms || typeof terms !== "object") return null;
  const tokens = Array.isArray(payTokens) ? payTokens : [];
  const wanted = String(terms.pay_token || "").toLowerCase();
  const token = wanted
    ? tokens.find((candidate) => String(candidate.address || "").toLowerCase() === wanted)
    : tokens[0];
  let copies = "";
  let price = "";
  try {
    copies = BigInt(terms.copies).toString();
    if (token && Number.isInteger(token.decimals)) {
      price = formatBaseUnits(terms.price, token.decimals);
    }
  } catch {
    // Left blank for the creator to fill in.
  }
  const cut = Number(terms.reseller_cut);
  return {
    copies,
    price,
    currency: token ? token.symbol : "",
    channel: String(terms.channel || ""),
    accessMethod: String(terms.access_method || "buy_once"),
    resellerCutPercent: Number.isFinite(cut) && terms.reseller_cut != null ? String(cut / 10) : "",
  };
}

/**
 * What the dialog on open says, or null when there is nothing to offer.
 */
export function unfinishedDialogModel(answer, payTokens) {
  const mints = unfinishedMintsFrom(answer);
  if (!mints.length) return null;
  return {
    heading: say("creator.count_protections_did_not_finish", { count: mints.length }),
    items: mints.map((entry) => ({
      entry,
      line: (Object.hasOwn(UNFINISHED_STAGE_LABELS, entry.stage) ? (entry.stage === "escrow_incomplete" ? say("creator.for_name_protection_stopped_at_unfinished", { name: entry.name, unfinished_stage_labels: UNFINISHED_STAGE_LABELS[entry.stage] }) : say("creator.for_name_protection_stopped_at_unfinished_2", { name: entry.name, unfinished_stage_labels: UNFINISHED_STAGE_LABELS[entry.stage] })) : (entry.stage === "escrow_incomplete" ? say("creator.for_name_protection_stopped_at_an_unfinished", { name: entry.name }) : say("creator.for_name_protection_stopped_at_an_unfinished_2", { name: entry.name }))),
      termsText: shareIsTooLarge(entry)
        ? (entry.canStartOver ? say("creator.the_resellers_share_is_too_large_start_over") : say("creator.the_resellers_share_is_too_large_resume"))
        : entry.resume === "recorded_terms"
        ? formatRecordedTerms(entry.terms, payTokens)
        : say("creator.its_terms_were_not_recorded_yet_so_you_will"),
      canStartOver: entry.canStartOver,
    })),
  };
}

/**
 * Builds the dialog body. Everything the server named is written as text,
 * never as markup.
 */
export function renderUnfinishedDialog(doc, model, { onResume, onStartOver }) {
  const root = doc.createElement("div");
  root.className = "unfinished";
  const heading = doc.createElement("h2");
  heading.className = "unfinished-heading";
  heading.textContent = model.heading;
  const list = doc.createElement("ul");
  list.className = "unfinished-list";
  for (const item of model.items) {
    const row = doc.createElement("li");
    const line = doc.createElement("p");
    line.className = "unfinished-line";
    line.textContent = elastosSheet.clean(item.line);
    row.append(line);
    if (item.termsText) {
      const terms = doc.createElement("p");
      terms.className = "hint";
      terms.textContent = item.termsText;
      row.append(terms);
    }
    const actions = doc.createElement("div");
    actions.className = "success-actions";
    if (
      item.entry.stage !== "transaction_reverted"
      && item.entry.stage !== "transaction_cannot_land"
      && !(item.canStartOver && shareIsTooLarge(item.entry))
    ) {
      const resume = doc.createElement("button");
      resume.className = "btn";
      resume.type = "button";
      resume.textContent = say("creator.resume");
      resume.addEventListener("click", () => onResume(item.entry));
      actions.append(resume);
    }
    if (item.canStartOver) {
      const startOver = doc.createElement("button");
      startOver.className = "btn btn-secondary";
      startOver.type = "button";
      startOver.textContent = say("creator.start_over");
      startOver.addEventListener("click", () => onStartOver(item.entry));
      actions.append(startOver);
    }
    row.append(actions);
    list.append(row);
  }
  root.append(heading, list);
  return root;
}

// Notes: docs/CREATOR_PAGE.md, "textOf".

function textOf(value) {
  return typeof value === "string" ? value.trim() : "";
}

// Typed `store.unavailable_reason` codes from GET /api/apps/creator/public-ipfs.
export const PUBLIC_IPFS_STORE_UNAVAILABLE_TEXT = {
  waiting_for_peers: say("creator.waiting_for_a_network_peer_before_minting_can"),
  swarm_port_in_use: say("creator.the_configured_public_ipfs_swarm_port_is_in"),
  repo_locked: say("creator.the_public_ipfs_repo_is_locked_by_another"),
  store_stopping: say("creator.the_public_ipfs_node_is_still_stopping_from"),
  store_down: say("creator.the_public_ipfs_node_is_not_running"),
  status_pending: say("creator.the_public_ipfs_node_status_is_still_being"),
  store_start_failed: say("creator.the_public_ipfs_node_did_not_start"),
};

/** User detail for a `store` block from the Creator status API. */
export function publicIpfsStoreUnavailableDetail(store) {
  const block = store && typeof store === "object" ? store : {};
  const code = textOf(block.unavailable_reason);
  if (textOf(block.detail)) return textOf(block.detail);
  if (!code || !Object.hasOwn(PUBLIC_IPFS_STORE_UNAVAILABLE_TEXT, code)) return "";
  return PUBLIC_IPFS_STORE_UNAVAILABLE_TEXT[code];
}

/**
 * The screen a public-IPFS status calls for. A withdrawal comes first, so a
 * Home that is stopping is never offered Agree; then the admin; then consent.
 * Only a running store that says it is ready opens the Creator: "unknown"
 * liveness is a store that did not answer in time, which is "starting",
 * never "consent".
 */
export function publicIpfsGate(status) {
  const value = status && typeof status === "object" ? status : {};
  // A5: only a Home that offers sharing gates the Creator.
  if (value.gate_open !== true) return "off";
  if (value.withdrawing === true) return "stopping";
  if (value.admin !== true) return "admin_required";
  if (value.consent_enabled !== true) return "consent";
  const store = value.store && typeof value.store === "object" ? value.store : {};
  return store.liveness === "running" && store.ready === true ? "ready" : "starting";
}

export function publicIpfsPortNotice(status) {
  const store = status && typeof status === "object" && status.store && typeof status.store === "object"
    ? status.store
    : {};
  if (store.preferred_port_busy !== true || !store.swarm_port) return "";
  const preferred = store.preferred_swarm_port || 4001;
  return say("creator.public_ipfs_is_listening_on_fallback_port", { swarm_port: store.swarm_port, preferred });
}

/**
 * Reads the server's typed refusal of the `public_metadata` publish stage.
 * Every such refusal raised no approval, so the same publish can simply be
 * asked for again. Returns null when the envelope carries no such refusal.
 */
export function publicMetadataFailure(envelope) {
  const failure = envelope && envelope.public_metadata;
  if (!failure || typeof failure !== "object" || Array.isArray(failure)) return null;
  const code = textOf(failure.code);
  if (!code) return null;
  return { stage: "public_metadata", code, retry: true };
}

function abortReason(signal) {
  if (signal.reason instanceof Error) return signal.reason;
  const error = new Error(say.english("creator.the_wait_was_cancelled"));
  error.name = "AbortError";
  return error;
}

function throwIfAborted(signal) {
  if (signal && signal.aborted) throw abortReason(signal);
}

function delay(ms, signal) {
  return new Promise((resolve, reject) => {
    throwIfAborted(signal);
    const onAbort = () => {
      clearTimeout(timer);
      reject(abortReason(signal));
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

// Notes: docs/CREATOR_PAGE.md, "waitForPublicIpfsGate".
export async function waitForPublicIpfsGate(
  readStatus,
  target,
  { intervalMs = 2000, timeoutMs = 180000, signal, onStatus } = {},
) {
  const deadline = Date.now() + timeoutMs;
  let status = null;
  for (;;) {
    throwIfAborted(signal);
    let read = null;
    try {
      read = await readStatus();
    } catch {
      read = null;
    }
    throwIfAborted(signal);
    if (read && typeof read === "object") {
      status = read;
      const gate = publicIpfsGate(status);
      if (typeof onStatus === "function") onStatus(status, gate);
      if (gate === target) return { gate, status };
    }
    if (Date.now() >= deadline) return { gate: "timeout", status };
    await delay(intervalMs, signal);
  }
}

const PUBLIC_IPFS_TEXT = {
  consent: say("creator.turn_on_metadata_sharing_in_inbox_to_mint"),
  starting: say("creator.starting_your_public_ipfs_node"),
  stopping: say("creator.stopping"),
  notReady: say("creator.your_public_ipfs_node_isnt_ready_yet"),
  adminRequired: say("creator.ask_the_home_admin_to_enable_public_metadata"),
  stillStopping: say("creator.your_public_ipfs_node_has_not_stopped_yet"),
};

// Notes: docs/CREATOR_PAGE.md, "createPublicIpfsGateFlow".
export function createPublicIpfsGateFlow({
  readStatus,
  show,
  openCreator,
  openInbox,
  offerUnfinished,
  wait = {},
}) {
  let status = null;
  let generation = 0;
  let controller = null;
  let retryWith = null;
  let offered = false;

  function view(gate, text, actions = [], detail = "") {
    show(detail ? { gate, text, actions, detail } : { gate, text, actions });
  }

  function stopWaiting() {
    generation += 1;
    if (controller) controller.abort();
    controller = null;
  }

  // The withdrawal's target: an admin is asked again once it finished; anyone
  // else is told to ask the admin.
  function stopTarget() {
    return status && status.admin === false ? "admin_required" : "consent";
  }

  function showConsent() {
    view("consent", PUBLIC_IPFS_TEXT.consent, ["open_inbox"]);
  }

  // Read-only: Try again lives in Inbox.
  function showStillStopping(current) {
    const reason = textOf(current?.stop_pending).replace(/[.\s]+$/, "") || PUBLIC_IPFS_TEXT.stillStopping;
    view("stopping", say("creator.still_stopping_reason_your_home_keeps_trying", { reason }));
  }

  function showNotReady() {
    retryWith = () => {
      view("starting", PUBLIC_IPFS_TEXT.starting, [], publicIpfsStoreUnavailableDetail(status?.store));
      return waitFor("ready", "starting");
    };
    view(
      "timeout",
      PUBLIC_IPFS_TEXT.notReady,
      ["retry"],
      publicIpfsStoreUnavailableDetail(status?.store),
    );
  }

  function route(next) {
    status = next;
    retryWith = null;
    switch (publicIpfsGate(next)) {
      case "off":
        view("off", "");
        openCreator(next);
        return Promise.resolve();
      case "ready":
        view("ready", "", [], publicIpfsPortNotice(next));
        openCreator(next);
        return Promise.resolve();
      case "consent":
        // Consent is given in Inbox; this page follows it to "ready".
        showConsent();
        return waitFor("ready", "consent");
      case "admin_required":
        view("admin_required", PUBLIC_IPFS_TEXT.adminRequired);
        return Promise.resolve();
      case "starting":
        view(
          "starting",
          PUBLIC_IPFS_TEXT.starting,
          [],
          publicIpfsStoreUnavailableDetail(next.store),
        );
        return waitFor("ready", "starting");
      default:
        if (textOf(next.stop_pending)) showStillStopping(next);
        else view("stopping", PUBLIC_IPFS_TEXT.stopping);
        return waitFor(stopTarget(), "stopping");
    }
  }

  // Waits from `current` towards `target`. A status that names any other
  // screen (consent withdrawn while starting, another admin's Stop) leaves the
  // wait and shows that screen instead.
  async function waitFor(target, current) {
    stopWaiting();
    const mine = generation;
    const abort = new AbortController();
    controller = abort;
    let reroute = null;
    let result;
    try {
      result = await waitForPublicIpfsGate(readStatus, target, {
        ...wait,
        signal: abort.signal,
        onStatus: (next, gate) => {
          if (mine !== generation) return;
          status = next;
          if (gate !== target && gate !== current) {
            reroute = next;
            abort.abort();
          } else if (current === "stopping" && textOf(next.stop_pending)) {
            showStillStopping(next);
          } else if (current === "starting") {
            const detail = publicIpfsStoreUnavailableDetail(next.store);
            if (detail) view("starting", PUBLIC_IPFS_TEXT.starting, [], detail);
          }
        },
      });
    } catch {
      if (mine !== generation || !reroute) return undefined;
      controller = null;
      return route(reroute);
    }
    if (mine !== generation) return undefined;
    controller = null;
    if (result.gate !== "timeout") return route(result.status);
    if (current === "stopping") {
      showStillStopping(status);
    } else if (current === "consent") {
      showConsent();
    } else {
      showNotReady();
    }
    return undefined;
  }

  return {
    async start() {
      if (!offered) {
        offered = true;
        try {
          Promise.resolve(offerUnfinished()).catch(() => {});
        } catch {
          // Never fatal: a page that cannot list unfinished mints still opens.
        }
      }
      stopWaiting();
      const mine = generation;
      let next;
      try {
        next = await readStatus();
      } catch {
        if (mine === generation) showNotReady();
        return undefined;
      }
      if (mine !== generation) return undefined;
      return route(next);
    },

    retry() {
      if (!retryWith) return Promise.resolve();
      return retryWith();
    },

    openInbox() {
      openInbox();
    },

    cancel() {
      stopWaiting();
    },
  };
}

// `tab`: this page has a browser tab of its own (docs/CREATOR_PAGE.md). It has
// its item from Home, and names its opening where it had its launch.
function bootCreatorApp(tab = null) {
  const app = createCreatorApp(document, tab);
  app.boot();
  return app;
}

// Construct the form separately so its file handlers can run without starting Home.
export function createCreatorApp(document, tab) {
  const query = new URLSearchParams(tab?.start);
  const homeToken = tab ? tab.opening
    : new URLSearchParams(window.location.hash.replace(/^#/, "")).get("home_token") || "";

  const els = {
    lockedShell: document.querySelector("#locked-shell"),
    shell: document.querySelector("#creator-shell"),

    recoveryBundleNudge: document.querySelector("#recovery-bundle-nudge"),
    recoveryBundleNudgeHeading: document.querySelector("#recovery-bundle-nudge-heading"),
    recoveryBundleNudgeText: document.querySelector("#recovery-bundle-nudge-text"),
    recoveryBundleOpenSystem: document.querySelector("#recovery-bundle-open-system"),
    recoveryBundleOpenSystemAfterMint: document.querySelector("#recovery-bundle-open-system-after-mint"),
    recoveryBundleDismiss: document.querySelector("#recovery-bundle-dismiss"),

    drop: document.querySelector("#drop"),
    dropTitle: document.querySelector("#drop-title"),
    dropMetaText: document.querySelector("#drop-meta-text"),
    dropBadge: document.querySelector("#drop-badge"),
    fileInput: document.querySelector("#file-input"),

    title: document.querySelector("#title"),
    desc: document.querySelector("#desc"),

    thumbDrop: document.querySelector("#thumb-drop"),
    thumbDropMeta: document.querySelector("#thumb-drop-meta"),
    thumbInput: document.querySelector("#thumb-input"),
    thumbPreviewWrap: document.querySelector("#thumb-preview-wrap"),
    thumbPreviewImg: document.querySelector("#thumb-preview-img"),
    thumbRemove: document.querySelector("#thumb-remove"),

    methodGrid: document.querySelector("#method-grid"),
    methodHint: document.querySelector("#method-hint"),
    priceRow: document.querySelector("#price-row"),
    priceInput: document.querySelector("#price-input"),
    currency: document.querySelector("#currency"),
    poolRow: document.querySelector("#pool-row"),
    poolSelect: document.querySelector("#pool-select"),
    poolReadiness: document.querySelector("#pool-readiness"),
    poolConnectButton: document.querySelector("#pool-connect-button"),
    poolRefresh: document.querySelector("#pool-refresh"),
    poolRefreshButton: document.querySelector("#pool-refresh-button"),

    copiesInput: document.querySelector("#copies-input"),
    category: document.querySelector("#category"),

    channel: document.querySelector("#channel"),
    channelManual: document.querySelector("#channel-manual"),
    channelManualInput: document.querySelector("#channel-manual-input"),
    channelHint: document.querySelector("#channel-hint"),
    channelApprove: document.querySelector("#channel-approve"),
    resellField: document.querySelector("#resell-field"),
    resellerCut: document.querySelector("#reseller-cut"),
    resellerCutHint: document.querySelector("#reseller-cut-hint"),

    royaltyField: document.querySelector("#royalty-field"),
    royaltyRows: document.querySelector("#royalty-rows"),
    royaltyAdd: document.querySelector("#royalty-add"),
    royaltyTotal: document.querySelector("#royalty-total"),

    aiLicensing: document.querySelector("#ai-licensing"),
    adultFlag: document.querySelector("#adult-flag"),
    legalAttest: document.querySelector("#legal-attest"),

    previewSettings: document.querySelector("#preview-settings"),
    previewEnabled: document.querySelector("#preview-enabled"),
    previewControls: document.querySelector("#preview-controls"),
    previewDuration: document.querySelector("#preview-duration"),
    previewDurationDisplay: document.querySelector("#preview-duration-display"),

    submitButton: document.querySelector("#submit-button"),
    progressSteps: document.querySelector("#progress-steps"),
    failureDetails: document.querySelector("#failure-details"),
    failureDetailsList: document.querySelector("#failure-details-list"),
    recoveryActions: document.querySelector("#recovery-actions"),
    statusText: document.querySelector("#status-text"),

    successPanel: document.querySelector("#success-panel"),
    successTitle: document.querySelector("#success-title"),
    successDetail: document.querySelector("#success-detail"),
    custodyStatus: document.querySelector("#custody-delivery-status"),
    checkCustody: document.querySelector("#check-custody-delivery"),
    mintIdText: document.querySelector("#mint-id-text"),
    listingUriText: document.querySelector("#listing-uri-text"),
    copyListingLinkButton: document.querySelector("#copy-listing-link-button"),
    openLibraryButton: document.querySelector("#open-library-button"),
    openMarketplaceButton: document.querySelector("#open-marketplace-button"),
    resetButton: document.querySelector("#reset-button"),

    unfinishedDialog: document.querySelector("#unfinished-dialog"),
    unfinishedBody: document.querySelector("#unfinished-body"),
    unfinishedClose: document.querySelector("#unfinished-close"),

    publicIpfsGate: document.querySelector("#public-ipfs-gate"),
    publicIpfsGateText: document.querySelector("#public-ipfs-gate-text"),
    publicIpfsGateDetail: document.querySelector("#public-ipfs-gate-detail"),
    publicIpfsGateActions: document.querySelector("#public-ipfs-gate-actions"),
    publicMetadataStage: document.querySelector('[data-stage="public_metadata"]'),
  };

  let selectedFile = null;
  // What the host says this creator may publish into, and price in. Both start
  // empty and the form stays usable while they are: the channel can be typed,
  // and the price scale comes from whichever token is chosen.
  let offeredChannels = [];
  let offeredPayTokens = [];
  // The currency the creator chose, kept for the next file and when the list
  // is read again. Empty until then: the host's first one is the default.
  let chosenCurrency = "";
  let offeredPools = [];
  let poolsReady = false;
  let confirmedPoolMessage = "";
  let customThumbnail = null;
  // All three are connected. The method travels with the listing terms and
  // decides the channel's `opType`: free creates no operative at all, buy once
  // creates one, and buy and resell creates one that also carries a resale cut.
  let accessMethod = "buy_once";
  let submitting = false;
  // Covers wallet approval, chain settlement, and in-flight publish work.
  let finalityPending = false;
  let recoveryConfigured = false;
  let recoveryStatusRequest = 0;
  const firstMintRecoveryText = els.recoveryBundleNudgeText?.textContent || "";
  let creatorKitCoverage = null;
  // Interval id while a publish is in flight, so the side-channel progress
  // poll is stopped whether the publish succeeds, fails or throws.
  let progressPoll = null;
  let listed = false;
  let recoveryBundleNudgeDismissed = false;
  let lastListingShareLink = "";
  let activeStageName = "";
  // The object this run is protecting, so a recovery action targets the same
  // one the failure was about.
  let lastTargetUri = "";
  let lastPublishedObjectUri = "";
  let libraryHandoffRevision = "";
  let libraryHandoffActive = false;
  // A file already in the Library whose unfinished mint the creator chose to
  // continue: protecting it skips the upload, since its bytes are the ones
  // the mint was started from.
  let resumeTarget = null;
  // Asks for the last run again ("Check again"), whichever kind it was.
  let retryLast = null;
  let feeReplacement = null;
  // Settles once the host has said which tokens a price may be in, which is
  // what a recorded price is read back in.
  let channelsReady = Promise.resolve();
  // The public metadata consent gate; set by boot once there is a token.
  let publicIpfs = null;

  /** What the person entered goes with the tab, so they are asked first. A file
      that is being listed goes on in Home and is offered again. */
  function hasDraft() {
    return !listed && Boolean(submitting || selectedFile || resumeTarget
      || [els.title, els.desc, els.priceInput, els.copiesInput].some((field) => field.value.trim()));
  }

  function leaves() {
    if (!hasDraft()) return Promise.resolve(true);
    return new Promise((resolve) => {
      const dialog = document.createElement("dialog");
      dialog.className = "card leave-question";
      const words = document.createElement("p");
      words.textContent = say("creator.leave_what_you_entered_is_not_kept");
      const answer = (label, className, yes) => {
        const button = document.createElement("button");
        button.type = "button";
        button.className = className;
        button.textContent = label;
        button.addEventListener("click", () => {
          dialog.remove();
          resolve(yes);
        });
        return button;
      };
      const stay = answer(say("creator.stay"), "btn btn-primary", false);
      dialog.append(words, stay, answer(say("creator.leave"), "btn btn-secondary", true));
      dialog.addEventListener("cancel", (event) => { event.preventDefault(); stay.click(); });
      document.body.append(dialog);
      dialog.showModal();
    });
  }

  /** Home shows it beside this tab, where the result stays. */
  function revealInHome(target, more = {}) {
    if (!tab) return;
    const failed = () => setStatus(say("creator.home_could_not_show_it"), "err");
    void tab.client.ask("home:reveal", { to: { target, ...more } })
      .then(({ ok, cancelled }) => { if (!ok && !cancelled) failed(); }, failed);
  }

  function boot() {
    if (!homeToken) {
      els.lockedShell.classList.remove("hidden");
      return;
    }
    els.shell.classList.remove("hidden");
    bindEvents();
    syncMethodUI();
    seedDefaultRoyaltyRows();
    // The gate decides whether a new file can be listed. It offers the
    // unfinished mints on every path, ready or not, so Resume and Check again
    // stay available while the Home is starting, stopping or waiting for
    // consent.
    publicIpfs = createPublicIpfsGateFlow({
      readStatus: readPublicIpfsStatus,
      show: showPublicIpfsGate,
      openCreator: () => refreshSubmitEnabled(),
      openInbox: openInboxFromHome,
      offerUnfinished: () =>
        offerUnfinished().catch(() => {
          // Never fatal: a page that cannot list unfinished mints still protects.
        }),
    });
    void publicIpfs.start();
    applyLibraryHandoff(libraryHandoffFromSearchParams(query));
    void refreshRecoveryConfigured();
    window.addEventListener("focus", () => void refreshRecoveryConfigured());
  }

  async function refreshRecoveryConfigured() {
    const request = ++recoveryStatusRequest;
    try {
      const response = await fetch(CREATOR_RECOVERY_API, {
        headers: { accept: "application/json", "x-elastos-home-token": homeToken },
      });
      const body = await response.json().catch(() => ({}));
      if (request !== recoveryStatusRequest) return;
      recoveryConfigured = response.ok && body.recovery_configured === true;
      creatorKitCoverage = response.ok && body.creator_kit_coverage && typeof body.creator_kit_coverage === "object"
        ? body.creator_kit_coverage
        : null;
    } catch {
      if (request !== recoveryStatusRequest) return;
      recoveryConfigured = false;
      creatorKitCoverage = null;
    }
    refreshRecoveryBundleNudge();
  }

  async function requestHomePasskeyStepUp(operation, request) {
    if (!tab) throw new Error(say.english("creator.open_creator_from_home_to_confirm_this_action"));
    const { ok, result } = await tab.client.ask("home:passkey", { step: operation, request });
    if (!ok || typeof result?.step_up_token !== "string") {
      throw new Error(say.english("creator.passkey_confirmation_was_refused"));
    }
    return result.step_up_token;
  }

  async function connectDefaultHostingPool() {
    if (submitting || els.poolConnectButton?.disabled) return;
    const request = defaultPoolConnectIntent();
    els.poolConnectButton.disabled = true;
    setStatus(say("creator.confirm_the_default_hosting_pool_with_your"));
    try {
      const stepUpToken = await requestHomePasskeyStepUp(DEFAULT_POOL_CONNECT_OPERATION, request);
      const response = await fetch(DEFAULT_POOL_CONNECT_API, {
        method: "POST",
        headers: {
          accept: "application/json",
          "content-type": "application/json",
          "x-elastos-home-token": homeToken,
        },
        body: JSON.stringify({ ...request, step_up_token: stepUpToken }),
      });
      const body = await response.json().catch(() => ({}));
      if (!response.ok || body.configured !== true) {
        throw new Error(body.detail || body.error || say.english("creator.the_default_hosting_pool_could_not_be"));
      }
      confirmedPoolMessage = body.connected === true
        ? say("creator.default_hosting_pool_connected")
        : say("creator.this_home_already_uses_the_default_hosting");
      els.poolReadiness.classList.add("hidden");
      els.poolRefresh.classList.remove("hidden");
      await refreshConnectedPool();
    } catch (error) {
      setStatus(String(error?.message || say("creator.the_default_hosting_pool_could_not_be")), "err");
    } finally {
      if (els.poolConnectButton) els.poolConnectButton.disabled = false;
      refreshSubmitEnabled();
    }
  }

  async function refreshConnectedPool() {
    if (!confirmedPoolMessage || els.poolRefreshButton.disabled) return;
    els.poolRefreshButton.disabled = true;
    setStatus(say("creator.refreshing_hosting_pools"));
    try {
      await loadChannels();
      if (confirmedPoolMessage) {
        setStatus(say("creator.confirmed_pool_message_the_pool_is_not_in", { confirmedPoolMessage }));
      }
    } catch {
      if (confirmedPoolMessage) {
        renderChannels(say("creator.channel_list_unavailable_type_the_address_2"), say("creator.unavailable"));
        setStatus(say("creator.confirmed_pool_message_creator_couldnt", { confirmedPoolMessage }), "err");
      }
    } finally {
      els.poolRefreshButton.disabled = false;
    }
  }

  function refreshRecoveryBundleNudge() {
    if (!els.recoveryBundleNudge) {
      return;
    }
    const coverageNotice = creatorRecoveryCoverageNotice(creatorKitCoverage);
    els.recoveryBundleNudgeHeading.textContent = coverageNotice?.eyebrow || say("creator.before_your_first_mint");
    els.recoveryBundleNudgeText.textContent = coverageNotice?.text || firstMintRecoveryText;
    const show =
      !recoveryBundleNudgeDismissed &&
      recoveryBundleNudgeVisible(safeLocalStorage(window), {
        listed,
        recoveryConfigured,
        creatorKitCoverage,
      });
    els.recoveryBundleNudge.classList.toggle("hidden", !show);
  }

  async function openRecoverySettingsFromHome() {
    if (!tab) return setStatus(say("creator.open_creator_from_home_to_change_recovery"), "err");
    const { ok } = await tab.client.ask("home:recovery").catch(() => ({ ok: null }));
    if (ok) setStatus(say("creator.recovery_settings_are_open_in_system"), "ok");
    else if (ok === null) setStatus(say("creator.home_did_not_answer_try_again"), "err");
  }

  function applyLibraryHandoff(entry) {
    if (!entry) {
      return;
    }
    const plan = libraryHandoffApplyPlan({ submitting, listed });
    if (plan.action === "refuse") {
      setStatus(plan.message, "err");
      return;
    }
    if (plan.action === "reset") {
      resetForAnotherFile();
    }
    finalityPending = false;
    libraryHandoffRevision = String(entry.revision || "").trim();
    prepareEnterTerms({ uri: entry.uri, name: entry.name, revision: entry.revision });
    libraryHandoffActive = true;
    // A kind that cannot be listed has been said already.
    if (!fileTypeRefusal(entry.name)) setStatus(say("creator.opened_from_library_enter_listing_terms_then"));
  }

  // -- Public metadata on IPFS ------------------------------------------

  async function readPublicIpfsStatus() {
    const response = await fetch(PUBLIC_IPFS_API, {
      headers: { accept: "application/json", "x-elastos-home-token": homeToken },
    });
    const body = await response.json().catch(() => ({}));
    if (!response.ok) {
      throw new Error(publicIpfsRefusal(body, response.status));
    }
    return body;
  }

  function publicIpfsRefusal(body, status) {
    return (
      readText(body?.detail)
      || readText(body?.message)
      || readText(body?.error)
      || say("creator.public_metadata_sharing_did_not_answer_status", { status })
    );
  }

  // Ready and off show the Creator; every other gate shows its screen in
  // place of the new-file form. Progress, status and recovery stay visible,
  // so a resumed mint is still followed while gated. With the gate off the
  // Creator is develop's: no metadata stage either.
  function showPublicIpfsGate(view) {
    const open = view.gate === "ready" || view.gate === "off";
    els.shell.classList.toggle("gated", !open);
    els.publicIpfsGate.classList.toggle("hidden", open);
    els.publicMetadataStage?.classList.toggle("hidden", view.gate === "off");
    if (open) {
      if (view.gate === "ready" && view.detail && !els.statusText?.textContent?.trim()) {
        setStatus(view.detail, "ok");
      }
      return;
    }

    els.publicIpfsGateText.textContent = view.text || "";
    els.publicIpfsGateDetail.textContent = view.detail || "";
    els.publicIpfsGateDetail.classList.toggle("hidden", !view.detail);
    els.publicIpfsGateActions.replaceChildren(...view.actions.map(publicIpfsGateButton));
  }

  function publicIpfsGateButton(action) {
    const [label, className, run] = {
      open_inbox: [say("creator.open_inbox"), "btn btn-primary", () => publicIpfs.openInbox()],
      retry: [say("creator.retry"), "btn", () => publicIpfs.retry()],
    }[action];
    const button = document.createElement("button");
    button.type = "button";
    button.className = className;
    button.textContent = label;
    button.addEventListener("click", () => {
      void Promise.resolve(run()).catch(() => {});
    });
    return button;
  }

  // Consent and Stop live in Inbox: Home opens it for the Creator.
  function openInboxFromHome() {
    revealInHome("inbox");
  }

  function readText(value) {
    return typeof value === "string" ? value.trim() : "";
  }

  // On open: offer back any mint in the Creator folder that stopped part way
  // and can still be recovered. The server drops the ones that cannot on the
  // way, so a new mint of those files simply proceeds.
  async function offerUnfinished() {
    const roots = await providerApi("roots", {});
    const folders = await collectUnfinishedProtectionFolderUris(
      roots.roots || [],
      (uri) => providerApi("list", { uri }).catch(() => null),
    );
    const answers = await Promise.all(
      folders.map((uri) => providerApi("unfinished_protections", { uri }).catch(() => null)),
    );
    const answer = mergeUnfinishedProtectionAnswers(answers.filter(Boolean));
    await channelsReady;
    const model = unfinishedDialogModel(answer, offeredPayTokens);
    if (!model || !els.unfinishedDialog) return;
    els.unfinishedBody.replaceChildren(
      renderUnfinishedDialog(document, model, {
        onResume: (entry) => {
          closeUnfinished();
          if (entry.resume === "recorded_terms") {
            void resumeRecorded(entry);
          } else {
            prepareEnterTerms(entry);
          }
        },
        onStartOver: (entry) => {
          closeUnfinished();
          void startOverUnfinished(entry);
        },
      }),
    );
    if (typeof els.unfinishedDialog.showModal === "function") {
      els.unfinishedDialog.showModal();
    } else {
      els.unfinishedDialog.setAttribute("open", "");
    }
  }

  function closeUnfinished() {
    if (!els.unfinishedDialog) return;
    if (typeof els.unfinishedDialog.close === "function") {
      els.unfinishedDialog.close();
    } else {
      els.unfinishedDialog.removeAttribute("open");
    }
  }

  // Start over: the host sets the attempt aside (archived, never deleted)
  // and the file is ready for a new mint, with whatever terms were recorded
  // filled in for the creator to review.
  async function startOverUnfinished(entry) {
    if (submitting) return;
    try {
      await discardProtectionAndRetry(entry.uri, providerApi, async () => {});
    } catch (error) {
      setStatus(String(error?.message || say("creator.the_earlier_attempt_could_not_be_set_aside")), "err");
      return;
    }
    showResumeTarget(entry, say("creator.already_in_your_library_enter_its_terms_then"));
    prefillTerms(entry.terms);
    const refusal = fileTypeRefusal(entry.name);
    if (refusal) setStatus(say("creator.the_earlier_attempt_was_set_aside_refusal", { refusal }), "err");
    else setStatus(say("creator.the_earlier_attempt_was_set_aside_review_the"));
    refreshSubmitEnabled();
  }

  // Fill the form from recorded terms. Royalty rows are left as they are: the
  // recorded split is the creator's 950 units, which the rows do not show
  // one-to-one.
  function prefillTerms(terms) {
    const form = formTermsFrom(terms, offeredPayTokens);
    if (!form) return;
    accessMethod = form.accessMethod;
    syncMethodUI();
    if (form.copies) els.copiesInput.value = form.copies;
    if (form.price) els.priceInput.value = form.price;
    if (form.currency) els.currency.value = chosenCurrency = form.currency;
    if (form.resellerCutPercent) els.resellerCut.value = form.resellerCutPercent;
    if (form.channel) {
      const offered = offeredChannels.find(
        (channel) => String(channel.address || "").toLowerCase() === form.channel,
      );
      els.channel.value = offered ? offered.address : MANUAL_CHANNEL_VALUE;
      if (!offered) els.channelManualInput.value = form.channel;
      els.channelManual.classList.toggle("hidden", Boolean(offered));
    }
  }

  // Show which file a continued mint is about, in the same place a picked
  // file shows.
  function showResumeTarget(entry, meta) {
    if (feeReplacement?.uri !== entry.uri) showFeeReplacement();
    selectedFile = null;
    libraryHandoffActive = false;
    resumeTarget = {
      uri: entry.uri,
      name: entry.name,
      revision: String(entry.revision || "").trim(),
    };
    lastTargetUri = entry.uri;
    listed = false;
    clearFailureDetails();
    const kind = protectionOfFile(entry);
    showFileCard(entry, meta, kind);
  }

  function showFileCard(file, meta, kind) {
    const refusal = fileTypeRefusal(file.name);
    const viewer = kind === "media" ? say("creator.plays_in_elacity_player_2") : say("creator.opens_in_elacity_reader_2");
    els.dropTitle.textContent = file.name;
    els.dropMetaText.textContent = refusal ? meta : `${meta} ${viewer}`;
    els.dropBadge.textContent = kind;
    els.dropBadge.classList.remove("hidden");
    const transcodeStage = els.progressSteps.querySelector('li[data-stage="transcode"]');
    if (transcodeStage) transcodeStage.classList.toggle("hidden", kind !== "media");
    resetStages();
    els.successPanel.classList.add("hidden");
    return refusal;
  }

  // Resume: re-run the recorded mint at its recorded terms. Nothing is typed
  // and nothing is uploaded; the server continues from where it stopped.
  async function resumeRecorded(entry) {
    if (submitting) return;
    showResumeTarget(entry, say("creator.already_in_your_library_resuming_at_its"));
    retryLast = () => resumeRecorded(entry);
    setStage("analyze", "done");
    try {
      await publishWithProgress(entry.uri, { resume: true });
    } catch (error) {
      if (error?.pending) showPending(error.pending, error);
      else showFailure(error);
    }
  }

  // An attempt that stopped before its terms were recorded continues once the
  // creator enters them: the file is already in the Library and its escrow is
  // kept, so Protect and list picks it up without another upload.
  function prepareEnterTerms(entry) {
    if (submitting) return;
    showResumeTarget(entry, say("creator.already_in_your_library_enter_its_terms_then"));
    const refusal = fileTypeRefusal(entry.name);
    setStatus(refusal, refusal ? "err" : "");
    refreshSubmitEnabled();
  }

  function bindEvents() {
    els.drop.addEventListener("click", () => els.fileInput.click());
    els.drop.addEventListener("keydown", (event) => {
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        els.fileInput.click();
      }
    });
    els.drop.addEventListener("dragenter", (event) => {
      event.preventDefault();
      els.drop.classList.add("over");
    });
    els.drop.addEventListener("dragover", (event) => event.preventDefault());
    els.drop.addEventListener("dragleave", () => els.drop.classList.remove("over"));
    els.drop.addEventListener("drop", (event) => {
      event.preventDefault();
      els.drop.classList.remove("over");
      const file = event.dataTransfer?.files?.[0];
      if (file) onFile(file);
    });
    els.fileInput.addEventListener("change", () => {
      const file = els.fileInput.files?.[0];
      if (file) onFile(file);
    });

    els.thumbDrop.addEventListener("click", () => els.thumbInput.click());
    els.thumbDrop.addEventListener("keydown", (event) => {
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        els.thumbInput.click();
      }
    });
    els.thumbDrop.addEventListener("dragenter", (event) => {
      event.preventDefault();
      els.thumbDrop.classList.add("over");
    });
    els.thumbDrop.addEventListener("dragover", (event) => event.preventDefault());
    els.thumbDrop.addEventListener("dragleave", () => els.thumbDrop.classList.remove("over"));
    els.thumbDrop.addEventListener("drop", (event) => {
      event.preventDefault();
      els.thumbDrop.classList.remove("over");
      const file = event.dataTransfer?.files?.[0];
      if (file) setCustomThumbnail(file);
    });
    els.thumbInput.addEventListener("change", () => setCustomThumbnail(els.thumbInput.files?.[0]));
    els.thumbRemove.addEventListener("click", clearCustomThumbnail);

    els.methodGrid.querySelectorAll(".method").forEach((card) => {
      const pick = () => {
        accessMethod = card.dataset.method;
        syncMethodUI();
      };
      card.addEventListener("click", pick);
      card.addEventListener("keydown", (event) => {
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          pick();
        }
      });
    });

    els.royaltyAdd.addEventListener("click", () => addRoyaltyRow("", ""));
    els.poolConnectButton?.addEventListener("click", () => {
      void connectDefaultHostingPool();
    });
    els.poolRefreshButton.addEventListener("click", () => {
      void refreshConnectedPool();
    });

    els.previewEnabled.addEventListener("change", () => {
      els.previewControls.classList.toggle("hidden", !els.previewEnabled.checked);
    });
    els.previewDuration.addEventListener("input", () => {
      els.previewDurationDisplay.textContent = `${els.previewDuration.value}s`;
    });

    els.copiesInput.addEventListener("input", refreshSubmitEnabled);
    els.priceInput.addEventListener("input", refreshSubmitEnabled);
    els.resellerCut.addEventListener("input", refreshSubmitEnabled);
    // A currency change alone can invalidate an already-typed amount (e.g.
    // more fractional digits than USDC's 6 decimals allow), so re-check.
    els.currency.addEventListener("change", () => {
      chosenCurrency = els.currency.value;
      refreshSubmitEnabled();
    });
    els.channel.addEventListener("change", () => {
      els.channelManual.classList.toggle(
        "hidden",
        els.channel.value !== MANUAL_CHANNEL_VALUE,
      );
      refreshSubmitEnabled();
    });
    els.channelManualInput.addEventListener("input", refreshSubmitEnabled);
    els.channelApprove.addEventListener("click", () => {
      // Approving is the Inbox's job, not this page's: it is an operator
      // decision about letting this Home talk to an outside service, and it
      // is recorded there with who allowed it. Asking for the list already
      // raised the request, so this says where it is waiting and then becomes
      // the way back -- rather than making a creator reload the page to find
      // out whether it worked.
      if (els.channelApprove.dataset.recheck === "true") {
        loadChannels().catch(() => {
          renderChannels(
            say("creator.channel_list_unavailable_type_the_address"),
            say("creator.unavailable"),
          );
        });
        return;
      }
      offerChannelRecheck();
      els.channelHint.textContent =
        say("creator.approve_creator_requests_your_channel_list_in");
    });
    channelsReady = loadChannels().catch(() => {
      // Never fatal: a directory that cannot be read costs the list, not the
      // ability to publish.
      renderChannels(say("creator.channel_list_unavailable_type_the_address"));
    });
    els.unfinishedClose?.addEventListener("click", closeUnfinished);
    els.submitButton.addEventListener("click", () => {
      protectAndList().catch((error) => {
        if (error?.pending) {
          showPending(error.pending, error);
        } else {
          showFailure(error);
        }
      });
    });
    els.recoveryBundleOpenSystem?.addEventListener("click", () => {
      openRecoverySettingsFromHome();
    });
    els.recoveryBundleOpenSystemAfterMint?.addEventListener("click", () => {
      openRecoverySettingsFromHome();
    });
    els.recoveryBundleDismiss?.addEventListener("click", () => {
      recoveryBundleNudgeDismissed = true;
      dismissRecoveryBundleNudge(safeLocalStorage(window), creatorKitCoverage);
      refreshRecoveryBundleNudge();
    });
    els.copyListingLinkButton?.addEventListener("click", () => {
      copyListingLink();
    });
    els.openLibraryButton.addEventListener("click", openLibrary);
    els.openMarketplaceButton?.addEventListener("click", openMarketplace);
    els.resetButton.addEventListener("click", resetForAnotherFile);
  }

  async function copyListingLink() {
    if (!lastListingShareLink) {
      return;
    }
    const copied = await copyTextToClipboard(lastListingShareLink);
    if (copied) {
      setStatus(say("creator.listing_link_copied"), "ok");
      return;
    }
    if (els.listingUriText) {
      try {
        const range = document.createRange();
        range.selectNodeContents(els.listingUriText);
        const selection = window.getSelection?.();
        selection?.removeAllRanges();
        selection?.addRange(range);
        setStatus(say("creator.press_ctrl_c_or_cmd_c_to_copy_the_selected"), "ok");
        return;
      } catch {
        // Fall through.
      }
    }
    setStatus(say("creator.select_and_copy_the_listing_link_from_the"), "err");
  }

  function onFile(file) {
    if (!file || submitting) return;
    showFeeReplacement();
    selectedFile = file;
    resumeTarget = null;
    libraryHandoffRevision = "";
    libraryHandoffActive = false;
    lastTargetUri = "";
    lastPublishedObjectUri = "";
    finalityPending = false;
    clearFailureDetails();
    listed = false;
    const mime = mediaTypeOfFile(file);
    const kind = protectionOfFile(file);
    const refusal = showFileCard(file, `${humanSize(file.size)} · ${mime}`, kind);
    const isMedia = kind === "media";
    els.previewSettings.classList.toggle("hidden", !isMedia);
    els.previewEnabled.checked = isMedia;
    els.previewControls.classList.toggle("hidden", !isMedia);
    setStatus(refusal, refusal ? "err" : "");
    refreshSubmitEnabled();
  }

  // Notes: docs/CREATOR_PAGE.md, "collectListing".
  async function collectListing() {
    const listing = {
      title: els.title.value.trim() || say("creator.protected_content"),
      description: els.desc.value.trim(),
      category: els.category.value.trim(),
      tags: [],
      adult: els.adultFlag.checked,
      licensing: { ai_training: els.aiLicensing.checked },
      legal_attestation: { owns_distribution_rights: els.legalAttest.checked },
    };
    if (customThumbnail) {
      listing.thumbnail = {
        mime: customThumbnail.type,
        bytes_base64: await fileToBase64(customThumbnail),
      };
    }
    listing.access_method = accessMethod;
    // The price scale is NOT here: it is a mint term and travels in
    // `protection`, beside the price it gives meaning to. It sat here while
    // the channel did, and the host rightly refuses a listing that carries it.
    if (accessMethod === "buy_and_resell") {
      listing.reseller_cut = resellerCutDeciPercent();
    }
    // A free mint creates no operative, so there is no royalty share to split.
    const royalties = isPaidMethod() ? collectRoyaltyUnits() : null;
    if (royalties) {
      listing.royalties = royalties;
    }
    return listing;
  }

  // Notes: docs/CREATOR_PAGE.md, "collectRoyaltyUnits".
  function collectRoyaltyUnits() {
    const validation = royaltySplitValidation(collectRoyaltyRows());
    if (!validation.ok) {
      throw new Error(validation.message);
    }
    return validation.royalties;
  }

  // Base64 without a data: URL round trip, and in chunks: a single
  // String.fromCharCode over a whole image blows the argument limit.
  async function fileToBase64(file) {
    const bytes = new Uint8Array(await file.arrayBuffer());
    let binary = "";
    for (let offset = 0; offset < bytes.length; offset += 0x8000) {
      binary += String.fromCharCode(...bytes.subarray(offset, offset + 0x8000));
    }
    return btoa(binary);
  }

  // -- Cover thumbnail: local preview only (see #thumb-drop's hint) --------

  function setCustomThumbnail(file) {
    if (!file || !file.type.startsWith("image/")) return;
    if (!file.size || file.size > COVER_MAX_BYTES) {
      els.thumbInput.value = "";
      els.thumbDropMeta.textContent = file.size
        ? say("creator.this_picture_has_count_a_cover_can_have_up_to", { count: humanSize(file.size) })
        : say("creator.this_picture_is_empty");
      return;
    }
    customThumbnail = file;
    els.thumbPreviewImg.src = URL.createObjectURL(file);
    els.thumbPreviewWrap.classList.remove("hidden");
    els.thumbDrop.classList.add("hidden");
  }

  function clearCustomThumbnail() {
    customThumbnail = null;
    els.thumbInput.value = "";
    els.thumbDropMeta.textContent = say("creator.click_or_drop");
    els.thumbPreviewWrap.classList.add("hidden");
    els.thumbDrop.classList.remove("hidden");
  }

  // -- Access method ---------------------------------------------------------

  function isPaidMethod() {
    return accessMethod === "buy_once" || accessMethod === "buy_and_resell";
  }

  function syncMethodUI() {
    els.methodGrid.querySelectorAll(".method").forEach((card) => {
      const selected = card.dataset.method === accessMethod;
      card.classList.toggle("sel", selected);
      card.setAttribute("aria-pressed", String(selected));
    });
    els.priceRow.classList.toggle("hidden", !isPaidMethod());
    els.resellField.classList.toggle("hidden", accessMethod !== "buy_and_resell");
    els.royaltyField.classList.toggle("hidden", !isPaidMethod());
    // What each method actually does on chain, since the difference is not
    // cosmetic: a free asset has no operative, so nobody buys it and access
    // comes from the channel instead.
    els.methodHint.textContent = {
      free: say("creator.free_mints_no_sale_and_no_access_token_the"),
      buy_once: say("creator.one_sale_per_copy_resale_is_not_offered"),
      buy_and_resell: say("creator.sold_then_resellable_below_you_choose_how_each"),
    }[accessMethod] || "";
    refreshSubmitEnabled();
  }

  // Notes: docs/CREATOR_PAGE.md, "addRoyaltyRow".

  function addRoyaltyRow(address, percent, isProtocol = false) {
    const row = document.createElement("div");
    row.className = "royalty-row";
    // The protocol's share is minted by the contracts themselves; it is shown
    // so the running total means something, and never sent as a payee.
    if (isProtocol) {
      row.dataset.protocol = "true";
    }
    const addr = document.createElement("input");
    addr.type = "text";
    addr.className = "ry-addr";
    addr.placeholder = say("creator.0x_payee_address");
    addr.value = address || "";
    const pct = document.createElement("input");
    pct.type = "number";
    pct.className = "ry-pct";
    pct.min = "0";
    pct.max = String(ROYALTY_TOTAL_TARGET_PERCENT);
    pct.step = "0.1";
    pct.placeholder = "%";
    const initialPercent = percent != null && percent !== "" ? String(percent) : "";
    pct.value = initialPercent;
    pct.dataset.lastValue = initialPercent || "0";
    const del = document.createElement("button");
    del.type = "button";
    del.className = "ry-del";
    del.textContent = "×";
    del.title = say("creator.remove_payee");
    del.setAttribute("aria-label", say("creator.remove_payee"));
    del.addEventListener("click", (event) => {
      row.remove();
      refreshRoyaltyTotal();
      // Pressed with the keyboard: it goes on at the button that adds one.
      if (event.detail === 0) document.getElementById("royalty-add")?.focus();
    });
    if (isProtocol) {
      // The contracts mint this share from CentralStorage.protocolShares()
      // whatever the creator does, so an input that accepted edits would be
      // lying — and an edit would silently change what the other rows have to
      // come to. Shown, counted in the total, and fixed.
      addr.readOnly = true;
      pct.readOnly = true;
      del.disabled = true;
      del.title = say("creator.the_protocol_share_is_set_by_the_contract");
      row.append(addr, pct, del);
    } else {
      addr.addEventListener("input", refreshRoyaltyTotal);
      pct.addEventListener("input", refreshRoyaltyTotal);
      pct.addEventListener("change", () => enforceRoyaltyCap(pct));
      row.append(addr, pct, del);
    }
    els.royaltyRows.appendChild(row);
    refreshRoyaltyTotal();
  }

  function seedDefaultRoyaltyRows() {
    els.royaltyRows.innerHTML = "";
    addRoyaltyRow(say("creator.you"), DEFAULT_CREATOR_ROYALTY_PERCENT);
    addRoyaltyRow("Elacity", DEFAULT_PROTOCOL_ROYALTY_PERCENT, true);
  }

  function collectRoyaltyRows() {
    return Array.from(els.royaltyRows.querySelectorAll(".royalty-row"))
      .map((row) => ({
        address: row.querySelector(".ry-addr").value.trim(),
        royalty: row.querySelector(".ry-pct").value,
        protocol: row.dataset.protocol === "true",
      }));
  }

  // Reverts a percent field to its last accepted value if the committed edit
  // (on blur/enter, not every keystroke — so typing isn't interrupted) would
  // push the group total over 100%, and says so plainly rather than clamping
  // the number to whatever happened to fit.
  function enforceRoyaltyCap(pctInput) {
    const { overLimit } = summarizeRoyaltyRows(collectRoyaltyRows());
    if (!overLimit) {
      pctInput.dataset.lastValue = pctInput.value || "0";
      // Always re-render on commit, not just on rejection: a `change` event
      // can fire without a preceding `input` (e.g. a scripted value set), and
      // without this an earlier rejection message would linger stale.
      refreshRoyaltyTotal();
      return;
    }
    pctInput.value = pctInput.dataset.lastValue || "0";
    refreshRoyaltyTotal();
    els.royaltyTotal.textContent = say("creator.that_amount_would_push_the_total_over_100");
    els.royaltyTotal.className = "royalty-total bad";
  }

  function refreshRoyaltyTotal() {
    const rows = collectRoyaltyRows();
    if (!rows.length) {
      els.royaltyTotal.textContent = "";
      els.royaltyTotal.className = "royalty-total";
      refreshSubmitEnabled();
      return;
    }
    // A free item has no shares to split.
    const validation = isPaidMethod() ? royaltySplitValidation(rows) : { ok: true };
    const { sum, ok, overLimit } = summarizeRoyaltyRows(rows);
    let text;
    let variant = "";
    if (!validation.ok) {
      text = validation.message;
      variant = "bad";
    } else if (overLimit) {
      text = say("creator.total_royalty_is_sum_must_not_exceed_100", { sum: sum.toFixed(1) });
      variant = "bad";
    } else if (ok) {
      text = say("creator.total_royalty_is_100");
      variant = "ok";
    } else {
      text = say("creator.total_royalty_is_sum_of_100", { sum: sum.toFixed(1) });
    }
    els.royaltyTotal.textContent = text;
    els.royaltyTotal.className = `royalty-total ${variant}`.trim();
    refreshSubmitEnabled();
  }

  // -- Submission gate -------------------------------------------------------

  // Asks the host which channels this creator may publish into, and what a
  // sale may be priced in.
  //
  // The host resolves the account itself, so this page never names one -- it
  // could only name the wrong one, and a list for the wrong account is a list
  // of channels the mint would refuse.
  async function loadChannels() {
    const response = await fetch("/api/creator/channels", {
      // The same launch token every other call from this page carries: the
      // capability comes from the token, never from the route.
      headers: { accept: "application/json", "x-elastos-home-token": homeToken },
    });
    if (!response.ok) throw new Error(say.english("creator.channel_list_unavailable"));
    const answer = await response.json();
    offeredChannels = Array.isArray(answer.channels) ? answer.channels : [];
    const previousToken = selectedPayToken();
    offeredPayTokens = Array.isArray(answer.payTokens) ? answer.payTokens : [];
    renderPayTokens(previousToken);
    renderPools(mintPoolChoices(answer.pools));
    if (typeof answer.reason === "string" && answer.reason) {
      offerChannelRecheck();
      renderChannels(channelBlockerHint(answer.reason), say("creator.not_available_yet"));
      return;
    }
    if (answer.needsApproval) {
      els.channelApprove.classList.remove("hidden");
      renderChannels(
        say("creator.allow_the_channel_list_to_see_the_channels"),
        say("creator.not_available_yet"),
      );
      return;
    }
    if (answer.unavailable) {
      renderChannels(
        say("creator.channel_list_unavailable_type_the_address"),
        say("creator.unavailable"),
      );
      return;
    }
    els.channelApprove.classList.add("hidden");
    renderChannels(
      answer.stale
        ? say("creator.showing_the_last_channel_list_this_home_saw")
        : say("creator.where_this_publishes"),
    );
  }

  // The approval button becomes the way back once there is something to do
  // elsewhere, so a creator never reloads the page to see whether it worked.
  function offerChannelRecheck() {
    els.channelApprove.classList.remove("hidden");
    els.channelApprove.textContent = say("creator.check_again");
    els.channelApprove.dataset.recheck = "true";
  }

  // `emptyLabel` is what the closed select reads when there is nothing to
  // offer. It matters: "No channels found" is a different statement from "the
  // list is not switched on", and only one of them is the creator's problem.
  function renderChannels(hint, emptyLabel = say("creator.no_channels_found")) {
    const chosen = els.channel.value;
    els.channel.replaceChildren();
    const placeholder = document.createElement("option");
    placeholder.value = "";
    placeholder.textContent = offeredChannels.length
      ? say("creator.choose_a_channel")
      : emptyLabel;
    els.channel.append(placeholder);
    for (const channel of offeredChannels) {
      const option = document.createElement("option");
      option.value = channel.address;
      // The name is the directory's, the address is what is published into.
      // Both are shown so a creator can tell two similarly named channels
      // apart.
      option.textContent = channel.name
        ? `${channel.name} — ${shortAddress(channel.address)}`
        : channel.address;
      els.channel.append(option);
    }
    const manual = document.createElement("option");
    manual.value = MANUAL_CHANNEL_VALUE;
    manual.textContent = say("creator.type_an_address");
    els.channel.append(manual);
    // Keep a selection the creator already made across a refresh.
    if (chosen) {
      els.channel.value = chosen;
    }
    els.channelManual.classList.toggle(
      "hidden",
      els.channel.value !== MANUAL_CHANNEL_VALUE,
    );
    els.channelHint.textContent = hint;
    refreshSubmitEnabled();
  }

  // The currencies the host offers, in its order: the first is the default,
  // which is a product decision the host makes rather than this page.
  function renderPayTokens(previousToken) {
    const retainedToken = previousToken && offeredPayTokens.find((token) =>
      token.address === previousToken.address && token.decimals === previousToken.decimals
    );
    if (previousToken && !retainedToken) els.priceInput.value = "";
    if (!offeredPayTokens.length) {
      // Nothing to price in, and nothing this page may invent: say so where
      // the creator is looking rather than refusing at the end.
      els.currency.replaceChildren();
      const none = document.createElement("option");
      none.value = "";
      none.textContent = say("creator.unavailable");
      els.currency.append(none);
      refreshSubmitEnabled();
      return;
    }
    els.currency.replaceChildren();
    for (const token of offeredPayTokens) {
      const option = document.createElement("option");
      option.value = token.symbol;
      option.textContent = token.symbol;
      els.currency.append(option);
    }
    // A chosen currency that is not offered any more leaves the field empty.
    // The amount beside it was meant in that one and in no other.
    els.currency.value = retainedToken?.symbol || chosenCurrency || offeredPayTokens[0].symbol;
    refreshSubmitEnabled();
  }

  // Plan B POOL-MINT: the pools this Home mints into. Shown whenever at least one
  // connected hosting pool is available so creators can see and confirm it.
  function renderPools(pools) {
    if (!els.poolSelect || !els.poolRow) {
      return;
    }
    const previousPoolDid = els.poolSelect.value;
    offeredPools = pools;
    poolsReady = true;
    els.poolSelect.replaceChildren();
    for (const pool of pools) {
      const option = document.createElement("option");
      option.value = pool.poolDid;
      option.textContent = pool.label;
      els.poolSelect.append(option);
    }
    if (pools.length > 0) {
      const retained = pools.find((pool) => pool.poolDid === previousPoolDid);
      els.poolSelect.value = retained ? retained.poolDid : pools[0].poolDid;
    }
    els.poolRow.classList.toggle("hidden", poolRowHidden(pools));
    if (pools.length && confirmedPoolMessage) {
      setStatus(confirmedPoolMessage, "ok");
      confirmedPoolMessage = "";
    }
    els.poolReadiness?.classList.toggle("hidden", pools.length > 0 || Boolean(confirmedPoolMessage));
    els.poolRefresh.classList.toggle("hidden", !confirmedPoolMessage);
    refreshSubmitEnabled();
  }

  function selectedPoolDid() {
    if (!els.poolSelect || els.poolRow?.classList.contains("hidden")) {
      return "";
    }
    return els.poolSelect.value || "";
  }

  function shortAddress(address) {
    return `${address.slice(0, 6)}…${address.slice(-4)}`;
  }

  // The channel this publishes into. The sentinel reveals a typed address,
  // which is the fallback for a channel the directory has not surfaced -- the
  // server verifies whatever is chosen either way.
  function selectedChannel() {
    const value = els.channel ? els.channel.value : "";
    if (value === MANUAL_CHANNEL_VALUE) {
      const typed = (els.channelManualInput.value || "").trim().toLowerCase();
      return EVM_ADDRESS_RE.test(typed) ? typed : "";
    }
    return EVM_ADDRESS_RE.test(value) ? value : "";
  }

  // The token a sale is priced in, and what its price means. Offered by the
  // host from configuration, so the form never invents a token the mint would
  // not settle in -- which is how a six-decimal price once reached an
  // eighteen-decimal mint.
  function selectedPayToken() {
    const selected = els.currency ? els.currency.value : "";
    // A free mint has no price, so it has no currency to choose.
    if (!selected && !isPaidMethod()) return offeredPayTokens[0] || null;
    return resolveOfferedPayToken(offeredPayTokens, selected);
  }

  function resellerCutDeciPercent() {
    // A browser gives "" for letters in a number field, too.
    return els.resellerCut.validity?.badInput ? NaN : resellerCutOf(els.resellerCut.value);
  }

  // The contract refuses a larger share. Caught here so the creator sees the
  // field rather than a failed mint.
  function validResellerCut() {
    if (accessMethod !== "buy_and_resell") {
      return true;
    }
    return resellerCutFits(resellerCutDeciPercent());
  }

  function validCopiesAndPrice() {
    // Nowhere to publish is not a mint. The server refuses one too, so this is
    // the form saying so first rather than the only thing saying so.
    const channel = selectedChannel();
    if (!channel) {
      return null;
    }
    // Until the host says what a sale may be priced in, there is no scale to
    // price in. Guessing one is how a six-decimal amount reached an
    // eighteen-decimal mint, so the form waits instead.
    const token = selectedPayToken();
    if (!token) {
      return null;
    }
    const chainTerms = { channel, payToken: token.address, poolDid: selectedPoolDid() };
    // A free mint sells nothing, so there is no supply to set and no price to
    // read: both are zero, and the chain call encodes neither.
    if (!isPaidMethod()) {
      return { copies: "0x0", price: "0", ...chainTerms };
    }
    try {
      const copies = decimalIntegerToHexQuantity(els.copiesInput.value);
      // Scaled only to CHECK it: an amount more precise than its token is
      // refused here so a creator sees it while typing rather than after
      // pressing Protect. The result is discarded -- what is sent is the
      // amount itself, and the host does the conversion that counts.
      scaleAmountToBaseUnits(els.priceInput.value, token.decimals, token.symbol);
      return { copies, price: els.priceInput.value.trim(), ...chainTerms };
    } catch {
      return null;
    }
  }

  function refreshSubmitEnabled() {
    els.resellerCutHint.textContent = resaleSharesText(resellerCutDeciPercent());
    const source = selectedFile || resumeTarget;
    els.submitButton.disabled = protectSubmitDisabled({
      submitting,
      finalityPending,
      listed,
      sourceReady: Boolean(source),
      fileRefusal: source ? Boolean(fileTypeRefusal(source.name)) : false,
      termsValid: Boolean(validCopiesAndPrice()),
      resellerValid: validResellerCut(),
      royaltiesValid: !isPaidMethod() || royaltySplitValidation(collectRoyaltyRows()).ok,
      poolReady: poolsReady && offeredPools.length > 0,
    });
  }

  // Notes: docs/CREATOR_PAGE.md, "setStage".

  function setStage(name, state) {
    if (state === "active") activeStageName = name;
    const li = els.progressSteps.querySelector(`li[data-stage="${name}"]`);
    if (!li) return;
    // Keep the card's visibility choice when progress changes or resets.
    li.classList.remove("active", "done", "err");
    if (state) li.classList.add(state);
  }

  // Paint what the server's journal says, rather than what this page guessed.
  // "pending" leaves the dot untouched: a stage the server has not started is
  // not a stage this page should mark, and blanking it would undo "analyze",
  // which the server does not describe at all.
  function applyServerProgress(progress) {
    const mapped = stagesFromProgress(progress);
    const readiness = custodyMintReadinessText(progress?.custody_redundancy);
    let note = els.progressSteps.parentElement.querySelector("[data-custody-readiness]");
    if (readiness && !note) {
      note = document.createElement("p");
      note.dataset.custodyReadiness = "";
      els.progressSteps.parentElement.append(note);
    }
    if (note) { note.textContent = readiness; note.hidden = !readiness; }
    if (!mapped.length) return;
    // Notes: docs/CREATOR_PAGE.md, "setStage, 2".
    setStage("transcode", "done");
    for (const stage of mapped) {
      if (stage.state === "pending") continue;
      setStage(stage.name, stage.state);
    }
  }

  function resetStages() {
    activeStageName = "";
    els.progressSteps.parentElement.querySelector("[data-custody-readiness]")?.remove();
    ["analyze", "transcode", "encrypt", "publish", "public_metadata", "assemble"].forEach((stage) =>
      setStage(stage, ""),
    );
  }

  function setStatus(text, kind) {
    els.statusText.textContent = say.again(text || "");
    els.statusText.className = `status${kind ? ` ${kind}` : ""}`;
  }

  async function protectAndList() {
    const source = selectedFile || resumeTarget;
    if (
      finalityPending ||
      submitting ||
      !source ||
      fileTypeRefusal(source.name)
    ) {
      return;
    }
    if (!poolsReady || offeredPools.length === 0) {
      setStatus(say("creator.connect_a_hosting_pool_before_uploading_this"), "err");
      return;
    }
    const terms = validCopiesAndPrice();
    if (!terms) return;
    // An empty field takes the name that stands in it. Spaces are no name.
    if (els.title.value && !els.title.value.trim()) {
      setStatus(say("creator.give_this_listing_a_title"), "err");
      els.title.focus();
      return;
    }
    if (isPaidMethod()
      && !displayedCurrencyMatchesTerms(offeredPayTokens, els.currency ? els.currency.value : "", terms)) {
      setStatus(say("creator.displayed_currency_does_not_match_the"), "err");
      return;
    }
    finalityPending = true;
    submitting = true;
    refreshSubmitEnabled();
    refreshRecoveryBundleNudge();
    setStatus("");
    clearFailureDetails();

    let targetUri = "";
    try {
      terms.listing = await collectListing();
      // "Analyze source" covers everything up to and including the upload:
      // this client did inspect the file (mediaTypeOfFile/protectionOfFile)
      // and transport it to Library storage.
      setStage("analyze", "active");
      if (selectedFile) {
        const roots = await providerApi("roots", {});
        const homeRoot = (roots.roots || []).find((root) => root.id === "home");
        if (!homeRoot) {
          throw new Error(say.english("creator.could_not_find_your_library_folder"));
        }
        targetUri = targetUriFor(homeRoot.uri, selectedFile.name);
        // Held so a recovery action can name the same object without
        // recomputing it from a file input the creator may have changed since.
        lastTargetUri = targetUri;
        const mime = mediaTypeOfFile(selectedFile);
        const plan = uploadPlan(selectedFile.size);
        setStatus(
          plan.mode === "single"
            ? say("creator.uploading_name", { name: selectedFile.name })
            : say("creator.uploading_name_in_parts", { name: selectedFile.name }),
        );
        await uploadObject({ uri: targetUri, file: selectedFile, mime });
      } else {
        // A continued mint: its file is already in the Library.
        targetUri = resumeTarget.uri;
        lastTargetUri = targetUri;
      }
      // A freshly picked file is a new mint: the host sets any unfinished
      // attempt at it aside first. Everything after this first request --
      // polls, "Check again" -- continues the attempt it started.
      terms.newAttempt = Boolean(selectedFile);
      const continued = { ...terms, newAttempt: false };
      retryLast = () => publishWithProgress(targetUri, continued);
      setStage("analyze", "done");
    } catch (error) {
      submitting = false;
      finalityPending = false;
      refreshSubmitEnabled();
      throw error;
    }
    submitting = false;
    await publishWithProgress(targetUri, terms);
  }

  // Everything after the file is in the Library: the publish itself, with the
  // server's own account of how far it has got painted while it runs. Shared by
  // a fresh protect and a resume, which differ only in what the request says
  // about terms.
  async function publishWithProgress(targetUri, terms) {
    if (submitting) return;
    submitting = true;
    refreshSubmitEnabled();
    setStatus("");
    clearFailureDetails();
    try {
      // Notes: docs/CREATOR_PAGE.md, "setStage, 3".
      setStage("encrypt", "active");
      setStatus(say("creator.protecting_and_listing"));
      progressPoll = window.setInterval(() => {
        // Never allowed to disturb the publish: a failed poll means this tick
        // says nothing, not that the publish is in trouble. The next tick, or
        // the response itself, carries the truth.
        providerApi("publish_progress", { uri: targetUri })
          .then((data) => applyServerProgress(data?.progress))
          .catch(() => {});
      }, PENDING_POLL_INTERVAL_MS);
      const published = await publishUntilSettled(targetUri, terms);
      // A returned listing is the proof for all three server stages at once:
      // the escrow settled, the ciphertext is verifiably available, and the
      // listing projected. "publish" is no longer exempt from this.
      setStage("encrypt", "done");
      setStage("publish", "done");
      setStage("public_metadata", "done");
      setStage("assemble", "done");

      const mintId = published?.content_security?.mint_id || "";
      lastPublishedObjectUri = String(published?.object?.uri || "").trim();
      resumeTarget = null;
      showSuccess(mintId, settledFrom(published?.content_security), listingShareLink(published?.content_security, published), published?.content_security?.custody_redundancy);
    } finally {
      if (progressPoll !== null) {
        window.clearInterval(progressPoll);
        progressPoll = null;
      }
      submitting = false;
      refreshSubmitEnabled();
    }
  }

  // Notes: docs/CREATOR_PAGE.md, "publishUntilSettled".
  async function publishUntilSettled(targetUri, terms) {
    let phase = null;
    let attempt = terms;
    for (;;) {
      try {
        return await publishWithRevisionRetry(targetUri, attempt);
      } catch (error) {
        // Only the first request starts a new mint; the rest continue it.
        attempt = { ...terms, newAttempt: false };
        const pending = error?.pending;
        if (!pending) {
          throw error;
        }
        // Before any decision about whether to keep asking. The answer carries
        // the journal's own account of how far this got, and that account is
        // true whether or not this page goes on polling -- showing a settled
        // escrow as still running, because the budget happened to be spent, is
        // how a finished stage came to look unfinished.
        applyServerProgress(error.progress);
        showFeeReplacement(pending.feeReplacementEffectId, targetUri);
        phase = pendingPhase(phase, pending, Date.now());
        if (phase.waitedMs >= pendingBudgetMs(phase)) {
          // Say what actually happened: this page stopped asking. The wait may
          // well be over by now, and claiming otherwise from a stale answer is
          // what told a creator to approve a transaction that had settled.
          error.pollingPaused = phase;
          throw error;
        }
        setStatus(pendingStatusText(pending, phase.waitedMs));
        await sleep(PENDING_POLL_INTERVAL_MS);
      }
    }
  }

  function pendingStatusText(pending, waitedMs) {
    const seconds = Math.round(waitedMs / 1000);
    const elapsed = seconds >= 5 ? ` (${seconds}s)` : "";
    if (pending.awaitsPerson) {
      const where = pending.connectorId || say("creator.your_wallet");
      return say("creator.waiting_for_you_to_approve_this_transaction", { where, elapsed });
    }
    if (pending.reason === "handoff_listing") {
      return say("creator.custody_homes_are_retaining_the_listing_for", { elapsed });
    }
    if (pending.finality) {
      return finalityWaitText(pending, Date.now());
    }
    if (pending.reason === "chain_settlement") {
      return say("creator.approved_waiting_for_the_network_to_confirm", { elapsed });
    }
    return say("creator.completing_the_wallet_approval_elapsed", { elapsed });
  }

  function sleep(ms) {
    return new Promise((resolve) => setTimeout(resolve, ms));
  }

  async function publishWithRevisionRetry(targetUri, terms) {
    const stat = await providerApi("stat", { uri: targetUri });
    const boundRevision = revisionForPublish(
      libraryHandoffActive,
      libraryHandoffRevision,
      stat.object?.revision,
    );
    try {
      return await publishOnce(targetUri, boundRevision, terms);
    } catch (error) {
      if (libraryHandoffActive || !/revision/i.test(String(error?.message || ""))) {
        throw error;
      }
      const freshStat = await providerApi("stat", { uri: targetUri });
      const freshRevision = revisionForPublish(
        libraryHandoffActive,
        libraryHandoffRevision,
        freshStat.object?.revision,
      );
      return await publishOnce(targetUri, freshRevision, terms);
    }
  }

  async function publishOnce(targetUri, revision, terms) {
    const response = await providerApiEnvelope(
      "publish",
      terms.resume
        ? buildResumeBody({ uri: targetUri, ifRevision: revision })
        : buildPublishBody({
          uri: targetUri,
          ifRevision: revision,
          copies: terms.copies,
          price: terms.price,
          channel: terms.channel,
          payToken: terms.payToken,
          listing: terms.listing,
          newAttempt: terms.newAttempt,
          poolDid: terms.poolDid,
        }),
    );
    if (response.status === "error") {
      const message = response.message || say("creator.protecting_this_file_failed");
      const error = new Error(message);
      // The actionable sentence the server puts beneath the stable one. Set
      // before any branch below returns, so every failure carries it.
      if (response.detail) {
        error.detail = String(response.detail);
      }
      // Typed refusals an app can act on rather than re-read.
      if (response.wallet_default) {
        error.walletDefault = response.wallet_default;
      }
      if (response.wallet_drift) {
        error.walletDrift = response.wallet_drift;
      }
      if (response.code === "custody_handoff_recovery_required" &&
          typeof response.provisioning_id === "string" && /^[0-9a-f]{64}$/.test(response.provisioning_id)) {
        error.handoffRecovery = response.provisioning_id;
        throw error;
      }
      const attemptConflict = attemptConflictFrom(response);
      if (attemptConflict) {
        error.attemptConflict = attemptConflict;
      }
      // A mint already on record, with what this page may offer to do about it.
      const creatorMint = creatorMintFrom(response);
      if (creatorMint) {
        error.creatorMint = creatorMint;
      }
      // The public metadata stage refused before any approval was raised; its
      // progress names that stage as the failed one.
      const poolNodeRefused = poolNodeRefusedFrom(response);
      if (poolNodeRefused) {
        error.poolNodeRefused = poolNodeRefused;
      }
      const publicMetadata = publicMetadataFailure(response);
      if (publicMetadata) {
        error.publicMetadata = publicMetadata;
        error.progress = response.public_metadata.progress;
        if (!error.detail && response.public_metadata.detail) {
          error.detail = String(response.public_metadata.detail);
        }
      }
      // A closed approval is terminal, and deliberately NOT read as pending:
      // polling on it would wait out the whole budget for something that can
      // never complete.
      if (response.approval_closed) {
        error.approvalClosed = response.approval_closed;
        throw error;
      }
      const pending = effectPendingFrom(response);
      if (pending) {
        error.pending = pending;
        // Rides the pending answer, which is the poll response — see
        // RuntimeCustodyEffectPending's own note on why it is not a second
        // channel.
        error.progress = response.effect_pending.progress;
      }
      throw error;
    }
    return response.data || {};
  }

  // Notes: docs/CREATOR_PAGE.md, "showSuccess".
  function showSuccess(mintId, settled, shareLink = "", redundancy = null) {
    showFeeReplacement();
    listed = true;
    finalityPending = false;
    refreshRecoveryBundleNudge();
    lastListingShareLink = String(shareLink || listingShareLink({ mint_id: mintId }, null)).trim();
    if (els.copyListingLinkButton) {
      els.copyListingLinkButton.classList.toggle("hidden", !lastListingShareLink);
      els.copyListingLinkButton.disabled = !lastListingShareLink;
    }
    if (els.openMarketplaceButton) {
      els.openMarketplaceButton.classList.toggle("hidden", !lastListingShareLink);
      els.openMarketplaceButton.disabled = !lastListingShareLink;
    }
    if (settled && settled.before) {
      setStatus(say("creator.already_listed"), "ok");
      els.successTitle.textContent = say("creator.already_listed");
      els.successDetail.textContent = settledDetail(settled);
      els.successDetail.hidden = false;
    } else {
      setStatus(say("creator.listed_for_sale"), "ok");
      els.successTitle.textContent = say("creator.listed_for_sale");
      els.successDetail.textContent = "";
      els.successDetail.hidden = true;
    }
    const readiness = custodyMintReadinessText(redundancy);
    els.custodyStatus.textContent = readiness;
    els.custodyStatus.hidden = !readiness;
    els.checkCustody.hidden = !readiness;
    els.checkCustody.disabled = false;
    const sourceUri = lastTargetUri;
    els.checkCustody.onclick = async () => {
      els.checkCustody.disabled = true;
      const buttonAction = els.checkCustody.onclick;
      let observation;
      try {
        const answer = await providerApi("publish_progress", { uri: sourceUri, custody_mint_id: mintId });
        observation = answer?.custody_redundancy;
      } catch { /* The mint observation remains available while its holders are offline. */ }
      if (!listed || els.checkCustody.onclick !== buttonAction) return;
      els.custodyStatus.textContent = custodyMintReadinessText(observation) ||
        custodyMintReadinessText({ ...redundancy, catch_up: "unknown" });
      els.checkCustody.disabled = false;
    };
    els.mintIdText.textContent = mintId ? say("creator.listing_mint_id", { mintId }) : "";
    if (els.listingUriText) {
      els.listingUriText.textContent = lastListingShareLink;
      els.listingUriText.hidden = !lastListingShareLink;
      els.listingUriText.classList.toggle("hidden", !lastListingShareLink);
    }
    els.successPanel.classList.remove("hidden");
    refreshSubmitEnabled();
  }

  // Seconds since the epoch, as the mint journal records it.
  function settledDetail(settled) {
    const when = Number(settled.at);
    const on = Number.isFinite(when) && when > 0
      ? ` ${say("creator.on_value", { value: new Date(when * 1000).toLocaleString(elastosWords.locale()) })}`
      : "";
    const tx = settled.transactionHash
      ? ` ${say("creator.transaction_transaction_hash", { transactionHash: settled.transactionHash })}`
      : "";
    // A settled mint is never refused over a changed transaction default --
    // the chain effect is done -- so naming the account it minted on is the
    // only way a creator who has switched wallets since can see that this
    // listing is not on the account they would pick today.
    const seller = settled.sellerAddress
      ? ` ${say("creator.it_was_minted_on_seller_address", { sellerAddress: settled.sellerAddress })}`
      : "";
    return say("creator.this_file_was_already_minted_on_so_nothing", { on, seller, tx });
  }


  // Reached only after the poll budget is spent, so this is "still waiting",
  // not "your turn and nobody told you". The Protect step stays in its
  // in-progress state and the file, copies and price stay in place, so
  // protecting the same file again picks the same mint back up — the mint
  // keeps its identity across retries, which is what makes that safe.
  function showPending(pending, error) {
    finalityPending = true;
    refreshSubmitEnabled();
    // This page stopped asking; that is not the same as the wait still being
    // on. The last answer is as old as the moment polling stopped, and stating
    // it as current is how a creator was told to approve a transaction that had
    // already settled on chain. Say what is actually known -- what it was
    // waiting for, and that checking paused -- and offer to look again.
    const paused = Boolean(error && error.pollingPaused);
    const where = pending && pending.connectorId ? pending.connectorId : say("creator.your_wallet");
    const was =
      pending && pending.awaitsPerson
        ? say("creator.an_approval_in_where", { where })
        : pending?.reason === "handoff_listing"
          ? say("creator.custody_homes_to_retain_the_listing_for")
        : pending && pending.finality
          ? say("creator.the_network_to_finalize_the_confirmed")
          : say("creator.the_network_to_confirm_the_transaction");
    if (paused) {
      setStatus(
        say("creator.checking_paused_the_last_thing_this_was", { was }),
      );
    } else if (pending && pending.awaitsPerson) {
      setStatus(say("creator.waiting_for_was_the_listing_continues_on_its", { was }));
    } else if (pending?.reason === "handoff_listing") {
      setStatus(say("creator.custody_homes_are_retaining_the_listing_for_2"));
    } else if (pending && pending.finality) {
      setStatus(finalityWaitText(pending, Date.now()));
    } else {
      setStatus(say("creator.the_transaction_is_approved_and_the_network"));
    }
    clearFailureDetails();
    renderFailureDetails(error);
    renderResumeAction();
    showFeeReplacement(pending?.feeReplacementEffectId, lastTargetUri);
  }

  function showFeeReplacement(effectId, uri) {
    if (effectId && uri && feeReplacement?.effectId === effectId && feeReplacement.uri === uri) return;
    const panel = document.querySelector("#fee-replacement");
    if (!panel) return;
    panel.hidden = !effectId || !uri;
    const form = panel.querySelector("form");
    form.reset();
    form.querySelector("button").disabled = false;
    form.querySelector("[role=status]").textContent = "";
    panel.open = false;
    const pending = panel.hidden ? null : { effectId, uri };
    feeReplacement = pending;
    form.onsubmit = pending ? async (event) => {
      event.preventDefault();
      const button = form.querySelector("button");
      if (button.disabled || feeReplacement !== pending || lastTargetUri !== uri) return;
      const status = form.querySelector("[role=status]");
      const replacementHash = form.elements.replacement_hash.value.trim();
      if (!/^0x[0-9a-fA-F]{64}$/.test(replacementHash)) {
        status.textContent = say("creator.enter_a_transaction_hash_with_0x_followed_by");
        return;
      }
      button.disabled = true;
      status.textContent = say("creator.checking_the_replacement_transaction");
      try {
        const response = await fetch("/api/apps/protected-content/fee-replacement", {
          method: "POST",
          headers: { "content-type": "application/json", "x-elastos-home-token": homeToken },
          body: JSON.stringify({ effect_id: effectId, replacement_hash: replacementHash }),
        });
        const body = await response.json();
        if (!response.ok || body.status !== "verified") {
          if (feeReplacement !== pending) return;
          status.textContent = feeReplacementStatusCopy(body);
          button.disabled = false;
          return;
        }
      } catch {
        if (feeReplacement !== pending) return;
        status.textContent = feeReplacementStatusCopy(null);
        button.disabled = false;
        return;
      }
      if (feeReplacement !== pending || lastTargetUri !== uri) return;
      status.textContent = say("creator.replacement_verified_checking_the_listing");
      // The active publish already checks this effect. A paused one uses the
      // same retry that Check again uses.
      if (!submitting && retryLast) {
        try {
          await retryLast();
        } catch (error) {
          if (error?.pending) showPending(error.pending, error);
          else showFailure(error);
        }
      }
    } : null;
  }

  // Resuming is protecting the same file again, which picks the same mint back
  // up: the mint keeps its identity across retries, so this raises no second
  // effect and signs nothing new. That is what makes offering it safe, and it
  // is what the old message asked the creator to do by hand.
  function renderResumeAction(label = say("creator.check_again")) {
    const retry = retryLast;
    if (!retry) return;
    const resume = document.createElement("button");
    resume.className = "btn";
    resume.type = "button";
    resume.textContent = label;
    resume.addEventListener("click", () => {
      resume.disabled = true;
      void Promise.resolve(retry())
        .catch((error) => {
          if (error?.pending) showPending(error.pending, error);
          else showFailure(error);
        })
        .finally(() => {
          resume.disabled = false;
        });
    });
    els.recoveryActions.append(resume);
    els.recoveryActions.classList.remove("hidden");
  }

  // Notes: docs/CREATOR_PAGE.md, "failedStageFrom".
  function failedStageFrom(progress) {
    const mapped = stagesFromProgress(progress);
    if (!mapped.length) return activeStageName;
    const explicit = mapped.find((stage) => stage.state === "err");
    if (explicit) return explicit.name;
    const unfinished = mapped.find((stage) => stage.state !== "done");
    return unfinished ? unfinished.name : activeStageName;
  }

  function clearFailureDetails() {
    els.failureDetailsList.replaceChildren();
    els.failureDetails.classList.add("hidden");
    els.failureDetails.open = false;
    els.recoveryActions.replaceChildren();
    els.recoveryActions.classList.add("hidden");
  }

  function renderFailureDetails(error) {
    const rows = failureDetailRows(error);
    if (!rows.length) return;
    for (const row of rows) {
      const term = document.createElement("dt");
      term.textContent = row.label;
      const description = document.createElement("dd");
      description.textContent = row.value;
      els.failureDetailsList.append(term, description);
    }
    els.failureDetails.classList.remove("hidden");
  }

  // Only offer what there is a working operation behind. A button that
  // explains itself and then does nothing is worse than no button, and the
  // three blocked states genuinely differ: one can be discarded, one is
  // waiting on an approval that is already out, and one is simply done.
  function renderRecoveryActions(error) {
    if (!lastTargetUri) return;
    const actions = recoveryActionsFor(error);
    // Nothing was raised for approval, so asking for the same publish again
    // is the way on.
    if (actions.includes("retry")) {
      renderResumeAction(error?.attemptConflict?.canResume ? say("creator.resume") : undefined);
      return;
    }
    // The earlier attempt is the one that holds this file now, so the way on
    // is to finish it at its own terms rather than a dead end.
    if (actions.includes("resume")) {
      const targetUri = lastTargetUri;
      const name = resumeTarget?.name || selectedFile?.name || targetUri.split("/").pop();
      const resume = document.createElement("button");
      resume.className = "btn";
      resume.type = "button";
      resume.textContent = say("creator.resume_the_earlier_attempt");
      resume.addEventListener("click", () => {
        void resumeRecorded({ uri: targetUri, name });
      });
      els.recoveryActions.append(resume);
      els.recoveryActions.classList.remove("hidden");
    }
    // Whatever stopped this attempt, setting it aside and protecting again is
    // always open -- except for a mint that is already listed.
    if (!actions.includes("start_over")) return;
    const targetUri = lastTargetUri;
    const sourceFile = selectedFile;
    const discard = document.createElement("button");
    discard.className = "btn";
    discard.type = "button";
    discard.textContent = say("creator.start_over");
    discard.addEventListener("click", () => {
      void discardAndRetry(discard, targetUri, sourceFile);
    });
    if (error?.attemptConflict?.reason !== "transaction_reverted") {
      const warning = document.createElement("p");
      warning.className = "hint";
      warning.textContent =
        say("creator.check_wallet_first_if_you_already_confirmed");
      els.recoveryActions.append(warning);
    }
    els.recoveryActions.append(discard);
    els.recoveryActions.classList.remove("hidden");
  }

  async function discardAndRetry(button, targetUri, sourceFile) {
    if (submitting || button.disabled || selectedFile !== sourceFile || lastTargetUri !== targetUri) return;
    if (!validCopiesAndPrice()) {
      setStatus(say("creator.enter_valid_copies_and_a_price_before"), "err");
      return;
    }
    // Once the earlier attempt is set aside, a refusal comes too late.
    const split = royaltySplitValidation(collectRoyaltyRows());
    if (!validResellerCut() || (isPaidMethod() && !split.ok)) {
      setStatus(validResellerCut() ? split.message : resaleSharesText(resellerCutDeciPercent()), "err");
      return;
    }
    submitting = true;
    button.disabled = true;
    refreshSubmitEnabled();
    try {
      setStatus(say("creator.setting_the_earlier_attempt_aside"));
      await discardProtectionAndRetry(targetUri, providerApi, async () => {
        clearFailureDetails();
        resetStages();
        // Hand the same operation guard to the retry before its first await.
        submitting = false;
        await protectAndList();
      });
    } catch (error) {
      if (error?.pending) showPending(error.pending, error);
      else showFailure(error);
    } finally {
      submitting = false;
      button.disabled = false;
      refreshSubmitEnabled();
    }
  }

  // Prefer the server's actionable sentence over its stable one: the stable
  // message is deliberately the same across many causes, so on its own it
  // tells the creator nothing they can act on. Everything else the server said
  // goes behind the disclosure rather than into the sentence.
  function showFailure(error) {
    showFeeReplacement();
    if (!error?.pending) {
      finalityPending = false;
    }
    refreshSubmitEnabled();
    // Paint how far it got before blaming a stage, so the stages that did
    // finish keep saying so.
    applyServerProgress(error?.progress);
    const failed = failedStageFrom(error?.progress);
    if (failed) setStage(failed, "err");
    const actionable = creatorPublicErrorMessage(error?.detail || error?.message, error);
    setStatus(String(actionable || say("creator.protecting_this_file_failed")), "err");
    clearFailureDetails();
    renderFailureDetails(error);
    renderRecoveryActions(error);
  }

  function resetForAnotherFile() {
    if (submitting || finalityPending) return;
    showFeeReplacement();
    selectedFile = null;
    resumeTarget = null;
    retryLast = null;
    libraryHandoffRevision = "";
    libraryHandoffActive = false;
    listed = false;
    lastListingShareLink = "";
    finalityPending = false;
    els.fileInput.value = "";
    els.dropTitle.textContent = say("creator.choose_a_file");
    els.dropMetaText.textContent = say("creator.supported_file_types_click_or_drop");
    els.dropBadge.textContent = "";
    els.dropBadge.classList.add("hidden");
    els.drop.classList.remove("over");

    els.title.value = "";
    els.desc.value = "";
    clearCustomThumbnail();
    els.category.value = "";

    accessMethod = "buy_once";
    syncMethodUI();

    els.copiesInput.value = "";
    els.priceInput.value = "";
    els.currency.value = nextCurrencyAfterReset(offeredPayTokens, els.currency.value);
    els.resellerCut.value = "90";
    seedDefaultRoyaltyRows();

    els.aiLicensing.checked = false;
    els.adultFlag.checked = false;
    els.legalAttest.checked = false;

    els.previewSettings.classList.add("hidden");
    els.previewControls.classList.add("hidden");
    els.previewEnabled.checked = false;
    els.previewDuration.value = "15";
    els.previewDurationDisplay.textContent = "15s";

    const transcodeStage = els.progressSteps.querySelector('li[data-stage="transcode"]');
    if (transcodeStage) transcodeStage.classList.add("hidden");

    els.successPanel.classList.add("hidden");
    if (els.copyListingLinkButton) {
      els.copyListingLinkButton.classList.add("hidden");
      els.copyListingLinkButton.disabled = true;
    }
    if (els.openMarketplaceButton) {
      els.openMarketplaceButton.classList.add("hidden");
      els.openMarketplaceButton.disabled = true;
    }
    if (els.listingUriText) {
      els.listingUriText.textContent = "";
      els.listingUriText.hidden = true;
      els.listingUriText.classList.add("hidden");
    }
    lastTargetUri = "";
    lastPublishedObjectUri = "";
    clearFailureDetails();
    resetStages();
    setStatus("");
    refreshSubmitEnabled();
    refreshRecoveryBundleNudge();
  }

  function openLibrary() {
    const uri = lastPublishedObjectUri || lastTargetUri;
    revealInHome("library", uri ? { uri } : {});
  }

  function openMarketplace() {
    if (lastListingShareLink) revealInHome("marketplace", { listing_uri: lastListingShareLink });
  }

  // -- Library upload transport, copied verbatim (see file header) --------

  async function providerApiEnvelope(op, payload) {
    const response = await fetch(`/api/provider/object/${encodeURIComponent(op)}`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-elastos-home-token": homeToken,
      },
      body: JSON.stringify(payload || {}),
    });
    const envelope = await response.json().catch(() => ({}));
    if (!response.ok && envelope.status !== "error") {
      throw new Error(envelope.message || envelope.error || say.english("creator.creator_request_failed_status", { status: response.status }));
    }
    return envelope;
  }

  async function providerApi(op, payload) {
    const envelope = await providerApiEnvelope(op, payload);
    if (envelope.status === "error") {
      throw new Error(envelope.message || say.english("creator.runtime_object_provider_failed"));
    }
    return envelope.data || envelope;
  }

  function uploadObject({ uri, file, mime }) {
    if (file?.size > CHUNKED_UPLOAD_THRESHOLD_BYTES) {
      return uploadObjectChunked({ uri, file, mime });
    }
    return uploadObjectRaw({ uri, file, mime });
  }

  function uploadObjectRaw({ uri, file, mime }) {
    return new Promise((resolve, reject) => {
      const url = new URL("/api/provider/object/upload", window.location.origin);
      url.searchParams.set("uri", uri);
      const xhr = new XMLHttpRequest();
      xhr.open("PUT", url.pathname + url.search);
      xhr.setRequestHeader("x-elastos-home-token", homeToken);
      xhr.setRequestHeader("content-type", mime || file?.type || "application/octet-stream");
      xhr.onerror = () => reject(new Error(say.english("creator.upload_failed_before_runtime_accepted_the")));
      xhr.onload = () => {
        let envelope = {};
        try {
          envelope = JSON.parse(xhr.responseText || "{}");
        } catch {
          envelope = { message: xhr.responseText || "" };
        }
        if (xhr.status < 200 || xhr.status >= 300) {
          reject(new Error(uploadFailureMessage(xhr, envelope)));
          return;
        }
        if (envelope.status === "error") {
          reject(new Error(envelope.message || say.english("creator.runtime_object_provider_upload_failed")));
          return;
        }
        resolve(envelope.data || envelope);
      };
      xhr.send(file);
    });
  }

  async function uploadObjectChunked({ uri, file, mime }) {
    const contentType = mime || file?.type || "application/octet-stream";
    const start = await uploadJsonRequest("/api/provider/object/upload/start", {
      uri,
      mime: contentType,
      size_bytes: file.size,
      transport: CHUNKED_UPLOAD_TRANSPORT,
    });
    const uploadId = start.upload_id;
    try {
      let offset = 0;
      while (offset < file.size) {
        const end = Math.min(offset + CHUNKED_UPLOAD_BYTES, file.size);
        const chunk = file.slice(offset, end, contentType);
        await uploadChunkRequest({ uploadId, offset, chunk, mime: contentType });
        offset = end;
      }
      return await uploadJsonRequest(`/api/provider/object/upload/${encodeURIComponent(uploadId)}/finish`, null);
    } catch (error) {
      // Library's copied transport cancels the upload session here, but the
      // DELETE upload route stays Library-only (Creator is not in its
      // allowlist, by design). A cancel call from Creator would only ever
      // 403, so Creator relies on Runtime's stale-session expiry instead.
      throw error;
    }
  }

  async function uploadJsonRequest(path, payload) {
    const response = await fetch(path, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-elastos-home-token": homeToken,
      },
      body: payload ? JSON.stringify(payload) : undefined,
    });
    const text = await response.text();
    const envelope = parseEnvelope(text);
    if (!response.ok || envelope.status === "error") {
      throw new Error(uploadFailureMessage(responseLike(response, text), envelope));
    }
    return envelope.data || envelope;
  }

  function uploadChunkRequest({ uploadId, offset, chunk, mime }) {
    return new Promise((resolve, reject) => {
      const xhr = new XMLHttpRequest();
      xhr.open("PUT", `/api/provider/object/upload/${encodeURIComponent(uploadId)}/chunk`);
      xhr.setRequestHeader("x-elastos-home-token", homeToken);
      xhr.setRequestHeader("x-elastos-upload-offset", String(offset));
      xhr.setRequestHeader("content-type", mime || "application/octet-stream");
      xhr.onerror = () => reject(new Error(say.english("creator.upload_chunk_failed_before_runtime_accepted")));
      xhr.onload = () => {
        const envelope = parseEnvelope(xhr.responseText || "");
        if (xhr.status < 200 || xhr.status >= 300 || envelope.status === "error") {
          reject(new Error(uploadFailureMessage(xhr, envelope)));
          return;
        }
        resolve(envelope.data || envelope);
      };
      xhr.send(chunk);
    });
  }

  function parseEnvelope(text) {
    try {
      return JSON.parse(text || "{}");
    } catch {
      return { message: text || "" };
    }
  }

  function responseLike(response, text) {
    return { status: response.status, responseText: text };
  }

  function uploadFailureMessage(xhr, envelope) {
    const body = String(envelope.message || envelope.error || xhr.responseText || "");
    if (xhr.status === 413 || /request entity too large|nginx/i.test(body)) {
      return say("creator.this_file_is_too_large_for_the_current_upload");
    }
    return body || say("creator.upload_failed_status", { status: xhr.status });
  }

  return { boot, onFile, showResumeTarget, stop: () => publicIpfs?.cancel(), leaves, hasDraft };
}

async function bootInTab(opening) {
  const { createTabClient } = await import("/apps/home/tab-client.js");
  let app;
  const client = createTabClient({ target: "creator", stop: () => app?.stop(), keeps: () => app.hasDraft() });
  if (!await client.open((start) => { app = bootCreatorApp({ start, opening, client }); })) return;
  const back = document.querySelector("#creator-back");
  let asked = false;
  let left = false;
  window.addEventListener("beforeunload", (event) => {
    if (!left && app.hasDraft()) event.preventDefault();
  });
  back.hidden = false;
  back.addEventListener("click", async () => {
    if (asked) return;
    asked = true;
    left = await app.leaves();
    if (left) await client.done();
    asked = false;
  });
}

if (typeof window !== "undefined" && typeof document !== "undefined") {
  const opening = window.top === window ? new URLSearchParams(window.location.hash.slice(1)).get("opening") : null;
  if (opening === null) bootCreatorApp();
  else bootInTab(opening).catch((error) => {
    console.error("Creator could not start in its tab", error);
    document.querySelector("#locked-shell").classList.remove("hidden");
  });
}
