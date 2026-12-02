import json, os, pathlib, sys
p = pathlib.Path(sys.argv[2])
receipt = json.loads((p / 'platform-input.json').read_text())
with open(os.environ['VERIFY_LOG'], 'a') as log:
    log.write(json.dumps(receipt) + '\n')
if os.environ.get('FAIL_VERIFY') == receipt['platform']:
    raise SystemExit('fixture verification failure')
