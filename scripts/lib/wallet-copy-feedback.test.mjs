import {readFileSync} from 'node:fs';
import {windowTestOptions} from './walletconnect-window-resources.mjs';
import test from 'node:test';
import assert from 'node:assert/strict';
import {browserFixture,playwright} from './wallet-connection-browser-fixture.mjs';
import {observeCopiedFeedback} from './wallet-copy-feedback.mjs';
import {browserWaitTimeoutMs, CI_WAIT_TIMEOUT_MS, LOCAL_WAIT_TIMEOUT_MS} from './browser-wait-timeout.mjs';

for(const engine of ['chromium','webkit'])test(`Copied observation survives expiry and requires both labels in ${engine}`,{
 skip:windowTestOptions(engine).skip,
},async()=>{
 const f=await browserFixture(engine);
 try{
  await f.page.clock.install();
  await f.page.evaluate(()=>{document.querySelector('#mount').innerHTML='<button id="copy" class="wallet-copy-icon" title="Copy address" aria-label="Copy address"></button>';});
  const feedback=await observeCopiedFeedback(f.page,'#copy');
  try{
   await f.page.evaluate(async()=>{const {pulseCopied}=await import('/capsules/wallet/browser/wallet-render.js');pulseCopied(document.querySelector('#copy'));});
   await f.page.clock.runFor(1200);
   assert.deepEqual(await f.page.locator('#copy').evaluate(button=>[button.title,button.getAttribute('aria-label')]),['Copy address','Copy address'],'real product feedback has expired before the host checks');
   await assert.rejects(f.page.waitForFunction(()=>{const button=document.querySelector('#copy');return button.title==='Copied'&&button.getAttribute('aria-label')==='Copied';},undefined,{timeout:50}),/Timeout/,'the old post-action poll misses the expired pulse');
   await feedback.wait();
  }finally{await feedback.close();}
  const partial=await observeCopiedFeedback(f.page,'#copy');
  try{
   await f.page.locator('#copy').evaluate(button=>{button.title='Copied';});
   await assert.rejects(partial.wait(50),/Timeout/,'a title alone does not satisfy the product feedback assertion');
   await f.page.locator('#copy').evaluate(button=>{button.setAttribute('aria-label','Copied');});
   await partial.wait();
  }finally{await partial.close();}
 }finally{await f.close();}
});

function sourceFunction(source, name) {
  const start = source.search(new RegExp(`(?:async )?function ${name}\\(`));
  assert.ok(start >= 0, `${name} is present in wallet.js`);
  const lineStart = source.lastIndexOf("\n", start) + 1;
  const indent = source.slice(lineStart, start);
  const end = source.indexOf(`\n${indent}}`, start);
  assert.ok(end > start, `${name} has a closing brace`);
  return source.slice(start, end + indent.length + 2);
}

test("observeCopiedFeedback().wait() reads browserWaitTimeoutMs() when the caller omits a timeout", async () => {
  const savedTimeout = process.env.ELASTOS_BROWSER_TIMEOUT_MS;
  const savedCi = process.env.CI;
  const calls = [];
  const frame = {
    async evaluateHandle() {
      return {
        async evaluate() {},
        async dispose() {},
      };
    },
    async waitForFunction(_predicate, _observation, options) {
      calls.push(options.timeout);
    },
  };
  let feedback;
  try {
    feedback = await observeCopiedFeedback(frame, "#copy");
    process.env.ELASTOS_BROWSER_TIMEOUT_MS = String(CI_WAIT_TIMEOUT_MS);
    delete process.env.CI;
    await feedback.wait();
    delete process.env.ELASTOS_BROWSER_TIMEOUT_MS;
    process.env.CI = "true";
    await feedback.wait();
    process.env.CI = "false";
    await feedback.wait();
    await feedback.wait(40);
    assert.equal(CI_WAIT_TIMEOUT_MS, 15000);
    assert.equal(LOCAL_WAIT_TIMEOUT_MS, 5000);
    assert.deepEqual(calls, [
      CI_WAIT_TIMEOUT_MS,
      CI_WAIT_TIMEOUT_MS,
      LOCAL_WAIT_TIMEOUT_MS,
      40,
    ]);
    assert.equal(calls[0], browserWaitTimeoutMs({ELASTOS_BROWSER_TIMEOUT_MS: "15000"}));
    assert.equal(calls[1], browserWaitTimeoutMs({CI: "true"}));
    assert.equal(calls[2], browserWaitTimeoutMs({CI: "false"}));
  } finally {
    if (savedTimeout === undefined) {
      delete process.env.ELASTOS_BROWSER_TIMEOUT_MS;
    } else {
      process.env.ELASTOS_BROWSER_TIMEOUT_MS = savedTimeout;
    }
    if (savedCi === undefined) {
      delete process.env.CI;
    } else {
      process.env.CI = savedCi;
    }
    if (feedback) {
      await feedback.close();
    }
  }
});

