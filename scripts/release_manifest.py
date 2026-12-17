#!/usr/bin/env python3
"""Build the signed Tauri update manifest from release bundles."""

import argparse
import hashlib
import json
import sys
from pathlib import Path
from urllib.parse import quote


SBOMS = {"legio-rust.cdx.json", "legio-npm.cdx.json"}
BUNDLE_GROUPS = {
    "build-manifest-legio-linux.json": (".deb", ".rpm", ".AppImage"),
    "build-manifest-legio-windows.json": (".exe",),
}
SBOM_GROUP = "build-manifest-legio-sbom.json"


def verify_asset_group(group: str, names: set[str]) -> None:
    if group == SBOM_GROUP:
        if names != SBOMS:
            raise ValueError(f"Expected both CycloneDX SBOMs in {group}")
        return
    required = set()
    for suffix in BUNDLE_GROUPS[group]:
        matches = [name for name in names if name.endswith(suffix)]
        if len(matches) != 1:
            raise ValueError(f"Expected one {suffix} bundle in {group}")
        required.update((matches[0], matches[0] + ".sig"))
    if required != names:
        raise ValueError(f"Expected only signed bundles in {group}")


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def write_build_manifest(
    output_path: Path,
    commit: str,
    version: str,
    channel: str,
    asset_paths: list[Path],
) -> dict:
    digests = {}
    for path in sorted(asset_paths, key=lambda item: item.name):
        name = path.name.replace(" ", ".")
        if name in digests:
            raise ValueError(f"Duplicate asset name in build manifest: {name}")
        digests[name] = sha256_file(path)
    payload = {
        "commit": commit,
        "version": version,
        "channel": channel,
        "digests": digests,
    }
    output_path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    return payload


def verify_original_provenance(
    manifest_paths: list[Path],
    expected_commit: str,
    expected_version: str,
    expected_channel: str,
    staged_dir: Path,
) -> None:
    groups = {path.name for path in manifest_paths}
    if groups != set(BUNDLE_GROUPS) | {SBOM_GROUP} or len(groups) != len(manifest_paths):
        raise ValueError("Expected one provenance manifest each for Linux, Windows and SBOMs")
    expected_digests: dict[str, str] = {}
    for manifest_path in sorted(manifest_paths):
        data = json.loads(manifest_path.read_text(encoding="utf-8"))
        if data.get("commit") != expected_commit:
            raise ValueError(
                f"Provenance commit mismatch in {manifest_path.name}: "
                f"expected {expected_commit}, got {data.get('commit')}"
            )
        if data.get("version") != expected_version:
            raise ValueError(
                f"Provenance version mismatch in {manifest_path.name}: "
                f"expected {expected_version}, got {data.get('version')}"
            )
        if data.get("channel") != expected_channel:
            raise ValueError(
                f"Provenance channel mismatch in {manifest_path.name}: "
                f"expected {expected_channel}, got {data.get('channel')}"
            )
        digests = data.get("digests")
        if not isinstance(digests, dict) or not digests:
            raise ValueError(f"Provenance manifest {manifest_path.name} has no asset digests")
        verify_asset_group(manifest_path.name, set(digests))
        for name, expected_hash in digests.items():
            if name in expected_digests:
                raise ValueError(f"Duplicate asset {name} across build manifests")
            expected_digests[name] = expected_hash

    staged_files = {path.name: path for path in staged_dir.iterdir() if path.is_file()}
    if set(staged_files) != set(expected_digests):
        missing = sorted(set(expected_digests) - set(staged_files))
        extra = sorted(set(staged_files) - set(expected_digests))
        raise ValueError(f"Staged asset mismatch (missing={missing}, extra={extra})")
    for name, expected_hash in expected_digests.items():
        actual_hash = sha256_file(staged_files[name])
        if actual_hash != expected_hash:
            raise ValueError(
                f"Digest mismatch for {name}: expected {expected_hash}, got {actual_hash}"
            )


def release_manifest(assets: Path, version: str, repository: str, notes: str = "") -> dict:
    if not all((assets / name).is_file() for name in SBOMS):
        raise ValueError("Missing release SBOMs")
    platforms = {}
    bundles = {
        "linux-x86_64-deb": ".deb",
        "linux-x86_64-rpm": ".rpm",
        "linux-x86_64-appimage": ".AppImage",
        "windows-x86_64-nsis": ".exe",
    }
    for target, suffix in bundles.items():
        matches = sorted(path for path in assets.iterdir() if path.name.endswith(suffix))
        if len(matches) != 1:
            raise ValueError(f"Expected one {suffix} bundle, found {len(matches)}")
        bundle = matches[0]
        signature = bundle.with_name(bundle.name + ".sig")
        if not signature.is_file():
            raise ValueError(f"Missing signature: {signature.name}")
        platforms[target] = {
            "url": f"https://github.com/{repository}/releases/download/v{quote(version)}/{quote(bundle.name)}",
            "signature": signature.read_text(encoding="utf-8").strip(),
        }
    manifest = {"version": version, "platforms": platforms}
    if notes.strip():
        manifest["notes"] = notes.strip()
    return manifest


def write_release_manifest(
    assets: Path,
    version: str,
    repository: str,
    notes_file: Path | None,
) -> None:
    notes = notes_file.read_text(encoding="utf-8") if notes_file else ""
    (assets / "latest.json").write_text(
        json.dumps(release_manifest(assets, version, repository, notes), indent=2) + "\n",
        encoding="utf-8",
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    subparsers = parser.add_subparsers(dest="command", required=True)

    manifest_parser = subparsers.add_parser("manifest")
    manifest_parser.add_argument("assets", type=Path)
    manifest_parser.add_argument("version")
    manifest_parser.add_argument("repository")
    manifest_parser.add_argument("notes_file", type=Path, nargs="?")

    build_parser = subparsers.add_parser("build-manifest")
    build_parser.add_argument("output", type=Path)
    build_parser.add_argument("--commit", required=True)
    build_parser.add_argument("--version", required=True)
    build_parser.add_argument("--channel", required=True)
    build_parser.add_argument("assets", type=Path, nargs="+")

    verify_parser = subparsers.add_parser("verify-provenance")
    verify_parser.add_argument("--commit", required=True)
    verify_parser.add_argument("--version", required=True)
    verify_parser.add_argument("--channel", required=True)
    verify_parser.add_argument("--staged-dir", type=Path, required=True)
    verify_parser.add_argument("manifests", type=Path, nargs="*")

    if len(sys.argv) > 1 and sys.argv[1] in {"manifest", "build-manifest", "verify-provenance", "-h", "--help"}:
        args = parser.parse_args()
        if args.command == "build-manifest":
            write_build_manifest(args.output, args.commit, args.version, args.channel, args.assets)
        elif args.command == "verify-provenance":
            verify_original_provenance(
                args.manifests, args.commit, args.version, args.channel, args.staged_dir
            )
        elif args.command == "manifest":
            write_release_manifest(args.assets, args.version, args.repository, args.notes_file)
    else:
        legacy = argparse.ArgumentParser()
        legacy.add_argument("assets", type=Path)
        legacy.add_argument("version")
        legacy.add_argument("repository")
        legacy.add_argument("notes_file", type=Path, nargs="?")
        legacy_args = legacy.parse_args()
        write_release_manifest(
            legacy_args.assets,
            legacy_args.version,
            legacy_args.repository,
            legacy_args.notes_file,
        )
