"""Construct offline Cargo inputs from a pinned Git tree (Python 3.11+, POSIX)."""
import errno, hashlib, json, os, re, subprocess, tomllib
from pathlib import Path
TRIPLE = r'(?:wasm32|wasm64|aarch64|x86_64|i686|armv7|riscv64gc)-[a-z0-9_]+-[a-z0-9_-]+'
MAX_BYTES, MAX_FILES, MAX_TOTAL = 16 * 1024**2, 4096, 128 * 1024**2
TARGETS = {'wasm32-unknown-unknown', 'wasm32-wasip1', 'wasm32-wasip2'}
class Refusal(ValueError): """Stable refusal code; caller owns removal of work_dir, including on failure."""
def require(ok, reason):
    if not ok: raise Refusal(reason)
def matches(pattern, value): return isinstance(value, str) and re.fullmatch(pattern, value) is not None
def fields(obj, required, optional=()):
    require(isinstance(obj, dict) and set(required) <= obj.keys(), 'invalid_spec')
    require(not (obj.keys() - set(required) - set(optional)), 'unknown_field')
def git(root, *args, stream=False):
    env = {k: os.environ[k] for k in ('PATH', 'TMPDIR') if k in os.environ}
    env.update(GIT_OPTIONAL_LOCKS='0', GIT_NO_REPLACE_OBJECTS='1', GIT_NO_LAZY_FETCH='1', GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL=os.devnull, GIT_CEILING_DIRECTORIES=str(root.parent))
    cmd = ['git', '-c', 'core.fsmonitor=false', '-c', 'core.untrackedCache=false', '-c', 'core.excludesFile=', '-C', str(root), *args]
    if stream: return subprocess.Popen(cmd, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    result = subprocess.run(cmd, env=env, capture_output=True)
    require(result.returncode == 0, 'invalid_repository'); return result.stdout
def check_sysroot(value):
    try: require(bool(value) and not any(c in value for c in '\r\n\0') and Path(value).is_dir(), 'unpinned_compiler')
    except OSError as error: raise Refusal('unpinned_compiler') from error
    return value
def toolchain_env():
    """PATH plus rustup's home, read before HOME is replaced; rustup must not install anything."""
    home = os.environ.get('RUSTUP_HOME') or os.path.join(os.path.expanduser('~'), '.rustup')
    require(os.path.isabs(home) and os.path.isdir(home), 'toolchain_home_missing')
    return {**{k: os.environ[k] for k in ('PATH',) if k in os.environ}, 'RUSTUP_HOME': home, 'RUSTUP_AUTO_INSTALL': '0'}
def resolve(path):
    """Path.resolve() that raises on a symlink loop on every Python (3.13 returns instead)."""
    try: os.stat(path)
    except OSError as error:
        if error.errno == errno.ELOOP: raise
    return path.resolve()
def rustc_sysroot(env):
    try:
        result = subprocess.run(['rustc', '--print', 'sysroot'], cwd='/', env=env, capture_output=True, timeout=30)
        require(result.returncode == 0, 'unpinned_compiler')
        return check_sysroot(result.stdout.decode('utf-8').rstrip('\r\n'))
    except (OSError, UnicodeDecodeError, subprocess.TimeoutExpired) as error: raise Refusal('unpinned_compiler') from error
def cargo_inputs(src, files, release, target):
    def table(value):
        require(isinstance(value, dict), 'malformed_toml'); return value
    def path(base, value):
        require(isinstance(value, str), 'malformed_toml')
        require(value and not value.startswith('/') and not re.search(r'[\\\x00]|^[A-Za-z]:', value), 'external_path_dependency')
        require(not ('..' in value.split('/') and any(c in value for c in '*?[')) and all('**' not in p or p == '**' for p in value.split('/')), 'external_path_dependency')
        require((base / value).resolve().is_relative_to(src) and all(p.resolve().is_relative_to(src) for p in (base.glob(value) if any(c in value for c in '*?[') else ())), 'external_path_dependency')
    def deps(base, value):
        for dep in table(value).values():
            require(isinstance(dep, (dict, str)), 'malformed_toml')
            if isinstance(dep, dict) and 'path' in dep: path(base, dep['path'])
    manifests = {}
    for name in files:
        lower, base = name.casefold(), (src / name).parent
        require(tuple(Path(lower).parts[-2:]) not in (('.cargo', 'config'), ('.cargo', 'config.toml')), 'forbidden_cargo_config')
        require(Path(lower).name != 'cargo.lock' or name == 'Cargo.lock', 'stray_lockfile')
        if Path(lower).name not in ('cargo.toml', 'rust-toolchain', 'rust-toolchain.toml'): continue
        data = (src / name).read_text(encoding='utf-8'); doc = tomllib.loads(data) if Path(lower).name != 'rust-toolchain' else {'toolchain': {'channel': data.strip()}}
        if Path(lower).name.startswith('rust-toolchain'):
            tc = table(doc.get('toolchain')); require(isinstance(tc.get('targets', []), list), 'malformed_toml')
            require(tc.get('channel') == release and 'path' not in tc and ('targets' not in tc or target in tc['targets']), 'unpinned_compiler')
        if Path(lower).name != 'cargo.toml': continue
        manifests[base] = doc; ws, pkg = table(doc.get('workspace', {})), table(doc.get('package', {}))
        require('workspace' not in pkg, 'workspace_redirect'); require('project' not in doc, 'malformed_toml')
        for group in (doc, ws, *table(doc.get('target', {})).values()):
            for key in ('dependencies', 'dev-dependencies', 'build-dependencies', 'dev_dependencies', 'build_dependencies'): deps(base, table(group).get(key, {}))
        for group in table(doc.get('patch', {})).values(): deps(base, group)
        deps(base, doc.get('replace', {}))
        for key in ('members', 'default-members', 'exclude'):
            require(isinstance(ws.get(key, []), list), 'malformed_toml')
            for value in ws.get(key, []): path(base, value)
        if 'build' in pkg and not isinstance(pkg['build'], bool): path(base, pkg['build'])
        for key in ('lib', 'bin', 'example', 'test', 'bench'):
            targets = [table(doc[key])] if key == 'lib' and key in doc else doc.get(key, [])
            require(isinstance(targets, list), 'malformed_toml')
            for item in targets:
                if 'path' in table(item): path(base, item['path'])
    local = set()
    for base, doc in manifests.items():
        pkg = doc.get('package', {}); version = pkg.get('version')
        if version == {'workspace': True}:
            owner = next((p for p in (base, *base.parents) if 'workspace' in manifests.get(p, {})), base)
            version = table(table(manifests.get(owner, {}).get('workspace', {})).get('package', {})).get('version')
        if isinstance(pkg.get('name'), str) and isinstance(version, str): local.add((pkg['name'], version))
    lock = tomllib.loads((src / 'Cargo.lock').read_text(encoding='utf-8'))
    require(isinstance(lock.get('package'), list) and all(isinstance(p, dict) for p in lock['package']), 'malformed_toml')
    return lock['package'], local
def parse_compiler(verbose, observed=None):
    require(isinstance(verbose, str), 'unpinned_compiler')
    lines = verbose.strip().splitlines(); require(bool(lines), 'unpinned_compiler'); pairs = [s.split(': ', 1) for s in lines[1:]]
    require(all(len(p) == 2 for p in pairs), 'unpinned_compiler'); compiler = dict(pairs)
    require(len(compiler) == len(pairs) and compiler.get('binary') == 'rustc' and all(compiler.get(k) for k in ('release', 'commit-hash', 'host', 'LLVM version')) and lines[0].startswith('rustc ') and matches(r'\d+\.\d+\.\d+', compiler['release']) and matches(r'[0-9a-f]{40}', compiler['commit-hash']) and matches(TRIPLE, compiler['host']) and matches(r'\d+\.\d+\.\d+', compiler['LLVM version']) and (observed is None or verbose.strip() == observed.strip()), 'unpinned_compiler')
    return compiler
def prepare(spec, repo, work_dir, rustc_verbose, target, sysroot=None):
    """Return (src_dir, cleared environment, cargo argv); run argv with cwd=src_dir."""
    if not isinstance(rustc_verbose, str) or not isinstance(target, str): raise TypeError('rustc_verbose and target must be strings')
    if sysroot is not None and not isinstance(sysroot, str): raise TypeError('sysroot must be a string')
    repo, work_dir = Path(repo), Path(work_dir)
    try: return _prepare(spec, repo.resolve(strict=True), work_dir.absolute(), rustc_verbose, target, sysroot)
    except (tomllib.TOMLDecodeError, UnicodeDecodeError) as error: raise Refusal('malformed_toml') from error
    except (OSError, RuntimeError) as error: raise Refusal('invalid_input') from error
def _prepare(spec, repo, work, observed, target, sysroot=None):
    fields(spec, ('revision', 'rustc_verbose', 'target', 'source_closure', 'dependencies'))
    env = toolchain_env(); compiler = parse_compiler(spec['rustc_verbose'], observed)
    require(isinstance(spec['target'], str) and spec['target'] in TARGETS and spec['target'] == target, 'unpinned_target')
    for option, expected in (('--is-inside-work-tree', b'true\n'), ('--is-bare-repository', b'false\n'), ('--show-prefix', b'\n'), ('--show-toplevel', os.fsencode(repo) + b'\n')): require(git(repo, 'rev-parse', option) == expected, 'invalid_repository')
    for setting in git(repo, 'config', '--list', '-z').split(b'\0'):
        key, _, value = setting.partition(b'\n')
        require(key != b'core.worktree' and not key.startswith(b'filter.') and not (key in (b'core.sparsecheckout', b'extensions.worktreeconfig') and value.lower() not in (b'false', b'no', b'off', b'0')), 'invalid_repository')
    dirty = git(repo, 'status', '--porcelain=v1', '-z', '--untracked-files=all', '--ignore-submodules=none')
    flagged = any(e[:1] == b'S' or e[:1].islower() for e in git(repo, 'ls-files', '-v', '-z').split(b'\0') if e)
    require(not dirty and not flagged, 'dirty_source')
    require(matches(r'[0-9a-f]{40}', spec['revision']) and git(repo, 'rev-parse', 'HEAD').decode().strip() == spec['revision'], 'unpinned_revision')
    deps = spec['dependencies']; fields(deps, ('sha256', 'packages'))
    require(isinstance(spec['source_closure'], list) and isinstance(deps['packages'], list), 'invalid_spec')
    for entry in spec['source_closure']: fields(entry, ('path', 'sha256'))
    for package in deps['packages']: fields(package, ('name', 'version'), ('source', 'checksum', 'dependencies', 'replace'))
    resolve(work)  # Refuse loops before the existing-output refusal.
    require(not work.exists() and not work.is_symlink(), 'work_dir_exists')
    for parent in work.resolve().parents:
        require(not any(p.name.casefold() in ('cargo.toml', 'rust-toolchain', 'rust-toolchain.toml') or (p.name.casefold() == '.cargo' and any(c.name.casefold() in ('config', 'config.toml') for c in p.iterdir())) for p in parent.iterdir()), 'ancestor_build_config')
    entries, folded, total = [], {}, 0
    for record in git(repo, 'ls-tree', '-r', '-z', '-l', spec['revision']).split(b'\0')[:-1]:
        meta, raw = record.split(b'\t', 1); mode, kind, oid, size = meta.split()
        require(mode in (b'100644', b'100755') and kind == b'blob', 'unsupported_tree_entry')
        name = raw.decode('utf-8', 'replace'); require(name.encode('utf-8') == raw, 'invalid_path')
        require(name and not re.search(r'[\\\x00]', name) and all(p.casefold() not in ('', '.', '..', '.git') for p in name.split('/')), 'invalid_path')
        for i in range(1, len(name.split('/')) + 1):
            prefix = '/'.join(name.split('/')[:i])
            require(folded.setdefault(prefix.casefold(), prefix) == prefix, 'case_collision')
        total += int(size); entries.append((name, oid, int(size), mode))
        require(int(size) <= MAX_BYTES and len(entries) <= MAX_FILES and total <= MAX_TOTAL, 'export_limit')
    work = work.resolve(); work.mkdir(mode=0o700); src, cargo = work / 'src', work / 'cargo-home'
    for directory in (src, cargo, work / 'home', work / 'tmp'): directory.mkdir(mode=0o700)
    closure = []
    with git(repo, 'cat-file', '--batch', stream=True) as process:
        for name, oid, size, mode in entries:
            process.stdin.write(oid + b'\n'); process.stdin.flush()
            require(process.stdout.readline().split() == [oid, b'blob', str(size).encode()], 'invalid_repository')
            data = process.stdout.read(size)
            require(len(data) == size and process.stdout.read(1) == b'\n', 'invalid_repository')
            dest = src / name; dest.parent.mkdir(parents=True, exist_ok=True)
            with os.fdopen(os.open(dest, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o755 if mode == b'100755' else 0o644), 'wb') as output: output.write(data)
            closure.append(dict(path=name, sha256=hashlib.sha256(data).hexdigest()))
        process.stdin.close(); require(process.wait() == 0, 'invalid_repository')
    require(sorted(closure, key=lambda e: e['path']) == spec['source_closure'], 'source_closure_mismatch')
    packages, local = cargo_inputs(src, [e[0] for e in entries], compiler['release'], target)
    require(hashlib.sha256((src / 'Cargo.lock').read_bytes()).hexdigest() == deps['sha256'], 'dependency_lock_mismatch')
    require(packages == deps['packages'], 'unlisted_dependency')
    for p in packages:
        require('source' not in p, 'unsupported_dependency_source')
        require(matches(r'[A-Za-z0-9_-]+', p.get('name')) and matches(r'\d+\.\d+\.\d+(?:[-+][A-Za-z0-9.+-]+)?', p.get('version')), 'unpinned_dependency')
        require((p['name'], p['version']) in local, 'external_path_dependency')
    env.update(HOME=str(work / 'home'), TMPDIR=str(work / 'tmp'), CARGO_HOME=str(cargo), CARGO_TARGET_DIR=str(work / 'target'), RUSTUP_TOOLCHAIN=compiler['release'] + '-' + compiler['host'], CARGO_INCREMENTAL='0', SOURCE_DATE_EPOCH='0', LC_ALL='C', TZ='UTC')
    sysroot = check_sysroot(sysroot) if sysroot is not None else rustc_sysroot(env); flags = ['--remap-path-prefix=' + str(path) + '=' + replacement for path, replacement in ((sysroot, '/rust'), (work / 'home', '/home'), (work / 'target', '/target'), (work / 'tmp', '/tmp'), (cargo, '/cargo'), (src, '/src'))]
    (cargo / 'config.toml').write_text('[net]\noffline = true\n[build]\nrustflags = ' + json.dumps(flags, ensure_ascii=False) + '\n', encoding='utf-8')
    return src, env, ['cargo', 'build', '--locked', '--offline', '--target', target, '--manifest-path', str(src / 'Cargo.toml')]
