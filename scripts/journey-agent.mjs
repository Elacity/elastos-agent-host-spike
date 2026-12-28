#!/usr/bin/env node
// Maya lets two agents work for her, in a real browser and with clicks only: she turns agents on, makes one from the app
// that ships with Home, gives it a task, reads what it wants to do, says yes to all of it or to one step, and stops it. The
// other one asks for more than she allows. Path 24 of scripts/v3-acceptance runs this and looks at the processes and files.
import { WAIT, ask, assert, journey, until } from "./lib/journey.mjs";

const [screens, base, host, draft, shipped] = process.argv.slice(2);
assert(screens && base && host && draft && shipped,
  "usage: journey-agent.mjs <folder for pictures> <Home URL> <agent app> <file it writes> <the release's agent app>");
const NAME = "Research helper", WRITER = "Letter writer";
const TASK = "Write two sentences to my landlord: the heating is broken since Monday.";

await journey(screens, async ({ person, step }) => {
  const maya = await person("Maya", base, "desk");

  // System as it is now. Its list of agents is read when it opens.
  const agents = async () => {
    const desktop = await maya.desktop();
    if (await desktop.locator('section.window[data-target="system"]').count()) await maya.close("system");
    const system = await maya.system("agents");
    await until("the list of agents", async () => {
      const said = await system.locator('.settings-content[data-settings="agents"]').innerText();
      return /Allow agents on this Home|Create agent/.test(said);
    });
    return system;
  };
  const press = async (label, name = NAME) => {
    const system = await agents();
    const row = system.locator(".pc2-card-row", { hasText: name });
    await row.getByRole("button", { name: label, exact: true }).click(WAIT);
    return { system, row };
  };
  const make = async (name, app) => {
    const system = await agents();
    await system.locator("#agent-name").fill(name);
    await system.locator("#agent-host").fill(app);
    await system.locator("#agent-create").click(WAIT);
    const row = system.locator(".pc2-card-row", { hasText: name });
    await row.getByRole("button", { name: "Turn on", exact: true }).click(WAIT);
    await row.getByRole("button", { name: "Start", exact: true }).waitFor(WAIT);
    return row.locator("[data-agent-id]").getAttribute("data-agent-id");
  };
  // Starts the agent, answers its first question, and waits for its plan.
  const plan = async (name = NAME) => {
    await press("Start", name);
    const inbox = await maya.inbox();
    const card = inbox.locator('[data-action-id^="agent-plan-approve-request:"]');
    // Each question is answered once. Its card goes only when Home has the answer.
    const answered = new Set();
    await until("the agent's plan", async () => {
      if (await card.count()) return true;
      const question = inbox.locator('[data-action-id^="capability-approve-request:agent:"]').first();
      const id = await question.isVisible() && await question.getAttribute("data-action-id");
      if (id && !answered.has(id)) {
        await question.click({ timeout: 5000 });
        answered.add(id);
      }
      return false;
    }, 300);
    return inbox;
  };
  const approve = (inbox) => inbox.locator('[data-action-id^="agent-plan-approve-request:"]').first();

  await step("the owner turns agents on and makes one", async () => {
    await maya.arrive();
    await maya.signUp();
    await maya.later();
    let system = await agents();
    await system.locator("#agent-allow").click(WAIT);
    await system.locator("#agent-name").waitFor({ state: "visible", ...WAIT });
    // The field for the app names one that this Home has, so nobody has to know a name.
    await until("the app's name", async () => [host, shipped].includes(await system.locator("#agent-host").inputValue()));
    await make(NAME, host);
    await maya.look("1-agents", await agents());
  });

  let inbox, id;
  const all = (view) => view.locator('[data-action-id^="agent-plan-approve-all:"]').first();
  const row = (system) => system.locator(".pc2-card-row", { hasText: WRITER });

  await step("the owner gives an agent of the release a task", async () => {
    const id = await make(WRITER, shipped);
    const { system } = await press("Task", WRITER);
    await system.locator("#agent-task-text").fill(TASK);
    await maya.look("2-task", system);
    await system.getByRole("button", { name: "Save task", exact: true }).click(WAIT);
    await system.locator("#agent-task-text").waitFor({ state: "detached", ...WAIT });
    assert.equal(await system.locator("#agents-status").innerText(), "", "System says that something went wrong");
    await ask("before", { id });
  });

  await step("one card shows each step: the task, the model and one draft", async () => {
    inbox = await plan(WRITER);
    // The agent hands in one step after another, and the card stands there from the first.
    await all(inbox).filter({ hasText: "Approve all 3 steps" }).waitFor({ state: "visible", ...WAIT });
    const said = await inbox.locator("body").innerText();
    for (const words of [`${WRITER} asks you to approve 3 steps`, "Step 1 of 3", '"Documents/task.txt" in the agent\'s own folder',
      "Step 2 of 3", 'the model "Engine box" on your device', "what step 1 finds", "tokens, the most that it can use",
      "Step 3 of 3", '"Documents/draft-', "what step 2 finds", "Approve all 3 steps", "Approve only the next step", "Deny"]) {
      assert(said.includes(words), `the card does not say ${words}: ${said.slice(0, 1200)}`);
    }
    await maya.look("3-three-steps", inbox);
    await ask("nothing written", {});
  });

  await step("one yes does the whole plan with an answer of the owner's model", async () => {
    await all(inbox).click(WAIT);
    await until("the card to go", async () => !(await all(inbox).count()));
    // System says how far it is by itself. It is open all the time.
    const system = await agents();
    const said = await until("the end of the plan", async () => {
      const now = await row(system).locator("[data-agent-plan]").innerText();
      return /^Its plan (is done|ended|did not start)/.test(now) && now;
    }, 300);
    assert.equal(said, "Its plan is done, all 3 steps.");
    const { draft: written } = await ask("helper wrote", {});
    const { system: files } = await press("Files", WRITER);
    await files.getByRole("button", { name: written, exact: true }).click(WAIT);
    const text = await files.locator(".agent-file-text").innerText(WAIT);
    await maya.look("4-the-models-draft", files);
    await ask("helper read", { text });
  });

  await step("the owner allows one step after another and stops in the middle", async () => {
    await ask("before", { id: await row(await agents()).locator("[data-agent-id]").getAttribute("data-agent-id") });
    inbox = await plan(WRITER);
    await approve(inbox).click(WAIT);
    // The next card says that this text would go to the model. A label and its text can stand on two lines.
    await until("the card that sends the model the task", async () =>
      (await inbox.locator("body").innerText()).replace(/\s+/g, " ").includes(`Sends the model: ${JSON.stringify(TASK)}`));
    await maya.look("5-the-next-step", inbox);
    await ask("nothing written", {});
    const { system, row: writer } = await press("Stop", WRITER);
    await until("the agent to stop", async () => (await writer.innerText()).includes("the agent was stopped"));
    assert.equal(await system.locator("#agents-status").innerText(), "", "System says that something went wrong");
    await until("the card to go", async () => !(await (await maya.inbox()).locator("body").innerText()).includes(WRITER));
    await ask("stopped", {});
  });

  await step("a card says what the agent wants to do", async () => {
    const mine = (await agents()).locator(".pc2-card-row", { hasText: NAME });
    id = await mine.locator("[data-agent-id]").getAttribute("data-agent-id");
    await ask("before", { id });
    inbox = await plan();
    await approve(inbox).waitFor({ state: "visible", ...WAIT });
    const said = await inbox.locator("body").innerText();
    assert(said.includes(`${NAME} asks to write a file`) && said.includes(`"Documents/${draft}" in the agent's own folder`)
      && said.includes("The two reports in short."), `the card does not say who writes what: ${said.slice(0, 800)}`);
    await maya.look("6-plan", inbox);
    await ask("nothing written", {});
  });

  await step("after the owner's yes only that draft is written, and the owner can read it", async () => {
    await approve(inbox).click(WAIT);
    await ask("draft written", {});
    const { system } = await press("Files");
    await system.getByRole("button", { name: draft, exact: true }).click(WAIT);
    const text = await system.locator(".agent-file-text").innerText(WAIT);
    await maya.look("7-draft", system);
    await ask("draft read", { text });
  });

  await step("an agent that reaches for more gets nothing", async () => ask("refused", {}));

  await step("Home goes on when the agent's process is killed", async () => {
    await ask("kill", {});
    await maya.people();
    await maya.closePeople();
  });

  await step("Stop ends the agent and its rights", async () => {
    await ask("before", { id }); // People, opened since the first look, runs on in a process of its own
    inbox = await plan();
    await ask("running", {});
    const { system, row } = await press("Stop");
    await until("the agent to stop", async () => !/Stopping|Running/.test(await row.innerText()));
    assert.equal(await system.locator("#agents-status").innerText(), "", "System says that something went wrong");
    await maya.look("8-stopped", system);
    await ask("stopped", {});
  });
});
