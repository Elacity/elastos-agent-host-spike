import test from 'node:test';
import { createHash } from 'node:crypto';
import { LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA } from '../capsules/home/browser/recovery-kit-file.js';
import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { chromium, startSystemFixtureServer, jsonResponse, makeAppearanceRecord, makeSystemSummary } from './system-uiux-fixture.mjs';
import { productSmokeLaunchOptions } from './product-smoke-browser.mjs';

async function exerciseRecoverySave({ summaryFails = false, localArchive = false }) {
  let exported = false, saved = false, exports = 0, summaryReads = 0, releaseInitialStatus = null, release;
  const held = new Promise(done => { release = done; });
  const initialStatusGate = new Promise(resolve => { releaseInitialStatus = resolve; });
  let statusHeldOnce = false;
  let localEnabled = false;
  let importDigest;
  const account = { principal_id: 'person:fixture', localhost_root: 'localhost://fixture' };
  const reference = { schema: LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA, has_profile: false, kind: 'package', ...account,
    sha256: 'a'.repeat(64), filename: 'a'.repeat(64) + '.json', capability: 'c'.repeat(64), bytes: 64_000_000 };
  const server = await startSystemFixtureServer({
    title: 'Recovery download regression',
    hostScript: `addEventListener('message', event => {
      if (event.data?.type === 'elastos.home.passkey-step-up.request/v1') {
        window.lastApproval = event.data.request;
        event.source.postMessage({
        type: 'elastos.home.passkey-step-up.result/v1', requestId: event.data.requestId, stepUpToken: 'fixture-step-up'
      }, '*');
      }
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
        if (!statusHeldOnce) {
          statusHeldOnce = true;
          await initialStatusGate;
        }
        jsonResponse(response, { principal_id: 'person:fixture', localhost_root: 'localhost://fixture', recovery_configured: true,
          recovery_download_available: true, protection_configured: true,
          ...(url.searchParams.get('include_local_archive') === 'true' ? { local_archive_export_available: localEnabled } : {}) }); return true;
      }
      if (url.pathname === '/api/auth/recovery/full-export') {
        let body = ''; for await (const part of request) body += part;
        const input = JSON.parse(body);
        assert.equal(input.download_password, 'fixture password');
        if (input.save_to_home) {
          assert(localEnabled);
          assert.equal(input.step_up_token, 'fixture-step-up');
          jsonResponse(response, reference); return true;
        }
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
      if (url.pathname === '/api/auth/recovery/full-import') {
        let body = ''; for await (const part of request) body += part;
        const input = JSON.parse(body);
        assert.deepEqual(input.package, reference);
        assert.equal(Object.hasOwn(input, 'require_profile'), false);
        assert.equal(input.password, 'fixture password');
        assert.equal(request.headers['x-elastos-step-up-token'], 'fixture-step-up');
        importDigest = 'sha256:' + createHash('sha256').update(body).digest('hex');
        jsonResponse(response, { schema: 'elastos.full-recovery-bundle.import.response/v2',
          wallet_restore: { status: 'complete' }, people_identity_restore: { status: 'absent' }, runtime_audit: { status: 'complete' } });
        return true;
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
    assert.equal(
      await frame.locator('#recovery-download').isDisabled(),
      true,
      'Recovery download stays disabled until recovery status has settled',
    );
    await frame.locator('#recovery-password').focus();
    releaseInitialStatus();
    await frame.locator('#recovery-download:not([disabled])').waitFor({ timeout: 5000 });
    assert.equal(
      await frame.locator(':focus').getAttribute('id'),
      'recovery-password',
      'Late recovery status arrival keeps focus on the active input',
    );
    // refreshRecoveryStatus() sets this status and label, then moves focus to
    // the Profile name in the same task (focusRequestedSettingsAction). A fill
    // before that lost its text to the Profile name under load, so the export
    // carried no password and the fixture refused it: no download.
    await frame.locator('[data-field="recovery-status"]', { hasText: 'Finish setup' }).waitFor();
    await frame.locator('#recovery-download', { hasText: 'Create Profile and save kit' }).waitFor();
    const note = frame.locator('[data-field="recovery-note"]');
    if (localArchive) {
      const saveLocal = frame.getByRole('button', { name: 'Create Profile and save kit on Home computer', exact: true });
      assert.equal(await saveLocal.isVisible(), false);
      localEnabled = true;
      await page.reload();
      await saveLocal.waitFor();
      await frame.locator('#recovery-password').fill('fixture password');
      await frame.locator('#recovery-password-repeat').fill('fixture password');
      let downloaded = false;
      page.on('download', () => { downloaded = true; });
      await saveLocal.click();
      await note.filter({ hasText: 'recovery-kit-transfer/' + reference.filename }).waitFor();
      const receipt = await note.textContent();
      assert(receipt.includes('private offline storage') && receipt.includes('stage --file'));
      assert(!receipt.includes(reference.capability));
      assert.equal(await page.evaluate(() => window.lastApproval.save_to_home), true);
      assert.equal(downloaded, false);
      assert.equal(await frame.locator('#recovery-password-repeat').inputValue(), '');
      await frame.locator('#recovery-password').fill('fixture password');
      await frame.locator('#recovery-import').setInputFiles({ name: 'fixture.reference.json',
        mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(reference)) });
      await note.filter({ hasText: 'Recovery Kit imported.' }).waitFor();
      assert.equal(await page.evaluate(() => window.lastApproval.request_sha256), importDigest);
      return;
    }
    await frame.locator('#recovery-password').fill('fixture password');
    assert.equal(await frame.locator('#recovery-password').inputValue(), 'fixture password');
    await frame.locator('#recovery-password-repeat').fill('fixture password');
    // The person cancels in the browser's own window. No page hears of that.
    const question = frame.locator('[data-field="recovery-saving-text"]');
    const cancelled = page.waitForEvent('download');
    await frame.locator('#recovery-download').click();
    await (await cancelled).cancel();
    // While System still works on this one, nobody is asked what they could not answer.
    await frame.locator('[data-field="recovery-status"]', { hasText: 'Not saved yet' }).waitFor();
    assert.equal(await frame.locator('#recovery-saving').isVisible(), false);
    release();
    await question.filter({ hasText: 'Home asked your browser to save elastos-recovery-person-fixture.json. Do you have the file?' }).waitFor();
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
    assert.doesNotMatch(await note.textContent(), /Refresh (?:System|This Home)/);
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
  } finally { releaseInitialStatus?.(); release(); await browser.close(); await server.close(); }
}
// The Kit note and the Profile row are conditions: the download event, then
// the note text, then the setup row hidden. Measured 0.94 s and 0.71 s on
// this Mac once Chromium was warm (5 Dec 2026). A loaded CI runner spent the
// whole 30 s node budget before those conditions were checked, because that
// budget was also Playwright's 30 s navigation cap. 90 s is startup plus the
// same conditions. Navigation and the download event use 60 s. The note and
// the hidden row stay on their 5 s condition caps.
for (const summaryFails of [false, true]) {
  test(`password Kit keeps Profile confirmation and updates setup in place (summary failure ${summaryFails})`,
    { timeout: 90_000 }, () => exerciseRecoverySave({ summaryFails }));
}
test('System saves a local archive, explains offline collection and imports its private reference',
  { timeout: 30000 }, () => exerciseRecoverySave({ localArchive: true }));

// A failed save says what happened and leaves the kit's own status as it was.
for (const [name, ready, passkey, answer, button, status, text] of [
  ['a passkey that was not used', true, { error: 'You did not confirm with your passkey, so Home did not go on.' }, null,
    'Download Recovery Kit', '', 'You did not confirm with your passkey, so Home did not go on.'],
  ['a new Home without a passphrase', false, { stepUpToken: 'fixture-step-up' }, 'home_locked',
    'Create Profile and save kit', 'Finish setup', 'Set a Home passphrase first: choose Home keys in the ElastOS menu, then try again.'],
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

test('an unfinished recovery asks for no first Profile, and a kit saved meanwhile makes none', { timeout: 90_000 }, async () => {
  const account = { principal_id: 'person:fixture', localhost_root: 'localhost://fixture' };
  let releaseStatus, sent = null, sayStatusAsked;
  const statusGate = new Promise(resolve => { releaseStatus = resolve; });
  const statusAsked = new Promise(resolve => { sayStatusAsked = resolve; });
  const server = await startSystemFixtureServer({
    title: 'Unfinished recovery',
    hostScript: `addEventListener('message', event => {
      if (event.data?.type === 'elastos.home.passkey-step-up.request/v1') event.source.postMessage({
        type: 'elastos.home.passkey-step-up.result/v1', requestId: event.data.requestId, stepUpToken: 'fixture-step-up'
      }, '*');
    });`,
    onApiRequest: async ({ request, response, url }) => {
      if (url.pathname === '/api/apps/system/summary') {
        const summary = makeSystemSummary(makeAppearanceRecord());
        summary.identity.profile_readiness.status = 'setup_required';
        summary.identity.recovery_readiness = { schema: 'elastos.recovery.readiness/v1', status: 'setup_required', reason: 'recovery_unfinished' };
        summary.identity.profile_setup_display_name = 'Fixture Profile';
        jsonResponse(response, summary); return true;
      }
      if (url.pathname === '/api/auth/recovery/status') {
        sayStatusAsked();
        await statusGate;
        jsonResponse(response, { ...account, recovery_configured: true, recovery_download_available: true, protection_configured: true,
          required_actions: ['finish_recovery_import'] }); return true;
      }
      if (url.pathname === '/api/auth/recovery/full-export') {
        let body = ''; for await (const part of request) body += part;
        sent = JSON.parse(body);
        jsonResponse(response, { schema: 'elastos.full-recovery-bundle/v1', bundle_id: 'bundle:1', ...account, included: { people_identity: false } }); return true;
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
    // Home's summary is here and its status is not: the field does not come and go.
    await statusAsked;
    assert.equal(await frame.locator('#recovery-profile-setup').isVisible(), false);
    releaseStatus();
    await frame.locator('[data-field="recovery-status"]', { hasText: 'Not finished' }).waitFor();
    assert.equal(await frame.locator('#recovery-profile-setup').isVisible(), false);
    assert.equal(await frame.locator('#recovery-download').textContent(), 'Download Recovery Kit');
    await frame.locator('#recovery-download').click();
    await frame.locator('#recovery-have-file').waitFor();
    assert.equal(Object.hasOwn(sent, 'profile_display_name'), false);
    assert.equal(await frame.locator('#recovery-profile-setup').isVisible(), false);
    assert.deepEqual(server.requestFailures, [], 'the fixture accepted every request');
  } finally { releaseStatus(); await browser.close(); await server.close(); }
});

// A first Profile is asked for, then the person brings their kit. From then on, and also when another window
// brought it, the press for a new Profile makes none while the recovery is not finished.
for (const elsewhere of [false, true]) test(`a kit that is not back whole ends the question for a first Profile at once (in another window: ${elsewhere})`, { timeout: 90_000 }, async () => {
  const account = { principal_id: 'person:fixture', localhost_root: 'localhost://fixture' };
  let imported = false, sent = null, release, approvals = 0;
  const held = new Promise(resolve => { release = resolve; });
  const server = await startSystemFixtureServer({
    title: 'Recovery in between',
    hostScript: `addEventListener('message', event => {
      if (event.data?.type === 'elastos.home.passkey-step-up.request/v1') event.source.postMessage({
        type: 'elastos.home.passkey-step-up.result/v1', requestId: event.data.requestId, stepUpToken: 'fixture-step-up'
      }, '*');
    });`,
    onApiRequest: async ({ request, response, url }) => {
      if (url.pathname === '/api/apps/system/summary') {
        if (imported) await held;
        const summary = makeSystemSummary(makeAppearanceRecord());
        summary.identity.profile_readiness.status = 'setup_required';
        summary.identity.recovery_readiness = { schema: 'elastos.recovery.readiness/v1', status: 'setup_required' };
        summary.identity.profile_setup_display_name = 'Fixture Profile';
        jsonResponse(response, summary); return true;
      }
      if (url.pathname === '/api/auth/recovery/status') {
        jsonResponse(response, { ...account, recovery_configured: true, recovery_download_available: true, protection_configured: true,
          required_actions: imported ? ['finish_recovery_import', 'recover_profile_from_kit'] : [] }); return true;
      }
      if (url.pathname === '/api/auth/recovery/full-import') {
        imported = true;
        jsonResponse(response, { schema: 'elastos.full-recovery-bundle.import.response/v2', status: 'imported',
          wallet_restore: { status: 'incomplete', expected_count: 2 }, people_identity_restore: { status: 'incomplete' }, runtime_audit: { status: 'complete' } });
        return true;
      }
      if (url.pathname === '/api/auth/recovery/full-export') {
        approvals++;
        let body = ''; for await (const part of request) body += part;
        sent = JSON.parse(body);
        jsonResponse(response, { schema: 'elastos.full-recovery-bundle/v1', bundle_id: 'bundle:1', ...account, included: { people_identity: false } }); return true;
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
    const save = frame.locator('#recovery-download'), setup = frame.locator('#recovery-profile-setup');
    await frame.locator('#recovery-download:not([disabled])', { hasText: 'Create Profile and save kit' }).waitFor();
    assert.equal(await setup.isVisible(), true);
    assert.equal(await frame.locator('#recovery-profile-name').inputValue(), 'Fixture Profile');
    if (elsewhere) {
      imported = true;
      await save.click();
    } else {
      await frame.locator('#recovery-import').setInputFiles({ name: 'kit.json', mimeType: 'application/json',
        buffer: Buffer.from(JSON.stringify({ schema: 'elastos.full-recovery-bundle/v1', ...account })) });
      await frame.locator('[data-field="recovery-status"]', { hasText: 'Account recovered' }).waitFor();
    }
    // Home's summary is still to come, and the page asks for no new Profile any more.
    await frame.locator('#recovery-download', { hasText: 'Download Recovery Kit' }).waitFor({ timeout: 10_000 });
    assert.equal(await setup.isVisible(), false);
    assert.equal(approvals, 0, 'a yes to a new Profile is no yes to another kit');
    await frame.locator('#recovery-download:not([disabled])').click();
    await frame.locator('[data-field="recovery-status"]', { hasText: 'Not saved yet' }).waitFor();
    assert.equal(Object.hasOwn(sent, 'profile_display_name'), false);
    assert.deepEqual(server.requestFailures, [], 'the fixture accepted every request');
  } finally { release(); await browser.close(); await server.close(); }
});

// The kit had no Profile. The button said "Download", and Home's summary then asks for a first Profile.
for (const first of ['press', 'question']) for (const [id, says, makes] of [
  ['recovery-download', 'Download Recovery Kit', 'Create Profile and save kit'],
  ['recovery-save-local', 'Save kit on Home computer', 'Create Profile and save kit on Home computer'],
]) test(`a press on "${says}" makes no Profile, whichever comes first: the ${first}`, { timeout: 90_000 }, async () => {
  const account = { principal_id: 'person:fixture', localhost_root: 'localhost://fixture' };
  let imported = false, pressed = false, looked, sent = null;
  const gate = () => { let open; const held = new Promise(resolve => { open = resolve; }); return { held, open }; };
  const summaryGate = gate(), statusGate = gate(), press = new Promise(resolve => { looked = resolve; });
  const server = await startSystemFixtureServer({
    title: 'Download before the question',
    hostScript: `addEventListener('message', event => {
      if (event.data?.type === 'elastos.home.passkey-step-up.request/v1') event.source.postMessage({
        type: 'elastos.home.passkey-step-up.result/v1', requestId: event.data.requestId, stepUpToken: 'fixture-step-up'
      }, '*');
    });`,
    onApiRequest: async ({ request, response, url }) => {
      if (url.pathname === '/api/apps/system/summary') {
        if (imported) await summaryGate.held;
        const summary = makeSystemSummary(makeAppearanceRecord());
        summary.identity.profile_readiness.status = 'setup_required';
        summary.identity.recovery_readiness = { schema: 'elastos.recovery.readiness/v1', status: 'setup_required' };
        summary.identity.profile_setup_display_name = 'Fixture Profile';
        jsonResponse(response, summary); return true;
      }
      if (url.pathname === '/api/auth/recovery/status') {
        if (imported) { if (pressed) looked(); await statusGate.held; }
        jsonResponse(response, { ...account, recovery_configured: true, recovery_download_available: true, protection_configured: true, local_archive_export_available: true, required_actions: [] }); return true;
      }
      if (url.pathname === '/api/auth/recovery/full-import') {
        imported = true;
        jsonResponse(response, { schema: 'elastos.full-recovery-bundle.import.response/v2', status: 'imported',
          wallet_restore: { status: 'complete', imported_count: 0 }, people_identity_restore: { status: 'absent' }, runtime_audit: { status: 'complete' } });
        return true;
      }
      if (url.pathname === '/api/auth/recovery/full-export') {
        let body = ''; for await (const part of request) body += part;
        sent = JSON.parse(body);
        jsonResponse(response, { schema: 'elastos.full-recovery-bundle/v1', bundle_id: 'bundle:1', ...account, included: { people_identity: true } }); return true;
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
    const frame = page.frameLocator('#system-frame'), save = frame.locator(`#${id}`), named = (name) => frame.locator(`#${id}:not([disabled])`).getByText(name, { exact: true });
    await named(makes).waitFor();
    await frame.locator('#recovery-import').setInputFiles({ name: 'kit.json', mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify({ schema: 'elastos.full-recovery-bundle/v1', ...account })) });
    await frame.locator('#recovery-download:not([disabled])', { hasText: 'Download Recovery Kit' }).waitFor();
    // Once Home has said that it may save there, the button is there too.
    if (id === 'recovery-save-local') await save.waitFor();
    const question = async () => { summaryGate.open(); await frame.locator('#recovery-profile-setup').waitFor(); };
    // Home's summary asks for a Profile while its answer about the kit is still on the way.
    if (first === 'question') await question();
    assert.equal(await save.textContent(), says);
    pressed = true;
    await save.click();
    await press;
    if (first === 'press') await question();
    statusGate.open();
    await named(makes).waitFor();
    assert.equal(sent, null, 'the press was for a kit, not for a new Profile');
    // Now the button names it, and the press makes it.
    const saves = page.waitForRequest((request) => request.url().endsWith('/api/auth/recovery/full-export'));
    await save.click();
    if (id === 'recovery-download') await frame.locator('[data-field="recovery-status"]', { hasText: 'Not saved yet' }).waitFor();
    const { profile_display_name: name, save_to_home: here = false } = (await saves).postDataJSON();
    assert.deepEqual([name, here], ['Fixture Profile', id === 'recovery-save-local']);
  } finally { summaryGate.open(); statusGate.open(); await browser.close(); await server.close(); }
});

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

