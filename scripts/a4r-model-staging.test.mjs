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
