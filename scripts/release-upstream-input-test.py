#!/usr/bin/env python3
"""Inert build-input fixtures: no downloads, installs, signers or executables."""

import contextlib
import copy
import hashlib
import http.server
import importlib.util
import io
import json
from pathlib import Path
import signal
import tarfile
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
import urllib.error
import urllib.request
import zipfile


spec = importlib.util.spec_from_file_location("upstream", Path(__file__).with_name("release-upstream-input.py"))
upstream = importlib.util.module_from_spec(spec)
spec.loader.exec_module(upstream)


class Fixture(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name).resolve()
        self.cache = self.root / "cache"
        self.output = self.root / "output"
        # A pretended clock must not use up an alarm that somebody holds over this whole
        # file: the fetch takes what its clock counted off that alarm. It goes on afterwards.
        started = time.monotonic()
        left, interval = signal.setitimer(signal.ITIMER_REAL, 0)
        if left:
            self.addCleanup(lambda: signal.setitimer(
                signal.ITIMER_REAL, max(.001, left - (time.monotonic() - started)), interval))

    def source(self, name, data):
        path = self.root / name
        path.write_bytes(data)
        return {"path": str(path), "checksum": "sha256:" + hashlib.sha256(data).hexdigest(), "max_bytes": len(data)}

    def recipe(self, data=b"inert binary bytes"):
        return {"schema": upstream.SCHEMA, "component": "fixture", "platform": "linux-amd64",
                "version": "1.0.0", "source": self.source("payload", data), "format": "raw",
                "root": "fixture", "entrypoint": "binary", "extract_path": "fixture/binary",
                "install_path": "bin/fixture", "max_unpacked_bytes": 4096,
                "license": {"spdx_id": "MIT", "files": [{"name": "LICENSE", "source": self.source("license", b"fixture license notice\n")}]}}

    def package(self, recipe):
        return upstream.package(recipe, self.cache, self.output)

    def tar(self, members):
        target = io.BytesIO()
        with tarfile.open(fileobj=target, mode="w:gz") as archive:
            for name, kind, *values in members:
                entry = tarfile.TarInfo(name)
                if kind == "symlink":
                    entry.type, entry.linkname = tarfile.SYMTYPE, values[0] if values else "binary"
                    archive.addfile(entry)
                elif kind == "hardlink":
                    entry.type, entry.linkname = tarfile.LNKTYPE, values[0] if values else "fixture/binary"
                    archive.addfile(entry)
                elif kind in ("directory", "fifo"):
                    entry.type = tarfile.DIRTYPE if kind == "directory" else tarfile.FIFOTYPE
                    archive.addfile(entry)
                else:
                    data = values[0] if values else b"payload"
                    entry.size, entry.mode = len(data), values[1] if len(values) > 1 else 0o755
                    archive.addfile(entry, io.BytesIO(data))
        return target.getvalue()