test('plain-text local Recovery Kit discloses unencrypted status and can be removed from System', { timeout: 30000 }, async () => {
  const account = { principal_id: 'person:fixture', localhost_root: 'localhost://fixture' };
  const plainRef = {
    schema: LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA,
    has_profile: true,
    kind: 'bundle',
    ...account,
    sha256: 'd'.repeat(64),
    filename: 'd'.repeat(64) + '.json',
    capability: 'f'.repeat(64),
    bytes: 4096,
  };
  let savedArchives = [];
  let lastRemoval = null;
  const server = await startSystemFixtureServer({
    title: 'Plain-text local kit removal regression',
    hostScript: `addEventListener('message', event => {
      if (event.data?.type === 'elastos.home.passkey-step-up.request/v1') {
        window.lastStepUp = event.data;
        event.source.postMessage({
          type: 'elastos.home.passkey-step-up.result/v1',
          requestId: event.data.requestId,
          stepUpToken: 'remove-step-up',
        }, '*');
      }
    });`,
    onApiRequest: async ({ request, response, url }) => {
      if (url.pathname === '/api/apps/system/summary') {
        const summary = makeSystemSummary(makeAppearanceRecord());
        summary.identity.profile_readiness.status = 'ready';
        jsonResponse(response, summary);
        return true;
      }
      if (url.pathname === '/api/auth/recovery/status') {
        jsonResponse(response, {
          ...account,
          recovery_configured: true,
          recovery_download_available: true,
          protection_configured: true,
          ...(url.searchParams.get('include_local_archive') === 'true'
            ? { local_archive_export_available: true, local_saved_archives: savedArchives }
            : {}),
        });
        return true;
      }
      if (url.pathname === '/api/auth/recovery/full-export') {
        savedArchives = [{
          folder: 'recovery-kit-transfer',
          sha256: plainRef.sha256,
          filename: plainRef.filename,
          bytes: plainRef.bytes,
          kind: 'bundle',
          encrypted: false,
          has_profile: true,
        }];
        jsonResponse(response, plainRef);
        return true;
      }
      if (url.pathname === '/api/auth/recovery/local-archives/remove') {
        let body = '';
        for await (const part of request) body += part;
        lastRemoval = JSON.parse(body);
        savedArchives = [];
        jsonResponse(response, { schema: 'elastos.recovery-kit.local-remove.response/v1', removed: 1 });
        return true;
      }
      return false;
    },
  });
  const browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  try {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    await page.goto(`${server.baseUrl}/fixture?settings=security`);
    const frame = page.frameLocator('#system-frame');
    const saveLocal = frame.getByRole('button', { name: 'Save kit on Home computer', exact: true });
    await saveLocal.waitFor();
    await saveLocal.click();

    const note = frame.locator('[data-field="recovery-note"]');
    await note.filter({ hasText: `recovery-kit-transfer/${plainRef.filename}` }).waitFor();
    const receipt = await note.textContent();
    assert.match(receipt, /plain text/i);
    assert.match(receipt, new RegExp(`recovery-kit remove --sha256 ${plainRef.sha256}`));

    const list = frame.locator('#recovery-local-archives');
    await list.waitFor({ state: 'visible' });
    assert.match(await list.textContent(), /Plain text \(not encrypted; no password was set\)/);
    const removeBtn = list.getByRole('button', { name: 'Remove from Home computer', exact: true });
    const box = await removeBtn.boundingBox();
    assert(box && box.height >= 44, `Remove button must meet 44px touch target, got ${box?.height}`);

    await removeBtn.click();
    await note.filter({ hasText: 'Saved Recovery Kit removed from this Home computer.' }).waitFor();
    await list.waitFor({ state: 'hidden' });
    assert.equal(lastRemoval.sha256, plainRef.sha256);
    assert.equal(lastRemoval.step_up_token, 'remove-step-up');
    const stepUp = await page.evaluate(() => window.lastStepUp);
    assert.equal(stepUp.operation, 'auth.full-recovery-bundle.local-remove');
  } finally {
    await browser.close();
    await server.close();
  }
});

