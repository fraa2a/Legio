import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from release_manifest import verify_original_provenance, write_build_manifest


class ReleaseProvenanceTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.staged = self.root / "staged"
        self.staged.mkdir()
        self.bundle = self.staged / "Legio_1.0.6_amd64.AppImage"
        self.bundle.write_bytes(b"appimage-bytes")
        self.sig = self.staged / "Legio_1.0.6_amd64.AppImage.sig"
        self.sig.write_text("sig-bytes", encoding="utf-8")
        self.manifest = self.root / "build-manifest-legio-linux.json"
        write_build_manifest(
            self.manifest,
            commit="abc123",
            version="1.0.6",
            channel="stable",
            asset_paths=[self.bundle, self.sig],
        )

    def tearDown(self) -> None:
        self.temp.cleanup()

    def test_matching_provenance_succeeds(self) -> None:
        verify_original_provenance(
            [self.manifest],
            expected_commit="abc123",
            expected_version="1.0.6",
            expected_channel="stable",
            staged_dir=self.staged,
        )

    def test_rejects_mismatched_version(self) -> None:
        with self.assertRaisesRegex(ValueError, "version mismatch"):
            verify_original_provenance(
                [self.manifest],
                expected_commit="abc123",
                expected_version="1.0.7",
                expected_channel="stable",
                staged_dir=self.staged,
            )

    def test_rejects_mismatched_channel(self) -> None:
        with self.assertRaisesRegex(ValueError, "channel mismatch"):
            verify_original_provenance(
                [self.manifest],
                expected_commit="abc123",
                expected_version="1.0.6",
                expected_channel="preview",
                staged_dir=self.staged,
            )

    def test_rejects_mismatched_commit(self) -> None:
        with self.assertRaisesRegex(ValueError, "commit mismatch"):
            verify_original_provenance(
                [self.manifest],
                expected_commit="def456",
                expected_version="1.0.6",
                expected_channel="stable",
                staged_dir=self.staged,
            )

    def test_rejects_tampered_asset_digest(self) -> None:
        self.bundle.write_bytes(b"older-installer-bytes")
        with self.assertRaisesRegex(ValueError, "Digest mismatch"):
            verify_original_provenance(
                [self.manifest],
                expected_commit="abc123",
                expected_version="1.0.6",
                expected_channel="stable",
                staged_dir=self.staged,
            )

    def test_staging_with_sbom_manifest_succeeds_and_rejects_extra(self) -> None:
        rust_sbom = self.staged / "legio-rust.cdx.json"
        rust_sbom.write_text('{"bomFormat": "CycloneDX"}', encoding="utf-8")
        npm_sbom = self.staged / "legio-npm.cdx.json"
        npm_sbom.write_text('{"bomFormat": "CycloneDX"}', encoding="utf-8")
        sbom_manifest = self.root / "build-manifest-legio-sbom.json"
        write_build_manifest(
            sbom_manifest,
            commit="abc123",
            version="1.0.6",
            channel="stable",
            asset_paths=[rust_sbom, npm_sbom],
        )

        verify_original_provenance(
            [self.manifest, sbom_manifest],
            expected_commit="abc123",
            expected_version="1.0.6",
            expected_channel="stable",
            staged_dir=self.staged,
        )

        extraneous = self.staged / "unexpected.txt"
        extraneous.write_text("rogue", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "Staged asset mismatch"):
            verify_original_provenance(
                [self.manifest, sbom_manifest],
                expected_commit="abc123",
                expected_version="1.0.6",
                expected_channel="stable",
                staged_dir=self.staged,
            )

    def test_manifest_subcommand_cli_writes_latest_json(self) -> None:
        for name in (
            "Legio_1.0.6_amd64.deb",
            "Legio-1.0.6-1.x86_64.rpm",
            "Legio_1.0.6_x64-setup.exe",
        ):
            (self.staged / name).write_bytes(b"bundle")
            (self.staged / f"{name}.sig").write_text("sig", encoding="utf-8")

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
