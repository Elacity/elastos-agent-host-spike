// What waits in Inbox, read and answered in its panel as a person does. Inbox is an app of Home in a worker of its own:
// it shows a list, and one request with all that it says and its answers. A yes is asked once more by Home itself.
import { WAIT, until } from "./journey.mjs";

const seen = (found) => found.filter({ visible: true });
// Every answer names the request that it belongs to, and which answer it is.
const ANSWER = '[data-id^="answer."]';

/** The rows of all requests with these words, in the list. */
export async function listed(inbox, words) {
  const back = seen(inbox.locator(".s-back"));
  if (await back.count()) await back.click(WAIT);
  // The switch lies over its words, so a press on the words never meets them.
  const all = seen(inbox.getByRole("radio", { name: /^All \(\d+\)$/ }));
  if (!await seen(inbox.locator('[data-id="requests"]')).count()) await all.click(WAIT);
  return seen(inbox.locator('[data-id="requests"]').getByText(words));
}

/** The first request with these words, open. Nothing when none of them waits for an answer. */
export async function openRequest(inbox, words) {
  const request = seen(inbox.locator('[data-id="request"]')).filter({ hasText: words });
  const answers = request.locator(ANSWER);
  if (await answers.count()) return request;
  const row = (await listed(inbox, words)).first();
  if (!await row.isVisible()) return null;
  await row.click({ timeout: 5000 });
  await answers.first().waitFor({ state: "visible", timeout: 5000 }).catch(() => {});
  return await answers.count() ? request : null;
}

/** The person presses this answer of the open request. After a yes Home asks the same with its own question. */
export async function answer(inbox, button) {
  const said = await button.innerText(WAIT);
  await inbox.waitForTimeout(700); // what just came under a hand takes no press
  await button.click(WAIT);
  const question = inbox.getByRole("dialog");
  await question.waitFor({ state: "visible", ...WAIT });
  await inbox.waitForTimeout(500);
  await question.getByRole("button", { name: said, exact: true }).click(WAIT);
  await question.waitFor({ state: "hidden", ...WAIT });
}

/** Says yes to each thing that somebody asks for, once, until `done` gives something. */
export async function yesUntil(inbox, who, done, what, seconds) {
  return until(what, async () => {
    const found = await done();
    if (found) return found;
    const request = await openRequest(inbox, who);
    const yes = request?.locator(`${ANSWER}[data-id$=".allow"], ${ANSWER}[data-id$=".always"]`).first();
    if (yes && await yes.isEnabled()) await answer(inbox, yes);
    return false;
  }, seconds);
}
