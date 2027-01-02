"""Exercise the gate checks with on-disk fixtures."""

import base64
import hashlib
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from verify_gates import GateError, check_charter, check_docs, gpui_matches, verify_manifest


class GateFixtures(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def test_charter_byte_boundary(self):
        charter = self.write("AGENTS.md", "文" * 6666 + "xx")
        self.assertEqual(check_charter(charter), 20_000)
        charter.write_bytes(charter.read_bytes() + b"x")
        with self.assertRaisesRegex(GateError, "20,001 bytes"):
            check_charter(charter)

    def test_docs_accept_cjk_duplicates_relative_paths_and_external_links(self):
        self.write("README.md", """
[first](docs/guide.md#版本-api_1)
[second](docs/guide.md#版本-api_1-1)
[third](docs/guide.md#%E7%89%88%E6%9C%AC-api_1-2)
[relative][ref]
[ref]: <docs/a file (copy).md#下划线>
[split](
  docs/guide.md#版本-api_1)
[mail](mailto:person@example.com)
[web](https://example.com/missing#missing)
[protocol relative](//example.com/missing)
""")
        self.write("docs/guide.md", """
# 版本: API_1!

## 版本: API_1!

### 版本: API_1!

[readme](../README.md)
""")
        self.write("docs/a file (copy).md", "下划线\n=======\n")
        self.assertEqual(check_docs(self.root), (6, []))

    def test_docs_report_broken_links_and_skip_code(self):
        self.write("README.md", """
[missing](docs/no.md)
[bad anchor](docs/guide.md#absent)
[fenced anchor](docs/guide.md#in-code)
\x60[literal](missing.md)\x60
~~~markdown
[example](missing.md)
~~~
""")
        self.write("docs/guide.md", """
# Outside

~~~markdown
# In Code
~~~
""")
        checked, errors = check_docs(self.root)
        self.assertEqual(checked, 3)
        self.assertEqual(errors, [
            "README.md:2: missing target docs/no.md",
            "README.md:3: missing anchor docs/guide.md#absent",
            "README.md:4: missing anchor docs/guide.md#in-code",
        ])

    def test_gpui_matches_real_tree_prefixes_and_package_boundaries(self):
        clean = (
            "typeditor-core v0.1.0 (C:/repo/gpui)\n"
            "├── non-gpui v1.0.0\n"
            "└── gpuinfo v0.9.0\n"
        )
        self.assertEqual(gpui_matches(clean), [])
        tainted = clean + (
            "    ├── gpui v0.3.0 (*)\n"
            "    |-- gpui-base v1.2.0\n"
            "    \x60-- gpui_platform v0.3.0\n"
        )
        self.assertEqual(gpui_matches(tainted), ["gpui", "gpui-base", "gpui_platform"])

    def test_capture_manifest_hashes_verify_and_reject_each_tamper(self):
        binary = self.write("bin/typeditor", "release binary")
        tinymist = self.write("bin/tinymist", "pinned sidecar")
        png = self.root / "capture" / "dark_main.png"
        png.parent.mkdir()
        png.write_bytes(base64.b64decode(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/"
            "x8AAwMCAO+bqz0AAAAASUVORK5CYII="
        ))
        head = "2954120" + "f" * 33
        manifest = self.write("capture/manifest.json", json.dumps({
            "git_head": head,
            "binary_path": str(binary),
            "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
            "tinymist_path": str(tinymist),
            "tinymist_sha256": hashlib.sha256(tinymist.read_bytes()).hexdigest(),
            "shots": [{
                "theme": "dark", "state": "main", "file": png.name,
                "sha256": hashlib.sha256(png.read_bytes()).hexdigest(),
            }],
        }))

        self.assertEqual(verify_manifest(manifest, head), 1)
        with self.assertRaisesRegex(GateError, "git_head"):
            verify_manifest(manifest, "1" * 40)
        for file, name in [(binary, "binary"), (tinymist, "tinymist"), (png, png.name)]:
            with self.subTest(file=file.name):
                contents = file.read_bytes()
                file.write_bytes(contents + b"tamper")
                with self.assertRaisesRegex(GateError, f"SHA-256 mismatch for {name}"):
                    verify_manifest(manifest, head)
                file.write_bytes(contents)

    def test_capture_manifest_rejects_empty_shots_and_png_path_escape(self):
        image = self.write("image.png", "file")
        digest = hashlib.sha256(image.read_bytes()).hexdigest()
        data = {
            "git_head": "head",
            "binary_path": str(image),
            "binary_sha256": digest,
            "tinymist_path": str(image),
            "tinymist_sha256": digest,
            "shots": [],
        }
        path = self.write("capture/manifest.json", json.dumps(data))
        with self.assertRaisesRegex(GateError, "at least one shot"):
            verify_manifest(path, "head")
        data["shots"] = [{"file": "../image.png", "sha256": digest}]
        path.write_text(json.dumps(data), encoding="utf-8")
        with self.assertRaisesRegex(GateError, "relative PNG"):
            verify_manifest(path, "head")


if __name__ == "__main__":
    unittest.main()