for (const engine of ["chromium", "webkit"]) {
  test(`observeCopiedFeedback ignores a copy button that already says Copied in ${engine}`, {
    skip: windowTestOptions(engine).skip,
  }, async () => {
    const f = await browserFixture(engine);
    try {
      await f.page.evaluate(() => {
        document.querySelector("#mount").innerHTML = '<button id="copy" class="wallet-copy-icon" title="Copied" aria-label="Copied"></button>';
      });
      const feedback = await observeCopiedFeedback(f.page, "#copy");
      try {
        await assert.rejects(
          feedback.wait(50),
          /Timeout/,
          "a button that already says Copied is not feedback from this action",
        );
        await f.page.locator("#copy").evaluate((button) => {
          button.title = "Copy address";
          button.setAttribute("aria-label", "Copy address");
        });
        await f.page.locator("#copy").evaluate((button) => {
          button.title = "Copied";
          button.setAttribute("aria-label", "Copied");
        });
        await feedback.wait(50);
      } finally {
        await feedback.close();
      }
    } finally {
      await f.close();
    }
  });

  test(`renderAll during an in-flight copyText keeps the connected hero copy button in ${engine}`, {
    skip: windowTestOptions(engine).skip,
  }, async () => {
    const walletSource = readFileSync(new URL("../../capsules/wallet/browser/wallet.js", import.meta.url), "utf8");
    const heroSource = sourceFunction(walletSource, "renderHeroAccount");
    const allSource = sourceFunction(walletSource, "renderAll");
    const f = await browserFixture(engine);
    try {
      const result = await f.page.evaluate(async ({heroSource, allSource}) => {
        const {accountDisplayName, cardAddressDisplay, cardNetworkLabel} = await import("/capsules/wallet/browser/wallet-format.js");
        const {copyIconButton} = await import("/capsules/wallet/browser/wallet-render.js");
        const {createWalletAccountActions} = await import("/capsules/wallet/browser/wallet-account-actions.js");
        document.querySelector("#mount").innerHTML = [
          '<article id="wallet-account-card"></article>',
          '<p id="wallet-account-card-address"></p>',
          '<p id="wallet-account-card-name"></p>',
          '<p id="wallet-account-card-network"></p>',
          '<span id="wallet-account-card-copy"></span>',
          '<div class="wallet-hero-scene"></div>',
        ].join("");
        const state = {
          accounts: [{
            account_id: "acc-esc",
            address: "0x1111111111111111111111111111111111111111",
            name: "Family",
            label: "Family",
            proof_type: "managed_evm",
            chain_namespace: "eip155:20",
          }],
        };
        const noop = () => {};
        const renderAll = new Function("deps", `
          let selectedAccountId = "";
          let currentRequests = [];
          let currentApprovalMethods = {};
          let currentInventory = { entries: [], unavailable: true };
          const accountCardNode = deps.accountCardNode;
          const heroSceneNode = deps.heroSceneNode;
          const accountCardAddressNode = deps.accountCardAddressNode;
          const accountCardNameNode = deps.accountCardNameNode;
          const accountCardNetworkNode = deps.accountCardNetworkNode;
          const accountCardCopyNode = deps.accountCardCopyNode;
          const getPrivacyMode = deps.getPrivacyMode;
          const cardAddressDisplay = deps.cardAddressDisplay;
          const cardNetworkLabel = deps.cardNetworkLabel;
          const accountDisplayName = deps.accountDisplayName;
          const copyIconButton = deps.copyIconButton;
          const selectedOrDefaultAccount = deps.selectedOrDefaultAccount;
          const requestsWithDecisions = deps.requestsWithDecisions;
          const buildViewAccounts = deps.buildViewAccounts;
          const pendingWalletRequests = deps.pendingWalletRequests;
          const renderHero = deps.renderHero;
          const renderAccounts = deps.renderAccounts;
          const renderSettingsWallets = deps.renderSettingsWallets;
          const renderWalletReviewRequests = deps.renderWalletReviewRequests;
          const renderMethods = deps.renderMethods;
          const renderActivity = deps.renderActivity;
          const renderApprovalsBadge = deps.renderApprovalsBadge;
          const updateFlowButtons = deps.updateFlowButtons;
          ${heroSource}
          ${allSource}
          return renderAll;
        `)({
          accountCardNode: document.querySelector("#wallet-account-card"),
          heroSceneNode: document.querySelector(".wallet-hero-scene"),
          accountCardAddressNode: document.querySelector("#wallet-account-card-address"),
          accountCardNameNode: document.querySelector("#wallet-account-card-name"),
          accountCardNetworkNode: document.querySelector("#wallet-account-card-network"),
          accountCardCopyNode: document.querySelector("#wallet-account-card-copy"),
          getPrivacyMode: () => false,
          cardAddressDisplay,
          cardNetworkLabel,
          accountDisplayName,
          copyIconButton,
          selectedOrDefaultAccount: (accounts) => accounts[0] || null,
          requestsWithDecisions: (values) => values,
          buildViewAccounts: () => state.accounts,
          pendingWalletRequests: () => [],
          renderHero: noop,
          renderAccounts: noop,
          renderSettingsWallets: noop,
          renderWalletReviewRequests: noop,
          renderMethods: noop,
          renderActivity: noop,
          renderApprovalsBadge: noop,
          updateFlowButtons: noop,
        });
        const host = document.querySelector("#wallet-account-card-copy");
        const live = () => host.querySelector(".wallet-copy-icon");
        renderAll();
        const button = live();
        button.dataset.walletCopyProbe = "origin";
        let release;
        const pending = new Promise((resolve) => {
          release = resolve;
        });
        let copyValue = "";
        let markDone;
        const done = new Promise((resolve) => {
          markDone = resolve;
        });
        const actions = createWalletAccountActions({
          askForAddress: async () => {},
          copyText: async (value) => {
            copyValue = value;
            await pending;
          },
          showStatus: () => {
            markDone();
          },
        });
        actions.onDocumentClick({
          target: button,
          stopPropagation() {},
        });
        await new Promise((resolve) => setTimeout(resolve));
        if (copyValue !== state.accounts[0].address) {
          throw new Error(`copyText did not start with the hero address: ${copyValue}`);
        }
        renderAll();
        const keptWhileCopyTextPending = live() === button && live().dataset.walletCopyProbe === "origin";
        release();
        await done;
        const afterCopy = live();
        const keptAfterCopy = afterCopy === button
          && button.isConnected
          && button.title === "Copied"
          && button.getAttribute("aria-label") === "Copied";
        renderAll();
        const keptDuringPulse = live() === button
          && button.isConnected
          && button.title === "Copied"
          && button.getAttribute("aria-label") === "Copied";
        state.accounts[0].address = "0x2222222222222222222222222222222222222222";
        renderAll();
        const replaced = live();
        const replacedForAddress = replaced !== button
          && !button.isConnected
          && replaced.dataset.walletCopyAddress === state.accounts[0].address
          && replaced.title === "Copy address"
          && replaced.getAttribute("aria-label") === "Copy Family address";
        replaced.dataset.walletCopyProbe = "renamed";
        state.accounts[0].name = "Office";
        renderAll();
        const renamed = live();
        const replacedForName = renamed !== replaced
          && renamed.dataset.walletCopyProbe !== "renamed"
          && renamed.dataset.walletCopyAddress === state.accounts[0].address
          && renamed.getAttribute("aria-label") === "Copy Office address"
          && document.querySelector("#wallet-account-card-name").textContent === "Office";
        state.accounts = [];
        renderAll();
        const clearedWhenNoAccount = live() === null;
        state.accounts = [{
          account_id: "acc-esc",
          address: "0x2222222222222222222222222222222222222222",
          name: "Office",
          label: "Family",
          proof_type: "managed_evm",
          chain_namespace: "eip155:20",
        }];
        renderAll();
        const restored = live();
        return {
          copyValue,
          keptWhileCopyTextPending,
          keptAfterCopy,
          keptDuringPulse,
          replacedForAddress,
          replacedForName,
          clearedWhenNoAccount,
          restoredAddress: restored ? restored.dataset.walletCopyAddress : "",
          restoredLabel: restored ? restored.getAttribute("aria-label") : "",
        };
      }, {heroSource, allSource});
      assert.equal(result.copyValue, "0x1111111111111111111111111111111111111111");
      assert.equal(result.keptWhileCopyTextPending, true, "renderAll while copyText is waiting replaces the clicked button");
      assert.equal(result.keptAfterCopy, true, "Copied pulse lands on the button still in the card");
      assert.equal(result.keptDuringPulse, true, "a refresh during the Copied pulse keeps that same button");
      assert.equal(result.replacedForAddress, true, "a new address still replaces the hero copy button");
      assert.equal(result.replacedForName, true, "a new display name still replaces the hero copy button");
      assert.equal(result.clearedWhenNoAccount, true, "no account clears the hero copy button");
      assert.equal(result.restoredAddress, "0x2222222222222222222222222222222222222222");
      assert.equal(result.restoredLabel, "Copy Office address");
    } finally {
      await f.close();
    }
  });
}

