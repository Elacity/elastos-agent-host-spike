"""Pinned kit inputs (Python >=3.11). Pure verifier; no build or download.

verify(spec, root, rustc_verbose, target) returns None or raises Refusal(code).
The caller supplies observations from its selected compiler and build target.
Source closure covers ALL tracked files in a clean repository rooted at root.
Keep the specification outside that closure to avoid a self-referential hash.
"""
import errno
import hashlib
import os
from pathlib import Path
import posixpath
import re
import stat
import subprocess
import tomllib

MAX_BYTES = 16 * 1024 * 1024
HEX = r'[0-9a-f]{64}'
TRIPLE = r'(?:wasm32|wasm64|aarch64|x86_64|i686|armv7|riscv64gc)-[a-z0-9_]+-[a-z0-9_-]+'


class Refusal(ValueError):
    """Stable machine-readable reason, also available as str(exception)."""


def require(ok, reason):
    if not ok:
        raise Refusal(reason)


def fields(obj, required, optional=()):
    require(isinstance(obj, dict), 'invalid_spec')
    require(not (obj.keys() - set(required) - set(optional)), 'unknown_field')
    require(set(required) <= obj.keys(), 'invalid_spec')


def matches(pattern, value):
    return isinstance(value, str) and re.fullmatch(pattern, value) is not None


def safe_path(path):
    require(isinstance(path, str) and path and '\x00' not in path and '\\' not in path
            and all(p not in ('', '.', '..') for p in path.split('/'))
            and not any(0xD800 <= ord(c) <= 0xDFFF for c in path), 'invalid_path')
    return path


def check_os():
    require(all(isinstance(getattr(os, flag, None), int) for flag in
                ('O_NOFOLLOW', 'O_DIRECTORY', 'O_NONBLOCK'))
            and {os.open, os.stat} <= os.supports_dir_fd
            and os.stat in os.supports_follow_symlinks, 'unsupported_platform')


def read_file(root, path):
    check_os()
    root = Path(root).resolve(strict=True)
    parts = safe_path(path).split('/')
    fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
    try:
        for i, part in enumerate(parts):
            require(part not in ('', '.', '..'), 'invalid_path')
            info = os.stat(part, dir_fd=fd, follow_symlinks=False)
            require(not stat.S_ISLNK(info.st_mode), 'symlink_in_source')
            child = os.open(part, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
                            | (os.O_DIRECTORY if i < len(parts) - 1 else 0), dir_fd=fd)
            os.close(fd)
            fd = child
        require(stat.S_ISREG(os.fstat(fd).st_mode), 'source_closure_mismatch')
        require(os.fstat(fd).st_size <= MAX_BYTES, 'file_too_large')
        with os.fdopen(os.dup(fd), 'rb') as stream:
            data = stream.read(MAX_BYTES + 1)
        require(len(data) <= MAX_BYTES, 'file_too_large')
        return data
    except OSError as error:
        if error.errno == errno.ELOOP:
            raise Refusal('symlink_in_source') from error
        raise
    finally:
        os.close(fd)


def git(root, *args):
    env = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}
    env.update(GIT_OPTIONAL_LOCKS='0', GIT_CONFIG_NOSYSTEM='1',
               GIT_CONFIG_GLOBAL=os.devnull, GIT_CEILING_DIRECTORIES=str(root.parent))
    result = subprocess.run(['git', '-c', 'core.fsmonitor=false', '-c', 'core.untrackedCache=false', '-c', 'core.excludesFile=', '-C', str(root), *args], env=env, capture_output=True)
    require(result.returncode == 0, 'invalid_repository')
    return result.stdout


def verify(spec, root, rustc_verbose, target):
    """Order: schema, toolchain, dirt, dependencies, closure; filesystem failures close."""
    try:
        check_os()
        _verify(spec, Path(root).resolve(strict=True), rustc_verbose, target)
    except (OSError, UnicodeError, tomllib.TOMLDecodeError, TypeError, KeyError) as error:
        raise Refusal('invalid_input') from error


