import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const workflow = readFileSync(new URL('../.github/workflows/ci.yml', import.meta.url), 'utf8');
const job = workflow.split('  test-elastos:\n')[1].split('\n  test-capsules:')[0];
// Three named steps of this fork select on purpose, beside the shared workspace build:
// the elastos-server lib-test pre-build (memory: it builds alone, then is reused), the
// prototype-agents feature suite and the B4-R rows run by exact name. Every other
// Cargo test in the job reuses the workspace build.
const PREBUILD = 'build the elastos-server lib-test alone';
// Swap goes on before that pre-build: its one rustc peaks at 14.5 GB of the runner's 16 GB.
const SWAP = 'add swap for the elastos-server lib-test compile';
const separateSelections = [PREBUILD, 'cargo test with prototype-agents', 'B4-R named localhost decision tests'];
const STEP = '\n      - ';
const separateStep = step => separateSelections.some(name => step.startsWith(`name: ${name}\n`));
const withoutSeparate = source => source.split(STEP).filter(step => !separateStep(step)).join(STEP);
const shared = withoutSeparate(job);
const recipes = readFileSync(new URL('../justfile', import.meta.url), 'utf8');
const recipe = recipes.split('\nproduct-ui-capsule-browser:\n')[1].split('\n\n')[0];

function assertWorkspaceSelection(source) {
  const commands = [...source.matchAll(/cargo test ([^\n]+)/g)].map(match => match[1]);
  assert.ok(commands.length > 0, 'Cargo test commands exist');
  for (const command of commands) {
    assert.match(command, /^--workspace(?: |$)/, 'reuse the workspace feature graph');
    assert.doesNotMatch(command, /(?:^| )(?:-p\S*|-F\S*|--(?:package|exclude|features|no-default-features|all-features|profile|release)(?:=\S*)?)(?: |$)/,
      'keep the same package, feature and profile selection');
  }
}

test('capsule browser CI and recipe reuse the workspace test build', () => {
  assertWorkspaceSelection(shared);
  assertWorkspaceSelection(recipe);
  const unit = job.indexOf('run: cargo test --workspace --no-fail-fast');
  const install = job.indexOf('- name: install content boundary browser fixture');
  const browser = job.indexOf('run: node ../scripts/run-browser-launch-harness.mjs cargo test --workspace content_sandbox_browser -- --ignored --nocapture');
  assert.ok(unit >= 0 && install > unit && browser > install, 'unit build, engine install, then cached browser tests');
  assert.match(recipe, /node \.\.\/scripts\/run-browser-launch-harness\.mjs cargo test --workspace content_sandbox_browser_capsule_scripts -- --ignored --nocapture/,
    'the recipe also shares one visible relaunch budget');
});

test('only the three named separate selections leave the shared build', () => {
  for (const name of separateSelections) {
    const steps = job.split(STEP).filter(step => step.startsWith(`name: ${name}\n`));
    assert.equal(steps.length, 1, `${name} is one step`);
    assert.match(steps[0], /cargo test --locked -p elastos-server --lib /, `${name} runs its own selection`);
  }
  const prebuild = job.split(STEP).filter(step => step.startsWith(`name: ${PREBUILD}\n`))[0];
  assert.match(prebuild, /\n        run: cargo test --locked -p elastos-server --lib --no-run(?:\n|$)/,
    'the pre-build only compiles the lib-test, with no extra features, and runs nothing');
  assert.ok(job.indexOf(`name: ${PREBUILD}\n`) < job.indexOf('run: cargo test --workspace --no-fail-fast'),
    'the pre-build runs before the workspace step');
  const swap = job.split(STEP).filter(step => step.startsWith(`name: ${SWAP}\n`));
  assert.equal(swap.length, 1, 'one swap step');
  // Commands only: drop shell comments, whole-line or trailing.
  const commands = step => step.split('\n').map(line => line.replace(/(^|\s)#.*$/, '')).join('\n');
  const live = commands(swap[0]);
  for (const command of [
    'sudo rm -rf /usr/share/dotnet',
    'if test -e /ci-swapfile || test -L /ci-swapfile; then',
    'sudo fallocate -l 8G /ci-swapfile',
    'sudo chmod 600 /ci-swapfile',
    'sudo mkswap /ci-swapfile',
    'sudo swapon /ci-swapfile',
    'echo "CI_LIBTEST_SWAP=1" >> "$GITHUB_ENV"',
    'sudo swapoff /ci-swapfile',
    'sudo rm -f /ci-swapfile',
  ]) {
    assert.ok(live.includes(command), `the swap step runs ${command}`);
  }
  const REMOVE = 'remove the lib-test swap';
  const removal = job.split(STEP).filter(step => step.startsWith(`name: ${REMOVE}\n`));
  assert.equal(removal.length, 1, 'one step removes the swap file');
  const removalLive = commands(removal[0]);
  assert.ok(removalLive.includes("if: always() && env.CI_LIBTEST_SWAP == '1'"),
    'the removal step always runs, and only for swap this job made');
  assert.ok(removalLive.includes('sudo swapoff /ci-swapfile') && removalLive.includes('sudo rm -f /ci-swapfile'),
    'the removal step turns swap off and deletes the file');
  const at = name => job.indexOf(`name: ${name}\n`);
  for (const before of ['cargo test', 'cargo test with prototype-agents', 'list workspace tests']) {
    assert.ok(at(before) >= 0 && at(REMOVE) > at(before), `swap is removed after ${before}`);
  }
  assert.ok(at(REMOVE) < at('install content boundary browser fixture'),
    'swap is removed before the browser fixture steps');
  assert.ok(job.indexOf(`name: ${SWAP}\n`) < job.indexOf(`name: ${PREBUILD}\n`),
    'swap is on before the first lib-test compile');
  assert.throws(() => assertWorkspaceSelection(job), /reuse the workspace feature graph/);
  const renamed = job.replace('name: cargo test with prototype-agents\n', 'name: another feature suite\n');
  assert.notEqual(renamed, job);
  assert.throws(() => assertWorkspaceSelection(withoutSeparate(renamed)), /reuse the workspace feature graph/);
});

test('a package-only browser invocation changes the feature graph', () => {
  assert.throws(() => assertWorkspaceSelection('cargo test -p elastos-server content_sandbox_browser -- --ignored'),
    /reuse the workspace feature graph/);
});

test('feature and profile flag variants also change the build selection', () => {
  for (const flag of ['--features=x', '-F x', '--profile=release', '-pelastos-server']) {
    assert.throws(() => assertWorkspaceSelection(`cargo test --workspace ${flag} content_sandbox_browser -- --ignored`),
      /keep the same package, feature and profile selection/);
  }
});

test('shared view layout uses the WebKit-equipped content-sandbox harness',()=>{
  const smoke=readFileSync(new URL('./capsule-script-browser-smoke.mjs',import.meta.url),'utf8');
  assert(smoke.includes("await import('./wallet-connection-view-layout.test.mjs')"));
  assert(smoke.includes("await import('./wallet-connection-view-origin.test.mjs')"));
  assert(smoke.includes("await import('./wallet-connection-view-round4.test.mjs')"));
  assert(smoke.includes("await import('./wallet-connection-view-live-needs.test.mjs')"));
  assert(smoke.includes("await import('./wallet-connection-view-round5.test.mjs')"));
  assert(smoke.includes("process.env.WALLET_VIEW_BROWSER_SMOKE='1'"));
  assert(job.includes('playwright" install webkit --with-deps'));
  assert(job.includes('ELASTOS_PLAYWRIGHT_MODULE:'));
});
