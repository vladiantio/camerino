#!/usr/bin/env python3
"""Generates THIRD_PARTY_LICENSES.md from Cargo.lock, web/ and local sources.

The dependency tables are built from `cargo metadata --locked` (every external
package resolved in Cargo.lock) and from the packages installed in
`web/node_modules` for the embedded web control panel, with copyright notices
extracted from the license files of the crate and package sources. Embedded
assets and system libraries/tools are listed separately; canonical license
texts live in `tools/licenses/`.
"""
from __future__ import annotations

import hashlib
import json
import re
import subprocess
import textwrap
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "THIRD_PARTY_LICENSES.md"
LICENSES_DIR = Path(__file__).resolve().parent / "licenses"

# (id, title, file in tools/licenses/, intro before the full text)
APPENDICES = [
    ("MIT", "MIT License", "MIT.txt", ""),
    ("Apache-2.0", "Apache License 2.0", "Apache-2.0.txt", ""),
    (
        "LLVM-exception",
        "Apache License 2.0 with LLVM Exceptions",
        "LLVM-exception.txt",
        "The Apache License 2.0 applies, with the following exception:\n\n",
    ),
    ("BSD-3-Clause", "BSD 3-Clause License", "BSD-3-Clause.txt", ""),
    ("ISC", "ISC License", "ISC.txt", ""),
    ("Unlicense", "The Unlicense", "Unlicense.txt", ""),
    ("0BSD", "Zero-Clause BSD", "0BSD.txt", ""),
    ("Zlib", "zlib License", "Zlib.txt", ""),
    ("Unicode-3.0", "Unicode License v3", "Unicode-3.0.txt", ""),
    (
        "LGPL-2.1-or-later",
        "GNU Lesser General Public License 2.1 or later",
        "LGPL-2.1-or-later.txt",
        "",
    ),
    ("IJG", "Independent JPEG Group License", "IJG.txt", ""),
]

# License identifiers referenced by embedded assets and system components.
REQUIRED_LICENSE_IDS = {"Apache-2.0"}

LOSETA_VERSION = "0.25.1"
LOSETA_SOURCE = "https://github.com/vladiantio/loseta"
LOSETA_COPYRIGHT = "Copyright (c) 2026 loseta contributors"

LICENSE_FILE_RE = re.compile(
    r"(?i)^(?:licen[cs]e|copying|notice|unlicense)(?:$|[.\-_])"
)

MODEL_PATH = "crates/camerino-vision/assets/selfie_segmentation_landscape.onnx"
MODEL_SOURCE = (
    "https://huggingface.co/onnx-community/mediapipe_selfie_segmentation_landscape"
)
MODNET_SOURCE = (
    "https://huggingface.co/Xenova/modnet/resolve/"
    "fa2fa546052fba4c08921230a26cc69a333fca12/onnx/model.onnx"
)
MODNET_SHA256 = "07c308cf0fc7e6e8b2065a12ed7fc07e1de8febb7dc7839d7b7f15dd66584df9"

