"""Monotonic release promotion. Never infer an empty channel from a read failure."""

import argparse
import json
import re
from pathlib import Path

from ci_plan import compare_versions, parse_version


def newer_than_stable(version: str, tag: str) -> bool:
    if not tag.startswith("v") or parse_version(tag[1:])[1] is not None:
        raise ValueError("Invalid stable release tag")
    return compare_versions(version, tag[1:]) > 0


def newer_than_preview(version: str, manifest: Path) -> bool:
    current = json.loads(manifest.read_text(encoding="utf-8"))
    return compare_versions(version, current["version"]) > 0


def aur_version(srcinfo: Path) -> tuple[int, str]:
    text = srcinfo.read_text(encoding="utf-8")
    versions = re.findall(r"^\s*pkgver\s*=\s*(\S+)\s*$", text, re.MULTILINE)
    epochs = re.findall(r"^\s*epoch\s*=\s*(\S+)\s*$", text, re.MULTILINE)
    if len(versions) != 1 or len(epochs) > 1:
        raise ValueError("Invalid AUR metadata")
    return int(epochs[0]) if epochs else 0, versions[0]


def newer_than_aur(version: str, current: Path, incoming: Path) -> bool:
    epoch, previous = aur_version(current)
    next_epoch, candidate = aur_version(incoming)
    if version != candidate or parse_version(version)[1] is not None:
        raise ValueError("AUR package must match the stable release")
    return next_epoch >= epoch and compare_versions(version, previous) > 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("version")
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument("--stable-tag")
    target.add_argument("--preview", type=Path)
    target.add_argument("--aur", nargs=2, type=Path, metavar=("CURRENT", "INCOMING"))
    args = parser.parse_args()
    if args.stable_tag is not None:
        promote = newer_than_stable(args.version, args.stable_tag)
    elif args.preview is not None:
        promote = newer_than_preview(args.version, args.preview)
    else:
        promote = newer_than_aur(args.version, *args.aur)
    print("promote" if promote else "skip")
