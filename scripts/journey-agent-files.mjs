#!/usr/bin/env node
// Maya keeps two reports in Documents/Q4. An agent asks to read just these, she sees their names and places, says yes,
// and the copies hold what the reports held. A third report stays closed. Path 24 looks at the files beside her.
import { answer, listed, openRequest, yesUntil } from "./lib/inbox-requests.mjs";
import { WAIT, ask, assert, journey, until } from "./lib/journey.mjs";
import { libraryPlace, libraryRow } from "./lib/library-screen.mjs";

const [screens, base, host, size] = process.argv.slice(2);
assert(screens && base && host && ["desk", "phone"].includes(size),
  "usage: journey-agent-files.mjs <folder for pictures> <Home URL> <agent app> <desk|phone>");
const NAME = "Report reader";
const REPORTS = [
  ["report-a.txt", "Sales rose in March.\n"],
  ["report-b.txt", "Costs fell in April.\n"],
  ["report-c.txt", "A third report stays closed.\n"],
];

await journey(screens, async ({ person, step }) => {
  const maya = await person("Maya", base, size);

  const agents = async () => {
    const desktop = await maya.desktop();
    if (await desktop.locator('[data-rail="inbox"][data-shown="true"]').isVisible()) await maya.closeInbox();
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

  await step("the plan reads two reports of the owner", async () => {
    await maya.arrive();
    const desktop = await maya.signUp();
    assert.equal(desktop.parentFrame(), null, "the desktop stands in Home's own page");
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

    const library = await maya.open("library");
    const button = (name) => library.getByRole("button", { name, exact: true });
    await libraryPlace(library, "Documents", WAIT);
    await button("New").click(WAIT);
    await library.getByRole("menuitem", { name: "Folder", exact: true }).click(WAIT);
    await library.getByRole("textbox", { name: "Name" }).fill("Q4");
    await maya.page.keyboard.press("Enter");
    await library.getByText('Made "Q4".').first().waitFor(WAIT);
    await libraryRow(library, "Q4").dblclick(WAIT);
    await button("Add photos and files").click(WAIT);
    const [chosen] = await Promise.all([maya.page.waitForEvent("filechooser", WAIT), button("From this device…").click(WAIT)]);
    await chosen.setFiles(REPORTS.map(([name, text]) => ({ name, mimeType: "text/plain", buffer: Buffer.from(text) })));
    for (const [name] of REPORTS) await libraryRow(library, name).waitFor(WAIT);
    for (const [name, text] of REPORTS) {
      await libraryRow(library, name).dblclick(WAIT);
      const shown = library.getByRole("textbox", { name: `The text of ${name}` });
      await until(`the text of ${name}`, async () => (await shown.inputValue(WAIT)) === text);
      await button("Close").click(WAIT);
      await shown.waitFor({ state: "hidden", ...WAIT });
    }
    await maya.look("reports", library);
    await maya.close("library");

    system = await agents();
    await ask("before", { id: await system.locator(".pc2-card-row", { hasText: NAME }).getAttribute("data-agent-id") });
    await press("Start");
    let inbox = await maya.inbox();
    const card = await yesUntil(inbox, NAME, () => openRequest(inbox, "approve 4 steps"), "the plan of the two reports", 300);
    await maya.inbox().then(async (open) => { inbox = open; });
    const said = await card.innerText();
    for (const words of [
      `${NAME} asks you to approve 4 steps`,
      'Reads: "report-a.txt" in Documents/Q4',
      'Reads: "report-b.txt" in Documents/Q4',
      '"Documents/from-a.txt" in the agent\'s own folder',
      '"Documents/from-b.txt" in the agent\'s own folder',
    ]) {
      assert(said.includes(words), `the card does not say ${words}: ${said.slice(0, 1200)}`);
    }
    assert(!said.includes("report-c.txt"), `the card names a file that the plan did not: ${said.slice(0, 1200)}`);
    await maya.look("two-reports", inbox);
    await answer(inbox, card.getByRole("button", { name: "Approve all 4 steps", exact: true }));
    await until("the card to go", async () => !(await (await listed(await maya.inbox(), "approve 4 steps")).count()));

    const files = (await press("Files")).system;
    for (const [copy, text] of [["from-a.txt", "Sales rose in March."], ["from-b.txt", "Costs fell in April."]]) {
      await files.getByRole("button", { name: copy, exact: true }).click(WAIT);
      await until(`the copy ${copy}`, async () => {
        const held = await files.locator(".agent-file-text").innerText();
        return held.includes(text) && held;
      });
    }
    await maya.look("copies", files);
    await ask("copies written", {});

    const third = await until("the plan of the third report", async () => {
      inbox = await maya.inbox();
      const card = await openRequest(inbox, "approve 2 steps");
      if (!card) return null;
      const said = await card.innerText();
      return said.includes('Reads: "report-c.txt" in Documents/Q4') ? card : null;
    }, 300);
    await maya.look("third-report", inbox);
    // Home asks once more only after a yes.
    const deny = third.getByRole("button", { name: "Deny", exact: true });
    await inbox.waitForTimeout(700);
    await deny.click(WAIT);
    await until("the third card to go", async () => !(await (await listed(await maya.inbox(), NAME)).count()));
    await ask("third refused", {});
  });
});