# (component, how used, project, license)
SYSTEM_COMPONENTS = [
    (
        "GTK4",
        "Linked (`camerino-gui` UI)",
        "[GTK](https://gitlab.gnome.org/GNOME/gtk)",
        "LGPL-2.1-or-later",
    ),
    (
        "libadwaita",
        "Linked (`camerino-gui` widgets and dialogs)",
        "[libadwaita](https://gitlab.gnome.org/GNOME/libadwaita)",
        "LGPL-2.1-or-later",
    ),
    (
        "GLib, GIO and glib-networking (GIO TLS)",
        "Linked (`gio`/`glib` crates; RTMPS TLS)",
        "[GLib](https://gitlab.gnome.org/GNOME/glib)",
        "LGPL-2.1-or-later",
    ),
    (
        "PipeWire and libspa",
        "Linked (ScreenCast and camera/audio capture)",
        "[PipeWire](https://gitlab.freedesktop.org/pipewire/pipewire)",
        "MIT",
    ),
    (
        "PulseAudio (`libpulse`, `libpulse-simple`)",
        "Linked (audio device shim)",
        "[PulseAudio](https://gitlab.freedesktop.org/pulseaudio/pulseaudio)",
        "LGPL-2.1-or-later",
    ),
    (
        "EGL, OpenGL ES and GBM",
        "Linked (composition and DMA-BUF import)",
        "[Mesa](https://gitlab.freedesktop.org/mesa/mesa)",
        "MIT",
    ),
    (
        "Cairo",
        "Linked (text rendering in the compositor)",
        "[Cairo](https://gitlab.freedesktop.org/cairo/cairo)",
        "LGPL-2.1-or-later OR MPL-1.1",
    ),
    (
        "Pango and PangoCairo",
        "Linked (text layout in the compositor)",
        "[Pango](https://gitlab.gnome.org/GNOME/pango)",
        "LGPL-2.1-or-later",
    ),
    (
        "GdkPixbuf",
        "Linked (image loading in the compositor)",
        "[GdkPixbuf](https://gitlab.gnome.org/GNOME/gdk-pixbuf)",
        "LGPL-2.1-or-later",
    ),
    (
        "librnnoise",
        "Linked (noise suppression filter)",
        "[RNNoise](https://gitlab.xiph.org/xiph/rnnoise)",
        "BSD-3-Clause",
    ),
    (
        "x264",
        "Linked (H.264 software encoder)",
        "[x264](https://code.videolan.org/videolan/x264)",
        "GPL-2.0-or-later",
    ),
    (
        "Fraunhofer FDK AAC (`libfdk-aac`)",
        "Linked (AAC audio encoder)",
        "[fdk-aac](https://github.com/mstorsjo/fdk-aac)",
        "FDK-AAC License",
    ),
    (
        "CUDA and NVENC (`libcuda`, `libnvidia-encode`)",
        "Linked (hardware H.264/HEVC encoding)",
        "[CUDA](https://developer.nvidia.com/cuda-toolkit), "
        "[Video Codec SDK](https://developer.nvidia.com/video-codec-sdk)",
        "NVIDIA proprietary license",
    ),
    (
        "WPE WebKit and WPE Platform (`wpe-webkit-2.0`, `wpe-platform-2.0`)",
        "Linked (Browser source)",
        "[WPE WebKit](https://wpewebkit.org/)",
        "LGPL-2.1-or-later",
    ),
    (
        "ONNX Runtime (`libonnxruntime.so`)",
        "Loaded with `dlopen` (Background Removal inference)",
        "[ONNX Runtime](https://github.com/microsoft/onnxruntime)",
        "MIT",
    ),
    (
        "NVIDIA Management Library (NVML, `libnvidia-ml.so.1`)",
        "Loaded with `dlopen` (VRAM and utilization metrics)",
        "[NVML](https://developer.nvidia.com/nvidia-management-library-nvml)",
        "NVIDIA proprietary license",
    ),
    (
        "`ffmpeg`, `ffprobe`",
        "Spawned (media/stinger decoding and probes)",
        "[FFmpeg](https://ffmpeg.org/)",
        "LGPL-2.1-or-later OR GPL-2.0-or-later (build dependent)",
    ),
    (
        "`curl`",
        "Spawned (optional MODNet model download)",
        "[curl](https://curl.se/)",
        "curl license",
    ),
    (
        "`pactl`",
        "Spawned (audio device enumeration)",
        "[PulseAudio](https://gitlab.freedesktop.org/pulseaudio/pulseaudio)",
        "LGPL-2.1-or-later",
    ),
    (
        "`notify-send`",
        "Spawned (desktop notifications)",
        "[libnotify](https://gitlab.gnome.org/GNOME/libnotify)",
        "LGPL-2.1-or-later",
    ),
]


def cargo_packages() -> list[dict]:
    output = subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--locked"],
        cwd=ROOT,
        text=True,
    )
    metadata = json.loads(output)
    return [p for p in metadata["packages"] if p.get("source") is not None]


