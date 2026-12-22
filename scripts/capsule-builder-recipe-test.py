#!/usr/bin/env python3
"""Check the capsule builder pins from source, without a container engine."""

import hashlib
import json
from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[1]
BUILDER = ROOT / "tools/capsule-builder"
DIGEST = r"sha256:[0-9a-f]{64}"


def valid_builder_image(pin):
    status = pin.get("builder_image_status")
    if status == "not-built":
        return "builder_image" in pin and pin["builder_image"] is None
    image = pin.get("builder_image")
    if status != "built" or not isinstance(image, str):
        return False
    registry = r"[a-z0-9]+(?:[.-][a-z0-9]+)*(?::[0-9]+)?"
    component = r"[a-z0-9]+(?:(?:[._]|__|-+)[a-z0-9]+)*"
    return re.fullmatch(rf"{registry}(?:/{component})+@{DIGEST}", image) is not None


class BuilderRecipe(unittest.TestCase):
    def setUp(self):
        dockerfile = BUILDER / "Dockerfile"
        pin = BUILDER / "builder-pin.json"
        self.assertTrue(dockerfile.is_file(), f"Missing {dockerfile}")
        self.assertTrue(pin.is_file(), f"Missing {pin}")
        self.recipe = dockerfile.read_bytes()
        self.pin = json.loads(pin.read_bytes())

    def test_recipe(self):
        # The source gate also runs on Python 3.9, which has no tomllib.
        toolchain = (ROOT / "rust-toolchain.toml").read_text(encoding="utf-8")
        channels = re.findall(r'^channel[ \t]*=[ \t]*"(\d+\.\d+\.\d+)"[ \t]*$', toolchain, re.M)
        self.assertEqual(len(channels), 1, "Expected one pinned Rust channel in rust-toolchain.toml")
        channel = channels[0]
        self.assertEqual(self.pin.get("schema"), "elastos.capsule-builder/v1")
        self.assertEqual(self.pin.get("platform"), "linux/amd64")
        self.assertEqual(self.pin.get("rust_channel"), channel)
        self.assertEqual(self.pin.get("target"), "wasm32-unknown-unknown")
        self.assertEqual(self.pin.get("recipe_sha256"), hashlib.sha256(self.recipe).hexdigest())

        lines = self.recipe.decode("utf-8").splitlines()
        base = self.pin.get("base_image_digest")
        self.assertEqual(lines[:1], [f"FROM --platform=linux/amd64 rust:{channel}-bookworm@{base}"])
        self.assertFalse(any(re.match(r"\s*FROM\s", line, re.I) for line in lines[1:]),
                         "Expected a single builder stage")
        self.assertIn("RUN rustup target add wasm32-unknown-unknown", lines)
        self.assertIn("ENV SOURCE_DATE_EPOCH=0 CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true "
                      "TZ=UTC LC_ALL=C LANG=C", lines)
        self.assertIn("USER builder", lines)
        self.assertIsInstance(base, str)
        self.assertRegex(base, rf"^{DIGEST}\Z",
                         f"Set base_image_digest to the linux/amd64 rust:{channel}-bookworm manifest digest")

    def test_builder_image(self):
        self.assertTrue(valid_builder_image(self.pin),
                        "Expected not-built with null or built with registry/name@sha256:<64 hex digits>")

    def test_builder_is_the_official_base_and_its_library_is_pinned(self):
        # The base image is used as published. Its missing wasm32 library comes from the
        # local Rust install, so its content is pinned here.
        self.assertEqual(self.pin["builder_image"], "docker.io/library/rust@" + self.pin["base_image_digest"])
        self.assertRegex(self.pin["wasm_std_tree_sha256"], r"^[0-9a-f]{64}\Z")

    def test_builder_image_states(self):
        ref = "registry.example.org/elastos/capsule-builder"
        pinned = f"{ref}@sha256:" + "ab" * 32
        for status, image, expected in (
            ("not-built", None, True),
            ("built", pinned, True),
            ("not-built", pinned, False),
            ("not-built", "UNSET", False),
            ("built", None, False),
            ("built", f"{ref}@sha256:UNSET", False),
            ("built", ref, False),
            ("built", f"{ref}:latest", False),
            ("built", pinned[len(ref):], False),
            ("built", pinned.replace(ref, "registry.example.org/.."), False),
            ("built", pinned[:-1], False),
            ("built", pinned + "0", False),
            ("built", pinned[:-1] + "g", False),
            ("unknown", None, False),
            ("unknown", pinned, False),
        ):
            with self.subTest(status=status, image=image):
                pin = {"builder_image_status": status, "builder_image": image}
                self.assertEqual(valid_builder_image(pin), expected)
        self.assertFalse(valid_builder_image({"builder_image_status": "not-built"}))
        self.assertFalse(valid_builder_image({"builder_image": pinned}))


if __name__ == "__main__":
    unittest.main()
