#!/usr/bin/env python3
"""Phase 112: distribution channel manifest generator for Frontier Rift (farust).

Generates release manifests for AUR (binary + optional source PKGBUILD/.SRCINFO),
Homebrew (Formula), winget (3-file YAML manifest set), Scoop (JSON manifest),
and Flathub (Flatpak manifest + AppStream metainfo + desktop entry + flathub.json)
from a single release version, artifact URLs, and SHA-256 checksums.

Zero third-party dependencies (Python 3 standard library only). Never contacts the
network and never submits anything to any distribution channel.

Examples:
  # From a release build's dist/ directory (used by .github/workflows/release.yml):
  python3 packaging/channels/generate_manifests.py \\
    --version 1.0.0 --dist-dir dist --commit <40-hex-sha> \\
    --out dist/channel-manifests --checksums-out dist/SHA256SUMS.txt

  # From an explicit JSON artifact table (offline tests / fixtures):
  python3 packaging/channels/generate_manifests.py \\
    --version 0.0.0-fixture.1 --artifacts-json fixture.json \\
    --release-date 2026-12-11 --out /tmp/out
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import re
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Any
from xml.sax.saxutils import escape as xml_escape

SEMVER_RE = re.compile(
    r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
    r"(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?"
    r"(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$"
)
SHA256_RE = re.compile(r"^[0-9a-fA-F]{64}$")
COMMIT_RE = re.compile(r"^[0-9a-fA-F]{40}$")
DATE_RE = re.compile(r"^\d{4}-\d{2}-\d{2}$")
UNSAFE_URL_CHARS_RE = re.compile(r"[\s'\"`\\$<>|;&]")

ALL_CHANNELS = ("aur", "homebrew", "winget", "scoop", "flathub")
WINGET_SCHEMA_VERSION = "1.6.0"

# Standard artifact filenames produced by packaging/package.sh and packaging/windows/package.ps1.
ARTIFACT_PATTERNS: dict[str, str] = {
    "linux_x86_64_tar": "frontier-rift-{version}-linux-x86_64.tar.gz",
    "linux_aarch64_tar": "frontier-rift-{version}-linux-aarch64.tar.gz",
    "linux_x86_64_appimage": "Frontier_Rift-{version}-x86_64.AppImage",
    "darwin_arm64_tar": "frontier-rift-{version}-darwin-arm64.tar.gz",
    "darwin_x86_64_tar": "frontier-rift-{version}-darwin-x86_64.tar.gz",
    "windows_x86_64_zip": "frontier-rift-{version}-windows-x86_64.zip",
    "windows_aarch64_zip": "frontier-rift-{version}-windows-aarch64.zip",
    "windows_x64_msi": "frontier-rift-{version}-windows-x64.msi",
    "windows_arm64_msi": "frontier-rift-{version}-windows-arm64.msi",
}


@dataclass(frozen=True)
class VersionInfo:
    raw: str
    major: int
    minor: int
    patch: int
    prerelease: str | None
    build: str | None

    @property
    def is_prerelease(self) -> bool:
        return self.prerelease is not None

    @property
    def aur_pkgver(self) -> str:
        # Arch PKGBUILD pkgver forbids hyphens, colons, slashes, and whitespace.
        if self.prerelease:
            sanitized = self.prerelease.replace("-", "_")
            return f"{self.major}.{self.minor}.{self.patch}_{sanitized}"
        return f"{self.major}.{self.minor}.{self.patch}"

    @property
    def msi_version(self) -> str:
        if self.major > 255 or self.minor > 255 or self.patch > 65535:
            raise ValueError(
                f"version '{self.raw}' does not fit an MSI version "
                "(major and minor <= 255, patch <= 65535)"
            )
        return f"{self.major}.{self.minor}.{self.patch}"

    @property
    def appstream_release_type(self) -> str:
        return "development" if self.is_prerelease else "stable"


@dataclass(frozen=True)
class ArtifactRef:
    url: str
    sha256: str  # normalized lowercase 64-hex
    filename: str
    msi_product_code: str | None = None


def parse_version(version: str) -> VersionInfo:
    m = SEMVER_RE.match(version)
    if not m:
        raise ValueError(f"invalid SemVer version: '{version}'")
    return VersionInfo(
        raw=version,
        major=int(m.group(1)),
        minor=int(m.group(2)),
        patch=int(m.group(3)),
        prerelease=m.group(4),
        build=m.group(5),
    )


def validate_sha256(value: str, label: str) -> str:
    if not isinstance(value, str) or not SHA256_RE.match(value):
        raise ValueError(f"invalid SHA-256 checksum for {label}: '{value}'")
    return value.lower()


def validate_url(url: str, label: str, *, allow_local_urls: bool = False) -> str:
    if not isinstance(url, str) or not url:
        raise ValueError(f"empty URL for {label}")
    if UNSAFE_URL_CHARS_RE.search(url):
        raise ValueError(f"unsafe characters in URL for {label}: '{url}'")
    allowed = ("https://", "http://", "file://") if allow_local_urls else ("https://", "http://")
    if not url.startswith(allowed):
        raise ValueError(
            f"unsupported URL scheme for {label}: '{url}' "
            f"(allowed: {', '.join(allowed)})"
        )
    return url


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def load_metadata(path: Path) -> dict[str, Any]:
    data = json.loads(path.read_text(encoding="utf-8"))
    required = [
        "game_name",
        "engine_name",
        "package_slug",
        "binary_name",
        "windows_launcher_name",
        "app_id",
        "domain",
        "homepage",
        "repository",
        "bugtracker",
        "publisher",
        "developer_id",
        "developer_name",
        "winget_package_id",
        "license_spdx",
        "content_license_spdx",
        "msi_upgrade_code",
        "short_description",
        "summary",
        "desktop_comment",
        "fa_requirement_note",
        "flatpak_runtime",
        "flatpak_runtime_version",
        "flatpak_sdk",
        "flatpak_rust_extension",
        "branding_primary_light",
        "branding_primary_dark",
    ]
    missing = [k for k in required if not data.get(k)]
    if missing:
        raise ValueError(f"metadata file {path} is missing required fields: {missing}")
    return data


def collect_artifacts(
    *,
    version: VersionInfo,
    base_url: str,
    dist_dir: Path | None,
    artifacts_json: Path | None,
    source_url: str | None,
    source_sha256: str | None,
    allow_local_urls: bool,
    checksums_out: Path | None,
) -> dict[str, ArtifactRef]:
    artifacts: dict[str, ArtifactRef] = {}
    checksum_lines: list[tuple[str, str]] = []

    if dist_dir is not None:
        if not dist_dir.is_dir():
            raise ValueError(f"--dist-dir does not exist or is not a directory: {dist_dir}")
        all_files = sorted(
            p for p in dist_dir.iterdir()
            if p.is_file() and p.name != "SHA256SUMS.txt" and not p.name.endswith("-channel-manifests.tar.gz")
        )
        hashes_by_name: dict[str, str] = {}
        for p in all_files:
            digest = sha256_file(p)
            hashes_by_name[p.name] = digest
            checksum_lines.append((digest, p.name))

        for key, pattern in ARTIFACT_PATTERNS.items():
            fname = pattern.format(version=version.raw)
            if fname in hashes_by_name:
                url = validate_url(
                    f"{base_url.rstrip('/')}/{fname}",
                    key,
                    allow_local_urls=allow_local_urls,
                )
                artifacts[key] = ArtifactRef(
                    url=url,
                    sha256=hashes_by_name[fname],
                    filename=fname,
                )

    if artifacts_json is not None:
        raw = json.loads(artifacts_json.read_text(encoding="utf-8"))
        if not isinstance(raw, dict):
            raise ValueError("--artifacts-json must contain a JSON object")
        for key, entry in raw.items():
            if not isinstance(entry, dict):
                raise ValueError(f"artifact '{key}' must be an object with 'url' and 'sha256'")
            url = validate_url(entry.get("url", ""), key, allow_local_urls=allow_local_urls)
            digest = validate_sha256(entry.get("sha256", ""), key)
            fname = entry.get("filename") or url.rsplit("/", 1)[-1]
            product_code = entry.get("msi_product_code")
            artifacts[key] = ArtifactRef(
                url=url,
                sha256=digest,
                filename=fname,
                msi_product_code=product_code,
            )

    if source_url or source_sha256:
        if not (source_url and source_sha256):
            raise ValueError("--source-url and --source-sha256 must be provided together")
        url = validate_url(source_url, "source_tar", allow_local_urls=allow_local_urls)
        digest = validate_sha256(source_sha256, "source_tar")
        artifacts["source_tar"] = ArtifactRef(
            url=url,
            sha256=digest,
            filename=url.rsplit("/", 1)[-1],
        )

    if checksums_out is not None:
        if not checksum_lines:
            for art in sorted(artifacts.values(), key=lambda a: a.filename):
                checksum_lines.append((art.sha256, art.filename))
        checksums_out.parent.mkdir(parents=True, exist_ok=True)
        body = "".join(f"{digest}  {name}\n" for digest, name in checksum_lines)
        checksums_out.write_text(body, encoding="utf-8")

    return artifacts


def yaml_quote(value: str) -> str:
    """Quotes a YAML scalar safely if it contains special characters."""
    if value == "" or any(ch in value for ch in ":#{}[]&*!|>'\"%@`,?") or value != value.strip():
        escaped = value.replace("'", "''")
        return f"'{escaped}'"
    return value


def write_text(path: Path, content: str) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8", newline="\n")
    return path


# ---------------------------------------------------------------------------
# Channel 1: AUR (frontier-rift-bin + optional source package frontier-rift)
# ---------------------------------------------------------------------------

AUR_DEPENDS = ("glibc", "gcc-libs", "hicolor-icon-theme")
AUR_OPTDEPENDS = (
    "vulkan-icd-loader: Vulkan rendering loader",
    "vulkan-driver: hardware-accelerated Vulkan GPU driver",
    "pipewire: audio output via pw-cat",
    "libpulse: audio output via pacat",
    "alsa-utils: audio output via aplay",
    "curl: opt-in daily update check",
)


def render_srcinfo(
    *,
    pkgname: str,
    pkgdesc: str,
    pkgver: str,
    pkgrel: int,
    url: str,
    arches: list[str],
    licenses: list[str],
    makedepends: list[str],
    depends: list[str],
    optdepends: list[str],
    provides: list[str],
    conflicts: list[str],
    options: list[str],
    sources_common: list[tuple[str, str]],
    sources_by_arch: dict[str, list[tuple[str, str]]],
) -> str:
    """Renders an Arch .SRCINFO matching `makepkg --printsrcinfo` field order."""
    lines: list[str] = [
        f"pkgbase = {pkgname}",
        f"\tpkgdesc = {pkgdesc}",
        f"\tpkgver = {pkgver}",
        f"\tpkgrel = {pkgrel}",
        f"\turl = {url}",
    ]
    for arch in arches:
        lines.append(f"\tarch = {arch}")
    for lic in licenses:
        lines.append(f"\tlicense = {lic}")
    for md in makedepends:
        lines.append(f"\tmakedepends = {md}")
    for dep in depends:
        lines.append(f"\tdepends = {dep}")
    for opt in optdepends:
        lines.append(f"\toptdepends = {opt}")
    for prov in provides:
        lines.append(f"\tprovides = {prov}")
    for conf in conflicts:
        lines.append(f"\tconflicts = {conf}")
    for opt in options:
        lines.append(f"\toptions = {opt}")
    for src, _ in sources_common:
        lines.append(f"\tsource = {src}")
    for _, digest in sources_common:
        lines.append(f"\tsha256sums = {digest}")
    for arch in arches:
        entries = sources_by_arch.get(arch, [])
        for src, _ in entries:
            lines.append(f"\tsource_{arch} = {src}")
        for _, digest in entries:
            lines.append(f"\tsha256sums_{arch} = {digest}")
    lines.append("")
    lines.append(f"pkgname = {pkgname}")
    return "\n".join(lines) + "\n"


def generate_aur(
    *,
    out_dir: Path,
    meta: dict[str, Any],
    version: VersionInfo,
    tag: str,
    commit: str | None,
    artifacts: dict[str, ArtifactRef],
    require_all_arches: bool,
) -> list[Path]:
    written: list[Path] = []
    slug = meta["package_slug"]
    engine = meta["engine_name"]
    appid = meta["app_id"]
    pkgdesc = meta["short_description"]
    licenses = [meta["license_spdx"], meta["content_license_spdx"]]

    arch_map = [
        ("x86_64", artifacts.get("linux_x86_64_tar")),
        ("aarch64", artifacts.get("linux_aarch64_tar")),
    ]
    present_arches = [(a, art) for a, art in arch_map if art is not None]
    if not present_arches:
        raise ValueError("AUR channel requires at least linux_x86_64_tar or linux_aarch64_tar")
    if require_all_arches and len(present_arches) != 2:
        raise ValueError("AUR channel requires both linux_x86_64_tar and linux_aarch64_tar (--require-all-arches)")

    # --- 1. Prebuilt binary package: frontier-rift-bin ---
    bin_pkgname = f"{slug}-bin"
    arches = [a for a, _ in present_arches]
    arch_list = " ".join(f"'{a}'" for a in arches)
    lic_list = " ".join(f"'{x}'" for x in licenses)
    dep_list = " ".join(f"'{d}'" for d in AUR_DEPENDS)
    optdep_lines = "\n".join(f"  '{o}'" for o in AUR_OPTDEPENDS)

    source_blocks: list[str] = []
    sources_by_arch: dict[str, list[tuple[str, str]]] = {}
    for arch, art in present_arches:
        assert art is not None
        source_blocks.append(f"source_{arch}=('{art.url}')")
        source_blocks.append(f"sha256sums_{arch}=('{art.sha256}')")
        sources_by_arch[arch] = [(art.url, art.sha256)]

    bin_pkgbuild = "\n".join([
        f"# Maintainer: {meta['developer_name']} <{meta['homepage']}>",
        f"# Generated by packaging/channels/generate_manifests.py for {meta['game_name']} {version.raw}.",
        f"# {meta['fa_requirement_note']}",
        "",
        f"pkgname={bin_pkgname}",
        f"_relver='{version.raw}'",
        f"_appid='{appid}'",
        f"pkgver={version.aur_pkgver}",
        "pkgrel=1",
        f'pkgdesc="{pkgdesc}"',
        f"arch=({arch_list})",
        f'url="{meta["homepage"]}"',
        f"license=({lic_list})",
        f"depends=({dep_list})",
        "optdepends=(",
        optdep_lines,
        ")",
        f"provides=('{slug}' '{engine}')",
        f"conflicts=('{slug}')",
        "options=('!strip' '!debug')",
        *source_blocks,
        "",
        "package() {",
        f'  cd "${{srcdir}}/{slug}-${{_relver}}-linux-${{CARCH}}"',
        "",
        f'  install -Dm755 "{engine}" "${{pkgdir}}/usr/bin/{engine}"',
        "",
        "  # Original-factions content package (runtime files only; no Forged Alliance assets).",
        f'  install -dm755 "${{pkgdir}}/usr/share/{engine}/content"',
        f'  cp -a "content/{engine}-content" "${{pkgdir}}/usr/share/{engine}/content/{engine}-content"',
        f'  rm -rf "${{pkgdir}}/usr/share/{engine}/content/{engine}-content/src"',
        f'  find "${{pkgdir}}/usr/share/{engine}/content/{engine}-content" -type d -exec chmod 755 {{}} +',
        f'  find "${{pkgdir}}/usr/share/{engine}/content/{engine}-content" -type f -exec chmod 644 {{}} +',
        "",
        "  # Missions, example mods and helper scripts.",
        f'  install -dm755 "${{pkgdir}}/usr/share/{engine}/missions"',
        f'  install -Dm644 missions/*.{engine}-mission "${{pkgdir}}/usr/share/{engine}/missions/"',
        f'  cp -a "examples" "${{pkgdir}}/usr/share/{engine}/examples"',
        f'  find "${{pkgdir}}/usr/share/{engine}/examples" -type d -exec chmod 755 {{}} +',
        f'  find "${{pkgdir}}/usr/share/{engine}/examples" -type f -exec chmod 644 {{}} +',
        f'  install -Dm755 "scripts/two-machines.sh" "${{pkgdir}}/usr/share/{engine}/scripts/two-machines.sh"',
        "",
        "  # Desktop integration and icons (shipped in share/ of the Linux release archive).",
        '  install -Dm644 "share/applications/${_appid}.desktop" \\',
        '    "${pkgdir}/usr/share/applications/${_appid}.desktop"',
        '  install -Dm644 "share/metainfo/${_appid}.metainfo.xml" \\',
        '    "${pkgdir}/usr/share/metainfo/${_appid}.metainfo.xml"',
        '  install -Dm644 "share/icons/hicolor/scalable/apps/${_appid}.svg" \\',
        '    "${pkgdir}/usr/share/icons/hicolor/scalable/apps/${_appid}.svg"',
        "  for s in 16 24 32 48 64 128 256 512; do",
        '    install -Dm644 "share/icons/hicolor/${s}x${s}/apps/${_appid}.png" \\',
        '      "${pkgdir}/usr/share/icons/hicolor/${s}x${s}/apps/${_appid}.png"',
        "  done",
        "",
        "  # Documentation and license.",
        '  install -Dm644 "README.md" "${pkgdir}/usr/share/doc/${pkgname}/README.md"',
        '  install -Dm644 "FIRST-RUN.txt" "${pkgdir}/usr/share/doc/${pkgname}/FIRST-RUN.txt"',
        '  install -Dm644 docs/*.md "${pkgdir}/usr/share/doc/${pkgname}/"',
        '  install -Dm644 "LICENSE" "${pkgdir}/usr/share/licenses/${pkgname}/LICENSE"',
        "}",
        "",
    ])

    bin_srcinfo = render_srcinfo(
        pkgname=bin_pkgname,
        pkgdesc=pkgdesc,
        pkgver=version.aur_pkgver,
        pkgrel=1,
        url=meta["homepage"],
        arches=arches,
        licenses=licenses,
        makedepends=[],
        depends=list(AUR_DEPENDS),
        optdepends=list(AUR_OPTDEPENDS),
        provides=[slug, engine],
        conflicts=[slug],
        options=["!strip", "!debug"],
        sources_common=[],
        sources_by_arch=sources_by_arch,
    )

    bin_dir = out_dir / "aur" / bin_pkgname
    written.append(write_text(bin_dir / "PKGBUILD", bin_pkgbuild))
    written.append(write_text(bin_dir / ".SRCINFO", bin_srcinfo))

    # --- 2. Source package: frontier-rift (when source_tar or commit is available) ---
    src_art = artifacts.get("source_tar")
    if src_art is not None or commit is not None:
        src_arches = ["x86_64", "aarch64"]
        src_arch_list = " ".join(f"'{a}'" for a in src_arches)
        if src_art is not None:
            src_entry = f"{slug}-{version.raw}-src.tar.gz::{src_art.url}"
            src_sum = src_art.sha256
            makedeps = ["cargo"]
            cd_expr = f'"${{srcdir}}/{engine}-${{_relver}}"'
        else:
            assert commit is not None
            src_entry = f"{engine}::git+{meta['repository']}.git#commit={commit}"
            src_sum = "SKIP"
            makedeps = ["cargo", "git"]
            cd_expr = f'"${{srcdir}}/{engine}"'

        makedep_list = " ".join(f"'{m}'" for m in makedeps)
        src_pkgbuild = "\n".join([
            f"# Maintainer: {meta['developer_name']} <{meta['homepage']}>",
            f"# Generated by packaging/channels/generate_manifests.py for {meta['game_name']} {version.raw}.",
            f"# {meta['fa_requirement_note']}",
            "",
            f"pkgname={slug}",
            f"_relver='{version.raw}'",
            f"_tag='{tag}'",
            f"_appid='{appid}'",
            f"pkgver={version.aur_pkgver}",
            "pkgrel=1",
            f'pkgdesc="{pkgdesc}"',
            f"arch=({src_arch_list})",
            f'url="{meta["homepage"]}"',
            f"license=({lic_list})",
            f"depends=({dep_list})",
            f"makedepends=({makedep_list})",
            "optdepends=(",
            optdep_lines,
            ")",
            f"provides=('{engine}')",
            f"conflicts=('{bin_pkgname}')",
            f"source=('{src_entry}')",
            f"sha256sums=('{src_sum}')",
            "",
            "prepare() {",
            f"  cd {cd_expr}",
            '  export RUSTUP_TOOLCHAIN=stable',
            '  cargo fetch --locked --target "$(rustc -vV | sed -n \'s/host: //p\')"',
            "}",
            "",
            "build() {",
            f"  cd {cd_expr}",
            '  export RUSTUP_TOOLCHAIN=stable',
            '  export CARGO_TARGET_DIR=target',
            '  export FARUST_BUILD_ID="${_tag}"',
            "  cargo build --frozen --release",
            "}",
            "",
            "check() {",
            f"  cd {cd_expr}",
            '  export RUSTUP_TOOLCHAIN=stable',
            '  export CARGO_TARGET_DIR=target',
            "  FA_PATH=/nonexistent cargo test --frozen --release branding::tests",
            "}",
            "",
            "package() {",
            f"  cd {cd_expr}",
            "",
            f'  install -Dm755 "target/release/{engine}" "${{pkgdir}}/usr/bin/{engine}"',
            "",
            "  # Original-factions content package (runtime files only, no src/ or Forged Alliance data).",
            f'  install -dm755 "${{pkgdir}}/usr/share/{engine}/content"',
            f'  (cd content && find {engine}-content -type f ! -path \'{engine}-content/src/*\' ! -name \'.*\' -print0 |',
            f'    tar --null -T - -cf -) | tar -C "${{pkgdir}}/usr/share/{engine}/content" -xf -',
            f'  find "${{pkgdir}}/usr/share/{engine}/content/{engine}-content" -type d -exec chmod 755 {{}} +',
            f'  find "${{pkgdir}}/usr/share/{engine}/content/{engine}-content" -type f -exec chmod 644 {{}} +',
            "",
            "  # Missions, example mods and helper scripts.",
            f'  install -dm755 "${{pkgdir}}/usr/share/{engine}/missions"',
            f'  install -Dm644 missions/*.{engine}-mission "${{pkgdir}}/usr/share/{engine}/missions/"',
            f'  install -dm755 "${{pkgdir}}/usr/share/{engine}/examples"',
            f'  cp -a "examples/mods" "${{pkgdir}}/usr/share/{engine}/examples/mods"',
            f'  find "${{pkgdir}}/usr/share/{engine}/examples" -type d -exec chmod 755 {{}} +',
            f'  find "${{pkgdir}}/usr/share/{engine}/examples" -type f -exec chmod 644 {{}} +',
            f'  install -Dm755 "scripts/two-machines.sh" "${{pkgdir}}/usr/share/{engine}/scripts/two-machines.sh"',
            "",
            "  # Desktop integration and icons.",
            '  install -Dm644 "packaging/linux/${_appid}.desktop" \\',
            '    "${pkgdir}/usr/share/applications/${_appid}.desktop"',
            '  install -Dm644 "packaging/linux/${_appid}.metainfo.xml" \\',
            '    "${pkgdir}/usr/share/metainfo/${_appid}.metainfo.xml"',
            '  install -Dm644 "assets/branding/emblem.svg" \\',
            '    "${pkgdir}/usr/share/icons/hicolor/scalable/apps/${_appid}.svg"',
            "  for s in 16 24 32 48 64 128 256 512; do",
            '    install -Dm644 "assets/branding/icons/icon-${s}.png" \\',
            '      "${pkgdir}/usr/share/icons/hicolor/${s}x${s}/apps/${_appid}.png"',
            "  done",
            "",
            "  # Documentation and license.",
            '  install -Dm644 "README.md" "${pkgdir}/usr/share/doc/${pkgname}/README.md"',
            '  install -Dm644 "packaging/FIRST-RUN.txt" "${pkgdir}/usr/share/doc/${pkgname}/FIRST-RUN.txt"',
            '  install -Dm644 docs/PLAN.md docs/RELEASE.md docs/CHANGELOG.md docs/TWO-MACHINES.md \\',
            '    "${pkgdir}/usr/share/doc/${pkgname}/"',
            '  install -Dm644 "LICENSE" "${pkgdir}/usr/share/licenses/${pkgname}/LICENSE"',
            "}",
            "",
        ])

        src_srcinfo = render_srcinfo(
            pkgname=slug,
            pkgdesc=pkgdesc,
            pkgver=version.aur_pkgver,
            pkgrel=1,
            url=meta["homepage"],
            arches=src_arches,
            licenses=licenses,
            makedepends=makedeps,
            depends=list(AUR_DEPENDS),
            optdepends=list(AUR_OPTDEPENDS),
            provides=[engine],
            conflicts=[bin_pkgname],
            options=[],
            sources_common=[(src_entry, src_sum)],
            sources_by_arch={},
        )

        src_dir = out_dir / "aur" / slug
        written.append(write_text(src_dir / "PKGBUILD", src_pkgbuild))
        written.append(write_text(src_dir / ".SRCINFO", src_srcinfo))

    return written


# ---------------------------------------------------------------------------
# Channel 2: Homebrew Formula (tap formula for macOS + Linux release tarballs)
# ---------------------------------------------------------------------------

def generate_homebrew(
    *,
    out_dir: Path,
    meta: dict[str, Any],
    version: VersionInfo,
    artifacts: dict[str, ArtifactRef],
    require_all_arches: bool,
) -> list[Path]:
    darwin_arm = artifacts.get("darwin_arm64_tar")
    darwin_x64 = artifacts.get("darwin_x86_64_tar")
    linux_arm = artifacts.get("linux_aarch64_tar")
    linux_x64 = artifacts.get("linux_x86_64_tar")

    if not any((darwin_arm, darwin_x64, linux_arm, linux_x64)):
        raise ValueError("Homebrew channel requires at least one darwin or linux tarball")
    if require_all_arches and not all((darwin_arm, darwin_x64, linux_arm, linux_x64)):
        raise ValueError(
            "Homebrew channel requires darwin_arm64_tar, darwin_x86_64_tar, "
            "linux_aarch64_tar, and linux_x86_64_tar (--require-all-arches)"
        )

    slug = meta["package_slug"]
    engine = meta["engine_name"]
    class_name = "".join(part.capitalize() for part in slug.split("-"))

    lines: list[str] = [
        f"# Generated by packaging/channels/generate_manifests.py for {meta['game_name']} {version.raw}.",
        f"# Bundled original-factions content package is licensed {meta['content_license_spdx']}.",
        f"# {meta['fa_requirement_note']}",
        f"class {class_name} < Formula",
        f'  desc "{meta["short_description"]}"',
        f'  homepage "{meta["homepage"]}"',
        f'  version "{version.raw}"',
        f'  license "{meta["license_spdx"]}"',
        "",
    ]

    if darwin_arm or darwin_x64:
        lines.append("  on_macos do")
        if darwin_arm:
            lines.extend([
                "    on_arm do",
                f'      url "{darwin_arm.url}"',
                f'      sha256 "{darwin_arm.sha256}"',
                "    end",
            ])
        if darwin_x64:
            lines.extend([
                "    on_intel do",
                f'      url "{darwin_x64.url}"',
                f'      sha256 "{darwin_x64.sha256}"',
                "    end",
            ])
        lines.append("  end")
        lines.append("")

    if linux_arm or linux_x64:
        lines.append("  on_linux do")
        if linux_arm:
            lines.extend([
                "    on_arm do",
                f'      url "{linux_arm.url}"',
                f'      sha256 "{linux_arm.sha256}"',
                "    end",
            ])
        if linux_x64:
            lines.extend([
                "    on_intel do",
                f'      url "{linux_x64.url}"',
                f'      sha256 "{linux_x64.sha256}"',
                "    end",
            ])
        lines.append("  end")
        lines.append("")

    lines.extend([
        "  def install",
        f'    bin.install "{engine}"',
        f'    (share/"{engine}/content").install "content/{engine}-content"',
        f'    (share/"{engine}").install "missions", "examples", "scripts"',
        '    doc.install "README.md", "FIRST-RUN.txt", "LICENSE"',
        '    doc.install Dir["docs/*.md"]',
        "  end",
        "",
        "  def caveats",
        "    <<~EOS",
        f"      {meta['game_name']} requires your own copy of Supreme Commander: Forged Alliance",
        "      (Steam, GOG, or retail). No Forged Alliance game files are included.",
        "",
        f"      Run `{engine} platform` to see where {meta['game_name']} looks for game data,",
        "      or set FA_PATH to your Forged Alliance install directory.",
        "    EOS",
        "  end",
        "",
        "  test do",
        f'    assert_match "{engine}", shell_output("#{{bin}}/{engine} version")',
        f'    assert_predicate share/"{engine}/content/{engine}-content/mod_info.lua", :exist?',
        "  end",
        "end",
        "",
    ])

    formula_path = out_dir / "homebrew" / "Formula" / f"{slug}.rb"
    return [write_text(formula_path, "\n".join(lines))]


# ---------------------------------------------------------------------------
# Channel 3: winget (3-file YAML manifest set)
# ---------------------------------------------------------------------------

def generate_winget(
    *,
    out_dir: Path,
    meta: dict[str, Any],
    version: VersionInfo,
    tag: str,
    release_date: str,
    artifacts: dict[str, ArtifactRef],
    require_all_arches: bool,
) -> list[Path]:
    msi_x64 = artifacts.get("windows_x64_msi")
    msi_arm64 = artifacts.get("windows_arm64_msi")
    installers: list[tuple[str, ArtifactRef]] = []
    if msi_x64:
        installers.append(("x64", msi_x64))
    if msi_arm64:
        installers.append(("arm64", msi_arm64))

    if not installers:
        raise ValueError("winget channel requires at least windows_x64_msi or windows_arm64_msi")
    if require_all_arches and len(installers) != 2:
        raise ValueError("winget channel requires both windows_x64_msi and windows_arm64_msi (--require-all-arches)")

    pkg_id = meta["winget_package_id"]
    parts = pkg_id.split(".")
    if len(parts) < 2 or not parts[0]:
        raise ValueError(f"invalid winget_package_id: '{pkg_id}'")
    first_letter = parts[0][0].lower()
    manifest_dir = out_dir / "winget" / "manifests" / first_letter / Path(*parts) / version.raw

    # 1. Version manifest
    version_yaml = "\n".join([
        f"# yaml-language-server: $schema=https://aka.ms/winget-manifest.version.{WINGET_SCHEMA_VERSION}.schema.json",
        "",
        f"PackageIdentifier: {pkg_id}",
        f"PackageVersion: {version.raw}",
        "DefaultLocale: en-US",
        "ManifestType: version",
        f"ManifestVersion: {WINGET_SCHEMA_VERSION}",
        "",
    ])

    # 2. DefaultLocale manifest
    license_url = f"{meta['repository']}/blob/{tag}/LICENSE"
    release_notes_url = f"{meta['repository']}/releases/tag/{tag}"
    locale_yaml = "\n".join([
        f"# yaml-language-server: $schema=https://aka.ms/winget-manifest.defaultLocale.{WINGET_SCHEMA_VERSION}.schema.json",
        "",
        f"PackageIdentifier: {pkg_id}",
        f"PackageVersion: {version.raw}",
        "PackageLocale: en-US",
        f"Publisher: {yaml_quote(meta['publisher'])}",
        f"PublisherUrl: {meta['homepage']}",
        f"PublisherSupportUrl: {meta['bugtracker']}",
        f"PackageName: {yaml_quote(meta['game_name'])}",
        f"PackageUrl: {meta['homepage']}",
        f"License: {meta['license_spdx']}",
        f"LicenseUrl: {license_url}",
        f"ShortDescription: {yaml_quote(meta['short_description'])}",
        "Description: |-",
        f"  {meta['game_name']} is a real-time strategy game built on the {meta['engine_name']} engine with",
        "  skirmishes against AI, campaign missions and lockstep multiplayer matches, plus",
        "  three original factions and the Convergence mini-campaign.",
        "",
        "  Requires your own copy of Supreme Commander: Forged Alliance (Steam, GOG, or retail).",
        "  No Forged Alliance game files are included; existing game files are only read.",
        f"  {meta['game_name']} is not affiliated with or endorsed by the owners of Supreme Commander.",
        f"Moniker: {meta['package_slug']}",
        "Tags:",
        "- forged-alliance",
        "- game",
        "- open-source",
        "- rts",
        "- strategy",
        f"ReleaseNotesUrl: {release_notes_url}",
        "ManifestType: defaultLocale",
        f"ManifestVersion: {WINGET_SCHEMA_VERSION}",
        "",
    ])

    # 3. Installer manifest
    upgrade_code = meta["msi_upgrade_code"]
    if not (upgrade_code.startswith("{") and upgrade_code.endswith("}")):
        upgrade_code = "{" + upgrade_code + "}"

    installer_lines: list[str] = [
        f"# yaml-language-server: $schema=https://aka.ms/winget-manifest.installer.{WINGET_SCHEMA_VERSION}.schema.json",
        "",
        f"PackageIdentifier: {pkg_id}",
        f"PackageVersion: {version.raw}",
        "Platform:",
        "- Windows.Desktop",
        "MinimumOSVersion: 10.0.0.0",
        "InstallerType: wix",
        "Scope: machine",
        "InstallModes:",
        "- interactive",
        "- silent",
        "- silentWithProgress",
        "UpgradeBehavior: install",
        f"ReleaseDate: {release_date}",
        "AppsAndFeaturesEntries:",
        f"- DisplayName: {yaml_quote(meta['game_name'])}",
        f"  Publisher: {yaml_quote(meta['publisher'])}",
        f"  DisplayVersion: {version.msi_version}",
        f"  UpgradeCode: '{upgrade_code}'",
        "  InstallerType: msi",
        "Installers:",
    ]
    for arch, art in installers:
        installer_lines.extend([
            f"- Architecture: {arch}",
            f"  InstallerUrl: {art.url}",
            f"  InstallerSha256: {art.sha256.upper()}",
        ])
        if art.msi_product_code:
            pc = art.msi_product_code
            if not (pc.startswith("{") and pc.endswith("}")):
                pc = "{" + pc + "}"
            installer_lines.append(f"  ProductCode: '{pc}'")

    installer_lines.extend([
        "ManifestType: installer",
        f"ManifestVersion: {WINGET_SCHEMA_VERSION}",
        "",
    ])

    return [
        write_text(manifest_dir / f"{pkg_id}.yaml", version_yaml),
        write_text(manifest_dir / f"{pkg_id}.locale.en-US.yaml", locale_yaml),
        write_text(manifest_dir / f"{pkg_id}.installer.yaml", "\n".join(installer_lines)),
    ]


# ---------------------------------------------------------------------------
# Channel 4: Scoop JSON manifest
# ---------------------------------------------------------------------------

def generate_scoop(
    *,
    out_dir: Path,
    meta: dict[str, Any],
    version: VersionInfo,
    tag: str,
    artifacts: dict[str, ArtifactRef],
    require_all_arches: bool,
) -> list[Path]:
    zip_x64 = artifacts.get("windows_x86_64_zip")
    zip_arm64 = artifacts.get("windows_aarch64_zip")
    if not (zip_x64 or zip_arm64):
        raise ValueError("Scoop channel requires at least windows_x86_64_zip or windows_aarch64_zip")
    if require_all_arches and not (zip_x64 and zip_arm64):
        raise ValueError("Scoop channel requires both windows_x86_64_zip and windows_aarch64_zip (--require-all-arches)")

    slug = meta["package_slug"]
    engine = meta["engine_name"]
    launcher = meta["windows_launcher_name"]
    repo = meta["repository"]

    arch_obj: dict[str, Any] = {}
    autoupdate_arch: dict[str, Any] = {}
    if zip_x64:
        arch_obj["64bit"] = {
            "url": zip_x64.url,
            "hash": zip_x64.sha256,
            "extract_dir": f"{slug}-{version.raw}-windows-x86_64",
        }
        autoupdate_arch["64bit"] = {
            "url": f"{repo}/releases/download/v$version/{slug}-$version-windows-x86_64.zip",
            "extract_dir": f"{slug}-$version-windows-x86_64",
        }
    if zip_arm64:
        arch_obj["arm64"] = {
            "url": zip_arm64.url,
            "hash": zip_arm64.sha256,
            "extract_dir": f"{slug}-{version.raw}-windows-aarch64",
        }
        autoupdate_arch["arm64"] = {
            "url": f"{repo}/releases/download/v$version/{slug}-$version-windows-aarch64.zip",
            "extract_dir": f"{slug}-$version-windows-aarch64",
        }

    manifest: dict[str, Any] = {
        "version": version.raw,
        "description": meta["short_description"],
        "homepage": meta["homepage"],
        "license": {
            "identifier": meta["license_spdx"],
            "url": f"{repo}/blob/{tag}/LICENSE",
        },
        "notes": [
            meta["fa_requirement_note"],
            f"Run '{engine} platform' to verify automatic detection or set FA_PATH to your install directory.",
        ],
        "architecture": arch_obj,
        "bin": [
            f"{engine}.exe",
            launcher,
        ],
        "shortcuts": [
            [
                launcher,
                meta["game_name"],
            ]
        ],
        "checkver": {
            "github": repo,
        },
        "autoupdate": {
            "architecture": autoupdate_arch,
            "hash": {
                "url": "$baseurl/SHA256SUMS.txt",
            },
        },
    }

    path = out_dir / "scoop" / "bucket" / f"{slug}.json"
    return [write_text(path, json.dumps(manifest, indent=4) + "\n")]


# ---------------------------------------------------------------------------
# Channel 5: Flathub (Flatpak manifest + AppStream metainfo + desktop + flathub.json)
# ---------------------------------------------------------------------------

def generate_flathub(
    *,
    out_dir: Path,
    meta: dict[str, Any],
    version: VersionInfo,
    tag: str,
    release_date: str,
    commit: str | None,
    artifacts: dict[str, ArtifactRef],
) -> list[Path]:
    src_art = artifacts.get("source_tar")
    if src_art is None and commit is None:
        raise ValueError("Flathub channel requires either source_tar (url+sha256) or --commit <40-hex-sha>")

    appid = meta["app_id"]
    engine = meta["engine_name"]
    fh_dir = out_dir / "flathub" / appid

    # 1. Desktop file
    desktop = "\n".join([
        "[Desktop Entry]",
        "Type=Application",
        f"Name={meta['game_name']}",
        "GenericName=Real-time strategy game",
        f"Comment={meta['desktop_comment']}",
        f"Exec={engine}",
        f"Icon={appid}",
        f"StartupWMClass={appid}",
        "Terminal=false",
        "Categories=Game;StrategyGame;",
        "Keywords=RTS;Strategy;Forged Alliance;Supreme Commander;",
        "",
    ])

    # 2. AppStream metainfo (release-stamped, Flathub compliant)
    release_url = f"{meta['repository']}/releases/tag/{tag}"
    metainfo = "\n".join([
        '<?xml version="1.0" encoding="UTF-8"?>',
        '<component type="desktop-application">',
        f"  <id>{xml_escape(appid)}</id>",
        f"  <name>{xml_escape(meta['game_name'])}</name>",
        f"  <summary>{xml_escape(meta['summary'])}</summary>",
        f'  <developer id="{xml_escape(meta["developer_id"])}">',
        f"    <name>{xml_escape(meta['developer_name'])}</name>",
        "  </developer>",
        f'  <url type="homepage">{xml_escape(meta["homepage"])}</url>',
        f'  <url type="bugtracker">{xml_escape(meta["bugtracker"])}</url>',
        f'  <url type="vcs-browser">{xml_escape(meta["repository"])}</url>',
        "  <metadata_license>CC0-1.0</metadata_license>",
        f"  <project_license>{xml_escape(meta['license_spdx'])}</project_license>",
        "  <description>",
        "    <p>",
        f"      {xml_escape(meta['game_name'])} is a real-time strategy game with skirmishes against AI, campaign",
        "      missions and lockstep multiplayer matches. Alongside the four factions of the original",
        "      game it adds three original factions with their own mini-campaign, Convergence.",
        "    </p>",
        "    <p>",
        "      Requires your own copy of Supreme Commander: Forged Alliance (Steam or GOG). Its game",
        "      files are only read, never modified.",
        f"      {xml_escape(meta['game_name'])} is not affiliated with or endorsed by the owners of Supreme Commander.",
        "    </p>",
        "  </description>",
        "  <!-- Before opening a Flathub submission PR, add at least one hosted HTTPS screenshot",
        "       of the running game (not the logo banner) inside <screenshots>. -->",
        "  <branding>",
        f'    <color type="primary" scheme_preference="light">{xml_escape(meta["branding_primary_light"])}</color>',
        f'    <color type="primary" scheme_preference="dark">{xml_escape(meta["branding_primary_dark"])}</color>',
        "  </branding>",
        f'  <launchable type="desktop-id">{xml_escape(appid)}.desktop</launchable>',
        "  <categories>",
        "    <category>Game</category>",
        "    <category>StrategyGame</category>",
        "  </categories>",
        "  <recommends>",
        "    <control>pointing</control>",
        "    <control>keyboard</control>",
        '    <display_length compare="ge">768</display_length>',
        "  </recommends>",
        "  <supports>",
        "    <control>gamepad</control>",
        "  </supports>",
        '  <content_rating type="oars-1.1">',
        '    <content_attribute id="violence-fantasy">moderate</content_attribute>',
        '    <content_attribute id="social-chat">intense</content_attribute>',
        "  </content_rating>",
        "  <releases>",
        f'    <release version="{xml_escape(version.raw)}" date="{xml_escape(release_date)}" type="{version.appstream_release_type}">',
        f'      <url type="details">{xml_escape(release_url)}</url>',
        "    </release>",
        "  </releases>",
        "</component>",
        "",
    ])

    # 3. Flatpak manifest (Flathub submission format: archive/git source + cargo-sources.json)
    if src_art is not None:
        primary_source = [
            "      - type: archive",
            f"        url: {src_art.url}",
            f"        sha256: {src_art.sha256}",
        ]
    else:
        assert commit is not None
        primary_source = [
            "      - type: git",
            f"        url: {meta['repository']}.git",
            f"        tag: {tag}",
            f"        commit: {commit}",
        ]

    flatpak_yml = "\n".join([
        f"# Flathub manifest for {meta['game_name']} {version.raw} (generated by packaging/channels/generate_manifests.py).",
        "#",
        "# Before submitting a Flathub PR, generate cargo-sources.json next to this file:",
        "#   python3 flatpak-cargo-generator.py Cargo.lock -o cargo-sources.json",
        "# (from https://github.com/flatpak/flatpak-builder-tools/tree/master/cargo).",
        f"# {meta['fa_requirement_note']}",
        f"app-id: {appid}",
        f"runtime: {meta['flatpak_runtime']}",
        f"runtime-version: '{meta['flatpak_runtime_version']}'",
        f"sdk: {meta['flatpak_sdk']}",
        "sdk-extensions:",
        f"  - {meta['flatpak_rust_extension']}",
        f"command: {engine}",
        "finish-args:",
        "  - --share=ipc",
        "  - --share=network",
        "  - --socket=wayland",
        "  - --socket=fallback-x11",
        "  - --socket=pulseaudio",
        "  - --device=dri",
        "  - --device=input",
        "  - --filesystem=xdg-data/Steam/steamapps:ro",
        "  - --filesystem=~/.steam:ro",
        "  - --filesystem=~/GOG Games:ro",
        "build-options:",
        "  append-path: /usr/lib/sdk/rust-stable/bin",
        "  env:",
        f"    CARGO_HOME: /run/build/{engine}/cargo",
        f"    FARUST_BUILD_ID: {tag}",
        "modules:",
        f"  - name: {engine}",
        "    buildsystem: simple",
        "    build-commands:",
        "      - cargo --offline fetch --manifest-path Cargo.toml --verbose",
        "      - cargo --offline build --release --locked",
        f"      - install -Dm755 target/release/{engine} /app/bin/{engine}",
        f"      - mkdir -p /app/share/{engine}/content",
        f"      - cd content && find {engine}-content -type f ! -path '{engine}-content/src/*' ! -name '.*' -exec install -Dm644 {{}} /app/share/{engine}/content/{{}} \\;",
        f"      - test -f /app/share/{engine}/content/{engine}-content/mod_info.lua",
        f"      - install -Dm644 {appid}.desktop /app/share/applications/{appid}.desktop",
        f"      - install -Dm644 {appid}.metainfo.xml /app/share/metainfo/{appid}.metainfo.xml",
        f"      - install -Dm644 assets/branding/emblem.svg /app/share/icons/hicolor/scalable/apps/{appid}.svg",
        f"      - for s in 16 24 32 48 64 128 256 512; do install -Dm644 assets/branding/icons/icon-$s.png /app/share/icons/hicolor/${{s}}x${{s}}/apps/{appid}.png; done",
        f"      - install -Dm644 LICENSE /app/share/licenses/{appid}/LICENSE",
        "    sources:",
        *primary_source,
        "      - type: file",
        f"        path: {appid}.desktop",
        "      - type: file",
        f"        path: {appid}.metainfo.xml",
        "      - cargo-sources.json",
        "",
    ])

    # 4. flathub.json
    flathub_json = json.dumps({"only-arches": ["x86_64", "aarch64"]}, indent=2) + "\n"

    return [
        write_text(fh_dir / f"{appid}.yml", flatpak_yml),
        write_text(fh_dir / f"{appid}.metainfo.xml", metainfo),
        write_text(fh_dir / f"{appid}.desktop", desktop),
        write_text(fh_dir / "flathub.json", flathub_json),
    ]


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    default_meta = Path(__file__).resolve().parent / "metadata.json"
    p = argparse.ArgumentParser(
        description="Generate AUR, Homebrew, winget, Scoop, and Flathub release manifests."
    )
    p.add_argument("--version", required=True, help="Release SemVer version (e.g. 1.0.0 or 1.0.0-rc.1)")
    p.add_argument("--out", required=True, type=Path, help="Output directory for generated manifests")
    p.add_argument("--dist-dir", type=Path, help="Directory with built release artifacts (SHA-256 computed)")
    p.add_argument("--artifacts-json", type=Path, help="JSON map of artifact key -> {url, sha256}")
    p.add_argument("--base-url", help="Base download URL for --dist-dir files (default: GitHub release tag URL)")
    p.add_argument("--tag", help="Git tag name (default: v<version>)")
    p.add_argument("--commit", help="40-hex Git commit SHA for Flathub / AUR git sources")
    p.add_argument("--source-url", help="Upstream source tarball URL (optional; overrides git source)")
    p.add_argument("--source-sha256", help="SHA-256 checksum for --source-url")
    p.add_argument(
        "--release-date",
        default=dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%d"),
        help="Release date YYYY-MM-DD (default: today UTC)",
    )
    p.add_argument(
        "--channels",
        default="all",
        help=f"Comma-separated subset of channels ({','.join(ALL_CHANNELS)}) or 'all'",
    )
    p.add_argument("--checksums-out", type=Path, help="Optional path to write SHA256SUMS.txt")
    p.add_argument("--metadata", type=Path, default=default_meta, help="Path to metadata.json")
    p.add_argument(
        "--allow-local-urls",
        action="store_true",
        help="Allow file:// artifact URLs (for local makepkg testing only)",
    )
    p.add_argument(
        "--require-all-arches",
        action="store_true",
        help="Fail if any expected architecture artifact is missing for a requested channel",
    )
    return p.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    version = parse_version(args.version)
    meta = load_metadata(args.metadata)

    if not DATE_RE.match(args.release_date):
        raise ValueError(f"invalid --release-date (expected YYYY-MM-DD): '{args.release_date}'")
    dt.date.fromisoformat(args.release_date)

    tag = args.tag or f"v{version.raw}"
    commit: str | None = None
    if args.commit is not None:
        if not COMMIT_RE.match(args.commit):
            raise ValueError(f"invalid --commit (expected 40 hex chars): '{args.commit}'")
        commit = args.commit.lower()

    if args.channels == "all":
        channels = list(ALL_CHANNELS)
    else:
        channels = [c.strip().lower() for c in args.channels.split(",") if c.strip()]
        unknown = [c for c in channels if c not in ALL_CHANNELS]
        if unknown:
            raise ValueError(f"unknown channels: {unknown} (valid: {', '.join(ALL_CHANNELS)})")
        if not channels:
            raise ValueError("at least one channel must be selected")

    base_url = args.base_url or f"{meta['repository']}/releases/download/{tag}"
    artifacts = collect_artifacts(
        version=version,
        base_url=base_url,
        dist_dir=args.dist_dir,
        artifacts_json=args.artifacts_json,
        source_url=args.source_url,
        source_sha256=args.source_sha256,
        allow_local_urls=args.allow_local_urls,
        checksums_out=args.checksums_out,
    )

    out_dir: Path = args.out
    out_dir.mkdir(parents=True, exist_ok=True)
    generated_files: list[Path] = []

    if "aur" in channels:
        generated_files.extend(
            generate_aur(
                out_dir=out_dir,
                meta=meta,
                version=version,
                tag=tag,
                commit=commit,
                artifacts=artifacts,
                require_all_arches=args.require_all_arches,
            )
        )
    if "homebrew" in channels:
        generated_files.extend(
            generate_homebrew(
                out_dir=out_dir,
                meta=meta,
                version=version,
                artifacts=artifacts,
                require_all_arches=args.require_all_arches,
            )
        )
    if "winget" in channels:
        generated_files.extend(
            generate_winget(
                out_dir=out_dir,
                meta=meta,
                version=version,
                tag=tag,
                release_date=args.release_date,
                artifacts=artifacts,
                require_all_arches=args.require_all_arches,
            )
        )
    if "scoop" in channels:
        generated_files.extend(
            generate_scoop(
                out_dir=out_dir,
                meta=meta,
                version=version,
                tag=tag,
                artifacts=artifacts,
                require_all_arches=args.require_all_arches,
            )
        )
    if "flathub" in channels:
        generated_files.extend(
            generate_flathub(
                out_dir=out_dir,
                meta=meta,
                version=version,
                tag=tag,
                release_date=args.release_date,
                commit=commit,
                artifacts=artifacts,
            )
        )

    summary = {
        "version": version.raw,
        "tag": tag,
        "release_date": args.release_date,
        "commit": commit,
        "app_id": meta["app_id"],
        "license_spdx": meta["license_spdx"],
        "channels": channels,
        "artifacts": {
            k: {"url": v.url, "sha256": v.sha256, "filename": v.filename}
            for k, v in sorted(artifacts.items())
        },
        "files": [str(p.relative_to(out_dir)) for p in generated_files],
    }
    write_text(out_dir / "manifest-summary.json", json.dumps(summary, indent=2) + "\n")

    print(f"Generated {len(generated_files)} manifest files for {meta['game_name']} {version.raw} in {out_dir}")
    for p in generated_files:
        print(f"  {p.relative_to(out_dir)}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        raise SystemExit(2)
