// A person takes everything to another Home, or brings it here from one.
// Home decides what comes next; this page shows it and asks.
import "./words.js";
import { formatBytes } from "./byte-format.js?v=download-progress-20261112";
import { announceTransferProgress, createTransferProgress } from "./transfer-progress.js";

const PATH = "/api/apps/system/move";
const LOOK_AGAIN_MS = 3000;

const countLocale = () => (elastosWords.language() === "en" ? "en-US" : elastosWords.locale());
const files = (count) => say("system.move_files", { count: Number(count), shown: Number(count).toLocaleString(countLocale()) });
const day = (seconds) => new Date(seconds * 1000).toLocaleString(elastosWords.locale() ?? [], { dateStyle: "medium", timeStyle: "short" });

// What does not travel, in Home's own words.
const STAYS = new Map([
  "system.stays_your_passkey", "system.stays_your_agents", "system.stays_sign_in_by_wallet",
  "system.stays_messages_that_have_not_arrived_yet", "system.stays_copies_that_you_published",
  "system.stays_what_models_answered", "system.stays_the_key_that_signs",
].map((key) => [say.english(key), key]));
function staying(what) {
  if (STAYS.has(what)) return say(STAYS.get(what));
  const agents = /^(\d+) of your agents$/.exec(what);
  if (agents) return say("system.stays_count_of_your_agents", { count: agents[1] });
  const apps = /^The apps you used \(([\s\S]*)\)$/.exec(what);
  return apps ? say("system.stays_the_apps_you_used", { names: apps[1] }) : what;
}
const why = (text) => (text ? say.again(text) : text);

function answered(error) {
  try { return JSON.parse(error.detail); } catch { return {}; }
}

