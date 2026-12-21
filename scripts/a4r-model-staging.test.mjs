import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';

test('staging installs and hashes the model provider and creates a private keyless loopback offer', () => {
  const result = spawnSync('python3', ['-c', String.raw`
import importlib.util, tempfile, pathlib, argparse, json, hashlib, os
spec = importlib.util.spec_from_file_location('stage', 'scripts/a15r-installed-journey.py')
m = importlib.util.module_from_spec(spec); spec.loader.exec_module(m)
with tempfile.TemporaryDirectory() as tmp:
    root = pathlib.Path(tmp)
    inputs = {}
    for name in ('runtime', 'provider', 'did', 'shell', 'wasm', 'model_provider'):
        inputs[name] = root / name
        inputs[name].write_bytes(name.encode())
    manifest = root / 'capsule.json'; manifest.write_text('{"resources":{"model_tokens":100352}}')
    args = argparse.Namespace(**inputs, home=root/'home', data=root/'home/data', manifest=manifest,
        model_url='http://127.0.0.1:18080/v1/chat/completions', out=root/'install.json')
    def run(cmd, *unused):
        if '--version' in cmd: return b'elastos 2.0.0'
        return json.dumps({'cid': 'bfixture'}).encode()
    m.run = run
    m.sign_payload = lambda *unused: {'signer_did': 'did:key:z6Mk'+'1'*44, 'signature': 'fixture'}
    m.stage(args)
    receipt = json.loads(args.out.read_text())
    component = json.loads((args.data/'components.json').read_text())['external']['model-provider']
    expected = hashlib.sha256(b'model_provider').hexdigest()
    assert receipt['model_provider_sha256'] == expected
    assert receipt['agent_manifest_sha256'] == hashlib.sha256((args.data/'capsules/agent-host/capsule.json').read_bytes()).hexdigest()
    assert component['platforms'][m.component_platform()]['checksum'] == 'sha256:'+expected
    assert component['provider_runtime']['provides'] == 'elastos://model/*'
    config_dir = args.data/'providers/model-provider'
    config = json.loads((config_dir/'config.json').read_text())
    assert config['offers'][0]['id'] == 'model:hosted-f574ed93bde0d6ba918744f8261a6d28'
    offer_id = config['offers'][0]['id']
    assert offer_id.startswith('model:hosted-') and len(offer_id.removeprefix('model:hosted-')) == 32
    assert json.loads((args.data/'capsules/agent-host/capsule.json').read_text())['resources']['model_tokens'] == 50176
    policy = config['offers'][0]['policy']
    assert policy['input_bytes_limit'] == 32768
    assert policy['inline_output_bytes_limit'] == 65536
    held = policy['input_bytes_limit'] + 1024 + policy['inline_output_bytes_limit'] // 4
    assert held == 50176 and 2 * held <= 100352 < 3 * held
    assert config['offers'][0]['adapter']['model'] == 'deepseek-v4.1-flash'
    assert config['offers'][0]['adapter']['api_url'] == args.model_url
    assert 'secret' not in json.dumps(config) and 'bearer_token' not in json.dumps(config)
    assert json.loads((config_dir/'validate-fixtures.json').read_text())['openrouter_chat_url'] == args.model_url
    for file in ('config.json', 'validate-fixtures.json'):
        assert (config_dir/file).stat().st_mode & 0o777 == 0o600
    assert config_dir.stat().st_mode & 0o777 == 0o700
    assert receipt['key_deleted'] and not (args.data/'.a15r-publisher.key').exists()
    for bad in ('http://192.168.1.1:8000/v1/chat/completions', 'http://user:key@127.0.0.1:18080/v1/chat/completions',
                'http://127.0.0.1:18080/v1/chat/completions?api_key=x', 'https://127.0.0.1:18080/v1/chat/completions', None):
        args.model_url = bad
        os.environ.pop('ELASTOS_A4R_MODEL_URL', None)
        try: m.stage(args)
        except SystemExit: pass
        else: raise AssertionError('accepted invalid endpoint')
    # The default a15r path retains the source manifest and component set.
    args.model_provider = None
    args.model_url = None
    args.home = root/'default-home'
    args.data = args.home/'data'
    args.out = root/'default-install.json'
    m.stage(args)
    assert (args.data/'capsules/agent-host/capsule.json').read_bytes() == manifest.read_bytes()
    default = json.loads(args.out.read_text())
    assert 'model_provider_sha256' not in default and 'agent_manifest_sha256' not in default
    components = json.loads((args.data/'components.json').read_text())['external']
    assert 'model-provider' not in components and 'assistant' not in components
`], { encoding: 'utf8' });
  assert.equal(result.status, 0, result.stderr || result.stdout);
});