def cargo_inputs(root, tracked, digests):
    """Bind parsed Cargo inputs to the closure; external build paths fail closed."""
    manifests = {}

    def build_path(base, value, dependency=False):
        require(isinstance(value, str) and value and not value.startswith('/')
                and '\\' not in value and not re.match(r'[A-Za-z]:', value)
                and '\x00' not in value, 'external_path_dependency')
        path = posixpath.normpath(posixpath.join(base, value))
        require(path != '..' and not path.startswith('../'), 'external_path_dependency')
        if dependency:
            require(posixpath.normpath(posixpath.join(path, 'Cargo.toml')) in tracked,
                    'external_path_dependency')

    def dependency_paths(base, table):
        for dependency in table.values():
            if isinstance(dependency, dict) and 'path' in dependency:
                build_path(base, dependency['path'], dependency=True)

    for path in tracked:
        if posixpath.basename(path) != 'Cargo.toml' and not (
                path == '.cargo/config' or path == '.cargo/config.toml'
                or path.endswith(('/.cargo/config', '/.cargo/config.toml'))):
            continue
        data = read_file(root, path)
        digests[path] = hashlib.sha256(data).hexdigest()
        document = tomllib.loads(data.decode('utf-8'))
        base = posixpath.dirname(path)
        if posixpath.basename(path) != 'Cargo.toml':
            # Cargo config paths are relative to the directory containing .cargo.
            base = posixpath.dirname(base)
            for override in document.get('paths', []):
                build_path(base, override, dependency=True)
            for table in document.get('patch', {}).values():
                dependency_paths(base, table)
            for source in document.get('source', {}).values():
                for key in ('directory', 'local-registry'):
                    if key in source:
                        build_path(base, source[key])
            continue
        manifests[base] = document
        dependency_sections = ('dependencies', 'dev-dependencies', 'build-dependencies')
        for table in (document, *document.get('target', {}).values()):
            for section in dependency_sections:
                dependency_paths(base, table.get(section, {}))
        for table in document.get('patch', {}).values():
            dependency_paths(base, table)
        dependency_paths(base, document.get('replace', {}))
        workspace = document.get('workspace', {})
        dependency_paths(base, workspace.get('dependencies', {}))
        for member in workspace.get('members', []):
            build_path(base, member)
        package = document.get('package', {})
        for key in ('build', 'workspace'):
            if isinstance(package.get(key), str):
                build_path(base, package[key])
        for section in ('lib', 'bin', 'example', 'test', 'bench'):
            targets = document.get(section, [])
            for target in ([targets] if isinstance(targets, dict) else targets):
                if 'path' in target:
                    build_path(base, target['path'])
    packages = set()
    for base, document in manifests.items():
        package = document.get('package', {})
        version = package.get('version')
        if version == {'workspace': True}:
            ancestor = base
            while True:
                workspace = manifests.get(ancestor, {}).get('workspace')
                if workspace is not None:
                    version = workspace.get('package', {}).get('version')
                    break
                if not ancestor:
                    break
                ancestor = posixpath.dirname(ancestor)
        if isinstance(package.get('name'), str) and isinstance(version, str):
            packages.add((package['name'], version))
    return packages


