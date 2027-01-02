// What all pages of a household have in common.

export const $ = (id) => document.getElementById(id);

/** Builds an element. Text is always text, never markup. */
export function el(tag, facts = {}, ...inside) {
  const made = document.createElement(tag);
  for (const [name, value] of Object.entries(facts)) {
    if (name.startsWith("on")) made.addEventListener(name.slice(2), value);
    else if (value === true) made.setAttribute(name, "");
    else if (value !== false && value != null) made.setAttribute(name, value);
  }
  made.append(...inside.filter((one) => one != null && one !== false));
  return made;
}

export function fill(id, ...inside) {
  $(id).replaceChildren(...inside.filter((one) => one != null && one !== false));
}

// Every change has this header. A place gives the browser of its person a value for it, so that wrong passphrases from
// elsewhere do not keep that person waiting.
const OWN_PAGE = "x-elastos-household";

/** Asks the program behind this page. A refusal is an error with its sentence. */
export async function ask(path, body) {
  let answer;
  try {
    answer = await fetch(path, body === undefined ? {} : {
      method: "POST",
      headers: { "content-type": "application/json", [OWN_PAGE]: localStorage.getItem(OWN_PAGE) ?? "1" },
      body: JSON.stringify(body),
    });
  } catch {
    throw new Error("The household does not answer. Is it still running?");
  }
  if (!answer.ok) throw new Error(await answer.text());
  const mark = answer.headers.get(OWN_PAGE);
  if (mark) localStorage.setItem(OWN_PAGE, mark);
  return answer.json();
}

/** Runs what a button does. Its refusal is shown and read aloud. */
export async function act(button, work) {
  $("said").textContent = "";
  if (button) button.disabled = true;
  try {
    return await work();
  } catch (error) {
    $("said").textContent = error.message;
    $("said").focus();
  } finally {
    if (button) button.disabled = false;
  }
}

/** A form whose fields go to `work` by name. */
export function onSubmit(id, work) {
  $(id).addEventListener("submit", (event) => {
    event.preventDefault();
    const form = event.currentTarget;
    const typed = Object.fromEntries(new FormData(form));
    act(event.submitter, async () => {
      await work(typed, form);
      for (const field of form.querySelectorAll("input[type=password]")) field.value = "";
    });
  });
}

export const day = (seconds) =>
  new Date(seconds * 1000).toLocaleDateString(undefined, { dateStyle: "long" });

export const size = (bytes) => {
  const steps = [["GB", 1e9], ["MB", 1e6], ["KB", 1e3]];
  const [name, step] = steps.find(([, least]) => bytes >= least) ?? ["bytes", 1];
  return `${(bytes / step).toLocaleString(undefined, { maximumFractionDigits: 1 })} ${name}`;
};