def npm_packages() -> list[dict]:
    root = ROOT / "web" / "node_modules"
    if not root.is_dir():
        raise SystemExit(
            "web/node_modules is missing; run `pnpm install` in web/ first"
        )
    found: dict[tuple[str, str], dict] = {}

    def add_package_dir(package_dir: Path) -> None:
        manifest = package_dir / "package.json"
        if not manifest.is_file():
            return
        try:
            data = json.loads(manifest.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            return
        name = data.get("name")
        version = data.get("version")
        if not name or not version or (name, version) in found:
            return
        license_expr = data.get("license")
        if isinstance(license_expr, dict):
            license_expr = license_expr.get("type")
        if not license_expr:
            licenses = data.get("licenses")
            if isinstance(licenses, list):
                parts = []
                for entry in licenses:
                    if isinstance(entry, dict) and entry.get("type"):
                        parts.append(entry["type"])
                license_expr = " OR ".join(parts) if parts else None
            elif isinstance(licenses, dict):
                license_expr = licenses.get("type")
        found[(name, version)] = {
            "name": name,
            "version": version,
            "license": str(license_expr) if license_expr else "Unknown",
            "url": npm_url(data, name),
            "notices": license_copyright(package_dir),
        }

    bases = [root]
    pnpm_store = root / ".pnpm"
    if pnpm_store.is_dir():
        bases.extend(sorted(pnpm_store.glob("*/node_modules")))
    for base in bases:
        if not base.is_dir():
            continue
        for entry in sorted(base.iterdir()):
            if entry.name.startswith("@"):
                if not entry.is_dir():
                    continue
                for scoped in sorted(entry.iterdir()):
                    if scoped.is_dir():
                        add_package_dir(scoped)
            elif not entry.name.startswith(".") and entry.is_dir():
                add_package_dir(entry)
    return sorted(found.values(), key=lambda p: (p["name"].lower(), p["version"]))


def npm_url(data: dict, name: str) -> str:
    repository = data.get("repository")
    if isinstance(repository, dict):
        repository = repository.get("url")
    if isinstance(repository, str) and repository:
        url = repository.removeprefix("git+").removesuffix(".git")
        if url.startswith("github:"):
            url = "https://github.com/" + url.removeprefix("github:")
        elif url.startswith("git@github.com:"):
            url = "https://github.com/" + url.removeprefix("git@github.com:")
        elif url.startswith("ssh://git@github.com/"):
            url = "https://github.com/" + url.removeprefix("ssh://git@github.com/")
        elif url.startswith("git://"):
            url = "https://" + url.removeprefix("git://")
        elif re.fullmatch(r"[^/\s]+/[^/\s]+", url):
            url = "https://github.com/" + url
        if url.startswith("http://") or url.startswith("https://"):
            return url
    homepage = data.get("homepage")
    if isinstance(homepage, str) and homepage.startswith("http"):
        return homepage.split("#", 1)[0]
    return f"https://www.npmjs.com/package/{name}"


def normalize_notice(text: str) -> str:
    text = text.lower().replace("(c)", "").replace("©", "")
    return re.sub(r"[^a-z0-9]+", "", text)


def license_copyright(directory: Path) -> list[str]:
    try:
        entries = sorted(directory.iterdir())
    except OSError:
        return []
    found: dict[str, str] = {}
    for path in entries:
        if not path.is_file() or not LICENSE_FILE_RE.match(path.name):
            continue
        try:
            content = path.read_text(encoding="utf-8", errors="ignore")
        except OSError:
            continue
        for line in content.splitlines():
            line = re.sub(r"\s+", " ", line).strip()
            if not line.startswith("Copyright"):
                continue
            if "[yyyy]" in line or "name of copyright owner" in line:
                continue
            key = normalize_notice(line)
            if not key:
                continue
            previous = found.get(key)
            if previous is None or (
                ("(c)" in line or "©" in line)
                and not ("(c)" in previous or "©" in previous)
            ):
                found[key] = line
    return list(found.values())


def crate_copyright(manifest_path: str) -> list[str]:
    return license_copyright(Path(manifest_path).parent)


def license_tokens(expression: str) -> list[str]:
    tokens = []
    for token in re.findall(r"[A-Za-z0-9.+-]+", expression):
        if token in {"OR", "AND", "WITH"}:
            continue
        tokens.append(token)
    return tokens


def used_license_ids(packages: list[dict], npm: list[dict]) -> set[str]:
    used = set(REQUIRED_LICENSE_IDS)
    for package in packages:
        used.update(license_tokens(package.get("license") or ""))
    for package in npm:
        used.update(license_tokens(package.get("license") or ""))
    return used


def table_cell(text: str) -> str:
    return text.replace("|", "\\|").replace("<", "&lt;").replace(">", "&gt;")


def paragraph(text: str) -> str:
    return textwrap.fill(
        text, width=80, break_long_words=False, break_on_hyphens=False
    )


def main() -> None:
    packages = sorted(cargo_packages(), key=lambda p: (p["name"].lower(), p["version"]))
    npm = npm_packages()
    used = used_license_ids(packages, npm)
    appendices = []
    letter = ord("A")
    refs: dict[str, str] = {}
    for license_id, title, filename, intro in APPENDICES:
        if license_id not in used:
            continue
        label = chr(letter)
        letter += 1
        refs[license_id] = f"Appendix {label}"
        appendices.append((label, license_id, title, filename, intro))
    unknown = sorted(used - {license_id for _, license_id, *_ in appendices})
    if unknown:
        raise SystemExit(f"no license text configured for: {', '.join(unknown)}")

    lines: list[str] = []
    lines.append("<!-- Generated by tools/gen_third_party_licenses.py; do not edit by hand. -->")
    lines.append("")
    lines.append("# Third-Party Licenses")
    lines.append("")
    lines.append(
        paragraph(
            "Camerino is licensed under the MIT License (see [`LICENSE`](LICENSE)). This "
            "file lists the third-party components, models, packages, libraries, and "
            "tools used by Camerino and the license texts that apply to them."
        )
    )
    lines.append("")
    lines.append("## Included in the repository or binary")
    lines.append("")
    lines.append("### Embedded: MediaPipe Selfie Segmentation ONNX model")
    lines.append("")
    lines.append(
        paragraph(
            "The MediaPipe Selfie Segmentation (landscape) model is embedded in the "
            "`camerino` binary via `include_bytes!` in `camerino-vision` and is used for "
            "Background Removal."
        )
    )
    lines.append("")
    lines.append(f"- Location: `{MODEL_PATH}`")
    lines.append(f"- Source: <{MODEL_SOURCE}> (`onnx/model.onnx`, fp32)")
    digest = hashlib.sha256((ROOT / MODEL_PATH).read_bytes()).hexdigest()
    lines.append(f"- SHA-256: `{digest}`")
    lines.append("- Upstream: Google MediaPipe Selfie Segmentation (landscape) model")
    lines.append(f"- License: Apache-2.0 ({refs.get('Apache-2.0', 'Apache-2.0')})")
    lines.append(
        "- Local notices: `crates/camerino-vision/assets/NOTICE` and "
        "`crates/camerino-vision/assets/LICENSE-APACHE-2.0`"
    )
    lines.append("")
    lines.append("### Vendored: loseta components and behaviors")
    lines.append("")
    lines.append(
        paragraph(
            "The web control panel vendors generated loseta component CSS and "
            "behavior modules in the repository and compiles them into the embedded "
            "web bundle (`web/dist`)."
        )
    )
    lines.append("")
    lines.append(
        f"- Locations: `web/src/styles/loseta/` and `web/behaviors/` "
        f"(generated with loseta {LOSETA_VERSION})"
    )
    lines.append(f"- Source: <{LOSETA_SOURCE}>")
    lines.append(f"- Copyright notice: {LOSETA_COPYRIGHT}")
    lines.append(f"- License: MIT ({refs.get('MIT', 'MIT')})")
    lines.append("")
    lines.append("## Downloaded optional models")
    lines.append("")
    lines.append("### Downloaded: MODNet ONNX model")
    lines.append("")
    lines.append(
        paragraph(
            "The optional MODNet portrait matting model for Background Removal is not "
            "embedded in the binary or stored in this repository. It is downloaded on "
            "demand by `camerino-vision` (automatically when selected or with "
            "`camerino models download modnet`) through the system `curl`, verified "
            "against its pinned SHA-256 and installed atomically."
        )
    )
    lines.append("")
    lines.append(f"- Runtime location: `~/.local/share/camerino/models/modnet.onnx` (`XDG_DATA_HOME` or `CAMERINO_MODELS_DIR`)")
    lines.append(f"- Source: <{MODNET_SOURCE}> (`Xenova/modnet` `onnx/model.onnx`, fp32)")
    lines.append(f"- SHA-256: `{MODNET_SHA256}`")
    lines.append("- Upstream: MODNet (ZHKKKe/MODNet) portrait matting model, converted by Xenova")
    lines.append(f"- License: Apache-2.0 ({refs.get('Apache-2.0', 'Apache-2.0')})")
    lines.append("")
    lines.append("### Rust crates")
    lines.append("")
    lines.append(
        paragraph(
            "Every external package resolved in `Cargo.lock`, including transitive and "
            "build dependencies. Crate names link to their upstream repository; "
            "copyright notices are extracted from each crate's license files. Where a "
            "crate ships no notice (`—`), the upstream repository holds the "
            "authoritative notice."
        )
    )
    lines.append("")
    lines.append("| Crate | Version | License | Copyright notice |")
    lines.append("| --- | --- | --- | --- |")
    for package in packages:
        name = package["name"]
        version = package["version"]
        license_expr = package.get("license") or "Unknown"
        url = package.get("repository") or f"https://crates.io/crates/{name}"
        notices = crate_copyright(package["manifest_path"])
        notice = "<br>".join(table_cell(n) for n in notices) if notices else "—"
        lines.append(
            f"| [{name}]({url}) | {version} | {table_cell(license_expr)} | {notice} |"
        )
    lines.append("")
    lines.append("### JavaScript packages (web control panel)")
    lines.append("")
    lines.append(
        paragraph(
            "Every package installed in `web/node_modules` to build the web control "
            "panel embedded in the Camerino binary (`web/dist`), including build-time "
            "tooling and transitive dependencies. The built bundle embeds the compiled "
            "Svelte runtime and its bundled imports; the remaining packages are build "
            "tooling. Package names link to their upstream repository; copyright "
            "notices are extracted from each package's license files. Where a package "
            "ships no notice (`—`), the upstream repository holds the authoritative "
            "notice."
        )
    )
    lines.append("")
    lines.append("| Package | Version | License | Copyright notice |")
    lines.append("| --- | --- | --- | --- |")
    for package in npm:
        name = package["name"]
        version = package["version"]
        license_expr = package["license"]
        url = package["url"]
        notices = package["notices"]
        notice = "<br>".join(table_cell(n) for n in notices) if notices else "—"
        lines.append(
            f"| [{name}]({url}) | {version} | {table_cell(license_expr)} | {notice} |"
        )
    lines.append("")
    lines.append("## System libraries and tools (not distributed with Camerino)")
    lines.append("")
    lines.append(
        paragraph(
            "Camerino links, loads with `dlopen`, or invokes as separate processes the "
            "following system components; they are not bundled or distributed with "
            "Camerino and are installed by the system package manager. Their own "
            "licenses apply:"
        )
    )
    lines.append("")
    lines.append("| Component | How used | Project | License |")
    lines.append("| --- | --- | --- | --- |")
    for component, usage, project, license_expr in SYSTEM_COMPONENTS:
        lines.append(
            f"| {table_cell(component)} | {table_cell(usage)} | {project} | "
            f"{table_cell(license_expr)} |"
        )
    lines.append("")
    lines.append("## License texts")
    for label, license_id, title, filename, intro in appendices:
        text = (LICENSES_DIR / filename).read_text(encoding="utf-8").rstrip("\n")
        lines.append("")
        lines.append(f"### Appendix {label}: {title}")
        lines.append("")
        if intro:
            lines.append(intro.rstrip("\n"))
            lines.append("")
        lines.append("```text")
        lines.append(text)
        lines.append("```")
    lines.append("")

    OUT.write_text("\n".join(lines), encoding="utf-8")
    print(
        f"wrote {OUT.relative_to(ROOT)} "
        f"({len(packages)} crates, {len(npm)} npm packages, {len(appendices)} appendices)"
    )


if __name__ == "__main__":
    main()
