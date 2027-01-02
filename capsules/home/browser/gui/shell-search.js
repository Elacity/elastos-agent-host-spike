/* What Search knows and how it orders and words it. No page and no request in
 * here, so the panel (shell-spotlight.js) stays thin and everything below is
 * tested in Node (scripts/home-search.test.mjs).
 *
 * Files come from Home's own list (POST /api/apps/home/search). Apps, open
 * windows, people and the pages of Settings are known to the shell already.
 * Messages are not searched here. Search opens Chat with the words, and only
 * Chat looks into chats. */

import "./words.js";
const MARKS = /[̀-゙゚ͯ]/g;

/** Letters as Home's list compares them: small, and without accents. */
export function plainLetters(text) {
  return String(text ?? "").normalize("NFD").replace(MARKS, "").toLowerCase()
    .replace(/ß/g, "ss").replace(/ø/g, "o").replace(/ł/g, "l").replace(/đ/g, "d")
    .normalize("NFC");
}

function wordsOf(text) {
  return plainLetters(text).split(/[^\p{L}\p{N}]+/u).filter(Boolean);
}

/** The name in parts, so that the page can mark what fits. */
export function marked(name, query) {
  const text = String(name ?? "");
  const letters = [...text];
  let plain = "";
  const from = letters.map((letter) => {
    const start = plain.length;
    plain += plainLetters(letter);
    return start;
  });
  const whole = plainLetters(query).trim();
  const words = whole && plain.includes(whole) ? [whole] : wordsOf(query);
  const on = letters.map(() => false);
  for (const word of words) {
    const at = plain.indexOf(word);
    if (at < 0) continue;
    from.forEach((start, index) => {
      if (start >= at && start < at + word.length) on[index] = true;
    });
  }
  const parts = [];
  letters.forEach((letter, index) => {
    const last = parts.at(-1);
    if (last && last.fits === on[index]) last.text += letter;
    else parts.push({ text: letter, fits: on[index] });
  });
  return parts;
}

/* ---- Files ---- */

const KINDS = [
  ["PDF", "file-pdf", ["pdf"]],
  [say("home-gui.text"), "file-text", ["txt", "text", "md", "markdown", "log", "rtf"]],
  [say("home-gui.document"), "file-text", ["doc", "docx", "odt", "pages"]],
  [say("home-gui.table"), "file-text", ["xls", "xlsx", "ods", "csv", "tsv", "numbers"]],
  [say("home-gui.slides"), "file-text", ["ppt", "pptx", "odp", "key"]],
  [say("home-gui.picture"), "file-image", ["png", "jpg", "jpeg", "gif", "webp", "heic", "heif", "avif", "bmp", "tif", "tiff", "svg"]],
  [say("home-gui.video"), "file-video", ["mp4", "m4v", "mov", "mkv", "webm", "avi", "ogv", "wmv", "3gp", "mpg", "mpeg"]],
  [say("home-gui.music"), "file-audio", ["mp3", "m4a", "aac", "wav", "flac", "ogg", "oga", "opus", "wma"]],
  [say("home-gui.packed_files"), "file-zip", ["zip", "tar", "gz", "tgz", "7z", "rar", "bz2", "xz", "zst"]],
  [say("home-gui.web_page"), "file-text", ["html", "htm"]],
  [say("home-gui.game"), "file", ["gba"]],
  [say("home-gui.calendar"), "file-text", ["ics"]],
  [say("home-gui.contact_card"), "file-text", ["vcf"]],
];

/** The kind of a file in a person's words, its picture, and its name without
 * the letters that say the same as the kind. */
export function fileFace(hit) {
  const name = String(hit?.name || "");
  if (hit?.kind === "directory") return { kind: "Folder", icon: "folder", name };
  const dot = name.lastIndexOf(".");
  const ending = dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
  const known = KINDS.find(([, , endings]) => endings.includes(ending));
  if (!known) return { kind: "File", icon: "file", name };
  const short = name.slice(0, dot).replace(/\.tar$/i, "");
  return { kind: known[0], icon: known[1], name: short || name };
}

/** "Today", "Tuesday", "3 March", "3 March 2025". */
export function dayOf(seconds, now = new Date(), language = "en") {
  if (!Number.isFinite(seconds) || seconds <= 0) return "";
  const day = new Date(seconds * 1000);
  const start = (date) => new Date(date.getFullYear(), date.getMonth(), date.getDate());
  const days = Math.round((start(now) - start(day)) / 86_400_000);
  if (days === 0) return say("home-gui.today");
  if (days === 1) return say("home-gui.yesterday");
  // The day before the month, as the clock of Home has it.
  const spoken = language === "en" ? "en-GB" : language;
  const announce = (options) => new Intl.DateTimeFormat(spoken, options).format(day);
  if (days > 1 && days < 7) return announce({ weekday: "long" });
  const year = day.getFullYear() === now.getFullYear() ? {} : { year: "numeric" };
  return announce({ day: "numeric", month: "long", ...year });
}

