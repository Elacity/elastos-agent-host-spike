import { $, act, ask, day, el, fill, onSubmit, size } from "/shared.js";

let code = null;
let paper = null;
let paperAgain = false;
// This browser got the key for the first opening of a new Home.
let first = false;
let state = null;

function show(next) {
  // The choice to leave applies only to the copy the person saw.
  if (state?.packed?.address !== next.packed?.address) {
    const fields = $("leave-form").elements;
    fields.have_file.checked = false;
    fields.without_file.checked = false;
  }
  state = next;
  const step = state.step;
  const living = step === "living";
  $("door").href = state.door;
  $("title").textContent = state.name ? `The place of ${state.name}` : `Place ${state.place}`;
  document.title = $("title").textContent;
  $("empty").hidden = step !== "empty";
  $("code-form").hidden = code != null;
  $("move-in-form").hidden = code == null;
  $("one-account").hidden = state.own_accounts;
  $("paper").hidden = paper == null;
  $("paper-code").textContent = paper ?? "";
  $("paper-again").hidden = paper != null || !(step === "paper" || paperAgain);
  $("home").hidden = !living || paper != null || paperAgain;
  $("living").hidden = $("home").hidden;
  if (!living) return;

  const { running, ready, ended, address } = state.home;
  $("home-state").textContent = state.packing ? "Your space is being packed. Your Home is stopped until then."
    : ready && state.home.new ? "Your Home is ready for you."
    : ready ? "Your Home is running, and it is closed until you open it with your passphrase."
    : running ? "Your Home is starting."
    : state.ended ? "Your stay here has ended, so your Home stays closed. Everything you have is still here. Take it along below."
    : ended ? "Your Home stopped by itself. Start it again."
    : "Your Home is stopped.";
  const waits = state.home.new && !first;
  $("open-home").hidden = !ready || waits;
  $("first-form").hidden = !ready || !waits;
  $("open-home").href = address;
  $("start-home").hidden = running || state.ended || state.packing;
  $("look-again").hidden = !((running && !ready) || state.packing);
  $("ending").hidden = !state.ends_at || state.ended;
  if (state.ends_at) {
    $("ending").textContent = `Your stay here ends on ${day(state.ends_at)}. Your place is not opened or erased then. You can take everything along, also later.`;
  }

  $("deciding").hidden = !state.first;
  fill("others", ...state.others.map(other));
  $("kit").hidden = !state.home.recovery_kit;
  $("packed").hidden = !state.packed;
  if (state.packed) {
    fill("packed", el("a", { class: "button main", href: state.packed.address },
      `Save the file (${size(state.packed.size)})`));
  }
  $("without").hidden = state.packed != null;
  $("saved").hidden = state.packed == null;
  $("kept").hidden = state.packed == null;
}

// The newest look counts. An older answer that comes late is left aside.
let turn = 0;
async function refresh() {
  const mine = ++turn;
  const next = await ask("/api/state");
  if (mine === turn) show(next);
}

/** The first person's own passphrase is asked each time. */
async function decide(want) {
  const field = $("invite-form").elements.passphrase;
  if (!field.value) {
    field.focus();
    throw new Error("Type your passphrase in the form below first.");
  }
  const made = await ask("/api/decide", { passphrase: field.value, want });
  field.value = "";
  await refresh();
  return made;
}

function other(one) {
  const name = one.name;
  const button = (text, want, label) => el("button", {
    onclick: (event) => act(event.currentTarget, () => decide(want)),
    "aria-label": label,
  }, text);
  const place = one.place;
  return el("li", {},
    el("div", {},
      el("strong", {}, name),
      el("span", { class: "soft" }, one.invited ? "Invited"
        : one.ends_at ? `The stay ends on ${day(one.ends_at)}`
        : one.stay === "guest" ? "Guest" : "Part of the household")),
    one.invited ? button("Take back", { do: "withdraw", place }, `Take the invitation of ${name} back`)
      : one.ends_at ? button("Let them stay", { do: "keep_stay", place }, `Let ${name} stay`)
      : one.stay === "guest" && button("End the stay", { do: "end_stay", place }, `End the stay of ${name} in 30 days`));
}

onSubmit("code-form", async (typed) => {
  const invited = await ask("/api/invitation", { text: typed.code });
  code = typed.code;
  $("move-in-form").elements.name.value = invited.name;
  show(state);
});

onSubmit("move-in-form", async (typed) => {
  if (typed.passphrase !== typed.again) throw new Error("The two passphrases are not the same.");
  const made = await ask("/api/move-in", {
    code,
    name: typed.name,
    passphrase: typed.passphrase,
    accepted: typed.accepted === "on",
  });
  paper = made.paper;
  code = null;
  await refresh();
});

onSubmit("paper-form", async (typed, form) => {
  await ask("/api/paper/written", { text: typed.end });
  first ||= state.step === "paper";
  paper = null;
  paperAgain = false;
  form.reset();
  await refresh();
});

onSubmit("paper-again-form", async (typed) => {
  paper = (await ask("/api/paper/new", { text: typed.passphrase })).paper;
  show(state);
});

$("new-paper").addEventListener("click", () => {
  paperAgain = true;
  show(state);
});

onSubmit("first-form", async (typed) => {
  await ask("/api/home/first", { text: typed.passphrase });
  first = true;
  await refresh();
});

$("start-home").addEventListener("click", (event) => act(event.currentTarget, async () => {
  await ask("/api/home/start", {});
  await refresh();
}));

$("look-again").addEventListener("click", (event) => act(event.currentTarget, refresh));

onSubmit("forgot-form", async (typed, form) => {
  const found = await ask("/api/forgot", { text: typed.code });
  $("remembered").hidden = false;
  $("remembered").textContent = found.passphrase;
  form.reset();
});

onSubmit("invite-form", async (typed, form) => {
  const made = await decide({ do: "invite", name: typed.name, stay: typed.stay });
  form.reset();
  $("invitation").hidden = false;
  fill("invitation",
    el("p", {}, `Give this to ${typed.name}. The code is shown only now, and it works once.`),
    el("p", { class: "code" }, made.code),
    el("p", {}, "Their place: ", el("a", { href: made.address }, made.address)));
});

onSubmit("pack-form", async (typed) => {
  await ask("/api/pack", { text: typed.passphrase });
  await refresh();
});

onSubmit("leave-form", async (typed, form) => {
  const packed = state.packed;
  if (packed && typed.have_file !== "on") {
    throw new Error("Save the file first, and say so.");
  }
  try {
    await ask("/api/leave", {
      passphrase: typed.passphrase,
      without_file: !packed && typed.without_file === "on",
      saved_file: packed?.address ?? null,
    });
  } catch (error) {
    // Another page may have made a file meanwhile. Show what is here now.
    await refresh().catch(() => {});
    throw error;
  }
  form.reset();
  location.assign(state.door);
});

act(null, refresh);
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) act(null, refresh);
});
