import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { chromium, startSystemFixtureServer, jsonResponse, makeAppearanceRecord, makeSystemSummary } from './system-uiux-fixture.mjs';
import { productSmokeLaunchOptions } from './product-smoke-browser.mjs';

// The Kit note and the Profile row are conditions: the download event, then
// the note text, then the setup row hidden. Measured 0.94 s and 0.71 s on
// this Mac once Chromium was warm (5 Dec 2026). A loaded CI runner spent the
// whole 30 s node budget before those conditions were checked, because that
// budget was also Playwright's 30 s navigation cap. 90 s is startup plus the
// same conditions. Navigation and the download event use 60 s. The note and
// the hidden row stay on their 5 s condition caps.
for (const summaryFails of [false, true]) {
  test(
    `password Kit keeps Profile confirmation and updates setup in place (summary failure ${summaryFails})`,
    { timeout: 90_000 },
    async () => {
  let exported = false, saved = false, exports = 0, summaryReads = 0, release;
  const held = new Promise(done => { release = done; });
  const server = await startSystemFixtureServer({
    title: 'Recovery download regression',
    hostScript: `addEventListener('message', event => {
      if (event.data?.type === 'elastos.home.passkey-step-up.request/v1') event.source.postMessage({
        type: 'elastos.home.passkey-step-up.result/v1', requestId: event.data.requestId, stepUpToken: 'fixture-step-up'
      }, '*');
    });`,
    onApiRequest: async ({ request, response, url }) => {
      if (url.pathname === '/api/apps/system/summary') {
        summaryReads++;
        if (exported) await held;
        if (exported && summaryFails) { jsonResponse(response, {}, 503); return true; }
        const summary = makeSystemSummary(makeAppearanceRecord());
        summary.identity.profile_readiness.status = exported ? 'ready' : 'setup_required';
        summary.identity.recovery_readiness = { schema: 'elastos.recovery.readiness/v1', status: saved ? 'ready' : 'setup_required' };
        summary.identity.profile_setup_display_name = 'Fixture Profile';
        jsonResponse(response, summary); return true;
      }
      if (url.pathname === '/api/auth/recovery/status') {
        jsonResponse(response, { principal_id: 'person:fixture', localhost_root: 'localhost://fixture', recovery_configured: true,
          recovery_download_available: true, protection_configured: true }); return true;
      }
      if (url.pathname === '/api/auth/recovery/full-export') {
        let body = ''; for await (const part of request) body += part;
        const input = JSON.parse(body);
        assert.equal(input.download_password, 'fixture password');
        assert.equal(input.profile_display_name, exports ? undefined : 'Fixture Profile');
        exported = true;
        exports++;
        // The Rust package round-trip regression proves this metadata belongs to the encrypted Kit.
        jsonResponse(response, { schema: 'elastos.full-recovery-bundle.package/v1', bundle_id: `bundle:${exports}`, principal_id: 'person:fixture',
          included: { people_identity: true }, protection: { cipher: 'aes-256-gcm' } }); return true;
      }
      if (url.pathname === '/api/auth/recovery/kit-saved') {
        let body = ''; for await (const part of request) body += part;
        assert.deepEqual(JSON.parse(body), { schema: 'elastos.full-recovery-bundle.saved.request/v1', bundle_id: `bundle:${exports}` });
        saved = true;
        jsonResponse(response, { saved: true }); return true;
      }
      return false;
    },
  });
  const browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  try {
    const page = await browser.newPage({ viewport: { width: 1050, height: 900 } });
    page.setDefaultTimeout(60_000);
    page.setDefaultNavigationTimeout(60_000);
    // Exercise the full System module and real event handlers, with fixture authority responses.
    await page.route('**/fixture?*', async route => {
      const response = await route.fetch();
      await route.fulfill({ response, body: (await response.text()).replace('sandbox="allow-forms', 'sandbox="allow-downloads allow-forms') });
    });
    await page.goto(`${server.baseUrl}/fixture?settings=security`);
    const frame = page.frameLocator('#system-frame');
    await frame.locator('#recovery-profile-setup').waitFor({ state: 'visible' });
    // refreshRecoveryStatus() sets this status and label, then moves focus to
    // the Profile name in the same task (focusRequestedSettingsAction). A fill
    // before that lost its text to the Profile name under load, so the export
    // carried no password and the fixture refused it: no download.
    await frame.locator('[data-field="recovery-status"]', { hasText: 'Finish setup' }).waitFor();
    await frame.locator('#recovery-download', { hasText: 'Create Profile and save kit' }).waitFor();
    await frame.locator('#recovery-password').fill('fixture password');
    assert.equal(await frame.locator('#recovery-password').inputValue(), 'fixture password');
    await frame.locator('#recovery-password-repeat').fill('fixture password');
    // The person cancels in the browser's own window. No page hears of that.
    const note = frame.locator('[data-field="recovery-note"]');
    const question = frame.locator('[data-field="recovery-saving-text"]');
    const cancelled = page.waitForEvent('download');
    await frame.locator('#recovery-download').click();
    await (await cancelled).cancel();
    // While System still works on this one, nobody is asked what they could not answer.
    await frame.locator('[data-field="recovery-status"]', { hasText: 'Not saved yet' }).waitFor();
    assert.equal(await frame.locator('#recovery-saving').isVisible(), false);
    release();
    await question.filter({ hasText: 'Your browser is saving elastos-recovery-person-fixture.json. Do you have the file?' }).waitFor();
    await frame.locator('[data-field="recovery-status"]', { hasText: 'Not saved yet' }).waitFor();
    assert.doesNotMatch(await frame.locator('body').innerText(), /Recovery Kit (downloaded|saved)/);
    assert.equal(saved, false, 'nothing counts the kit as saved');
    // So they save it again, with the same password, and then have the file.
    await frame.locator('#recovery-save-again:enabled').waitFor();
    assert.equal(await frame.locator('#recovery-password').inputValue(), 'fixture password');
    const download = page.waitForEvent('download');
    await frame.locator('#recovery-save-again').click();
    await download;
    await frame.locator('#recovery-download:enabled').waitFor();
    assert.equal(exports, 2);
    await frame.locator('#recovery-have-file').click();
    await note.filter({ hasText: 'It includes your Profile.' }).waitFor({ timeout: 5000 });
    await frame.locator('#recovery-profile-setup').waitFor({ state: 'hidden', timeout: 5000 });
    assert.match(await note.textContent(), /Store it offline\. It includes your Profile\./);
    assert.doesNotMatch(await note.textContent(), /Refresh System/);
    assert.equal(saved, true);
    assert.equal(await frame.locator('#recovery-saving').isVisible(), false);
    assert(summaryReads >= 2, 'System refreshes setup state without a page refresh');
    assert.equal(await frame.locator('#recovery-password').inputValue(), '');
    assert.equal(await frame.locator('#recovery-password-repeat').inputValue(), '');
    if (process.env.PRODUCT_FAULT_PICTURES) {
      await mkdir(process.env.PRODUCT_FAULT_PICTURES, { recursive: true });
      await page.screenshot({ path: `${process.env.PRODUCT_FAULT_PICTURES}/99-recovery-${summaryFails ? 'summary-unavailable' : 'ready'}.png` });
      await page.setViewportSize({ width: 390, height: 844 });
      await note.scrollIntoViewIfNeeded();
      await page.screenshot({ path: `${process.env.PRODUCT_FAULT_PICTURES}/99-recovery-phone-${summaryFails ? 'summary-unavailable' : 'ready'}.png` });
    }
    assert.deepEqual(server.requestFailures, [], 'the fixture accepted every request');
  } catch (error) {
    if (server.requestFailures.length) error.message += `\nfixture request failures: ${JSON.stringify(server.requestFailures)}`;
    throw error;
  } finally { release(); await browser.close(); await server.close(); }
});
}