class UpstreamTest(Fixture):
    def test_reproducible_capsule_preserves_payload_install_and_license(self):
        recipe = self.recipe()
        result = self.package(recipe)
        result2 = upstream.package(recipe, self.cache, self.root / "output2")
        self.assertEqual(result, result2)
        self.assertEqual(result["install_path"], "bin/fixture")
        self.assertEqual(result["extract_path"], "fixture/binary")
        self.assertEqual(result["capsule_metadata"]["extract_path"], "fixture")
        with tarfile.open(self.output / result["release_path"]) as archive:
            self.assertEqual(archive.extractfile("fixture/binary").read(), b"inert binary bytes")
            self.assertEqual(archive.extractfile("fixture/LICENSE").read(), b"fixture license notice\n")
            capsule = json.load(archive.extractfile("fixture/capsule.json"))
            self.assertEqual(capsule["role"], "content")
            self.assertEqual(capsule["type"], "data")
            provenance = json.load(archive.extractfile("fixture/PROVENANCE.json"))
            self.assertNotIn("path", provenance["upstream"])
            index = json.load(archive.extractfile("fixture/_elastos_object.json"))
            self.assertEqual(index, result["object_manifest"])
            self.assertNotIn("_elastos_object.json", [record["path"] for record in index["files"]])
            for record in index["files"]:
                data = archive.extractfile("fixture/" + record["path"]).read()
                self.assertEqual(record["sha256"], hashlib.sha256(data).hexdigest())
                self.assertEqual(record["size"], len(data))
            self.assertTrue(all(entry.mtime == 0 and entry.uid == 0 and entry.gid == 0 for entry in archive.getmembers()))

    def test_missing_binary_path_is_refused_before_publication(self):
        recipe = self.recipe()
        recipe["binary_path"] = "missing"
        with self.assertRaisesRegex(ValueError, "recorded executable"):
            self.package(recipe)
        self.assertFalse(list(self.output.glob("*.tar.gz")))

    def test_unselected_binary_path_is_refused_before_publication(self):
        payload = io.BytesIO()
        with tarfile.open(fileobj=payload, mode="w:gz") as archive:
            for name in ["bin/node", "bin/other"]:
                entry = tarfile.TarInfo("fixture/" + name)
                entry.size = 1
                entry.mode = 0o755
                archive.addfile(entry, io.BytesIO(b"x"))
        recipe = self.recipe(payload.getvalue())
        recipe.update(component="node", format="tar.gz", entrypoint="bin/node",
                      extract_path="fixture", binary_path="bin/other",
                      payload_members=["bin/node"])
        with self.assertRaisesRegex(ValueError, "recorded executable"):
            self.package(recipe)
        self.assertFalse(list(self.output.glob("*.tar.gz")))

    def test_archive_executable_digest_names_the_packaged_bytes(self):
        recipe = self.recipe()
        recipe['binary_path'] = 'binary'
        result = self.package(recipe)
        self.assertEqual(result['executable_checksum'],
                         'sha256:' + hashlib.sha256(b'inert binary bytes').hexdigest())

    def test_cache_fetches_pinned_network_input_once_and_checks_tampering(self):
        source = {"url": "https://software.example.test/input", "checksum": "sha256:" + hashlib.sha256(b"payload").hexdigest(), "max_bytes": 7}
        with patch.object(upstream, "response", return_value=io.BytesIO(b"payload")) as fetch:
            path = upstream.cached_input(source, self.cache)
            self.assertEqual(upstream.cached_input(source, self.cache), path)
            fetch.assert_called_once()
        path.write_bytes(b"tampered")
        with patch.object(upstream, "response") as fetch, self.assertRaisesRegex(ValueError, "cached upstream"):
            upstream.cached_input(source, self.cache)
        fetch.assert_not_called()

    def test_checksum_mismatch_and_size_bound_leave_no_cache_or_package(self):
        recipe = self.recipe()
        recipe["source"]["checksum"] = "sha256:" + "0" * 64
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            self.package(recipe)
        self.assertEqual(list(self.cache.iterdir()), [])
        self.assertEqual(list(self.output.iterdir()), [])
        recipe = self.recipe()
        recipe["source"]["max_bytes"] = 1
        with self.assertRaisesRegex(ValueError, "size bound"):
            self.package(recipe)
        self.assertEqual(list(self.cache.iterdir()), [])

    def test_url_only_missing_license_and_private_urls_refused_before_network(self):
        recipe = self.recipe()
        cases = []
        unpinned = copy.deepcopy(recipe)
        unpinned["source"] = {"url": "https://example.test/software", "max_bytes": 100}
        cases.append(unpinned)
        no_license = copy.deepcopy(recipe)
        no_license["license"]["files"] = []
        cases.append(no_license)
        for url in ("http://example.test/input", "https://127.0.0.1/input", "https://localhost/input", "file:///etc/passwd", "https://user:password@example.test/input"):
            unsafe = copy.deepcopy(recipe)
            unsafe["source"].pop("path")
            unsafe["source"]["url"] = url
            cases.append(unsafe)
        with patch.object(upstream, "response") as fetch:
            for case in cases:
                with self.subTest(source=case["source"]), self.assertRaises(ValueError):
                    self.package(case)
            fetch.assert_not_called()
        self.assertFalse(self.cache.exists())

    def test_disk_check_refuses_fetch_that_does_not_fit(self):
        source = self.recipe()["source"]
        free = source["max_bytes"] - 1
        with patch.object(upstream.shutil, "disk_usage", return_value=upstream.shutil._ntuple_diskusage(source["max_bytes"], 1, free)), \
                self.assertRaisesRegex(ValueError, "needs more free disk space"):
            upstream.cached_input(source, self.cache)
        self.assertEqual(list(self.cache.iterdir()), [])

    def test_unsafe_archives_refused(self):
        for entries in ([('../escape', 'file')], [('fixture/binary', 'file'), ('fixture/binary', 'file')],
                        [('fixture/binary', 'hardlink')], [('elsewhere/binary', 'file')],
                        [('fixture/binary', 'file'), ('fixture/binary/child', 'file')]):
            recipe = self.recipe(self.tar(entries))
            recipe["format"] = "tar.gz"
            with self.subTest(entries=entries), self.assertRaises(ValueError):
                self.package(recipe)
            self.assertEqual(list(self.output.iterdir()), [])

    def test_combined_payload_and_injected_notice_paths_refuse_parent_conflicts_and_case_aliases(self):
        for conflict in ("LICENSE/child", "license", "CAPSULE.json"):
            recipe = self.recipe(self.tar([("fixture/binary", "file"), ("fixture/" + conflict, "file")]))
            recipe["format"] = "tar.gz"
            with self.subTest(conflict=conflict), patch.object(upstream.tempfile, "mkstemp", wraps=upstream.tempfile.mkstemp) as create:
                with self.assertRaisesRegex(ValueError, "closure"):
                    self.package(recipe)
                self.assertFalse(any(call.kwargs.get("prefix") == ".capsule-" for call in create.call_args_list))
                self.assertFalse(list(self.output.iterdir()))

    def test_archive_keeps_library_paths_and_executable_modes(self):
        recipe = self.recipe(self.tar([('fixture/binary', 'file'), ('fixture/lib/runtime.so', 'file')]))
        recipe["format"], recipe["extract_path"], recipe["binary_path"] = "tar.gz", "fixture", "binary"
        result = self.package(recipe)
        self.assertEqual(result["executable_checksum"], "sha256:" + hashlib.sha256(b"payload").hexdigest())
        with tarfile.open(self.output / result["release_path"]) as archive:
            listed = archive.extractfile("fixture/_elastos_object.json").read()
            self.assertEqual(result["files_checksum"], "sha256:" + hashlib.sha256(listed).hexdigest())
            self.assertIn("lib/runtime.so", {record["path"] for record in json.loads(listed)["files"]})
            self.assertEqual(archive.extractfile("fixture/lib/runtime.so").read(), b"payload")
            self.assertEqual(archive.getmember("fixture/binary").mode, 0o755)

    def test_executable_pin_requires_the_declared_packaged_executable(self):
        for path, mode in (("missing", 0o755), ("binary", 0o644)):
            with self.subTest(path=path, mode=mode):
                recipe = self.recipe(self.tar([("fixture/binary", "file", b"payload", mode)]))
                recipe.update(format="tar.gz", extract_path="fixture", binary_path=path)
                with self.assertRaisesRegex(ValueError, "executable path"):
                    self.package(recipe)
                self.assertFalse(list(self.output.iterdir()))

    def test_versioned_library_alias_chains_become_indexed_regular_files(self):
        elf = b"\x7fELF inert shared-library fixture"
        members = [('fixture/binary', 'file'),
                   ('fixture/lib/libllama.so', 'symlink', 'libllama.so.0'),
                   ('fixture/lib/libllama.so.0', 'symlink', 'libllama.so.0.0.0'),
                   ('fixture/lib/libllama.so.0.0.0', 'file', elf, 0o755),
                   ('fixture/lib/libllama-copy.so', 'hardlink', 'fixture/lib/libllama.so'),
                   ('fixture/lib/notice-copy', 'hardlink', 'fixture/notice'),
                   ('fixture/notice', 'file', b'library notice', 0o644),
                   ('fixture/notice-alias', 'symlink', './lib/../notice')]
        recipe = self.recipe(self.tar(members))
        recipe['format'], recipe['extract_path'], recipe['binary_path'] = 'tar.gz', 'fixture', 'binary'
        result = self.package(recipe)
        self.assertEqual(result, upstream.package(recipe, self.cache, self.root / 'output2'))
        self.assertEqual(upstream.digest(Path(recipe['source']['path'])), recipe['source']['checksum'][7:])
        cached = upstream.cached_input(recipe['source'], self.cache)
        self.assertEqual(cached.read_bytes(), Path(recipe['source']['path']).read_bytes())
        self.assertEqual(upstream.digest(cached), recipe['source']['checksum'][7:])
        with tarfile.open(self.output / result['release_path']) as archive:
            self.assertTrue(all(member.isfile() for member in archive.getmembers()))
            index = {record['path']: record for record in result['object_manifest']['files']}
            for name in ('libllama.so', 'libllama.so.0', 'libllama.so.0.0.0', 'libllama-copy.so'):
                path = 'fixture/lib/' + name
                self.assertEqual(archive.extractfile(path).read(), elf)
                self.assertEqual(archive.getmember(path).mode, 0o755)
                self.assertEqual(index['lib/' + name]['size'], len(elf))
                self.assertEqual(index['lib/' + name]['sha256'], hashlib.sha256(elf).hexdigest())
            for name in ('lib/notice-copy', 'notice-alias'):
                self.assertEqual(archive.getmember('fixture/' + name).mode, 0o644)
                self.assertEqual(archive.extractfile('fixture/' + name).read(), b'library notice')

    def test_unsafe_tar_links_refused_before_output(self):
        cases = [
            [('fixture/link', 'symlink', '/etc/passwd')],
            [('fixture/link', 'symlink', '../outside')],
            [('fixture/link', 'hardlink', 'elsewhere/file')],
            [('fixture/link', 'symlink', 'missing')],
            [('fixture/link', 'symlink', 'second'), ('fixture/second', 'symlink', 'link')],
            [('fixture/link', 'hardlink', 'fixture/second'), ('fixture/second', 'hardlink', 'fixture/link')],
            [('fixture/dir', 'directory'), ('fixture/link', 'symlink', 'dir')],
            [('fixture/dir/file', 'file'), ('fixture/link', 'hardlink', 'fixture/dir')],
            [('fixture/link', 'symlink', 'binary'), ('fixture/link/child', 'file')],
            [('fixture/link/child', 'file'), ('fixture/link', 'symlink', 'binary')],
            [('fixture/link', 'symlink', 'binary'), ('fixture/alias', 'symlink', 'link/child')],
            [('fixture/fifo', 'fifo'), ('fixture/link', 'symlink', 'fifo')],
            [('fixture/link', 'symlink', 'binary'), ('fixture/link', 'symlink', 'binary')],
        ]
        for entries in cases:
            recipe = self.recipe(self.tar([('fixture/binary', 'file'), *entries]))
            recipe['format'] = 'tar.gz'
            with self.subTest(entries=entries), self.assertRaises(ValueError):
                self.package(recipe)
            self.assertEqual(list(self.output.iterdir()), [])

    def test_tar_alias_copies_count_toward_unpacked_bound(self):
        recipe = self.recipe(self.tar([('fixture/binary', 'file'),
                                       ('fixture/link', 'symlink', 'binary'),
                                       ('fixture/copy', 'hardlink', 'fixture/link')]))
        recipe['format'], recipe['max_unpacked_bytes'] = 'tar.gz', 20
        with self.assertRaisesRegex(ValueError, 'including alias copies'):
            self.package(recipe)
        self.assertEqual(list(self.output.iterdir()), [])
        recipe['max_unpacked_bytes'] = 21
        result = self.package(recipe)
        self.assertEqual(sum(item['size'] for item in result['object_manifest']['files']
                             if item['path'] in ('binary', 'link', 'copy')), 21)

    def test_zip_link_refused(self):
        target = io.BytesIO()
        with zipfile.ZipFile(target, "w") as archive:
            entry = zipfile.ZipInfo("fixture/binary")
            entry.external_attr = 0o120777 << 16
            archive.writestr(entry, "target")
        recipe = self.recipe(target.getvalue())
        recipe["format"] = "zip"
        with self.assertRaisesRegex(ValueError, "ZIP links"):
            self.package(recipe)

    def test_cache_symlink_and_existing_output_preserved(self):
        recipe = self.recipe()
        self.cache.symlink_to(self.root)
        with self.assertRaisesRegex(ValueError, "symlink"):
            self.package(recipe)
        self.cache.unlink()
        result = self.package(recipe)
        before = (self.output / result["release_path"]).read_bytes()
        with self.assertRaisesRegex(ValueError, "already exists"):
            self.package(recipe)
        self.assertEqual((self.output / result["release_path"]).read_bytes(), before)

    def test_redirect_host_and_response_bounds(self):
        source = {"url": "https://upstream.example.test/input", "max_bytes": 10}
        redirect = urllib.error.HTTPError(source["url"], 302, "redirect", {"Location": "https://unlisted.example.test/input"}, io.BytesIO())
        with patch.object(upstream.urllib.request, "build_opener") as build:
            build.return_value.open.side_effect = redirect
            with self.assertRaisesRegex(ValueError, "allowlist"):
                upstream.response(source)
            self.assertEqual(build.return_value.open.call_count, 1)
        with patch.object(upstream.urllib.request, "build_opener") as build:
            build.return_value.open.return_value.status = 200
            build.return_value.open.return_value.headers = {"Content-Length": "11"}
            with self.assertRaisesRegex(ValueError, "size bound"):
                upstream.response(source)
            build.return_value.open.return_value.close.assert_called_once()

    def reply(self, data, failure=None):
        """An HTTP 200 reply whose body yields `data`, then raises `failure` if given."""
        class Reply(io.BytesIO):
            status, headers = 200, {}

            def read(inner, size=-1):
                chunk = super().read(size)
                if not chunk and failure is not None:
                    raise failure
                return chunk
        return Reply(data)

    def test_transient_upstream_errors_are_retried_and_permanent_ones_are_not(self):
        source = {"url": "https://upstream.example.test/input", "checksum": "sha256:" + hashlib.sha256(b"inert").hexdigest(), "max_bytes": 10}
        busy = lambda: urllib.error.HTTPError(source["url"], 504, "Gateway Time-out", {}, io.BytesIO())
        with patch.object(upstream.urllib.request, "build_opener") as build, \
                patch.object(upstream.time, "sleep") as sleep:
            build.return_value.open.side_effect = [busy(), busy(), self.reply(b"inert")]
            self.assertEqual(upstream.cached_input(source, self.cache).read_bytes(), b"inert")
            self.assertEqual(build.return_value.open.call_count, 3)
            self.assertEqual([call.args[0] for call in sleep.call_args_list], [5, 10])
        source["checksum"] = "sha256:" + hashlib.sha256(b"other").hexdigest()
        with patch.object(upstream.urllib.request, "build_opener") as build, \
                patch.object(upstream.time, "sleep"):
            build.return_value.open.side_effect = [busy() for _ in range(6)]
            with self.assertRaises(urllib.error.HTTPError):
                upstream.cached_input(source, self.cache)
            self.assertEqual(build.return_value.open.call_count, 6)
        with patch.object(upstream.urllib.request, "build_opener") as build, \
                patch.object(upstream.time, "sleep") as sleep:
            build.return_value.open.side_effect = urllib.error.HTTPError(source["url"], 404, "Not Found", {}, io.BytesIO())
            with self.assertRaises(urllib.error.HTTPError):
                upstream.cached_input(source, self.cache)
            self.assertEqual(build.return_value.open.call_count, 1)
            sleep.assert_not_called()
        self.assertEqual(sorted(p.name for p in self.cache.iterdir()), ["sha256-" + hashlib.sha256(b"inert").hexdigest()])

    class Clock:
        """Monotonic time the fetch deadline reads; a patched sleep advances it."""
        seconds = 0.0

        def __call__(self):
            return self.seconds

        def advance(self, amount):
            self.seconds += amount

    def test_retry_schedule_is_bounded_and_only_rate_limits_and_outages_retry(self):
        # Six attempts, no wait above 60 s.
        self.assertEqual(len(upstream.RETRY_DELAYS) + 1, 6)
        self.assertLessEqual(max(upstream.RETRY_DELAYS), 60)
        self.assertEqual(list(upstream.RETRY_DELAYS), sorted(upstream.RETRY_DELAYS))
        url = "https://upstream.example.test/input"
        source = {"url": url, "checksum": "sha256:" + hashlib.sha256(b"inert").hexdigest(), "max_bytes": 10}
        failures = {
            "429": lambda: urllib.error.HTTPError(url, 429, "Too Many Requests", {}, io.BytesIO()),
            "503": lambda: urllib.error.HTTPError(url, 503, "Service Unavailable", {}, io.BytesIO()),
            "timeout": lambda: urllib.error.URLError(TimeoutError("timed out")),
            "refused": lambda: ConnectionRefusedError("refused"),
        }
        for name, failure in failures.items():
            with self.subTest(retried=name), \
                    patch.object(upstream.urllib.request, "build_opener") as build, \
                    patch.object(upstream.time, "sleep") as sleep:
                for path in self.cache.glob("*"):
                    path.unlink()
                build.return_value.open.side_effect = [failure(), failure(), self.reply(b"inert")]
                self.assertEqual(upstream.cached_input(source, self.cache).read_bytes(), b"inert")
                self.assertEqual(build.return_value.open.call_count, 3)
                self.assertEqual([call.args[0] for call in sleep.call_args_list], [5, 10])
        for code in (400, 401, 403, 404, 410):
            with self.subTest(permanent=code), \
                    patch.object(upstream.urllib.request, "build_opener") as build, \
                    patch.object(upstream.time, "sleep") as sleep:
                for path in self.cache.glob("*"):
                    path.unlink()
                build.return_value.open.side_effect = [urllib.error.HTTPError(url, code, "Client Error", {}, io.BytesIO()),
                                                       self.reply(b"inert")]
                with self.assertRaises(urllib.error.HTTPError):
                    upstream.cached_input(source, self.cache)
                self.assertEqual(build.return_value.open.call_count, 1)
                sleep.assert_not_called()
                self.assertEqual(list(self.cache.iterdir()), [])

    def test_redirect_then_outage_gives_up_inside_the_total_deadline(self):
        # The reviewer's model: a 29 s redirect plus a 29 s 504 per attempt ran to
        # 483 s while the old assertion only summed delays and one 30 s opener
        # timeout. The fake clock proves the deadline, not arithmetic on constants.
        url = "https://upstream.example.test/input"
        source = {"url": url, "checksum": "sha256:" + hashlib.sha256(b"inert").hexdigest(), "max_bytes": 10}
        clock = self.Clock()
        requests = []

        def redirect_then_outage(request, timeout=None):
            clock.advance(min(29, timeout))  # One bounded blocking operation per request.
            requests.append(timeout)
            if len(requests) % 2:
                raise urllib.error.HTTPError(url, 302, "Found", {"Location": url + "?again"}, io.BytesIO())
            raise urllib.error.HTTPError(url, 504, "Gateway Time-out", {}, io.BytesIO())

        with patch.object(upstream.urllib.request, "build_opener") as build, \
                patch.object(upstream.time, "monotonic", clock), \
                patch.object(upstream.time, "sleep", side_effect=clock.advance):
            build.return_value.open.side_effect = redirect_then_outage
            with self.assertRaisesRegex(ValueError, r"upstream\.example\.test/input") as raised:
                upstream.cached_input(source, self.cache)
        self.assertLessEqual(clock.seconds, upstream.TOTAL_DEADLINE_SECONDS)
        self.assertIn(f"gave up after {clock.seconds:.0f} s", str(raised.exception))
        self.assertLess(len(requests), (len(upstream.RETRY_DELAYS) + 1) * 2,
                        "the model must stop before it uses every attempt")

    def test_each_request_timeout_is_capped_by_thirty_seconds_and_the_time_left(self):
        url = "https://upstream.example.test/input"
        source = {"url": url, "checksum": "sha256:" + hashlib.sha256(b"inert").hexdigest(), "max_bytes": 10}
        clock = self.Clock()
        seen = []

        def slow_outage(request, timeout=None):
            seen.append((timeout, upstream.TOTAL_DEADLINE_SECONDS - clock.seconds))
            clock.advance(min(40, upstream.TOTAL_DEADLINE_SECONDS - clock.seconds))
            raise urllib.error.HTTPError(url, 504, "Gateway Time-out", {}, io.BytesIO())

        with patch.object(upstream.urllib.request, "build_opener") as build, \
                patch.object(upstream.time, "monotonic", clock), \
                patch.object(upstream.time, "sleep", side_effect=clock.advance):
            build.return_value.open.side_effect = slow_outage
            with self.assertRaisesRegex(ValueError, "360 s deadline"):
                upstream.cached_input(source, self.cache)
        self.assertTrue(seen)
        self.assertEqual(clock.seconds, 360)
        for timeout, left in seen:
            self.assertLessEqual(timeout, 30)
            self.assertLessEqual(timeout, left)
        self.assertLess(seen[-1][0], 30, "a late attempt must use the time left, not the full opener timeout")

    def test_body_read_failures_restart_the_whole_download(self):
        data = b"payload bytes"
        source = {"url": "https://upstream.example.test/input", "checksum": "sha256:" + hashlib.sha256(data).hexdigest(), "max_bytes": 32}
        for failure in (TimeoutError("read timed out"), ConnectionResetError("reset by peer"),
                        upstream.http.client.IncompleteRead(b"pay", 10)):
            with self.subTest(failure=type(failure).__name__):
                for path in self.cache.glob("*"):
                    path.unlink()
                with patch.object(upstream.urllib.request, "build_opener") as build, \
                        patch.object(upstream.time, "sleep") as sleep:
                    build.return_value.open.side_effect = [self.reply(data[:7], failure), self.reply(data)]
                    path = upstream.cached_input(source, self.cache)
                    self.assertEqual(path.read_bytes(), data)
                    self.assertEqual(build.return_value.open.call_count, 2)
                    self.assertEqual([call.args[0] for call in sleep.call_args_list], [5])
                self.assertEqual([p.name for p in self.cache.iterdir()], [path.name])

    def http_reply(self, body, declared):
        """A real http.client.HTTPResponse over an in-memory socket."""
        class Socket:
            def makefile(inner, mode):
                return io.BytesIO(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n" % declared + body)
        reply = upstream.http.client.HTTPResponse(Socket())
        reply.begin()
        return reply

    def test_slow_http_body_obeys_whole_fetch_deadline(self):
        data, clock = b"payload bytes", self.Clock()
        source = {"url": "https://upstream.example.test/input", "max_bytes": 13,
                  "checksum": "sha256:" + hashlib.sha256(data).hexdigest()}
        timeouts = []

        class Body(io.BytesIO):
            def read1(inner, size=-1):
                if inner.tell() == len(inner.getvalue()):
                    return b""
                timeouts.append(upstream.signal.getitimer(upstream.signal.ITIMER_REAL)[0])
                clock.advance(29)  # The reviewer's 13 bytes take 377 simulated seconds.
                return super().read(1)

            def read(inner, size=-1):
                return b"".join(iter(lambda: inner.read1(1), b""))

        class Socket:
            def makefile(inner, mode):
                return Body(b"HTTP/1.1 200 OK\r\nContent-Length: 13\r\n\r\n" + data)

        reply = upstream.http.client.HTTPResponse(Socket())
        reply.begin()
        with patch.object(upstream.urllib.request, "build_opener") as build, \
                patch.object(upstream.time, "monotonic", clock):
            build.return_value.open.return_value = reply
            with self.assertRaisesRegex(ValueError, r"upstream.example.test/input.*377 s.*360 s deadline"):
                upstream.cached_input(source, self.cache)
        self.assertEqual(len(timeouts), 13)
        for index, timeout in enumerate(timeouts):
            self.assertLessEqual(timeout, 360 - index * 29)
        self.assertEqual(list(self.cache.iterdir()), [])
        self.assertTrue(reply.closed)

    def test_body_short_of_content_length_is_retried_and_full_wrong_body_is_not(self):
        data = b"payload bytes"
        source = {"url": "https://upstream.example.test/input", "checksum": "sha256:" + hashlib.sha256(data).hexdigest(), "max_bytes": 32}
        with patch.object(upstream.urllib.request, "build_opener") as build, \
                patch.object(upstream.time, "sleep") as sleep:
            build.return_value.open.side_effect = [self.http_reply(data[:7], len(data)), self.http_reply(data, len(data))]
            self.assertEqual(upstream.cached_input(source, self.cache).read_bytes(), data)
            self.assertEqual(build.return_value.open.call_count, 2)
            self.assertEqual([call.args[0] for call in sleep.call_args_list], [5])
        for path in self.cache.glob("*"):
            path.unlink()
        with patch.object(upstream.urllib.request, "build_opener") as build, \
                patch.object(upstream.time, "sleep") as sleep:
            wrong = b"tampered byte"
            build.return_value.open.side_effect = [self.http_reply(wrong, len(wrong)), self.http_reply(data, len(data))]
            with self.assertRaisesRegex(ValueError, "checksum mismatch"):
                upstream.cached_input(source, self.cache)
            self.assertEqual(build.return_value.open.call_count, 1)
            sleep.assert_not_called()
        self.assertEqual(list(self.cache.iterdir()), [])

    def test_repeated_body_failures_give_up_and_checksum_mismatch_is_not_retried(self):
        data = b"payload bytes"
        source = {"url": "https://upstream.example.test/input", "checksum": "sha256:" + hashlib.sha256(data).hexdigest(), "max_bytes": 32}
        with patch.object(upstream.urllib.request, "build_opener") as build, \
                patch.object(upstream.time, "sleep") as sleep:
            build.return_value.open.side_effect = [self.reply(data[:4], ConnectionResetError("reset")) for _ in range(6)]
            with self.assertRaises(ConnectionResetError):
                upstream.cached_input(source, self.cache)
            self.assertEqual(build.return_value.open.call_count, 6)
            self.assertEqual([call.args[0] for call in sleep.call_args_list], [5, 10, 20, 40, 60])
        self.assertEqual(list(self.cache.iterdir()), [])
        with patch.object(upstream.urllib.request, "build_opener") as build, \
                patch.object(upstream.time, "sleep") as sleep:
            build.return_value.open.side_effect = [self.reply(b"tampered bytes"), self.reply(data)]
            with self.assertRaisesRegex(ValueError, "checksum mismatch"):
                upstream.cached_input(source, self.cache)
            self.assertEqual(build.return_value.open.call_count, 1)
            sleep.assert_not_called()
        self.assertEqual(list(self.cache.iterdir()), [])

    def test_kubo_recipes_accept_official_asset_redirect_and_refuse_unlisted_host(self):
        inventory = json.loads(Path(__file__).with_name("release-upstream-recipes.json").read_text())
        recipes = [recipe for recipe in inventory["recipes"] if recipe["component"] == "kubo"]
        self.assertEqual({recipe["platform"] for recipe in recipes},
                         {"linux-amd64", "linux-arm64", "darwin-arm64"})
        self.assertEqual(len(recipes), 3)
        for recipe in recipes:
            source = upstream.source_spec(recipe["source"])
            for host, accepted in (("release-assets.githubusercontent.com", True),
                                   ("unlisted.example.test", False)):
                with self.subTest(platform=recipe["platform"], host=host):
                    target = "https://" + host + "/fixture/" + source["url"].rsplit("/", 1)[-1]
                    redirect = urllib.error.HTTPError(source["url"], 302, "redirect",
                                                      {"Location": target}, io.BytesIO())
                    reply = io.BytesIO(b"inert archive")
                    reply.status = 200
                    reply.headers = {"Content-Length": str(len(reply.getvalue()))}
                    with reply, patch.object(upstream.urllib.request, "build_opener") as build:
                        build.return_value.open.side_effect = [redirect, reply]
                        if accepted:
                            self.assertIs(upstream.response(source), reply)
                            self.assertEqual(build.return_value.open.call_count, 2)
                            self.assertEqual(build.return_value.open.call_args.args[0].full_url, target)
                        else:
                            with self.assertRaisesRegex(ValueError, "allowlist"):
                                upstream.response(source)
                            self.assertEqual(build.return_value.open.call_count, 1)

    def model_recipe(self):
        recipe = self.recipe(b"GGUFfixture weights")
        recipe["component"] = "model-fixture"
        recipe["entrypoint"] = "weights.gguf"
        recipe["extract_path"] = "fixture/weights.gguf"
        recipe["license"] = {"spdx_id": "Apache-2.0", "files": [
            {"name": "LICENSE", "source": self.source("model-license", b"fixture Apache notice\n")},
            {"name": "LICENSE.base", "source": self.source("base-license", b"fixture base license\n")}]}
        recipe["notices"] = [{"name": "PROVENANCE.md", "source": self.source("model-provenance", b"fixture publisher provenance\n")}]
        recipe["model_content"] = {"format": "gguf", "quantization": "Q4_K_M", "engine": "llama.cpp",
            "consumer_interface": "elastos.provider.model", "consumer_interface_version": "0.1.0",
            "minimum_memory_mb": 512, "license": {"spdx_id": "Apache-2.0", "path": "LICENSE"},
            "provenance": {"base_repository": "fixture/base", "base_revision": "a" * 40,
                "quantized_repository": "fixture/quantized", "quantized_revision": "b" * 40,
                "base_license": {"spdx_id": "Apache-2.0", "path": "LICENSE.base"}, "path": "PROVENANCE.md"}}
        return recipe

    def test_model_closure_carries_license_base_and_exact_provenance(self):
        recipe = self.model_recipe()
        result = self.package(recipe)
        self.assertEqual(result["capsule_manifest"]["model_content"], recipe["model_content"])
        files = {item["path"] for item in result["object_manifest"]["files"]}
        self.assertTrue({"weights.gguf", "LICENSE", "LICENSE.base", "PROVENANCE.md", "capsule.json"}.issubset(files))
        expected_capsule = json.dumps(result["capsule_manifest"], sort_keys=True,
            separators=(",", ":"), ensure_ascii=False).encode()
        with tarfile.open(self.output / result["release_path"]) as archive:
            self.assertEqual(archive.getmember("fixture/weights.gguf").mode, 0o644)
            self.assertEqual(archive.extractfile("fixture/capsule.json").read(), expected_capsule)
            self.assertEqual(json.load(archive.extractfile("fixture/_elastos_object.json")), result["object_manifest"])
            for item in result["object_manifest"]["files"]:
                payload = archive.extractfile("fixture/" + item["path"]).read()
                self.assertEqual(item["size"], len(payload))
                self.assertEqual(item["sha256"], hashlib.sha256(payload).hexdigest())
        capsule_record = next(item for item in result["object_manifest"]["files"] if item["path"] == "capsule.json")
        self.assertEqual(capsule_record["size"], len(expected_capsule))
        self.assertEqual(capsule_record["sha256"], hashlib.sha256(expected_capsule).hexdigest())
        value = hashlib.sha256()
        for item in result["object_manifest"]["files"]:
            for field in (item["path"], item["sha256"], str(item["size"])):
                value.update(field.encode() + b"\0")
        self.assertEqual(result["object_manifest"]["content_digest"], "sha256:" + value.hexdigest())

    def test_model_contract_missing_notice_revision_or_unsupported_quantization_refused(self):
        recipe = self.model_recipe()
        cases = []
        for pointer, value in (("quantization", "Q3_INVALID"), ("minimum_memory_mb", 0)):
            case = copy.deepcopy(recipe)
            case["model_content"][pointer] = value
            cases.append(case)
        case = copy.deepcopy(recipe)
        case["model_content"]["provenance"]["base_revision"] = "main"
        cases.append(case)
        case = copy.deepcopy(recipe)
        case["notices"] = []
        cases.append(case)
        with patch.object(upstream, "cached_input") as fetch:
            for case in cases:
                with self.assertRaises(ValueError):
                    self.package(case)
            fetch.assert_not_called()

    def test_bonsai_q1_contract_keeps_exact_weight_and_notice_closure(self):
        recipe = self.model_recipe()
        recipe["model_content"]["quantization"] = "Q1_0"
        result = self.package(recipe)
        self.assertEqual(result["capsule_manifest"]["model_content"]["quantization"], "Q1_0")
        weights = next(item for item in result["object_manifest"]["files"] if item["path"] == "weights.gguf")
        self.assertEqual(weights["sha256"], hashlib.sha256(b"GGUFfixture weights").hexdigest())

    def test_sha512_cache_and_local_path_independent_provenance(self):
        recipe = self.recipe()
        source = recipe["source"]
        source["checksum"] = "sha512:" + hashlib.sha512(Path(source["path"]).read_bytes()).hexdigest()
        first = self.package(recipe)
        replacement = self.root / "another-public-input-path"
        replacement.write_bytes(Path(source["path"]).read_bytes())
        source["path"] = str(replacement)
        second = upstream.package(recipe, self.cache, self.root / "second")
        self.assertEqual(first, second)

    def test_a_published_package_ships_again_byte_for_byte(self):
        recipe = self.recipe(self.tar([("fixture/binary", "file"), ("fixture/lib/runtime.so", "file")]))
        recipe.update(format="tar.gz", extract_path="fixture", binary_path="binary")
        built = self.package(recipe)
        before = (self.output / built["release_path"]).read_bytes()
        # Today's source and recipe differ from those of the earlier release.
        recipe["max_unpacked_entries"] = upstream.MAX_FILES
        recipe["source"] = self.source("rebuilt", self.tar([("fixture/binary", "file"), ("fixture/other.so", "file")]))
        recipe["published"] = self.source("published", before)
        spec = importlib.util.spec_from_file_location("assets", Path(__file__).with_name("release-upstream-assets.py"))
        assets = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(assets)
        with patch.object(assets, "selected_recipes", return_value=[recipe]), \
             patch.object(assets, "resolved_recipe", side_effect=lambda original, *_: original):
            shipped = assets.prepare("linux-amd64", self.cache, self.root / "shipped")["external"]["fixture"]["platforms"]["linux-amd64"]
        self.assertEqual((self.root / "shipped" / shipped["release_path"]).read_bytes(), before)
        self.assertEqual(shipped, {key: built[key] for key in shipped})
        self.assertIn("executable_checksum", shipped)
        self.assertIn("files_checksum", shipped)
        self.assertEqual(upstream.published_package(recipe, self.cache, self.root / "receipt"), built)
        self.assertNotEqual(upstream.package(recipe, self.cache, self.root / "rebuilt-package")["checksum"], built["checksum"])

        Path(recipe["published"]["path"]).write_bytes(before[:-1] + bytes([before[-1] ^ 1]))
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            upstream.published_package(recipe, self.root / "other-cache", self.root / "changed")
        self.assertEqual(list((self.root / "changed").glob("*")), [])
        for refused in ({"build": {}}, {"model_content": {}},
                        {"published": {**recipe["published"], "checksum": "sha512:" + "0" * 128}}):
            with self.subTest(refused=refused), self.assertRaisesRegex(ValueError, "published bytes"):
                upstream.validate_recipe({**recipe, **refused})

    def test_archive_unpacked_bound_and_missing_entrypoint_refused(self):
        recipe = self.recipe(self.tar([('fixture/binary', 'file'), ('fixture/lib/runtime.so', 'file')]))
        recipe["format"] = "tar.gz"
        recipe["max_unpacked_bytes"] = 7
        with self.assertRaisesRegex(ValueError, "unpacked size bound"):
            self.package(recipe)
        recipe["max_unpacked_bytes"] = 4096
        recipe["entrypoint"] = "missing"
        with self.assertRaisesRegex(ValueError, "entrypoint"):
            self.package(recipe)

    def test_network_bound_is_enforced_without_content_length(self):
        source = {"url": "https://example.test/input", "checksum": "sha256:" + hashlib.sha256(b"payload").hexdigest(), "max_bytes": 2}
        with patch.object(upstream, "response", return_value=io.BytesIO(b"payload")), self.assertRaisesRegex(ValueError, "size bound"):
            upstream.cached_input(source, self.cache)
        self.assertEqual(list(self.cache.iterdir()), [])


class Server(http.server.BaseHTTPRequestHandler):
    """server.files maps host/path to bytes, to a redirect's address, or to 503 for a busy server."""
    def log_message(self, *arguments):
        pass

    def do_GET(self):
        path = self.path.lstrip("/")
        self.server.asked.append(path)
        answer = self.server.files.get(path.split("?")[0], 503)
        if answer == 503:
            self.send_response(503, "Backend.max_conn reached")
        elif isinstance(answer, str):
            self.send_response(302)
            self.send_header("Location", answer)
        else:
            self.send_response(200)
        body = answer if isinstance(answer, bytes) else b""
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class BusyServerTest(Fixture):
    """27 Dec 2026, run 52044356759: raw.githubusercontent.com answered 503 six times for one licence text."""
    SOURCE, LICENCE = "https://code.example.test/software.tar.gz", "https://raw.example.test/software/LICENSE"
    TEXT = b"the software's own licence\n"

    def setUp(self):
        super().setUp()
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Server)
        self.server.files, self.server.asked = {}, []
        thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        build, port = urllib.request.build_opener, self.server.server_port

        class Opener:
            """Real requests to the stand-in; the program sees only its public HTTPS addresses."""
            def __init__(self, *handlers):
                self.real = build(urllib.request.ProxyHandler({}), *handlers)

            def open(self, request, timeout):
                there = request.full_url.replace("https://", f"http://127.0.0.1:{port}/", 1)
                return self.real.open(urllib.request.Request(there, headers=dict(request.header_items())), timeout=timeout)

        self.log = io.StringIO()
        for change in (patch.object(upstream.urllib.request, "build_opener", Opener),
                       patch.object(upstream.time, "sleep"), contextlib.redirect_stderr(self.log)):
            change.__enter__()
            self.addCleanup(change.__exit__, None, None, None)

    def serve(self, url, answer):
        self.server.files[url.removeprefix("https://")] = answer

    def pin(self, url, data):
        return {"url": url, "checksum": "sha256:" + hashlib.sha256(data).hexdigest(), "max_bytes": 4096}

    def network_recipe(self, held=TEXT):
        """A package whose archive holds `held` as its licence and whose recipe pins TEXT elsewhere."""
        data = self.tar([("fixture/binary", "file"), ("fixture/COPYING", "file", held, 0o644)])
        self.serve(self.SOURCE, data)
        recipe = {**self.recipe(), "format": "tar.gz", "extract_path": "fixture", "source": self.pin(self.SOURCE, data)}
        recipe["license"]["files"][0]["source"] = self.pin(self.LICENCE, self.TEXT)
        return recipe

    def asked(self, url):
        return self.server.asked.count(url.removeprefix("https://"))

    def assets(self, *recipes):
        spec = importlib.util.spec_from_file_location("assets", Path(__file__).with_name("release-upstream-assets.py"))
        assets = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(assets)
        for name, value in (("upstream", upstream), ("selected_recipes", lambda platform: list(recipes))):
            change = patch.object(assets, name, value)
            change.start()
            self.addCleanup(change.stop)
        return assets

    def fetch_only(self, assets):
        arguments = ["assets", "--platform", "linux-arm64", "--cache", str(self.cache), "--fetch-only"]
        with patch.object(sys, "argv", arguments), contextlib.redirect_stdout(io.StringIO()):
            assets.main()

    def test_a_licence_in_the_archive_needs_no_second_server(self):
        receipt = self.package(self.network_recipe())
        with tarfile.open(self.output / receipt["release_path"]) as package:
            self.assertEqual(package.extractfile("fixture/LICENSE").read(), self.TEXT)
        self.assertEqual((self.asked(self.SOURCE), self.asked(self.LICENCE)), (1, 0))
        self.assertEqual(len(list(self.cache.iterdir())), 2)

    def test_a_licence_in_a_dependency_needs_no_second_server(self):
        recipe = self.network_recipe(b"another text")
        data = self.tar([("part/LICENSE", "file", self.TEXT, 0o644)])
        self.serve("https://code.example.test/part.tar.gz", data)
        recipe["build"] = {"dependencies": [{"source": self.pin("https://code.example.test/part.tar.gz", data)}]}
        upstream.fetch_inputs(recipe, self.cache)
        self.assertEqual(self.asked(self.LICENCE), 0)
        self.assertEqual(len(list(self.cache.iterdir())), 3)

    def test_a_text_that_no_archive_holds_is_asked_for_and_a_wrong_one_is_refused(self):
        recipe = self.network_recipe(self.TEXT + b"changed")
        with self.assertRaises(urllib.error.HTTPError):
            self.package(recipe)
        self.assertEqual(self.asked(self.LICENCE), 6)
        self.serve(self.LICENCE, self.TEXT + b"changed")
        with self.assertRaisesRegex(ValueError, "checksum mismatch: " + self.LICENCE):
            self.package(recipe)
        self.assertEqual(self.asked(self.LICENCE), 7)
        self.assertEqual(len(list(self.cache.iterdir())), 1)  # the archive alone
        self.assertEqual(list(self.output.iterdir()), [])
        self.serve(self.LICENCE, self.TEXT)
        self.package(recipe)

    def test_a_text_above_its_recorded_size_is_not_taken_from_the_archive(self):
        recipe = self.network_recipe()
        recipe["license"]["files"][0]["source"]["max_bytes"] = len(self.TEXT) - 1
        with self.assertRaisesRegex(ValueError, "size bound"):
            self.package(recipe)

    def test_a_stored_copy_needs_no_server_and_a_wrong_copy_is_refused(self):
        recipe = self.network_recipe(b"another text")
        self.serve(self.LICENCE, self.TEXT)
        assets = self.assets(recipe)
        self.fetch_only(assets)
        self.assertEqual(len(self.server.asked), 2)
        self.server.files.clear()  # from now on every server is busy
        self.fetch_only(assets)
        self.package(recipe)
        self.assertEqual(len(self.server.asked), 2)
        for stored in sorted(self.cache.iterdir()):
            before = stored.read_bytes()
            stored.write_bytes(before[:-1] + bytes([before[-1] ^ 1]))
            with self.assertRaisesRegex(ValueError, "cached upstream input failed .*" + stored.name):
                self.fetch_only(assets)
            stored.write_bytes(before)
        self.assertEqual(len(self.server.asked), 2)

    def test_every_input_is_here_before_the_first_package_is_built(self):
        late = {**self.network_recipe(b"another text"), "component": "late"}
        assets = self.assets(self.recipe(), late)
        with patch.object(assets, "resolved_recipe", side_effect=lambda original, *_: original), \
                patch.object(upstream, "package") as package, self.assertRaises(urllib.error.HTTPError):
            assets.prepare("linux-arm64", self.cache, self.output)
        package.assert_not_called()

    def test_a_failure_names_the_address(self):
        with self.assertRaises(urllib.error.HTTPError):
            upstream.cached_input(self.pin(self.LICENCE, self.TEXT), self.cache)
        lines = self.log.getvalue().splitlines()
        self.assertEqual(len(lines), 6)
        for line in lines:
            self.assertIn(self.LICENCE, line)
            self.assertIn("503: Backend.max_conn reached", line)
        # After a redirect the busy server is another one. The ticket in its address is not shown.
        self.log.truncate(0)
        self.serve(self.SOURCE, "https://store.example.test/file?ticket=hidden")
        source = {**self.pin(self.SOURCE, self.TEXT), "redirect_hosts": ["store.example.test"]}
        with self.assertRaises(urllib.error.HTTPError):
            upstream.cached_input(source, self.cache)
        self.assertIn(f"{self.SOURCE} (redirected to https://store.example.test/file)", self.log.getvalue())
        self.assertNotIn("hidden", self.log.getvalue())
        with self.assertRaisesRegex(ValueError, "outside the recorded allowlist: " + self.SOURCE):
            upstream.cached_input(self.pin(self.SOURCE, self.TEXT), self.cache)


if __name__ == "__main__":
    unittest.main()
