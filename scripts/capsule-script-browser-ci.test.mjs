import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const workflow = readFileSync(new URL('../.github/workflows/ci.yml', import.meta.url), 'utf8');
const job = workflow.split('  test-elastos:\n')[1].split('\n  test-elastos-programs:')[0];
// Every other program of the workspace, which needs the server built once more, as a library.
const programs = workflow.split('\n  test-elastos-programs:\n')[1].split('\n  test-elastos-linked:')[0];
// The suites with other features, which need a build of their own.
const agents = workflow.split('\n  test-elastos-agents:\n')[1].split('\n  test-capsules:')[0];
// Each Cargo test of test-elastos selects the library of elastos-server and nothing else, so all of them
// run the one test program that the pre-build makes alone (memory). Its programs are built beside it for
// one test that starts two whole Homes. test-elastos-agents runs the other half of this library, which is
// the same test program, and the custody suite with product-bundle off. One list gives each test to one job.
const PREBUILD = 'build the elastos-server lib-test alone';
// Before that pre-build, whose one rustc peaks at 14.5 GB of the runner's 16 GB, swap goes on
// and a 12 GB cgroup with swap allowed takes the sccache daemon; each compile step joins it.
const CAP = "cap Rust compile memory below the runner's";
const REMOVE = 'remove the lib-test swap';
const JOIN = 'if [ -n "${CI_COMPILE_CGROUP:-}" ]; then echo $$ | sudo tee "$CI_COMPILE_CGROUP/cgroup.procs" >/dev/null; fi';
// In the merge queue the script repeats a failed test once, alone. Elsewhere it only starts the command.
const REPEAT = 'python3 -I ../scripts/repeat-failed-test.py ';
const HALVES = 'bash ../scripts/server-suite-halves.sh';
const UNIT = `${REPEAT}cargo test --locked -p elastos-server --lib -- $(${HALVES} skips)`;
const capped = {
  [PREBUILD]: 'cargo test --locked -p elastos-server --lib --no-run',
  'build the programs of the live two-Home test': 'cargo build --locked -p elastos-server -p localhost-provider -p elastos-component-worker',
  'cargo test': UNIT,
};
const AGENTS_CAPPED = {
  'cargo test with prototype-agents':
    `${REPEAT}cargo test --locked -p elastos-server --lib --features prototype-agents -- $(${HALVES} names)`,
};
const agentsSelections = [
  'cargo test with prototype-agents',
  'cargo test custody without product-bundle',
];
const STEP = '\n      - ';
const recipes = readFileSync(new URL('../justfile', import.meta.url), 'utf8');
const recipe = recipes.split('\nproduct-ui-capsule-browser:\n')[1].split('\n\n')[0];

