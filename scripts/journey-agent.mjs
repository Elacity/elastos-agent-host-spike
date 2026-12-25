#!/usr/bin/env node
// Maya lets an agent work for her, in a real browser and with clicks only: she turns agents on, makes one, reads what it
// wants to do, says yes, and stops it. Path 24 of scripts/v3-acceptance runs this and looks at the processes and the files.
import { WAIT, ask, assert, journey, until } from "./lib/journey.mjs";

const [screens, base, host, draft] = process.argv.slice(2);
assert(screens && base && host && draft, "usage: journey-agent.mjs <folder for pictures> <Home URL> <agent app> <file it writes>");
const NAME = "Research helper";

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
  const press = async (label) => {
    const system = await agents();
    const row = system.locator(".pc2-card-row", { hasText: NAME });
    await row.getByRole("button", { name: label, exact: true }).click(WAIT);
    return { system, row };
  };
  // Starts the agent, answers its first question, and waits for its plan.
  const plan = async () => {
    await press("Start");
    const inbox = await maya.inbox();
    const card = inbox.locator('[data-action-id^="agent-plan-approve-request:"]');
    await until("the agent's plan", async () => {
      if (await card.count()) return true;
      const question = inbox.locator('[data-action-id^="capability-approve-request:agent:"]').first();
      if (await question.isVisible()) await question.click({ timeout: 5000 }).catch(() => {});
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
    await system.locator("#agent-name").fill(NAME);
    await system.locator("#agent-host").fill(host);
    await system.locator("#agent-create").click(WAIT);
    const row = system.locator(".pc2-card-row", { hasText: NAME });
    await row.getByRole("button", { name: "Turn on", exact: true }).click(WAIT);
    await row.getByRole("button", { name: "Start", exact: true }).waitFor(WAIT);
    await maya.look("1-agents", system);
  });

  let inbox, id;
  await step("a card says what the agent wants to do", async () => {
    id = await (await agents()).locator("[data-agent-id]").getAttribute("data-agent-id");
    await ask("before", { id });
    inbox = await plan();
    await approve(inbox).waitFor({ state: "visible", ...WAIT });
    const said = await inbox.locator("body").innerText();
    assert(said.includes(`${NAME} asks to write a file`) && said.includes(`"Documents/${draft}" in the agent's own folder`)
      && said.includes("The two reports in short."), `the card does not say who writes what: ${said.slice(0, 800)}`);
    await maya.look("2-plan", inbox);
    await ask("nothing written", {});
  });

  await step("after the owner's yes only that draft is written, and the owner can read it", async () => {
    await approve(inbox).click(WAIT);
    await ask("draft written", {});
    const { system } = await press("Files");
    await system.getByRole("button", { name: draft, exact: true }).click(WAIT);
    const text = await system.locator(".agent-file-text").innerText(WAIT);
    await maya.look("3-draft", system);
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
    await maya.look("4-stopped", system);
    await ask("stopped", {});
  });
});
