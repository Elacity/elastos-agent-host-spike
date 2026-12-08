"""Pinned kit inputs (Python >=3.11). Pure verifier; no build or download.

verify(spec, root, rustc_verbose, target) returns None or raises Refusal(code).
The caller supplies observations from its selected compiler and build target.
Source closure covers ALL tracked files in a clean repository rooted at root.
Keep the specification outside that closure to avoid a self-referential hash.
"""
import hashlib
import os
from pathlib import Path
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


def read_file(root, path):
    parts = (str(Path(root).absolute()).split('/')[1:] + safe_path(path).split('/'))
    fd = os.open('/', os.O_RDONLY | os.O_DIRECTORY)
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
    finally:
        os.close(fd)


def git(root, *args):
    env = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}
    env.update(GIT_OPTIONAL_LOCKS='0', GIT_CONFIG_NOSYSTEM='1',
               GIT_CONFIG_GLOBAL=os.devnull, GIT_CEILING_DIRECTORIES=str(root.parent))
    result = subprocess.run(['git', '-c', 'core.fsmonitor=false', '-c', 'core.untrackedCache=false', '-C', str(root), *args], env=env, capture_output=True)
    require(result.returncode == 0, 'invalid_repository')
    return result.stdout


def verify(spec, root, rustc_verbose, target):
    """Order: schema, toolchain, dirt, dependencies, closure; filesystem failures close."""
    try:
        _verify(spec, Path(root).absolute(), rustc_verbose, target)
    except (OSError, UnicodeError, tomllib.TOMLDecodeError, TypeError, KeyError) as error:
        raise Refusal('invalid_input') from error


def _verify(spec, root, rustc_verbose, target):
    fields(spec, ('compiler', 'target', 'platform', 'source_closure', 'dependencies'))
    compiler = spec['compiler']
    require(isinstance(compiler, dict) and {'release', 'commit_hash'} <= compiler.keys(), 'unpinned_compiler')
    fields(compiler, ('release', 'commit_hash'))
    require(isinstance(rustc_verbose, str), 'unpinned_compiler')
    observed = dict(line.split(': ', 1) for line in rustc_verbose.splitlines() if ': ' in line)
    require(matches(r'\d+\.\d+\.\d+', compiler['release'])
            and matches(r'[0-9a-f]{40}', compiler['commit_hash'])
            and compiler['release'] == observed.get('release')
            and compiler['commit_hash'] == observed.get('commit-hash'), 'unpinned_compiler')
    require(matches(TRIPLE, spec['target']) and spec['target'] == target, 'unpinned_target')
    require(matches(TRIPLE, spec['platform']) and spec['platform'] == observed.get('host'), 'unpinned_platform')
    require(git(root, 'rev-parse', '--show-prefix') == b'\n', 'invalid_repository')
    dirty = git(root, 'status', '--porcelain=v1', '-z', '--untracked-files=all')
    flagged = any(e[:1] == b'S' or e[:1].islower() for e in git(root, 'ls-files', '-v', '-z').split(b'\0') if e)
    require(not dirty and not flagged, 'dirty_source')
    deps = spec['dependencies']
    fields(deps, ('lockfile', 'sha256', 'packages'))
    lock = read_file(root, deps['lockfile'])
    require(matches(HEX, deps['sha256']) and hashlib.sha256(lock).hexdigest() == deps['sha256'], 'dependency_lock_mismatch')
    require(isinstance(deps['packages'], list), 'invalid_spec')
    for package in deps['packages']:
        fields(package, ('name', 'version'), ('source', 'checksum', 'dependencies', 'replace'))
        source = package.get('source', '')
        require(isinstance(source, str), 'unpinned_dependency')
        require(matches(r'[A-Za-z0-9_-]+', package['name'])
                and matches(r'\d+\.\d+\.\d+(?:[-+][A-Za-z0-9.+-]+)?', package['version'])
                and (not source or (source.startswith('registry+') and matches(HEX, package.get('checksum')))
                     or matches(r'git\+[^\s]+#[0-9a-f]{40}', source)), 'unpinned_dependency')
    require(tomllib.loads(lock.decode('utf-8')).get('package') == deps['packages'], 'unlisted_dependency')
    closure = spec['source_closure']
    require(isinstance(closure, list), 'invalid_spec')
    for entry in closure:
        fields(entry, ('path', 'sha256'))
        safe_path(entry['path'])
        require(matches(HEX, entry['sha256']), 'source_closure_mismatch')
    paths = [entry['path'] for entry in closure]
    tracked = git(root, 'ls-files', '-z').decode('utf-8').rstrip('\0').split('\0')
    require(paths == sorted(set(paths)) and paths == sorted(tracked)
            and deps['lockfile'] in paths, 'source_closure_mismatch')
    for entry in closure:
        require(hashlib.sha256(read_file(root, entry['path'])).hexdigest() == entry['sha256'], 'source_closure_mismatch')