def _verify(spec, root, rustc_verbose, target):
    fields(spec, ('compiler', 'target', 'platform', 'source_closure', 'dependencies'))
    compiler = spec['compiler']
    require(isinstance(compiler, dict) and {'release', 'commit_hash', 'llvm_version'} <= compiler.keys(), 'unpinned_compiler')
    fields(compiler, ('release', 'commit_hash', 'llvm_version'))
    require(isinstance(rustc_verbose, str), 'unpinned_compiler')
    pairs = [line.split(': ', 1) for line in rustc_verbose.splitlines() if ': ' in line]
    observed = dict(pairs)
    require(len(observed) == len(pairs), 'unpinned_compiler')
    require(matches(r'\d+\.\d+\.\d+', compiler['release'])
            and matches(r'[0-9a-f]{40}', compiler['commit_hash'])
            and compiler['release'] == observed.get('release')
            and compiler['commit_hash'] == observed.get('commit-hash')
            and matches(r'\d+\.\d+\.\d+', compiler['llvm_version'])
            and compiler['llvm_version'] == observed.get('LLVM version'), 'unpinned_compiler')
    require(matches(TRIPLE, spec['target']) and spec['target'] == target, 'unpinned_target')
    require(matches(TRIPLE, spec['platform']) and spec['platform'] == observed.get('host'), 'unpinned_platform')
    for option, expected in (('--is-inside-work-tree', b'true\n'),
                             ('--is-bare-repository', b'false\n'),
                             ('--show-prefix', b'\n'),
                             ('--show-toplevel', os.fsencode(root) + b'\n')):
        require(git(root, 'rev-parse', option) == expected, 'invalid_repository')
    for setting in git(root, 'config', '--list', '-z').split(b'\0'):
        key, _, value = setting.partition(b'\n')
        require(key != b'core.worktree' and not key.startswith(b'filter.')
                and not (key in (b'core.sparsecheckout', b'extensions.worktreeconfig')
                         and value.lower() not in (b'false', b'no', b'off', b'0')), 'invalid_repository')
    dirty = git(root, 'status', '--porcelain=v1', '-z', '--untracked-files=all', '--ignored=matching', '--ignore-submodules=none')
    flagged = any(e[:1] == b'S' or e[:1].islower() for e in git(root, 'ls-files', '-v', '-z').split(b'\0') if e)
    require(not dirty and not flagged, 'dirty_source')
    deps = spec['dependencies']
    fields(deps, ('lockfile', 'sha256', 'packages'))
    lock = read_file(root, deps['lockfile'])
    require(matches(HEX, deps['sha256']) and hashlib.sha256(lock).hexdigest() == deps['sha256'], 'dependency_lock_mismatch')
    require(isinstance(deps['packages'], list), 'invalid_spec')
    tracked = git(root, 'ls-files', '-z').decode('utf-8').rstrip('\0').split('\0')
    digests = {deps['lockfile']: hashlib.sha256(lock).hexdigest()}
    local_packages = cargo_inputs(root, tracked, digests)
    for package in deps['packages']:
        fields(package, ('name', 'version'), ('source', 'checksum', 'dependencies', 'replace'))
        source = package.get('source', '')
        require(isinstance(source, str) and ('source' not in package or source), 'unpinned_dependency')
        require(matches(r'[A-Za-z0-9_-]+', package['name'])
                and matches(r'\d+\.\d+\.\d+(?:[-+][A-Za-z0-9.+-]+)?', package['version'])
                and (not source or (source.startswith('registry+') and matches(HEX, package.get('checksum')))
                     or matches(r'git\+[^\s]+#[0-9a-f]{40}', source)), 'unpinned_dependency')
        if 'source' not in package:
            require((package['name'], package['version']) in local_packages, 'external_path_dependency')
    require(tomllib.loads(lock.decode('utf-8')).get('package') == deps['packages'], 'unlisted_dependency')
    closure = spec['source_closure']
    require(isinstance(closure, list), 'invalid_spec')
    for entry in closure:
        fields(entry, ('path', 'sha256'))
        safe_path(entry['path'])
        require(matches(HEX, entry['sha256']), 'source_closure_mismatch')
    paths = [entry['path'] for entry in closure]
    require(paths == sorted(set(paths)) and paths == sorted(tracked)
            and deps['lockfile'] in paths, 'source_closure_mismatch')
    for entry in closure:
        digest = hashlib.sha256(read_file(root, entry['path'])).hexdigest()
        require(digest == entry['sha256'] and digest == digests.get(entry['path'], digest), 'source_closure_mismatch')