for (const engine of ["chromium", "webkit"]) {
  test(`observeCopiedFeedback ignores an unrelated DOM mutation while the copy button already says Copied in ${engine}`, {
    skip: windowTestOptions(engine).skip,
  }, async () => {
    const f = await browserFixture(engine);
    try {
      await f.page.evaluate(() => {
        document.querySelector("#mount").innerHTML = [
          '<button id="copy" class="wallet-copy-icon" title="Copied" aria-label="Copied"></button>',
          '<p id="status"></p>',
          '<div id="accounts"></div>',
        ].join("");
      });
      const feedback = await observeCopiedFeedback(f.page, "#copy");
      try {
        await f.page.evaluate(() => {
          const status = document.querySelector("#status");
          status.textContent = "Could not copy that address.";
          status.setAttribute("title", "status");
          document.querySelector("#accounts").replaceChildren(document.createElement("article"));
        });
        await assert.rejects(
          feedback.wait(50),
          /Timeout/,
          "an unrelated DOM mutation does not count as Copied feedback",
        );
        await f.page.evaluate(() => {
          const mount = document.querySelector("#mount");
          const button = document.createElement("button");
          button.id = "copy";
          button.className = "wallet-copy-icon";
          button.title = "Copied";
          button.setAttribute("aria-label", "Copied");
          mount.replaceChildren(
            button,
            document.querySelector("#status"),
            document.querySelector("#accounts"),
          );
        });
        await feedback.wait(50);
      } finally {
        await feedback.close();
      }
    } finally {
      await f.close();
    }
  });
}
