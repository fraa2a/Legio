import json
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


if __name__ == "__main__":
    unittest.main()
