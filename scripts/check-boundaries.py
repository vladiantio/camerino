#!/usr/bin/env python3
"""Verify Camerino workspace crate boundaries.

Uses only the Python standard library (Python 3.11+ for tomllib).
Rules are documented in docs/ARCHITECTURE.md.
"""

from __future__ import annotations

import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

PURE_CRATES = {"camerino-model", "camerino-contracts"}
PURE_INTERNAL_DEPS = {
    "camerino-model": set(),
    "camerino-contracts": {"camerino-model"},
}
PURE_ALLOWED_EXTERNAL = {"serde", "serde_json", "toml", "log"}
HOST_FORBIDDEN_EXTERNAL = {"gtk4", "libadwaita", "gio", "glib", "gdk4"}
SERVICE_CRATES = {
    "camerino-render",
    "camerino-capture",
    "camerino-audio",
    "camerino-output",
    "camerino-web",
    "camerino-vision",
}
INTERNAL_DEPS = {
    "camerino-model": set(),
    "camerino-contracts": {"camerino-model"},
    "camerino-render": {"camerino-model", "camerino-contracts"},
    "camerino-capture": {"camerino-model", "camerino-contracts"},
    "camerino-audio": {"camerino-model", "camerino-contracts"},
    "camerino-output": {"camerino-model", "camerino-contracts"},
    "camerino-web": {"camerino-model", "camerino-contracts"},
    "camerino-vision": set(),
    "camerino-engine": SERVICE_CRATES | {"camerino-model", "camerino-contracts", "camerino-testkit"},
    "camerino-host": {
        "camerino-model",
        "camerino-contracts",
        "camerino-engine",
        "camerino-audio",
        "camerino-capture",
        "camerino-output",
    },
    "camerino-testkit": {"camerino-model", "camerino-contracts"},
    "camerino-gui": {
        "camerino-model",
        "camerino-contracts",
        "camerino-host",
        "camerino-engine",
        "camerino-render",
        "camerino-capture",
    },
    "camerino-log": set(),
}
BUILD_SCRIPT_ALLOWED = SERVICE_CRATES
UNSAFE_FORBIDDEN = PURE_CRATES
FEATURE_WIRING_PREFIX = Path("crates/camerino-app/src/wiring")

UNSAFE_RE = re.compile(r"\bunsafe\b")
FEATURE_CFG_RE = re.compile(r"cfg!\s*\(\s*feature\b|cfg\s*\([^)]*\bfeature\s*=")


def load_manifest(path: Path) -> dict:
    with path.open("rb") as fh:
        return tomllib.load(fh)


def dependency_names(manifest: dict) -> set[str]:
    names: set[str] = set()
    for section in ("dependencies", "dev-dependencies", "build-dependencies"):
        for name in manifest.get(section, {}):
            names.add(name)
    for target in manifest.get("target", {}).values():
        for section in ("dependencies", "dev-dependencies", "build-dependencies"):
            for name in target.get(section, {}):
                names.add(name)
    return names


def workspace_members(root_manifest: dict) -> list[Path]:
    members: list[Path] = []
    for pattern in root_manifest.get("workspace", {}).get("members", []):
        matches = sorted(ROOT.glob(pattern))
        if not matches:
            raise SystemExit(f"workspace member pattern matched nothing: {pattern}")
        members.extend(matches)
    return members


def strip_rust_comments(source: str) -> str:
    lines = []
    for line in source.splitlines():
        idx = line.find("//")
        lines.append(line if idx == -1 else line[:idx])
    return "\n".join(lines)