/** "PDF in Documents · Tuesday", "Folder in Documents · 11 items",
 * "Text in Documents · “rent” is inside · Tuesday". */
export function fileDetail(hit, query, now, language) {
  const parts = [say("home-gui.kind_in_folder", { kind: fileFace(hit).kind, folder: hit.folder || say("home-gui.home") })];
  if (hit.found_in === "text") parts.push(say("home-gui.query_is_inside", { query: String(query).trim() }));
  if (hit.kind === "directory") {
    const items = Number(hit.items) || 0;
    parts.push(items === 0 ? "empty" : say("home-gui.items_items", { items }));
  } else {
    parts.push(dayOf(Number(hit.modified_at), now, language));
  }
  return parts.filter(Boolean).join(" · ");
}

/* ---- Settings ---- */

/* Each place in Settings that a person looks for, in their words. `page` and
 * `focus` are the start link of System. The other words are found, not shown. */
export const settingsIn = (nameOf) => [
  { name: nameOf("home-gui.passkeys"), page: "account", where: say("home-gui.accounts"), words: say("home-gui.sign_in_fingerprint_finger_face_touch_key") },
  { name: nameOf("home-gui.your_wallet_for_signing_in"), page: "account", where: say("home-gui.accounts"), words: say("home-gui.account_add_wallet") },
  { name: nameOf("home-gui.light_or_dark"), page: "personalization", where: say("home-gui.appearance"), words: say("home-gui.theme_night_mode_colour_color") },
  { name: nameOf("home-gui.accent_colour"), page: "personalization", where: say("home-gui.appearance"), words: say("home-gui.color_theme") },
  { name: nameOf("home-gui.background_picture"), page: "personalization", where: say("home-gui.appearance"), words: say("home-gui.wallpaper_image_photo_desktop") },
  { name: nameOf("home-gui.hide_the_dock"), page: "personalization", where: say("home-gui.appearance"), words: say("home-gui.bar_apps") },
  { name: nameOf("home-gui.sounds"), page: "personalization", where: say("home-gui.appearance"), words: say("home-gui.noise_mute_volume_quiet") },
  { name: nameOf("home-gui.recovery_kit"), page: "security", where: say("home-gui.security"), words: say("home-gui.backup_save_restore_passphrase_password_lost") },
  { name: nameOf("home-gui.bring_your_account_back"), page: "security", recovery: "import", where: say("home-gui.security"), words: say("home-gui.recovery_kit_import_restore_recover") },
  { name: nameOf("home-gui.guests"), page: "security", where: say("home-gui.security"), words: say("home-gui.guest_access_family_visitors_people") },
  { name: nameOf("home-gui.who_sees_you_in_community"), page: "security", where: say("home-gui.security"), words: say("home-gui.public_hidden_visible_online_privacy_leave") },
  { name: nameOf("home-gui.ai_on_this_home"), page: "models", where: say("home-gui.models"), words: say("home-gui.assistant_model_models_local_helper") },
  { name: nameOf("home-gui.online_ai"), page: "models", where: say("home-gui.models"), words: say("home-gui.assistant_hosted_key_openrouter_venice") },
  { name: nameOf("home-gui.web_access_for_apps"), page: "models", focus: "www", where: say("home-gui.models"), words: say("home-gui.internet_websites_hosts_allowed_block") },
  { name: nameOf("home-gui.what_you_share"), page: "sharing", where: say("home-gui.app_services"), words: say("home-gui.contacts_model_browser_requests") },
  { name: nameOf("home-gui.updates"), page: "about", focus: "update", where: say("home-gui.about"), words: say("home-gui.update_version_new_release_restart_channel") },
  { name: nameOf("home-gui.this_computer"), page: "about", where: say("home-gui.about"), words: say("home-gui.device_version_identity_about") },
  { name: nameOf("home-gui.how_your_home_reaches_others"), page: "about", where: say("home-gui.about"), words: say("home-gui.connection_module_relay_offline_online") },
  { name: nameOf("home-gui.desktop_or_terminal"), page: "shell", where: say("home-gui.shell"), words: say("home-gui.shell_command_line") },
];

// Keep the English names as search terms when the language changes.
export const SETTINGS = Object.freeze(settingsIn(say.english));