test('while Home recovers another account, its question stays and nothing on the page takes it away', { timeout: 90_000 }, async () => {
  const other = { schema: 'elastos.full-recovery-bundle/v1', principal_id: 'person:other', localhost_root: 'localhost://other' };
  let held = null, heldImport = null, lacking = null, silent = false, stall = false, actions = [];
  let release = () => {}, endImport = () => {}, unfinished = {};
  const imports = [];
  const server = await startSystemFixtureServer({
    title: 'Recovery of another account',
    hostScript: `addEventListener('message', event => {
      if (event.data?.type === 'elastos.home.passkey-step-up.request/v1') event.source.postMessage({
        type: 'elastos.home.passkey-step-up.result/v1', requestId: event.data.requestId,
        ...(window.refuse ? { error: 'You did not confirm with your passkey, so Home did not go on.' } : { stepUpToken: 'fixture-step-up' }),
      }, '*');
    });`,
    onApiRequest: async ({ request, response, url }) => {
      if (url.pathname === '/api/apps/system/summary') {
        jsonResponse(response, makeSystemSummary(makeAppearanceRecord())); return true;
      }
      if (url.pathname === '/api/auth/recovery/status') {
        await held;
        if (silent) { jsonResponse(response, {}, 503); return true; }
        jsonResponse(response, { principal_id: 'person:fixture', localhost_root: 'localhost://fixture', recovery_configured: true,
          recovery_download_available: true, protection_configured: true, required_actions: actions,
          local_saved_archives: [{ folder: 'recovery-kit-transfer', sha256: 'a'.repeat(64), filename: 'mine.json', bytes: 1, kind: 'bundle' }] }); return true;
      }
      if (url.pathname === '/api/auth/recovery/full-export') { imports.push('export'); jsonResponse(response, {}, 500); return true; }
      if (url.pathname === '/api/auth/recovery/full-import') {
        let body = ''; for await (const part of request) body += part;
        imports.push(JSON.parse(body).bundle.principal_id);
        await heldImport;
        silent = lacking !== null;
        if (stall) held = new Promise(done => { release = done; });
        jsonResponse(response, { schema: 'elastos.full-recovery-bundle.import.response/v2', status: 'reassigned',
          wallet_restore: { status: 'complete' }, people_identity_restore: { status: 'absent' }, runtime_audit: { status: 'complete' }, ...unfinished, ...lacking });
        return true;
      }
      return false;
    },
  });
  const browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  try {
    const page = await browser.newPage({ viewport: { width: 1050, height: 900 } });
    page.setDefaultTimeout(10_000);
    await page.goto(`${server.baseUrl}/fixture?settings=security`, { timeout: 60_000 });
    const frame = page.frameLocator('#system-frame');
    const question = frame.locator('#recovery-pending'), note = frame.locator('[data-field="recovery-note"]');
    const recover = frame.locator('#recovery-attach'), cancel = frame.locator('#recovery-cancel'), save = frame.locator('#recovery-download');
    await frame.locator('#recovery-download:enabled').waitFor({ timeout: 60_000 });
    const choose = () => frame.locator('#recovery-import').setInputFiles({ name: 'kit.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(other)) });
    const kits = frame.locator('#recovery-local-archives');
    const hold = () => { held = new Promise(done => { release = done; }); };

    // Before Recover account, Cancel is the way out.
    await choose();
    await question.filter({ hasText: 'another Home account' }).waitFor();
    await cancel.click();
    await question.waitFor({ state: 'hidden' });

    // While System only looks, Cancel still ends it, also when Home never answers.
    const label = frame.locator('[data-field="recovery-status"]');
    await choose();
    await question.waitFor();
    hold();
    await recover.click();
    await label.filter({ hasText: 'Attaching' }).waitFor();
    await cancel.click();
    await question.waitFor({ state: 'hidden' });
    await label.waitFor({ state: 'hidden' });
    assert.equal(await note.getAttribute('data-tone'), 'muted', 'what the person ended is no failure');
    // Without Cancel the look ends by itself, and the person decides again.
    release();
    await choose();
    await question.waitFor();
    hold();
    await page.clock.install();
    await recover.click();
    await label.filter({ hasText: 'Attaching' }).waitFor();
    await page.clock.runFor(16_000);
    await note.filter({ hasText: 'Home did not answer, so nothing was changed. Try again.' }).waitFor();
    assert.equal(await cancel.isEnabled(), true);
    release();
    assert.deepEqual(imports, [], 'nothing was sent');

    // Once the kit is sent, Cancel would stop nothing.
    heldImport = new Promise(done => { endImport = done; });
    const sent = page.waitForRequest(request => request.url().endsWith('/recovery/full-import'));
    await recover.click();
    await sent;
    assert.equal(await cancel.isDisabled(), true, 'Cancel would not stop Home');
    await save.click();
    await note.filter({ hasText: 'Home is still busy with the kit you chose.' }).waitFor();
    assert.equal(await question.isVisible(), true);
    // The kit is in. System's last look at the account does not keep the next kit waiting.
    hold();
    endImport();
    await note.filter({ hasText: 'Recovered root attached.' }).waitFor();
    imports.length = 0;
    await choose();
    await label.filter({ hasText: 'Importing' }).waitFor();
    release();
    await question.waitFor();
    // A no to the passkey question ends it, and the person decides again.
    await page.evaluate(() => { window.refuse = true; });
    await recover.click();
    await note.filter({ hasText: 'You did not confirm with your passkey' }).waitFor();
    assert.equal(await cancel.isEnabled(), true);
    assert.equal(await question.isVisible(), true);
    await page.evaluate(() => { window.refuse = false; });
    await recover.click();
    await note.filter({ hasText: 'Recovered root attached.' }).waitFor();
    await question.waitFor({ state: 'hidden' });
    assert.deepEqual(imports, ['person:other']);

    // Contacts are not back, and Home does not answer after that. Cancel does not bring back what stood before the kit.
    lacking = { people_identity_restore: { status: 'incomplete', reason: 'contacts are busy' } };
    await choose();
    await question.waitFor();
    await recover.click();
    await note.filter({ hasText: 'your Profile or contacts are not back yet' }).waitFor();
    await cancel.click();
    await question.waitFor({ state: 'hidden' });
    assert.equal(await label.textContent(), 'Not finished');
    assert.equal(await kits.isHidden(), true, 'the kits belong to the account that was open before');
    // Wallet has all its keys, so nothing is said of keys that may be missing.
    assert.equal(await note.textContent(), 'Your account was recovered, but your Profile or contacts are not back yet (contacts are busy). This is not a complete account restore. To go on later, import the same Recovery Kit again.');

    // The same kit again brings everything, and Home does not answer after that either. Cancel of another kit leaves that said.
    lacking = {}; silent = false;
    await choose();
    await question.waitFor();
    const noAnswer = page.waitForResponse(answer => answer.url().includes('/api/auth/recovery/status') && answer.status() === 503);
    await recover.click();
    await note.filter({ hasText: 'Recovered root attached.' }).waitFor();
    await noAnswer;
    silent = false;
    await choose();
    await question.waitFor();
    await cancel.click();
    await question.waitFor({ state: 'hidden' });
    assert.match(await note.textContent(), /^Recovered root attached\. Recovery Kit imported\./);
    assert.equal(await label.isHidden(), true, 'nothing is unfinished');

    // What Home said of the kit stands at once, also when the look after it gets no answer, and Cancel ends that look.
    lacking = { people_identity_restore: { status: 'incomplete', reason: 'contacts are busy' } }; stall = true;
    await choose();
    await question.waitFor();
    silent = false;
    await recover.click();
    await note.filter({ hasText: 'your Profile or contacts are not back yet' }).waitFor();
    assert.equal(await label.textContent(), 'Account recovered');
    await cancel.click();
    await question.waitFor({ state: 'hidden' });
    assert.equal(await label.textContent(), 'Not finished');
    // An answer that comes after that still brings the kits of this account, and nothing else.
    stall = false; silent = false; release(); held = null;
    await kits.waitFor();
    assert.equal(await label.textContent(), 'Not finished');
    await choose();
    await question.filter({ hasText: 'another Home account' }).waitFor();

    // When Home answers after an unfinished recovery, Cancel leaves what Home says now, with all of it.
    unfinished = lacking; lacking = null; actions = ['finish_recovery_import', 'recover_profile_from_kit'];
    await recover.click();
    await note.filter({ hasText: 'your Profile or contacts are not back yet' }).waitFor();
    await kits.waitFor();
    await cancel.click();
    await question.waitFor({ state: 'hidden' });
    assert.match(await note.textContent(), /Your Profile did not come back either\./);

    // The kits of the account that was open before go as soon as the new one is in, also when Home stays silent after that.
    stall = true;
    await choose();
    await question.waitFor();
    assert.equal(await kits.isVisible(), true);
    await recover.click();
    await frame.locator('#recovery-cancel:enabled').waitFor();
    await note.filter({ hasText: 'your Profile or contacts are not back yet' }).waitFor();
    assert.equal(await kits.isHidden(), true, 'the kits belong to the account that was open before');
    stall = false; release(); held = null;
    await kits.waitFor();
    assert.deepEqual(server.requestFailures, [], 'the fixture accepted every request');
  } finally { release(); endImport(); await browser.close(); await server.close(); }
});