def check() -> list[str]:
    errors: list[str] = []
    root_manifest = load_manifest(ROOT / "Cargo.toml")
    members = workspace_members(root_manifest)

    manifests: dict[str, tuple[Path, dict]] = {}
    for member_dir in members:
        manifest_path = member_dir / "Cargo.toml"
        manifest = load_manifest(manifest_path)
        package = manifest.get("package")
        if not package or "name" not in package:
            errors.append(f"{manifest_path}: workspace member has no [package].name")
            continue
        name = package["name"]
        if name in manifests:
            errors.append(f"duplicate workspace package name: {name}")
        manifests[name] = (member_dir, manifest)

    known = set(manifests)

    for name, (member_dir, manifest) in manifests.items():
        deps = dependency_names(manifest)
        internal = {d for d in deps if d in known}
        external = deps - internal

        # No crate may depend on the composition root.
        if name != "camerino-app" and "camerino-app" in deps:
            errors.append(f"{name}: crates must not depend on camerino-app")

        # Only the composition root installs the logging implementation.
        if name != "camerino-app" and "camerino-log" in deps:
            errors.append(f"{name}: only camerino-app may depend on camerino-log")

        # Internal dependency allowlist.
        if name in INTERNAL_DEPS:
            forbidden_internal = internal - INTERNAL_DEPS[name]
            if forbidden_internal:
                errors.append(
                    f"{name}: forbidden internal dependencies: {', '.join(sorted(forbidden_internal))}"
                )

        if name == "camerino-host":
            disallowed = deps & HOST_FORBIDDEN_EXTERNAL
            if disallowed:
                errors.append(
                    f"{name}: GTK/GLib dependencies must stay in camerino-gui: {', '.join(sorted(disallowed))}"
                )

        # Pure crates: only allowlisted internal deps, allowlisted external deps,
        # no unsafe and no build.rs.
        if name in PURE_CRATES:
            forbidden_pure_internal = internal - PURE_INTERNAL_DEPS[name]
            if forbidden_pure_internal:
                errors.append(
                    f"{name}: pure crate must not depend on workspace crates: {', '.join(sorted(forbidden_pure_internal))}"
                )
            disallowed = external - PURE_ALLOWED_EXTERNAL
            if disallowed:
                errors.append(
                    f"{name}: external dependencies not allowed in pure crate: {', '.join(sorted(disallowed))}"
                )
            if (member_dir / "build.rs").exists():
                errors.append(f"{name}: pure crate must not have a build.rs")
            src_dir = member_dir / "src"
            if src_dir.exists():
                for rs in src_dir.rglob("*.rs"):
                    text = strip_rust_comments(rs.read_text(encoding="utf-8", errors="replace"))
                    if UNSAFE_RE.search(text):
                        errors.append(f"{name}: `unsafe` is forbidden in {rs.relative_to(ROOT)}")

        # Build scripts only in allowed crates.
        has_build = (member_dir / "build.rs").exists()
        if has_build and name not in BUILD_SCRIPT_ALLOWED:
            errors.append(f"{name}: build.rs is not allowed in this crate")

        # Optional features are not used; feature cfg stays confined to app wiring.
        features = manifest.get("features", {})
        if features:
            errors.append(
                f"{name}: Cargo features are not used ({', '.join(sorted(features))}); keep crates always compiled"
            )
        src_dir = member_dir / "src"
        if src_dir.exists():
            for rs in src_dir.rglob("*.rs"):
                for lineno, line in enumerate(
                    rs.read_text(encoding="utf-8", errors="replace").splitlines(), 1
                ):
                    code = line.split("//", 1)[0]
                    if not FEATURE_CFG_RE.search(code):
                        continue
                    rel = rs.relative_to(ROOT)
                    inside_wiring = rel.parts[:4] == FEATURE_WIRING_PREFIX.parts or rel == Path(
                        "crates/camerino-app/src/wiring.rs"
                    )
                    if not inside_wiring:
                        errors.append(
                            f"feature cfg outside app wiring at {rel}:{lineno}"
                        )

    if not errors:
        print(f"boundaries OK: {len(manifests)} crate(s): {', '.join(sorted(manifests))}")
    return errors


def main() -> int:
    errors = check()
    if errors:
        for error in errors:
            print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
