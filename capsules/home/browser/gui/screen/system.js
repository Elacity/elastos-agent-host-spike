// System supplies the labels in English. Translate controls by their exact
// wording and leave personal names, field values, commands and IDs untouched.
import "../words.js";
import "./system-words.js";

const labels = new Map([
  "cli.version_check_in_progress", "cli.version_check_timed_out",
  "services.home_gave_no_answer_in_time_try_again",
  "system.a_png_jpeg_webp_or_gif_picture_under_5_mb", "system.about_this_home", "system.accent_colour",
  "system.accept_and_share", "system.access", "system.accounts", "system.admin", "system.agent_app",
  "system.agents", "system.ai_model_2", "system.all_contacts", "system.all_parts",
  "system.allow_agents_on_this_home", "system.always_while_home_is_online", "system.app_for_this_agent",
  "system.appearance", "system.approval", "system.apps_and_services", "system.apps_windows_and_the_dock",
  "system.ask_again", "system.ask_for_the_browser_engine", "system.ask_for_the_browser_exit", "system.asking",
  "system.auto", "system.background", "system.blockchains", "system.blue", "system.browser_engine",
  "system.browser_exit", "system.cancel", "system.choose_a_contact_to_see_what_you_can_ask_them_for",
  "system.choose_a_picture", "system.choose_an_operation_to_see_what_it_would_need",
  "system.choose_the_connection", "system.choose_the_language", "system.colour_once_around_the_wheel",
  "system.colours", "system.commands_and_lists_without_windows", "system.community", "system.connection",
  "system.contacts", "system.contacts_you_say_yes_to_can_open_web_pages_through",
  "system.contacts_you_say_yes_to_can_run_their_browser_page",
  "system.contacts_you_say_yes_to_can_use_the_ai_model_on_th", "system.copy", "system.copy_the_command",
  "system.create_agent", "system.create_profile_and_save_kit", "system.create_recovery_kit", "system.current", "system.dark",
  "system.darken_the_picture_for_contrast", "system.desktop", "system.device_identity",
  "system.do_you_accept_these_terms_and_share_it", "system.download_recovery_kit", "system.finished_versions",
  "system.getting_it", "system.graphite", "system.green", "system.guest", "system.help", "system.hidden",
  "system.hide_the_dock_until_the_pointer_comes_near", "system.home_cannot_show_this_view_now",
  "system.home_could_not_do_this_try_again",
  "system.home_could_not_read_the_agents_look_again", "system.home_could_not_read_the_list_of_models_look_again",
  "system.home_could_not_say_which_connection_it_uses", "system.home_did_not_say_whether_it_is_on",
  "system.home_did_not_answer_close_system_and_open_it_again", "system.home_gave_an_answer_that_system_cannot_read",
  "system.home_gave_no_list_look_again",
  "system.home_keeps_it_as_soon_as_you_let_go", "system.home_passphrase",
  "system.home_speaks_english_and_german", "system.home_view", "system.hosted", "system.how_bright_in_percent",
  "system.how_dark_in_percent", "system.how_home_looks_when_you_sign_in", "system.how_strong_in_percent",
  "system.identity", "system.import_a_recovery_kit", "system.import_another_kit", "system.import_the_kit_again",
  "system.kit_is_out_of_date", "system.language", "system.leave_community", "system.licences", "system.light",
  "system.light_or_dark_for_home_and_its_apps", "system.listed", "system.lock_home_or_change_the_passphrase",
  "system.look_again", "system.look_for_updates", "system.look_for_updates_by_itself", "system.manage_agents",
  "system.manage_models", "system.models", "system.name", "system.new", "system.new_agent", "system.new_desktop",
  "system.new_people_can_make_a_guest_account", "system.newer_and_less_tried", "system.no_accounts_yet_control",
  "system.nothing_with_this_name", "system.off_until_you_turn_it_on", "system.on", "system.on_this_home",
  "system.one_moment", "system.online", "system.only_while_community_is_open",
  "system.only_your_contacts_can_ask_for_these_and_you_answe", "system.open_home_keys", "system.open_library",
  "system.open_recovery_kit", "system.open_updates", "system.operation", "system.orange",
  "system.passkeys_and_accounts", "system.passkeys_wallets_and_accounts", "system.permissions", "system.pink",
  "system.play_interface_sounds", "system.purple", "system.ready", "system.recovery_and_backup",
  "system.recovery_kit", "system.recovery_not_finished", "system.red", "system.rejoin_community",
  "system.remove", "system.remove_the_ai_model", "system.remove_the_browser_engine",
  "system.remove_the_browser_exit", "system.request_approval", "system.restart",
  "system.restart_home_to_use_your_choice", "system.restarting_control", "system.running",
  "system.save_complete_recovery_kit", "system.search", "system.search_settings", "system.sections",
  "system.security", "system.see_the_ai_models", "system.service", "system.set_a_passphrase", "system.shared",
  "system.sharing", "system.show_me_in_community", "system.show_the_update", "system.speed_and_memory",
  "system.stable", "system.start", "system.start_home", "system.starting_control", "system.stop",
  "system.stop_sharing", "system.stopping_control", "system.such_as_4f7fff_or_move_the_three_sliders_below",
  "system.switching_control", "system.task_and_documents", "system.technical_details_control", "system.terminal", "system.test_versions",
  "system.the_apps_and_services_of_this_home_who_made_them_w",
  "system.the_picture_of_elastos_is_behind_the_desktop", "system.the_same_desktop_kept_apart_from_your_apps",
  "system.theme", "system.there_is_nothing_on_this_computer_that_you_could_s",
  "system.there_is_nothing_with_this_name", "system.three_quiet_sounds_for_a_notification_an_emptied_t",
  "system.to_do", "system.try_again", "system.turn_off", "system.turn_on", "system.unavailable", "system.update",
  "system.update_channel", "system.update_home", "system.updates", "system.use_in_assistant",
  "system.use_the_picture_of_elastos", "system.verification", "system.verified", "system.version",
  "system.web_access", "system.what_apps_may_do", "system.what_you_share", "system.what_your_contacts_share",
  "system.whats_new", "system.which_versions", "system.who_can_sign_in", "system.yellow",
  "system.you_can_ask_again_later", "system.you_control",
  "system.you_have_no_contacts_yet_add_somebody_in_people_fi",
  "system.your_contacts_can_no_longer_start_to_use_it", "system.your_files", "system.your_own",
  "system.your_own_colour", "system.your_own_picture_is_behind_the_desktop", "system.your_passkeys",
].map(key => [say.english(key), key]));

