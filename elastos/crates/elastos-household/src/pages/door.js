import { $, act, ask, day, el, fill, onSubmit } from "/shared.js";

let code = null;

const invitation = (made) => {
  $("invitation").hidden = false;
  fill("invitation",
    el("p", {}, `Give this to ${made.name}. The code is shown only now, and it works once.`),
    el("p", { class: "code" }, made.code),
    el("p", {}, "Their place: ", el("a", { href: made.address }, made.address)));
};

const person = (one) => el("li", {},
  el("div", {},
    el("strong", {}, one.name),
    el("span", { class: "soft" }, [
      one.guest ? "Guest" : "Part of the household",
      one.first && "can ask for somebody new",
      one.ends_at && `the stay ends on ${day(one.ends_at)}`,
    ].filter(Boolean).join(", "))),
  el("a", { class: "button", href: one.address, "aria-label": `Go to the place of ${one.name}` }, "Go there"));

const waiting = (one) => el("li", {},
  el("div", {},
    el("strong", {}, one.name),
    el("span", { class: "soft" }, one.guest ? "Invited as a guest" : "Invited")),
  el("div", { class: "row" },
    code && el("button", {
      onclick: (event) => act(event.currentTarget, async () => {
        await ask("/api/setup/withdraw", { code, place: one.place });
        $("invitation").hidden = true;
        await show();
      }),
      "aria-label": `Take the invitation of ${one.name} back`,
    }, "Take back"),
    el("a", { class: "button", href: one.address, "aria-label": `I am ${one.name}` }, "This is me")));

async function show() {
  const state = await ask("/api/state");
  const waits = state.waits_for_a_start;
  const open = state.setup_finished_at == null && !waits;
  fill("people", ...(state.people.length ? state.people.map(person)
    : [el("li", { class: "soft" }, "Nobody yet.")]));
  $("waiting").hidden = !state.invited.length;
  fill("invited", ...state.invited.map(waiting));
  $("setup").hidden = !open;
  $("code-form").hidden = code != null;
  $("with-code").hidden = code == null;
  $("finish").disabled = !state.people.length;
  fill("facts",
    el("li", {}, waits ? "Nobody lives here any more. Stop the household and start it again. It then shows a new setup code."
      : open ? "The setup is still open."
      : `The setup was finished on ${day(state.setup_finished_at)}. Its code has no power any more.`),
    el("li", {}, state.own_accounts
      ? "Each place has its own account of this computer. The household was started with the rights of the system and gave them up before it opened."
      : "All places use one account of this computer. Private files and wallets are closed with each person's own passphrase. Other things are not: whoever uses this account can read, for example, the names of documents and notices."),
    el("li", {}, state.free === 1 ? "1 place is free." : `${state.free} places are free.`));
  fill("news", ...state.news.map((one) =>
    el("li", {}, one.text, el("span", { class: "soft" }, day(one.at)))));
}

onSubmit("code-form", async (typed) => {
  await ask("/api/setup/check", { code: typed.code });
  code = typed.code;
  await show();
});

onSubmit("invite-form", async (typed, form) => {
  const made = await ask("/api/setup/invite", { code, name: typed.name, stay: typed.stay });
  invitation({ ...made, name: typed.name });
  form.reset();
  await show();
});

$("finish").addEventListener("click", (event) => act(event.currentTarget, async () => {
  await ask("/api/setup/finish", { code });
  code = null;
  await show();
}));

act(null, show);
// Somebody may have moved in at another page in the meantime.
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) act(null, show);
});