// A failed save says what happened and leaves the kit's own status as it was.
for (const [name, ready, passkey, answer, button, status, text] of [
  ['a passkey that was not used', true, { error: 'You did not confirm with your passkey, so Home did not go on.' }, null,
    'Download Recovery Kit', '', 'You did not confirm with your passkey, so Home did not go on.'],
  ['a new Home without a passphrase', false, { stepUpToken: 'fixture-step-up' }, 'home_locked',
    'Create Profile and save kit', 'Finish setup', 'Set a Home passphrase first: choose Home keys in the account menu, then try again.'],
]) {
  test(`${name} is said, and the kit status stays`, { timeout: 90_000 }, async () => {
    const server = await startSystemFixtureServer({
      title: 'Recovery failure',
      hostScript: `addEventListener('message', event => {
        if (event.data?.type === 'elastos.home.passkey-step-up.request/v1') event.source.postMessage({
          type: 'elastos.home.passkey-step-up.result/v1', requestId: event.data.requestId, ...${JSON.stringify(passkey)}
        }, '*');
      });`,
      onApiRequest: async ({ response, url }) => {
        if (url.pathname === '/api/apps/system/summary') {
          const summary = makeSystemSummary(makeAppearanceRecord());
          summary.identity.profile_readiness.status = ready ? 'ready' : 'setup_required';
          summary.identity.profile_setup_display_name = 'Fixture Profile';
          jsonResponse(response, summary); return true;
        }
        if (url.pathname === '/api/auth/recovery/status') {
          jsonResponse(response, { principal_id: 'person:fixture', localhost_root: 'localhost://fixture', recovery_configured: ready,
            recovery_download_available: ready, protection_configured: ready }); return true;
        }
        if (url.pathname === '/api/auth/recovery/full-export') {
          assert.ok(answer, 'nothing is sent without the passkey');
          response.writeHead(500, { 'content-type': 'text/plain', 'access-control-allow-origin': '*' }); response.end(answer); return true;
        }
        return false;
      },
    });
    const browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
    try {
      const page = await browser.newPage({ viewport: { width: 1050, height: 900 } });
      page.setDefaultTimeout(60_000);
      page.setDefaultNavigationTimeout(60_000);
      await page.goto(`${server.baseUrl}/fixture?settings=security`);
      const frame = page.frameLocator('#system-frame');
      const save = frame.locator('#recovery-download', { hasText: button });
      await save.waitFor();
      const label = frame.locator('[data-field="recovery-status"]');
      await frame.locator('[data-field="recovery-note"]:not([hidden])').waitFor();
      assert.equal(await label.textContent(), status);
      await save.click();
      await frame.locator('[data-field="recovery-note"][data-tone="error"]').waitFor();
      assert.equal(await frame.locator('[data-field="recovery-note"]').textContent(), text);
      assert.equal(await label.textContent(), status, 'a failed save says nothing new about the kit');
      await frame.locator('#recovery-download:enabled', { hasText: button }).waitFor();
      assert.deepEqual(server.requestFailures, [], 'the fixture accepted every request');
    } finally { await browser.close(); await server.close(); }
  });
}