function label(text) {
  const key = labels.get(text);
  return key ? say(key) : text;
}

const choices = new Set(["theme", "accent", "presence", "channel"]);
const descriptions = new Set(["title", "theme.about", "language.note", "sounds.about", "back.which", "back.about",
  "strength.about", "views.about", "view.home-desk.about", "view.home-cli.about", "mine.about", "mine.none",
  "people.about", "question.text", "question.ask", "update.new", "parts.about"]);

function control({ id, body }) {
  if (!body || typeof body !== "object") return body;
  const [kind] = Object.keys(body);
  const value = body[kind];
  if (kind === "text") {
    if (!descriptions.has(id) && !/^mine\.\d+\.about$/.test(id)) return body;
    return { text: { ...value, spans: value.spans.map(span => ({ ...span, text: label(span.text) })) } };
  }
  if (kind === "group" && value.arrangement === "card") return body;
  if (kind === "toggle" && id.startsWith("mine.") && !["system.ai_model_2", "system.browser_engine", "system.browser_exit"]
    .some(key => say.english(key) === value.label)) return body;
  if (kind === "status") return { status: { ...value, text: label(value.text) } };
  if (!value || typeof value !== "object") return body;
  const copy = { ...value };
  for (const name of ["label", "side_label", "main_label", "hint", "empty", "send_label", "confirm", "cancel"]) {
    if (copy[name]) copy[name] = label(copy[name]);
  }
  if (kind === "dialog") {
    for (const key of ["system.share_name", "system.stop_sharing_name", "system.remove_ai_model_of_name",
      "system.remove_browser_engine_of_name", "system.remove_browser_exit_of_name"]) {
      const [before, after] = say.english(key).split("{name}");
      if (value.title.startsWith(before) && value.title.endsWith(after)) {
        const name = value.title.slice(before.length, value.title.length - after.length);
        copy.title = say(key, { name });
        break;
      }
    }
  }
  if (kind === "button" && id.startsWith("view.") && value.badge) {
    copy.badge = { ...value.badge, label: label(value.badge.label) };
  }
  if (kind === "button" && id.startsWith("model.")) {
    const prefix = say.english("system.ask_for_name", { name: "" });
    if (value.label.startsWith(prefix)) copy.label = say("system.ask_for_name", { name: value.label.slice(prefix.length) });
  }
  if (kind === "choice" && choices.has(id)) {
    copy.options = value.options.map(option => ({
      ...option, label: label(option.label), detail: label(option.detail),
    }));
  }
  return { [kind]: copy };
}

export function systemInTheirLanguage(window) {
  if (elastosWords.language() === "en") return window;
  const rows = { ...window.rows };
  for (const id of ["sections", "accounts"]) {
    if (!rows[id]) continue;
    const translated = rows[id].rows.map(([place, row]) => [place, {
      ...row,
      cells: id === "accounts" ? row.cells : row.cells.map(cell => cell.map(span => ({ ...span, text: label(span.text) }))),
      badges: row.badges.map(badge => ({ ...badge, label: label(badge.label) })),
    }]);
    rows[id] = { ...rows[id], rows: translated };
  }
  return { ...window, rows, elements: window.elements.map(element => ({ ...element, body: control(element) })) };
}
