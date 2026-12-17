import json
import tempfile
import unittest
from pathlib import Path

from release_channels import newer_than_aur, newer_than_preview, newer_than_stable


class PromotionTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.preview = Path(temp.name) / "latest-preview.json"
        self.current = Path(temp.name) / "current.SRCINFO"
        self.incoming = Path(temp.name) / "new.SRCINFO"

    def test_recovery_does_not_replace_an_equal_or_newer_channel(self):
        self.preview.write_text(json.dumps({"version": "1.3.0"}), encoding="utf-8")
        self.current.write_text("\tepoch = 1\n\tpkgver = 1.3.0\n", encoding="utf-8")
        for version in ["1.2.0", "1.3.0"]:
            with self.subTest(version=version):
                self.incoming.write_text(f"epoch = 1\npkgver = {version}\n", encoding="utf-8")
                self.assertFalse(newer_than_stable(version, "v1.3.0"))
                self.assertFalse(newer_than_preview(version, self.preview))
                self.assertFalse(newer_than_aur(version, self.current, self.incoming))

    def test_preview_and_aur_advance_independently(self):
        self.preview.write_text(json.dumps({"version": "1.4.0-rc.2"}), encoding="utf-8")
        self.current.write_text("epoch = 1\npkgver = 1.2.0\n", encoding="utf-8")
        self.incoming.write_text("epoch = 1\npkgver = 1.3.0\n", encoding="utf-8")
        self.assertTrue(newer_than_stable("1.3.0", "v1.2.0"))
        self.assertTrue(newer_than_aur("1.3.0", self.current, self.incoming))
        self.assertFalse(newer_than_preview("1.3.0", self.preview))
        self.assertTrue(newer_than_preview("1.4.0", self.preview))
        self.assertTrue(newer_than_preview("1.4.0-rc.10", self.preview))
        self.current.write_text("epoch = 2\npkgver = 1.2.0\n", encoding="utf-8")
        self.assertFalse(newer_than_aur("1.3.0", self.current, self.incoming))

    def test_unreadable_channel_states_fail_closed(self):
        with self.assertRaises(ValueError):
            newer_than_stable("1.3.0", "")
        self.preview.write_text("invalid", encoding="utf-8")
        with self.assertRaises(ValueError):
            newer_than_preview("1.3.0", self.preview)
        self.current.write_text("pkgver = unknown\n", encoding="utf-8")
        self.incoming.write_text("pkgver = 1.3.0\n", encoding="utf-8")
        with self.assertRaises(ValueError):
            newer_than_aur("1.3.0", self.current, self.incoming)
        with self.assertRaises(ValueError):
            newer_than_aur("1.4.0", self.current, self.incoming)
