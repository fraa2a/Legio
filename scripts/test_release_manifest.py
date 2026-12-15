import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from release_manifest import release_manifest, verify_original_provenance, write_build_manifest


class ReleaseProvenanceTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.staged = self.root / "staged"
        self.staged.mkdir()
        self.manifests = []
        self.bundle = self.staged / "Legio_1.0.6_amd64.AppImage"
        for group, names in {
            "linux": [self.bundle.name, "Legio_1.0.6_amd64.deb", "Legio-1.0.6-1.x86_64.rpm"],
            "windows": ["Legio_1.0.6_x64-setup.exe"],
            "sbom": ["legio-rust.cdx.json", "legio-npm.cdx.json"],
        }.items():
            files = []
            for name in names:
                asset = self.staged / name
                files.append(asset)
                if group == "sbom":
                    asset.write_text('{"bomFormat": "CycloneDX"}', encoding="utf-8")
                else:
                    asset.write_bytes(b"bundle")
                    sig = self.staged / f"{name}.sig"
                    sig.write_text("sig", encoding="utf-8")
                    files.append(sig)
            manifest = self.root / f"build-manifest-legio-{group}.json"
            write_build_manifest(manifest, "abc123", "1.0.6", "stable", files)
            self.manifests.append(manifest)

    def tearDown(self) -> None:
        self.temp.cleanup()

    def test_matching_provenance_succeeds(self) -> None:
        verify_original_provenance(
            self.manifests,
            expected_commit="abc123",
            expected_version="1.0.6",
            expected_channel="stable",
            staged_dir=self.staged,
        )

    def test_rejects_mismatched_version(self) -> None:
        with self.assertRaisesRegex(ValueError, "version mismatch"):
            verify_original_provenance(
                self.manifests,
                expected_commit="abc123",
                expected_version="1.0.7",
                expected_channel="stable",
                staged_dir=self.staged,
            )

    def test_rejects_mismatched_channel(self) -> None:
        with self.assertRaisesRegex(ValueError, "channel mismatch"):
            verify_original_provenance(
                self.manifests,
                expected_commit="abc123",
                expected_version="1.0.6",
                expected_channel="preview",
                staged_dir=self.staged,
            )

    def test_rejects_mismatched_commit(self) -> None:
        with self.assertRaisesRegex(ValueError, "commit mismatch"):
            verify_original_provenance(
                self.manifests,
                expected_commit="def456",
                expected_version="1.0.6",
                expected_channel="stable",
                staged_dir=self.staged,
            )

    def test_rejects_tampered_asset_digest(self) -> None:
        self.bundle.write_bytes(b"older-installer-bytes")
        with self.assertRaisesRegex(ValueError, "Digest mismatch"):
            verify_original_provenance(
                self.manifests,
                expected_commit="abc123",
                expected_version="1.0.6",
                expected_channel="stable",
                staged_dir=self.staged,
            )

    def test_missing_group_is_not_a_complete_release(self) -> None:
        for missing in self.manifests:
            with self.subTest(missing=missing.name), tempfile.TemporaryDirectory() as tmp:
                staged = Path(tmp)
                remaining = [path for path in self.manifests if path != missing]
                for manifest in remaining:
                    for name in json.loads(manifest.read_text(encoding="utf-8"))["digests"]:
                        (staged / name).write_bytes((self.staged / name).read_bytes())
                with self.assertRaisesRegex(ValueError, "one provenance manifest"):
                    verify_original_provenance(remaining, "abc123", "1.0.6", "stable", staged)

    def test_missing_inventory_even_when_digests_match(self) -> None:
        (self.staged / "legio-npm.cdx.json").unlink()
        write_build_manifest(self.manifests[-1], "abc123", "1.0.6", "stable",
                             [self.staged / "legio-rust.cdx.json"])
        with self.assertRaisesRegex(ValueError, "both CycloneDX SBOMs"):
            verify_original_provenance(self.manifests, "abc123", "1.0.6", "stable", self.staged)
        with self.assertRaisesRegex(ValueError, "Missing release SBOMs"):
            release_manifest(self.staged, "1.0.6", "fraa2a/Legio")

    def test_staging_rejects_extra_files(self) -> None:
        extraneous = self.staged / "unexpected.txt"
        extraneous.write_text("rogue", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "Staged asset mismatch"):
            verify_original_provenance(
                self.manifests,
                expected_commit="abc123",
                expected_version="1.0.6",
                expected_channel="stable",
                staged_dir=self.staged,
            )

    def test_manifest_subcommand_cli_writes_latest_json(self) -> None:
        notes = self.root / "release-notes.md"
        notes.write_text("Release notes body\n", encoding="utf-8")
        script = Path(__file__).resolve().parent / "release_manifest.py"

        result = subprocess.run(
            [
                sys.executable,
                str(script),
                "manifest",
                str(self.staged),
                "1.0.6",
                "fraa2a/Legio",
                str(notes),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, msg=result.stderr)
        latest = json.loads((self.staged / "latest.json").read_text(encoding="utf-8"))
        self.assertEqual(latest["version"], "1.0.6")
        self.assertEqual(latest["notes"], "Release notes body")
        self.assertIn("linux-x86_64-appimage", latest["platforms"])
        self.assertIn("windows-x86_64-nsis", latest["platforms"])


if __name__ == "__main__":
    unittest.main()