test('installed request helper uses opaque capsule origins for provider, System and Inbox calls', () => {
  const result = spawnSync(process.execPath, ['--input-type=module', '-e', `
    import assert from 'node:assert/strict';
    process.env.A15R_GATEWAY = 'http://localhost:19191';
    const { call } = await import('./scripts/a15r-installed-journey.mjs');
    const requests = [];
    globalThis.fetch = async (url, options) => {
      requests.push({ url, ...options });
      return { status: 200, text: async () => '{"data":{"run_id":"fixture-run"}}' };
    };
    for (const route of ['/api/provider/model/runs_create', '/api/apps/system/agents/document', '/api/apps/inbox/actions']) {
      const body = { fixture: route };
      const reply = await call('POST', route, 'capsule-token', body);
      assert.equal(reply.status, 200);
      const req = requests.at(-1);
      assert.equal(req.url, process.env.A15R_GATEWAY + route);
      assert.equal(req.headers.origin, 'null');
      assert.equal(req.headers['x-elastos-home-token'], 'capsule-token');
      assert.deepEqual(JSON.parse(req.body), body);
    }
    await call('POST', '/api/apps/home/launch', 'home-token', { app: 'assistant' });
    assert.equal(requests.at(-1).headers.origin, process.env.A15R_GATEWAY);
    assert.equal(requests.at(-1).headers['sec-fetch-site'], 'same-origin');
  `], { encoding: 'utf8' });
  assert.equal(result.status, 0, result.stderr || result.stdout);
});

test('installed shell stages Assistant only for the A4-R model journey', async () => {
  const fs = await import('node:fs');
  const os = await import('node:os');
  const path = await import('node:path');
  const source = fs.readFileSync('scripts/a15r-installed-journey.sh', 'utf8');
  // Execute the production page-copy block against an isolated committed tree.
  const start = source.includes('PAGES=(home system inbox home-gui)')
    ? source.indexOf('PAGES=(home system inbox home-gui)') : source.indexOf('for name in home system inbox home-gui; do');
  assert.ok(start >= 0);
  const block = source.slice(start, source.indexOf('# Free loopback port.', start));
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'a4r-pages-'));
  const fixtureEnv = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('GIT_')));
  const run = (cmd, args, env = {}) => {
    const r = spawnSync(cmd, args, { cwd: tmp, env: { ...fixtureEnv, ...env }, encoding: 'utf8' });
    assert.equal(r.status, 0, r.stderr || r.stdout);
  };
  try {
    for (const app of ['home', 'system', 'inbox', 'home-gui', 'assistant']) {
      fs.mkdirSync(path.join(tmp, 'capsules', app), { recursive: true });
      fs.writeFileSync(path.join(tmp, 'capsules', app, 'capsule.json'), JSON.stringify({ id: app }));
    }
    run('git', ['init', '-q']);
    run('git', ['add', 'capsules']);
    run('git', ['-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', '-c', 'commit.gpgsign=false', 'commit', '-qm', 'fixture']);
    for (const model of ['', 'http://127.0.0.1:18091/v1/chat/completions']) {
      const data = path.join(tmp, model ? 'model-data' : 'default-data');
      run('bash', ['-euo', 'pipefail', '-c', 'fail() { echo "$*" >&2; exit 1; };\n' + block], {
        ROOT: tmp, DATA: data, ELASTOS_A4R_MODEL_URL: model,
      });
      for (const app of ['home', 'system', 'inbox', 'home-gui', ...(model ? ['assistant'] : [])]) {
        assert.deepEqual(JSON.parse(fs.readFileSync(path.join(data, 'capsules', app, 'capsule.json'))), { id: app });
      }
      assert.equal(fs.existsSync(path.join(data, 'capsules/assistant/capsule.json')), Boolean(model));
    }
  } finally { fs.rmSync(tmp, { recursive: true, force: true }); }
});

function unguardedArrayExpansions(source) {
  const names = new Set();
  for (const match of source.matchAll(/\$\{([A-Za-z_][A-Za-z0-9_]*)\[@\]\}/g)) {
    const index = match.index ?? 0;
    const before = source[index - 1];
    const guarded = before === '+' || (before === '"' && source[index - 2] === '+');
    if (!guarded) names.add(match[1]);
  }
  return [...names].sort();
}

function emptyArrayAssignments(source) {
  const names = new Set();
  for (const match of source.matchAll(/^([A-Za-z_][A-Za-z0-9_]*)=\(\)\s*$/gm)) {
    names.add(match[1]);
  }
  return names;
}