test('no Kit is made with a password that recovery would not accept', { timeout: 90_000 }, async () => {
  const asked = [];
  const server = await startSystemFixtureServer({
    title: 'Recovery password regression',
    // Every passkey question and every export would show here.
    hostScript: `addEventListener('message', event => {
      if (event.data?.type === 'elastos.home.passkey-step-up.request/v1') fetch('/asked');
    });`,
    onApiRequest: async ({ response, url }) => {
      if (url.pathname === '/api/apps/system/summary') {
        jsonResponse(response, makeSystemSummary(makeAppearanceRecord())); return true;
      }
      if (url.pathname === '/api/auth/recovery/status') {
        jsonResponse(response, { principal_id: 'person:fixture', localhost_root: 'localhost://fixture', recovery_configured: true,
          recovery_download_available: true, protection_configured: true }); return true;
      }
      if (url.pathname === '/api/auth/recovery/full-export') asked.push(url.pathname);
      return false;
    },
  });
  const browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  try {
    const page = await browser.newPage({ viewport: { width: 1050, height: 900 } });
    page.setDefaultTimeout(60_000);
    page.setDefaultNavigationTimeout(60_000);
    page.on('request', request => { if (new URL(request.url()).pathname === '/asked') asked.push('passkey'); });
    await page.goto(`${server.baseUrl}/fixture?settings=security`);
    const frame = page.frameLocator('#system-frame');
    await frame.locator('[data-field="recovery-status"][data-tone="success"]').waitFor({ state: 'attached' });
    assert.match(await frame.locator('#recovery-password-hint').textContent(), /Nobody can reset this password\./);
    const note = frame.locator('[data-field="recovery-note"][data-tone="error"]');
    for (const [password, repeat, sentence] of [
      ['fixture password', 'fixture pasword', 'The two passwords are not the same, so no kit was made.'],
      ['fixture password', '', 'The two passwords are not the same, so no kit was made.'],
      ['', 'fixture password', 'The two passwords are not the same, so no kit was made.'],
      ['fixture password ', 'fixture password ', 'No kit was made. The password cannot begin or end with a space.'],
    ]) {
      await frame.locator('#recovery-password').fill(password);
      await frame.locator('#recovery-password-repeat').fill(repeat);
      await frame.locator('#recovery-download').click();
      await note.filter({ hasText: sentence }).waitFor({ timeout: 5000 });
      // Nothing that was typed is lost, and the button is ready for the next try.
      assert.equal(await frame.locator('#recovery-password').inputValue(), password);
      assert.equal(await frame.locator('#recovery-download').isEnabled(), true);
    }
    assert.deepEqual(asked, [], 'no passkey question and no export');
    // Two keyboards write the same letter in two ways. That is one password.
    await frame.locator('#recovery-password').fill('fixture März');
    await frame.locator('#recovery-password-repeat').fill('fixture Ma\u0308rz');
    const passkey = page.waitForRequest(request => new URL(request.url()).pathname === '/asked');
    await frame.locator('#recovery-download').click();
    await passkey;
  } finally { await browser.close(); await server.close(); }
});