export function bindMove(document, fetchJson, shellHeaders, requestPasskeyStepUp, opened, timers = globalThis) {
  const section = document.querySelector("#move");
  const body = section.querySelector("[data-move=body]");
  const status = section.querySelector("[role=status]");
  let view = null;
  let turn = 0;
  let busy = false;
  let asked = "";
  let changed = [];
  let code = "";
  let result = null;
  let timer = null;

  function el(tag, properties = {}, ...children) {
    const node = Object.assign(document.createElement(tag), properties);
    node.append(...children.filter((child) => child !== null && child !== undefined));
    return node;
  }
  const announce = (text) => el("p", { className: "pc2-card-sublabel", textContent: text });
  const warn = (text) => {
    const node = announce(text);
    node.setAttribute("role", "alert");
    return node;
  };
  function button(name, text, work, secondary = false) {
    const node = el("button", {
      type: "button", textContent: text, disabled: busy,
      className: secondary ? "pc2-btn pc2-btn-secondary" : "pc2-btn", onclick: work,
    });
    node.dataset.moveStep = name;
    return node;
  }
  const buttons = (...all) => el("div", { className: "account-add-actions" }, ...all);
  // Names of files and apps come from outside, so they stay in their own line.
  function lines(title, all) {
    if (!all?.length) return null;
    const list = el("ul", {}, ...all.map(([what, why]) => el("li", {},
      globalThis.elastosSheet ? globalThis.elastosSheet.nameNode(what, document) : what, why ? `: ${why}` : "")));
    return el("details", {}, el("summary", { textContent: title }), list);
  }
  const stays = (all) => lines(say("system.what_does_not_come_with_you"), (all ?? []).map((one) => [staying(one.what), why(one.why)]));
  const apps = (all) => lines(say("system.apps_you_used"), (all ?? []).map((one) => [`${one.name} ${one.version}`,
    one.allowed.length ? say("system.was_allowed_allowed", { allowed: one.allowed.join("; ") }) : ""]));

  async function run(work, words = "") {
    if (busy) return;
    ++turn;
    busy = true;
    status.textContent = words;
    draw();
    try {
      await work();
      status.textContent = "";
    } catch (error) {
      const answer = answered(error);
      if (answer.code === "changed") changed = answer.changed ?? [];
      status.textContent = say.again(answer.error || error.message) || say("system.something_went_wrong_try_again");
    } finally {
      busy = false;
      draw();
      again();
    }
  }
  const post = (step, input = {}) => fetchJson(`${PATH}/${step}`, {
    method: "POST", headers: shellHeaders({ "content-type": "application/json" }), body: JSON.stringify(input),
  });
  async function confirmed(step, operation, intent, input = {}) {
    const stepUpToken = await requestPasskeyStepUp(operation, intent);
    return fetchJson(`${PATH}/${step}`, {
      method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
      body: JSON.stringify({ ...input, step_up_token: stepUpToken }),
    });
  }
  const currentView = () => fetchJson(PATH, { headers: shellHeaders() });
  const show = (shown) => { asked = ""; view = shown; };
  const whoAmI = () => fetchJson("/api/auth/recovery/status", { headers: shellHeaders() });
  const CONFIRM = say("system.confirm_with_your_passkey");

  const ready = () => run(async () => {
    const { principal_id } = await whoAmI();
    show(await confirmed("ready", "person.move.ready", { principal_id }));
  }, CONFIRM);
  const finish = () => run(async () => {
    const { principal_id, localhost_root } = await whoAmI();
    show(await confirmed("finish", "auth.full-recovery-bundle.export",
      { principal_id, localhost_root, label: view.label, download_password: null }));
  }, CONFIRM);
  const clear = () => run(async () => {
    // Home names every change before it takes a passkey for them.
    if (!changed.length) {
      const looked = await post("clear").catch((error) => answered(error));
      if (looked.code === "changed") {
        changed = looked.changed;
        throw Object.assign(new Error(), { detail: JSON.stringify(looked) });
      }
    }
    result = await confirmed("clear", "person.move.clear", { move: view.leaving.parcel, changed }, { changed });
  }, say("system.looking_for_changes"));

  function ask(name, words, yes, work) {
    return asked === name
      ? [announce(words), buttons(button(`${name}-yes`, yes, work), button(`${name}-no`, say("system.not_now"), () => { asked = ""; draw(); }, true))]
      : null;
  }

  function drawLeaving(leaving) {
    const size = `${files(leaving.files)}, ${formatBytes(leaving.bytes)}`;
    if (leaving.stage === "ready") {
      const text = el("textarea", { className: "pc2-input", readOnly: true, rows: 3, value: leaving.code ?? "" });
      text.setAttribute("aria-label", say("system.move_code"));
      return [
        el("div", { className: "pc2-card-label", textContent: say("system.your_things_are_ready_size", { size }) }),
        ...(leaving.code
          ? [announce(say("system.copy_this_code_to_your_new_home_open_system")), text,
            buttons(button("copy", say("system.copy_code"), () => {
              text.select();
              status.textContent = document.execCommand("copy") ? say("system.copied_2") : say("system.this_browser_did_not_copy_it_copy_the_marked");
            }))]
          : [warn(say("system.this_code_ran_out_get_ready_again"))]),
        announce(leaving.asked_at
          ? say("system.your_new_home_fetched_last_on_day_you_can_go", { day: day(leaving.asked_at) })
          : say("system.your_new_home_has_not_asked_yet_you_can_go_on")),
        stays(leaving.stays), apps(leaving.apps),
        ...(ask("finish", say("system.this_home_then_saves_nothing_more_for_you_and"), say("system.finish_the_move"), finish)
          ?? ask("stop", say("system.the_code_stops_working_nothing_here_changes"), say("system.stop"), () => run(async () => show(await post("stay"))))
          ?? [buttons(
            ...(leaving.asked_at ? [button("finish", say("system.finish_the_move"), () => { asked = "finish"; draw(); })] : []),
            button("again", say("system.get_ready_again"), ready, true),
            button("stop", say("system.stop"), () => { asked = "stop"; draw(); }, true))]),
      ];
    }
    if (leaving.stage === "finished") {
      return [
        el("div", { className: "pc2-card-label", textContent: say("system.go_to_your_new_home_now") }),
        announce(say("system.choose_open_there_this_home_saves_nothing")),
        ...(ask("stay", leaving.keys_given
          ? say("system.your_new_home_has_your_keys_already_if_it")
          : say("system.your_new_home_then_gets_nothing_more_this"), say("system.stay_here"),
        () => run(async () => show(await post("stay", { anyway: true }))))
          ?? [buttons(button("stay", say("system.stay_here"), () => { asked = "stay"; draw(); }, true))]),
      ];
    }
    return [
      el("div", { className: "pc2-card-label", textContent: say("system.you_are_at_your_new_home") }),
      announce(leaving.arrived_at
        ? say("system.it_compared_size_with_this_home_one_by_one_on", { size, day: day(leaving.arrived_at) })
        : say("system.clearing_this_home_began_and_is_not_through")),
      changed.length ? lines(say("system.files_that_are_different_here"), changed.map((path) => [path])) : null,
      ...(ask("clear", changed.length
        ? say("system.these_files_are_only_here_as_you_see_them")
        : say("system.your_files_messages_contacts_documents_and"),
      say("system.clear_this_home"), clear)
        ?? [buttons(button("clear", say("system.clear_this_home"), () => { asked = "clear"; draw(); }))]),
    ];
  }

  // The passkey opens one account. Home does not let go of the one it opens now while nobody could come back to it.
  const saveFirst = () => view.save_first
    ? warn(say("system.save_the_recovery_kit_of_the_account_that_you"))
    : null;

  function drawArriving(arriving) {
    // Somebody who comes back left this Home before, so neither is simply the old one.
    const back = Boolean(view.leaving);
    const problem = arriving.problem ? warn(say.again(arriving.problem)) : null;
    if (arriving.stage === "copying") {
      const known = Number.isFinite(arriving.all);
      const waits = known && arriving.here >= arriving.all && !arriving.last;
      return [
        el("div", { className: "pc2-card-label", textContent: waits ? (back ? say("system.now_finish_at_your_other_home") : say("system.now_finish_at_your_old_home_2")) : say("system.your_things_are_on_their_way") }),
        known ? createTransferProgress(arriving.here, arriving.all, say("system.your_things"), document) : null,
        announce(waits
          ? (back ? say("system.everything_it_has_given_so_far_is_here_open_2")
            : say("system.everything_it_has_given_so_far_is_here_open_3"))
          : say("system.you_can_close_this_window_this_home_goes_on")),
        problem,
        saveFirst(),
        ...(ask("forget", (back ? say("system.what_came_so_far_goes_from_this_home_your") : say("system.what_came_so_far_goes_from_this_home_your_old_2")), say("system.stop"), () => run(async () => show(await post("forget"))))
          ?? [buttons(button("forget", say("system.stop"), () => { asked = "forget"; draw(); }, true))]),
      ];
    }
    if (arriving.stage === "complete" || arriving.stage === "opening") {
      return [
        el("div", { className: "pc2-card-label", textContent: say("system.everything_is_here_files", { files: files(arriving.files) }) }),
        announce(say("system.your_passkey_of_this_home_then_opens_your")),
        saveFirst(),
        buttons(button("open", say("system.open_my_things"), () => run(async () => {
          const response = await post("open");
          // The things are open, whatever the rest of System says now: the session that asked can be over. Without an
          // answer the page asks again in a moment.
          await opened(response).catch((error) => console.warn("System did not load anew after the opening", error));
          show(await currentView().catch(() => ({ ...view, arriving: { ...view.arriving, stage: "opening" } })));
        }, say("system.comparing_every_file_this_can_take_a_while")))),
      ];
    }
    const cleared = arriving.cleared;
    return [
      el("div", { className: "pc2-card-label", textContent: say("system.your_things_are_here") }),
      announce(cleared
        ? say("system.your_old_home_was_cleared_on_day", { day: day(cleared.cleared_at) })
        : say("system.people_you_know_reach_you_here_your_old_home")),
      problem,
      cleared ? lines(say("system.what_still_names_you_there"), cleared.left.map((one) => [one.what, why(one.why)])) : null,
      arriving.before ? announce(say("system.this_home_had_files_of_yours_from_before_it")) : null,
      stays(arriving.stays), apps(arriving.apps),
    ];
  }

  function drawBring(title, words, label) {
    const input = el("textarea", { className: "pc2-input", rows: 3, value: code, spellcheck: false, placeholder: say("system.move_code") });
    input.setAttribute("aria-label", label);
    input.dataset.move = "code";
    return [
      el("div", { className: "pc2-card-label", textContent: title }),
      announce(words),
      input,
      buttons(button("bring", say("system.bring_my_things"), () => run(async () => {
        code = input.value;
        show(await post("bring", { code }));
        code = "";
      }), true)),
    ];
  }

  function drawResult() {
    return [
      el("div", { className: "pc2-card-label", textContent: say("system.this_home_is_cleared") }),
      announce(result.home_stays_yours
        ? say("system.the_home_itself_is_still_yours_your_passkey")
        : say("system.you_are_signed_out_you_can_close_this_window")),
      lines(say("system.what_still_names_you_here"), result.cleared.left.map((one) => [one.what, why(one.why)])),
      result.whole ? null : warn(say("system.home_found_something_that_it_should_not_have")),
    ];
  }

  function draw() {
    if (!view && !result) return;
    const kept = body.querySelector("[data-move=code]");
    if (kept) code = kept.value;
    const going = view?.arriving && !["there", "told", "over"].includes(view.arriving.stage);
    let shown;
    if (result) {
      shown = drawResult();
    } else if (view.now) {
      shown = [announce(view.now === "ready"
        ? say("system.this_home_is_listing_your_things_you_can_go")
        : say("system.this_home_is_packing_the_last_changes_leave"))];
    } else if (going) {
      // Also when this person left from here before: they are on their way back, and nothing is cleared meanwhile.
      shown = drawArriving(view.arriving);
    } else if (view.leaving) {
      shown = [
        ...drawLeaving(view.leaving),
        ...(view.leaving.stage === "arrived" ? drawBring(say("system.come_back_to_this_home"),
          say("system.choose_get_ready_to_move_at_your_other_home"), say("system.move_code_from_your_other_home")) : []),
      ];
    } else {
      shown = [
        ...(view.arriving ? drawArriving(view.arriving) : []),
        announce(say("system.take_everything_you_have_here_to_another_home")),
        buttons(button("ready", say("system.get_ready_to_move"), ready)),
        ...drawBring(say("system.bring_your_things_here"), say("system.get_ready_at_your_old_home_first_then_paste"), say("system.move_code_from_your_old_home")),
      ];
    }
    body.replaceChildren(...[view?.problem && !result ? warn(say.again(view.problem)) : null, ...shown].filter(Boolean));
    const arriving = !result && view?.arriving?.stage === "copying" ? view.arriving : null;
    announceTransferProgress(section, arriving?.here ?? null, arriving?.all, say("system.your_things"));
  }

  // Somebody else moves this on: Home in the background, or the other Home.
  function again() {
    timers.clearTimeout(timer);
    const waits = !result && (view?.now
      || ["ready", "finished"].includes(view?.leaving?.stage)
      || ["copying", "opening", "there"].includes(view?.arriving?.stage));
    if (waits) timer = timers.setTimeout(() => { if (document.hidden) again(); else look(); }, LOOK_AGAIN_MS);
  }

  async function look() {
    if (busy) return;
    const mine = ++turn;
    try {
      const shown = await currentView();
      if (busy || mine !== turn || !shown.on) return;
      // A field in use is not drawn anew.
      const same = JSON.stringify(shown) === JSON.stringify(view);
      view = shown;
      section.hidden = false;
      if (!same) draw();
    } catch (error) {
      if (mine !== turn) return;
      if (!view) section.hidden = true;
      else status.textContent = say.again(answered(error).error || "") || status.textContent;
    }
    again();
  }
  return look;
}