test('default model args expand under /bin/bash when the model URL is unset', async () => {
  const fs = await import('node:fs');
  const os = await import('node:os');
  const path = await import('node:path');
  const source = fs.readFileSync('scripts/a15r-installed-journey.sh', 'utf8');
  assert.match(source, /^set -u$/m);
  const start = source.indexOf('MODEL_ARGS=()');
  const end = source.indexOf('disposable release staging failed', start);
  assert.ok(start >= 0 && end > start);
  const block = source.slice(start, source.indexOf('\n', end) + 1);
  const python = spawnSync('python3', ['-c', 'import sys; print(sys.executable)'], { encoding: 'utf8' });
  assert.equal(python.status, 0, python.stderr || python.stdout);
  const bashBins = ['/bin/bash'];
  for (const extra of ['/opt/homebrew/bin/bash', '/usr/local/bin/bash']) {
    if (fs.existsSync(extra)) bashBins.push(extra);
  }
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'a4r-model-args-'));
  try {
    const binDir = path.join(tmp, 'bin');
    const root = path.join(tmp, 'root');
    const cargoTarget = path.join(tmp, 'cargo dir');
    const out = path.join(tmp, 'out');
    const home = path.join(tmp, 'home');
    const data = path.join(tmp, 'data');
    fs.mkdirSync(binDir);
    fs.mkdirSync(path.join(cargoTarget, 'release'), { recursive: true });
    fs.mkdirSync(path.join(root, 'capsules', 'agent-host'), { recursive: true });
    fs.mkdirSync(out);
    for (const name of ['elastos', 'localhost-provider', 'did-provider', 'shell']) {
      fs.writeFileSync(path.join(cargoTarget, 'release', name), name);
    }
    fs.writeFileSync(path.join(root, 'capsules', 'agent-host', 'agent-host.component.wasm'), 'wasm');
    fs.writeFileSync(path.join(binDir, 'python3'), `#!${python.stdout.trim()}
import json, os, sys
with open(os.environ["A4R_ARGV"], "w") as handle:
    json.dump(sys.argv, handle)
`, { mode: 0o755 });
    fs.writeFileSync(path.join(binDir, 'cargo'), '#!/bin/sh\nexit 0\n', { mode: 0o755 });
    const provider = path.join(cargoTarget, 'release', 'localhost-provider');
    const model = path.join(cargoTarget, 'release', 'model-provider');
    const run = (bash, modelUrl) => {
      const argvFile = path.join(tmp, `argv-${path.basename(bash)}-${modelUrl ? 'model' : 'default'}.json`);
      const script = modelUrl
        ? `set -u\nfail() { echo "fail:$1:$*" >&2; exit 1; }\n${block}`
        : `set -u\nunset ELASTOS_A4R_MODEL_URL\nfail() { echo "fail:$1:$*" >&2; exit 1; }\n${block}`;
      const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => key !== 'ELASTOS_A4R_MODEL_URL'));
      if (modelUrl) env.ELASTOS_A4R_MODEL_URL = modelUrl;
      env.PATH = `${binDir}${path.delimiter}${env.PATH ?? ''}`;
      env.ROOT = root;
      env.CARGO_TARGET_DIR = cargoTarget;
      env.OUT = out;
      env.HOME_ROOT = home;
      env.DATA = data;
      env.A4R_ARGV = argvFile;
      const result = spawnSync(bash, ['--noprofile', '--norc', '-c', script], { encoding: 'utf8', env });
      const version = spawnSync(bash, ['--version'], { encoding: 'utf8' }).stdout.split('\n')[0];
      assert.equal(result.status, 0, `${version}\n${result.stderr || result.stdout}`);
      assert.equal((result.stderr || '').includes('unbound variable'), false, result.stderr);
      const argv = JSON.parse(fs.readFileSync(argvFile, 'utf8'));
      assert.equal(argv[argv.indexOf('--manifest') + 1], path.join(root, 'capsules', 'agent-host', 'capsule.json'));
      assert.equal(argv[argv.indexOf('--wasm') + 1], path.join(root, 'capsules', 'agent-host', 'agent-host.component.wasm'));
      const providerAt = argv.indexOf('--provider');
      assert.ok(providerAt > 0, argv.join('\n'));
      assert.equal(argv[providerAt + 1], provider);
      if (modelUrl) {
        assert.equal(argv[providerAt + 2], '--model-provider');
        assert.equal(argv[providerAt + 3], model);
        assert.equal(argv[providerAt + 4], '--did');
        assert.equal(fs.existsSync(path.join(out, 'cargo-model-provider.log')), true);
      } else {
        assert.equal(argv[providerAt + 2], '--did');
        assert.equal(argv.includes('--model-provider'), false);
        assert.equal(fs.existsSync(path.join(out, 'cargo-model-provider.log')), false);
      }
    };
    for (const bash of bashBins) {
      run(bash, undefined);
      fs.rmSync(path.join(out, 'cargo-model-provider.log'), { force: true });
      run(bash, 'http://127.0.0.1:18091/v1/chat/completions');
      fs.rmSync(path.join(out, 'cargo-model-provider.log'), { force: true });
    }
    const bare = unguardedArrayExpansions(source);
    const empty = emptyArrayAssignments(source);
    for (const name of bare) {
      assert.equal(empty.has(name), false, `${name} is assigned empty and expanded under set -u`);
    }
    assert.equal(empty.has('MODEL_ARGS'), true);
    assert.deepEqual(bare, ['PAGES']);
    const pagesAssign = source.indexOf('PAGES=(home system inbox home-gui)');
    const pagesUse = source.indexOf('"${PAGES[@]}"');
    assert.ok(pagesAssign >= 0 && pagesAssign < pagesUse);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
