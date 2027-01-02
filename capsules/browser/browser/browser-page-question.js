import "./words.js";
const HEADINGS = {
  alert: (site) => say("browser.site_says", { site }),
  confirm: (site) => say("browser.site_asks", { site }),
  prompt: (site) => say("browser.site_asks", { site }),
  beforeunload: () => say("browser.leave_this_page"),
};
const LEAVE_TEXT = say("browser.what_you_typed_there_may_be_lost");

/** Shows what a website asks (alert, confirm, prompt, leaving a page) and sends
 * the person's answer. Until then the page itself stands still. */
export function createPageQuestion({ panel, sendAnswer, onError, isPersonHere = () => document.hasFocus() }) {
  const form = panel.querySelector("form");
  const heading = panel.querySelector("[data-question-heading]");
  const message = panel.querySelector("[data-question-message]");
  const field = panel.querySelector("[data-question-field]");
  const no = panel.querySelector("[data-question-no]");
  const yes = panel.querySelector("[data-question-yes]");
  let shown = null;
  // A state that was read before the answer can still name the question.
  let answeredId = "";

  function show(question) {
    const next = question?.schema === "elastos.browser.page-question/v1" && question.id !== answeredId
      ? question
      : null;
    if (next?.id === shown?.id) return;
    shown = next;
    panel.hidden = !next;
    if (!next) return;
    const leaving = next.kind === "beforeunload";
    heading.textContent = (HEADINGS[next.kind] || HEADINGS.alert)(next.site || say("browser.this_page"));
    message.textContent = leaving ? LEAVE_TEXT : next.message;
    field.hidden = next.kind !== "prompt";
    field.value = next.kind === "prompt" ? next.default_text || "" : "";
    no.hidden = next.kind === "alert";
    no.textContent = leaving ? say("browser.stay") : say("browser.cancel");
    yes.textContent = leaving ? say("browser.leave") : "OK";
    if (isPersonHere()) (field.hidden ? yes : field).focus({ preventScroll: true });
  }

  function answer(accept) {
    const question = shown;
    if (!question) return;
    answeredId = question.id;
    const text = question.kind === "prompt" ? field.value : "";
    show(null);
    sendAnswer({ type: "page_answer", question_id: question.id, accept, text }).catch((error) => {
      // It was not delivered: the next state shows the question again.
      if (answeredId === question.id) answeredId = "";
      onError(error);
    });
  }

  form.addEventListener("submit", (event) => {
    event.preventDefault();
    answer(true);
  });
  no.addEventListener("click", () => answer(false));
  panel.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    event.preventDefault();
    answer(shown?.kind === "alert");
  });

  return { show, isOpen: () => Boolean(shown) };
}
