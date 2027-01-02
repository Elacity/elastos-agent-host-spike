// real_browser.mjs HOME FOLDER URL WORDS: a person signs up in HOME, opens Browser, says yes to its question and opens
// URL. The picture of the page has to arrive, and the title of the page has to be WORDS. See real_browser.py.
import { answer, openRequest } from "../lib/inbox-requests.mjs";
import { isSealedDesktop } from "../lib/home-place.mjs";
import { WAIT, assert, journey, until } from "../lib/journey.mjs";
import { ADDRESS, lookAtBrowser, machineAddress, somethingIsDrawn, websiteStands } from "../lib/real-browser-website.mjs";

const [home, screens, asked, words] = process.argv.slice(2);
const url = new URL(asked).href;
const QUESTION = "Allow Browser to open websites?";

await journey(screens, async ({ person, step }) => {
  const ada = await person("Ada", home, "desk");
  // Browser sends H.264 and nothing else. Without it the test's own web browser shows no website, whatever Browser does.
  if (!await ada.page.evaluate(() => (RTCRtpReceiver.getCapabilities("video")?.codecs || []).some((codec) => /h264/i.test(codec.mimeType)))) {
    console.log(JSON.stringify({ state: "NO RESULT", why: "the test's own web browser has no H.264 (BRAVE_BIN names another one)" }));
    process.exit(3);
  }
  const machine = machineAddress(ada.page);
  let browser;
  // What Browser's window shows now: the address, the picture and what Browser says.
  const shown = async () => {
    const { pixels, ...seen } = await look();
    return { ...seen, page: seen.surface ? machine.page() : "", drawn: somethingIsDrawn(pixels) };
  };
  const look = () => browser.evaluate(lookAtBrowser);

  await step("a new person signs up", async () => {
    await ada.arrive();
    const desktop = await ada.signUp();
    assert(isSealedDesktop(desktop), "Home shows another desktop than today's");
    await ada.later();
  });
  await step("Browser asks before it opens a website", async () => {
    browser = await ada.open("browser", { screen: true });
    const waits = browser.getByText("Waiting for your answer in Inbox", { exact: true });
    await waits.waitFor(WAIT);
    const inbox = await ada.inbox();
    const request = await until("Browser's question in Inbox", () => openRequest(inbox, QUESTION));
    await answer(inbox, request.getByRole("button", { name: "Allow", exact: true }));
    await waits.waitFor({ state: "hidden", ...WAIT });
    await ada.closeInbox();
  });
  await step(`${url} stands in the window`, async () => {
    // The yes opens Browser's own first website, and the first start of its machine takes the longest.
    let last = {};
    await until("Browser's first answer", async () => {
      last = await shown();
      return last.page || last.said;
    }, 600).catch((late) => assert.fail(`${late.message}. Browser shows ${JSON.stringify(last)}`));
    assert.notEqual(last.address, url, "Browser's own first website is not the one to test with");
    const address = browser.locator(ADDRESS);
    await address.fill(url, WAIT);
    machine.from();
    await address.press("Enter");
    await until("the website", async () => {
      last = { ...await shown(), machine: machine.told() };
      return websiteStands(last, last.machine, url, words);
    }, 300).catch((late) => assert.fail(`${late.message}. Browser shows ${JSON.stringify(last)}`));
    // The first frames after it are still those of the page before, or white.
    const before = last.picture;
    await until("a picture of the website that goes on", async () => {
      last = { ...await shown(), machine: machine.told() };
      return last.drawn && last.picture > before + 1 && websiteStands(last, last.machine, url, words);
    }, 60).catch((late) => assert.fail(`${late.message}. Browser shows ${JSON.stringify(last)}`));
    await ada.page.screenshot({ path: `${screens}/website.png` });
    return `"${last.machine.title}"`;
  });
});