// Commands only: drop shell comments, whole-line or trailing.
const commands = step => step.split('\n').map(line => line.replace(/(^|\s)#.*$/, '')).join('\n');
const stepsNamed = (source, name) => source.split(STEP).filter(step => step.startsWith(`name: ${name}\n`));

// The cap step's commands, in order. A job that runs the sccache daemon moves it in too.
function assertCapStep(source, { daemon }) {
  const cap = stepsNamed(source, CAP);
  assert.equal(cap.length, 1, 'one memory cap step');
  const live = commands(cap[0]);
  assert.ok(live.includes("\n        if: runner.environment == 'github-hosted'\n"), 'the cap is for the hosted runner only');
  const moveDaemon = [
    'daemons=$(pgrep -x sccache || true)\n',
    'for pid in $daemons; do echo "$pid" | sudo tee "$cg/cgroup.procs" >/dev/null; done\n',
    'if [ -z "$daemons" ]; then\n',
    'echo "::warning::no sccache daemon',
  ];
  let last = -1;
  for (const command of [
    'bash scripts/ci-free-disk.sh 60\n',
    'if test -e /ci-swapfile || test -L /ci-swapfile; then',
    'exit 0',
    'elif sudo fallocate -l 24G /ci-swapfile && sudo chmod 600 /ci-swapfile \\',
    '&& sudo mkswap /ci-swapfile && sudo swapon /ci-swapfile; then',
    'echo "CI_LIBTEST_SWAP=1" >> "$GITHUB_ENV"',
    'sudo swapoff /ci-swapfile 2>/dev/null || true',
    'sudo rm -f /ci-swapfile',
    'exit 0',
    'echo Y | sudo tee /sys/module/zswap/parameters/enabled >/dev/null \\',
    '|| echo "::warning::could not enable zswap',
    'cg=/sys/fs/cgroup/ci-rust-compile\n',
    'sudo mkdir "$cg"\n',
    'echo 12G | sudo tee "$cg/memory.max" >/dev/null\n',
    'echo max | sudo tee "$cg/memory.swap.max" >/dev/null\n',
    'echo "CI_COMPILE_CGROUP=$cg" >> "$GITHUB_ENV"\n',
    ...(daemon ? moveDaemon : []),
    'swapon --show\n',
  ]) {
    // Each command starts its line, after the indent.
    let index = live.indexOf(command, last + 1);
    while (index >= 0 && live.slice(live.lastIndexOf('\n', index - 1) + 1, index).trim() !== '') {
      index = live.indexOf(command, index + 1);
    }
    assert.ok(index > last, `the cap step runs ${command.trim()} in order`);
    last = index;
  }
  assert.equal(live.match(/sudo (?:tee|mkdir) /g).length, daemon ? 5 : 4,
    'the cap step writes nothing else into /sys as root');
  assert.equal(live.includes('sccache'), daemon, daemon ? 'the cap step moves the sccache daemon' : 'no daemon to move');
}

// Each capped step moves its own shell into the cgroup, then runs its one command.
function assertJoins(source, capped) {
  for (const [name, cargo] of Object.entries(capped)) {
    const step = stepsNamed(source, name);
    assert.equal(step.length, 1, `${name} is one step`);
    assert.ok(`${step[0]}\n`.includes(`\n        run: |\n          ${JOIN}\n          ${cargo}\n`),
      `${name} joins the compile cgroup before it runs Cargo`);
  }
}

function assertReports(source, names) {
  for (const name of names) {
    const report = stepsNamed(source, name);
    assert.equal(report.length, 1, `one step named ${name}`);
    const reportLive = commands(report[0]);
    for (const command of [
      "if: always() && env.CI_COMPILE_CGROUP != ''",
      'cg="$CI_COMPILE_CGROUP"',
      'for f in memory.peak memory.swap.peak; do',
      'cat "$cg/memory.events" "$cg/memory.swap.events"',
      "grep -E '^(zswap|zswapped|zswpout|zswpin) ' \"$cg/memory.stat\"",
      'bash scripts/ci-swap-room.sh "$cg"',
    ]) {
      assert.ok(reportLive.includes(command), `${name} runs ${command}`);
    }
  }
}

function assertSwapRemoval(source) {
  const removal = stepsNamed(source, REMOVE);
  assert.equal(removal.length, 1, 'one step removes the swap file');
  const removalLive = commands(removal[0]);
  assert.ok(removalLive.includes("if: always() && env.CI_LIBTEST_SWAP == '1'"),
    'the removal step always runs, and only for swap this job made');
  assert.ok(removalLive.includes('sudo swapoff /ci-swapfile') && removalLive.includes('sudo rm -f /ci-swapfile'),
    'the removal step turns swap off and deletes the file');
}

// The memory cap: its step, in command order, before the first lib-test compile; every
// compile step joins the cgroup first; one memory report after the lib-test build and one
// after every compile, before the swap goes.
function assertMemoryCap(source) {
  assertCapStep(source, { daemon: true });
  const at = name => source.indexOf(`name: ${name}\n`);
  assert.ok(at(CAP) >= 0 && at(CAP) < at(PREBUILD), 'the cap is on before the first lib-test compile');
  assertJoins(source, capped);
  const REPORTS = ['report Rust compile memory after the lib-test build', 'report Rust compile memory after every compile'];
  assertReports(source, REPORTS);
  assert.ok(at(PREBUILD) < at(REPORTS[0]) && at(REPORTS[0]) < at('cargo test'),
    'the first report follows the lib-test build, before the tests run');
  assert.ok(at('list the tests of the server') < at(REPORTS[1]) && at(REPORTS[1]) < at('remove the lib-test swap'),
    'the second report follows every compile, before the swap goes');
}

function assertWorkspaceSelection(source) {
  const commands = [...source.matchAll(/cargo test ([^\n]+)/g)].map(match => match[1]);
  assert.ok(commands.length > 0, 'Cargo test commands exist');
  for (const command of commands) {
    assert.match(command, /^--workspace(?: |$)/, 'reuse the workspace feature graph');
    assert.doesNotMatch(command, /(?:^| )(?:-p\S*|-F\S*|--(?:package|exclude|features|no-default-features|all-features|profile|release)(?:=\S*)?)(?: |$)/,
      'keep the same package, feature and profile selection');
  }
}

function assertServerSelection(source) {
  const commands = [...source.matchAll(/cargo test ([^\n]+)/g)].map(match => match[1]);
  assert.ok(commands.length > 0, 'Cargo test commands exist');
  for (const command of commands) {
    assert.match(command, /^--locked -p elastos-server --lib(?: |$)/, 'reuse the one test program of the server');
    assert.doesNotMatch(command.replace('-p elastos-server ', ''), /(?:^| )(?:-p\S*|-F\S*|--(?:workspace|package|exclude|features|no-default-features|all-features|profile|release|bins?|tests?)(?:=\S*)?)(?: |$)/,
      'keep the same package, feature and profile selection');
  }
}

test('capsule browser CI reuses the test program of the server, and the recipe the workspace build', () => {
  assertServerSelection(commands(job));
  assertWorkspaceSelection(recipe);
  const unit = job.indexOf(`\n          ${UNIT}\n`);
  const install = job.indexOf('- name: install content boundary browser fixture');
  const browser = job.indexOf('run: node ../scripts/run-browser-launch-harness.mjs cargo test --locked -p elastos-server --lib content_sandbox_browser -- --ignored --nocapture');
  assert.ok(unit >= 0 && install > unit && browser > install, 'unit build, engine install, then cached browser tests');
  assert.match(recipe, /node \.\.\/scripts\/run-browser-launch-harness\.mjs cargo test --workspace content_sandbox_browser_capsule_scripts -- --ignored --nocapture/,
    'the recipe also shares one visible relaunch budget');
});

test('every suite of test-elastos runs the one program that was built first', () => {
  const prebuild = job.split(STEP).filter(step => step.startsWith(`name: ${PREBUILD}\n`))[0];
  assert.match(prebuild, /\n        run: \|\n {10}[^\n]+\n {10}cargo test --locked -p elastos-server --lib --no-run\n?$/,
    'the pre-build only compiles the lib-test, with no extra features, and runs nothing');
  assert.ok(job.indexOf(`name: ${PREBUILD}\n`) < job.indexOf(`\n          ${UNIT}\n`), 'the pre-build runs before the tests');
  assertMemoryCap(job);
  assertSwapRemoval(job);
  const at = name => job.indexOf(`name: ${name}\n`);
  for (const before of ['cargo test', 'list the tests of the server']) {
    assert.ok(at(before) >= 0 && at(REMOVE) > at(before), `swap is removed after ${before}`);
  }
  assert.ok(at(REMOVE) < at('install content boundary browser fixture'),
    'swap is removed before the browser fixture steps');
  const libraries = job.split(STEP).find(step => step.startsWith('name: install Playwright system libraries\n'));
  assert.match(libraries, /\n        if: runner.environment == 'github-hosted'\n/);
  assert.match(libraries, /run: \|\n          bash scripts\/ci-apt-prerequisites.sh/);
  assert.ok(at(REMOVE) < at('install Playwright system libraries') &&
    at('install Playwright system libraries') < at('install content boundary browser fixture'),
    'hosted library install follows swap removal and precedes the fixture');
  const fixture = job.split(STEP).find(step => step.startsWith('name: install content boundary browser fixture\n'));
  assert.match(fixture, /RUNNER_ENVIRONMENT: \$\{\{ runner.environment \}\}/);
  const [hosted, studio] = fixture.split('if [ "$RUNNER_ENVIRONMENT" = github-hosted ]; then')[1].split('else');
  assert.doesNotMatch(hosted, /--with-deps/);
  assert.match(studio, /playwright" install chromium --with-deps/);
  assert.match(studio, /playwright" install webkit --with-deps/);
  for (const other of ['cargo test --workspace a_name', 'cargo test --locked -p elastos-server --lib --features x a_name', 'cargo test --locked -p elastos-server a_name']) {
    assert.throws(() => assertServerSelection(other), /reuse the one test program|keep the same package/, other);
  }
});

test('every other program is tested in a job of its own, inside the same memory cap', () => {
  assertCapStep(programs, { daemon: true });
  assertReports(programs, ['report Rust compile memory after every compile']);
  assertSwapRemoval(programs);
  const at = name => programs.indexOf(`name: ${name}\n`);
  for (const name of ['prove stock Ubuntu AppArmor refusal then allow confined engine tests', 'exercise plain provider confinement', 'cargo test']) {
    const steps = stepsNamed(programs, name);
    assert.equal(steps.length, 1, `${name} is one step`);
    assert.ok(steps[0].includes(JOIN), `${name} joins the compile cgroup`);
    assert.ok(at(CAP) >= 0 && at(CAP) < at(name) && at(name) < at(REMOVE), `${name} runs under the cap`);
  }
  assert.doesNotMatch(commands(programs), /cargo test[^\n]*-p elastos-server --lib|server-suite-halves/, 'the library is for the two other jobs');
});

test('every elastos-server test runs in one of the two jobs, and the lists are compared', () => {
  const list = stepsNamed(job, 'list the tests of the server');
  assert.equal(list.length, 1);
  assert.match(list[0], /\n {10}set -euo pipefail\n(?: {10}#[^\n]*\n)* {10}bash \.\.\/scripts\/server-suite-halves\.sh check \| tee -a "\$\{GITHUB_STEP_SUMMARY\}"/);
  assert.doesNotMatch(commands(list[0]), /\n        (?:if|continue-on-error):/, 'the comparison always runs, and its failure counts');
  // Outside these three calls no step of either job leaves a test out.
  const calls = [...commands(job + agents).matchAll(/server-suite-halves\.sh (\w+)/g)].map(match => match[1]);
  assert.deepEqual(calls.sort(), ['check', 'names', 'skips']);
  assert.doesNotMatch(commands(job + agents), /--skip|--exclude/);
});

test('the feature suites run in a job of their own, inside the same memory cap', () => {
  for (const name of agentsSelections) {
    assert.equal(stepsNamed(job, name).length, 0, `${name} left test-elastos`);
    const steps = stepsNamed(agents, name);
    assert.equal(steps.length, 1, `${name} is one step`);
    assert.match(steps[0], /cargo test --locked -p elastos-server --lib /, `${name} runs its own selection`);
    assert.ok(steps[0].includes(JOIN), `${name} joins the compile cgroup`);
  }
  assert.doesNotMatch(agents, /cargo test --workspace/, 'the workspace is not built a second time');
  assertCapStep(agents, { daemon: true });
  assertJoins(agents, AGENTS_CAPPED);
  assertReports(agents, ['report Rust compile memory after every compile']);
  assertSwapRemoval(agents);
  const at = name => agents.indexOf(`name: ${name}\n`);
  assert.ok(at(CAP) >= 0 && at(CAP) < at('cargo test with prototype-agents'), 'the cap is on before the first lib-test compile');
  for (const before of [...agentsSelections, 'Agent Host real guest and joined planner rows']) {
    assert.ok(at(before) >= 0 && at(REMOVE) > at(before), `swap is removed after ${before}`);
  }
});

const musl = workflow.split('  musl-check-linux:\n')[1].split('\n  musl-check-linux-arm64:')[0];
// Run 47819202349 lost this job's 16 GB hosted runner in its elastos-server lib-test compile,
// the same rustc test-elastos caps. It runs no sccache daemon, so its cap moves none.
const MUSL_CAPPED = {
  'check native musl release crates': 'bash scripts/check-release-musl.sh x86_64-unknown-linux-musl',
  'start musl helpers under the fence': 'bash scripts/musl-helper-fence.sh x86_64-unknown-linux-musl',
};
const MUSL_REPORT = 'report Rust compile memory after every compile';

function assertMuslMemoryCap(source, capped, daemon) {
  assertCapStep(source, { daemon });
  assertJoins(source, capped);
  assertReports(source, [MUSL_REPORT]);
  assertSwapRemoval(source);
  const names = source.split(STEP).slice(1).map(step => step.match(/^name: ([^\n]+)\n/)?.[1]).filter(Boolean);
  assert.deepEqual(names.slice(names.indexOf('install the musl toolchain')),
    ['install the musl toolchain', CAP, ...Object.keys(capped),
      'exercise plain provider confinement with musl binaries', MUSL_REPORT, REMOVE,
      ...(daemon ? ['Rust compile cache statistics', 'Rust compile cache holds no Actions credential'] : [])],
    'the cap precedes both compiles and swap removal precedes any cache checks');
}

test('musl-check-linux compiles inside the test-elastos memory cap', () => {
  assertMuslMemoryCap(musl, MUSL_CAPPED, false);
});

const muslArm = workflow.split('\n  musl-check-linux-arm64:\n')[1].split(/\n  [\w-]+:\n/)[0]; // up to the next job
const MUSL_ARM_CAPPED = {
  'check native musl release crates': 'bash scripts/check-release-musl.sh aarch64-unknown-linux-musl',
  'start musl helpers under the fence': 'bash scripts/musl-helper-fence.sh aarch64-unknown-linux-musl',
};

test('musl-check-linux-arm64 compiles inside the test-elastos memory cap', () => {
  assertMuslMemoryCap(muslArm, MUSL_ARM_CAPPED, true);
  const fence = stepsNamed(muslArm, 'start musl helpers under the fence')[0];
  // The cold ARM64 fence stops itself at 99 minutes.
  assert.match(fence, /timeout-minutes: 100\n/);
  assert.doesNotMatch(fence, /timeout-minutes: 40\n/);
  assert.doesNotMatch(fence, /MUSL_FENCE_LIMIT/);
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
