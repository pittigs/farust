#!/usr/bin/env python3
"""Phase 112: offline schema and lint validator for generated channel manifests.

Validates AUR (PKGBUILD + .SRCINFO), Homebrew (Formula), winget (3-file YAML),
Scoop (JSON), and Flathub (Flatpak YAML + AppStream metainfo + desktop entry +
flathub.json) completely offline.

Runs built-in structural/schema/lint checks on every platform (Python 3 stdlib,
optional PyYAML if present), plus invokes external linters automatically when
available on PATH (all offline / --no-net):
  - bash -n               (PKGBUILD shell syntax)
  - makepkg --printsrcinfo (exact .SRCINFO equivalence)
  - namcap                (Arch PKGBUILD lint)
  - ruby -c               (Homebrew Formula Ruby syntax)
  - appstreamcli validate --no-net (AppStream metainfo schema)
  - desktop-file-validate (Freedesktop .desktop validation)
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import sys
import xml.etree.ElementTree as ET
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

try:
    import yaml as _pyyaml  # type: ignore
except ImportError:
    _pyyaml = None

from generate_manifests import (
    ALL_CHANNELS,
    COMMIT_RE,
    DATE_RE,
    SHA256_RE,
    WINGET_SCHEMA_VERSION,
    load_metadata,
    parse_version,
)

SHA256_LOWER_RE = re.compile(r"^[0-9a-f]{64}$")
SHA256_UPPER_RE = re.compile(r"^[0-9A-F]{64}$")
GUID_BRACED_RE = re.compile(
    r"^\{[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}\}$"
)
FORBIDDEN_FA_ASSETS = (
    "units.scd",
    "mohodata.scd",
    "moholua.scd",
    "projectiles.scd",
    "effects.scd",
    "textures.scd",
    "meshes.scd",
)
PLACEHOLDER_RE = re.compile(r"\b(TODO|FIXME|CHANGEME|REPLACE_ME|INSERT_HERE)\b")


@dataclass
class ValidationReport:
    errors: list[str] = field(default_factory=list)
    warnings: list[str] = field(default_factory=list)
    tools_run: list[str] = field(default_factory=list)
    tools_skipped: list[str] = field(default_factory=list)
    channels_checked: list[str] = field(default_factory=list)

    def error(self, scope: str, msg: str) -> None:
        self.errors.append(f"[{scope}] {msg}")

    def warn(self, scope: str, msg: str) -> None:
        self.warnings.append(f"[{scope}] {msg}")

    def record_tool(self, name: str, ran: bool) -> None:
        target = self.tools_run if ran else self.tools_skipped
        if name not in target:
            target.append(name)


def parse_simple_yaml(text: str) -> Any:
    """Uses PyYAML if installed, else a strict offline subset parser for winget/Flatpak YAML."""
    if _pyyaml is not None:
        # Keep dates as strings just like our subset parser (avoid datetime.date surprises).
        class _StrDateLoader(_pyyaml.SafeLoader):
            pass

        for ch, resolvers in list(_StrDateLoader.yaml_implicit_resolvers.items()):
            _StrDateLoader.yaml_implicit_resolvers[ch] = [
                (tag, regex) for tag, regex in resolvers if tag != "tag:yaml.org,2002:timestamp"
            ]
        return _pyyaml.load(text, Loader=_StrDateLoader)

    # Minimal indentation-based YAML parser sufficient for mappings, lists, scalars, and `|-` blocks.
    raw_lines = text.splitlines()

    def unquote(s: str) -> str:
        s = s.strip()
        if len(s) >= 2 and s[0] == "'" and s[-1] == "'":
            return s[1:-1].replace("''", "'")
        if len(s) >= 2 and s[0] == '"' and s[-1] == '"':
            return s[1:-1]
        return s

    def parse_block(idx: int, min_indent: int) -> tuple[Any, int]:
        # Skip blanks and comments.
        while idx < len(raw_lines):
            stripped = raw_lines[idx].strip()
            if not stripped or stripped.startswith("#"):
                idx += 1
                continue
            break
        if idx >= len(raw_lines):
            return None, idx
        indent = len(raw_lines[idx]) - len(raw_lines[idx].lstrip(" "))
        if indent < min_indent:
            return None, idx
        is_list = raw_lines[idx].lstrip(" ").startswith("- ") or raw_lines[idx].strip() == "-"
        if is_list:
            items: list[Any] = []
            while idx < len(raw_lines):
                line = raw_lines[idx]
                stripped = line.strip()
                if not stripped or stripped.startswith("#"):
                    idx += 1
                    continue
                cur_indent = len(line) - len(line.lstrip(" "))
                if cur_indent < indent or (cur_indent == indent and not (stripped.startswith("- ") or stripped == "-")):
                    break
                if cur_indent > indent:
                    raise ValueError(f"unexpected indentation in YAML list at line {idx + 1}")
                rest = stripped[2:] if stripped.startswith("- ") else ""
                if ":" in rest and not rest.startswith(("'", '"', "--", "http://", "https://", "file://", "cargo ", "install ", "mkdir ", "cd ", "test ", "for ")):
                    # Inline mapping inside list item (e.g. `- Architecture: x64`)
                    key, _, val = rest.partition(":")
                    obj: dict[str, Any] = {key.strip(): unquote(val) if val.strip() else None}
                    idx += 1
                    sub, idx = parse_block(idx, indent + 1)
                    if isinstance(sub, dict):
                        obj.update(sub)
                    items.append(obj)
                else:
                    items.append(unquote(rest))
                    idx += 1
            return items, idx

        mapping: dict[str, Any] = {}
        while idx < len(raw_lines):
            line = raw_lines[idx]
            stripped = line.strip()
            if not stripped or stripped.startswith("#"):
                idx += 1
                continue
            cur_indent = len(line) - len(line.lstrip(" "))
            if cur_indent < indent:
                break
            if cur_indent > indent:
                raise ValueError(f"unexpected indentation in YAML map at line {idx + 1}")
            if ":" not in stripped:
                raise ValueError(f"expected key: value at line {idx + 1}: {stripped}")
            key, _, val = stripped.partition(":")
            key = key.strip()
            val = val.strip()
            idx += 1
            if val in ("|", "|-", ">", ">-"):
                block_lines: list[str] = []
                block_indent: int | None = None
                while idx < len(raw_lines):
                    bline = raw_lines[idx]
                    if not bline.strip():
                        block_lines.append("")
                        idx += 1
                        continue
                    bindent = len(bline) - len(bline.lstrip(" "))
                    if bindent <= indent:
                        break
                    if block_indent is None:
                        block_indent = bindent
                    block_lines.append(bline[block_indent:])
                    idx += 1
                while block_lines and block_lines[-1] == "":
                    block_lines.pop()
                mapping[key] = "\n".join(block_lines)
            elif val == "":
                # YAML allows sequence items (`- ...`) at the same indent as the mapping key.
                peek = idx
                while peek < len(raw_lines) and (not raw_lines[peek].strip() or raw_lines[peek].strip().startswith("#")):
                    peek += 1
                if peek < len(raw_lines):
                    p_indent = len(raw_lines[peek]) - len(raw_lines[peek].lstrip(" "))
                    p_strip = raw_lines[peek].strip()
                    if p_indent == indent and (p_strip.startswith("- ") or p_strip == "-"):
                        sub, idx = parse_block(idx, indent)
                        mapping[key] = sub
                        continue
                sub, idx = parse_block(idx, indent + 1)
                mapping[key] = sub
            else:
                mapping[key] = unquote(val)
        return mapping, idx

    result, _ = parse_block(0, 0)
    return result


def check_common_text(scope: str, text: str, report: ValidationReport, *, allow_local_urls: bool) -> None:
    if PLACEHOLDER_RE.search(text):
        report.error(scope, "contains unresolved placeholder marker (TODO/FIXME/CHANGEME)")
    for asset in FORBIDDEN_FA_ASSETS:
        if asset in text:
            report.error(scope, f"references Forged Alliance asset '{asset}'")
    if not allow_local_urls and "file://" in text:
        report.error(scope, "contains local file:// URL (forbidden in release manifests)")


def parse_srcinfo(text: str) -> dict[str, list[str]]:
    fields: dict[str, list[str]] = {}
    for lineno, line in enumerate(text.splitlines(), 1):
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        if "=" not in line:
            raise ValueError(f".SRCINFO line {lineno} missing '=': {line!r}")
        k, _, v = line.partition("=")
        fields.setdefault(k.strip(), []).append(v.strip())
    return fields


def validate_aur_pkg(
    pkg_dir: Path,
    *,
    meta: dict[str, Any],
    expected_version: str | None,
    expected_artifacts: dict[str, dict[str, str]] | None,
    allow_local_urls: bool,
    report: ValidationReport,
) -> None:
    scope = f"aur/{pkg_dir.name}"
    pkgbuild_path = pkg_dir / "PKGBUILD"
    srcinfo_path = pkg_dir / ".SRCINFO"
    if not pkgbuild_path.is_file():
        report.error(scope, "missing PKGBUILD")
        return
    if not srcinfo_path.is_file():
        report.error(scope, "missing .SRCINFO")
        return

    pkgbuild = pkgbuild_path.read_text(encoding="utf-8")
    srcinfo_text = srcinfo_path.read_text(encoding="utf-8")
    check_common_text(f"{scope}/PKGBUILD", pkgbuild, report, allow_local_urls=allow_local_urls)
    check_common_text(f"{scope}/.SRCINFO", srcinfo_text, report, allow_local_urls=allow_local_urls)

    try:
        si = parse_srcinfo(srcinfo_text)
    except ValueError as exc:
        report.error(scope, str(exc))
        return

    if si.get("pkgbase") != [pkg_dir.name] or si.get("pkgname") != [pkg_dir.name]:
        report.error(scope, f"pkgbase/pkgname mismatch in .SRCINFO: {si.get('pkgbase')} / {si.get('pkgname')}")

    pkgver_vals = si.get("pkgver", [])
    if len(pkgver_vals) != 1:
        report.error(scope, f"expected 1 pkgver in .SRCINFO, got {pkgver_vals}")
    else:
        pv = pkgver_vals[0]
        if any(c in pv for c in "-:/ \t"):
            report.error(scope, f"illegal Arch pkgver characters in '{pv}'")
        if expected_version is not None:
            want_pv = parse_version(expected_version).aur_pkgver
            if pv != want_pv:
                report.error(scope, f"pkgver is '{pv}', expected '{want_pv}'")

    pkgdesc = (si.get("pkgdesc") or [""])[0]
    if not pkgdesc or len(pkgdesc) > 80:
        report.error(scope, f"pkgdesc missing or exceeds 80 chars ({len(pkgdesc)} chars)")

    if meta["license_spdx"] not in si.get("license", []):
        report.error(scope, f"license missing '{meta['license_spdx']}'")

    if si.get("url") != [meta["homepage"]]:
        report.error(scope, f"url is {si.get('url')}, expected {[meta['homepage']]}")

    # Check source / sha256sums pairing for common + per-arch arrays.
    source_keys = [k for k in si if k == "source" or k.startswith("source_")]
    if not source_keys:
        report.error(scope, "no source or source_<arch> entries in .SRCINFO")
    for sk in source_keys:
        suffix = sk[len("source"):]
        sum_key = f"sha256sums{suffix}"
        srcs = si.get(sk, [])
        sums = si.get(sum_key, [])
        if len(srcs) != len(sums):
            report.error(scope, f"{sk} ({len(srcs)}) and {sum_key} ({len(sums)}) length mismatch")
            continue
        for src, digest in zip(srcs, sums):
            if digest == "SKIP":
                if "git+" not in src:
                    report.error(scope, f"SKIP checksum used for non-VCS source '{src}'")
            elif not SHA256_LOWER_RE.match(digest):
                report.error(scope, f"invalid sha256sum '{digest}' for '{src}'")

    if meta["app_id"] not in pkgbuild:
        report.error(scope, f"PKGBUILD missing app id '{meta['app_id']}'")
    if "package()" not in pkgbuild:
        report.error(scope, "PKGBUILD missing package() function")
    if "farust-content/src" not in pkgbuild:
        report.error(scope, "PKGBUILD does not explicitly exclude content/farust-content/src")

    # Cross-check expected fixture artifacts if provided.
    if expected_artifacts is not None:
        if pkg_dir.name.endswith("-bin"):
            for arch, art_key in (("x86_64", "linux_x86_64_tar"), ("aarch64", "linux_aarch64_tar")):
                if art_key in expected_artifacts:
                    want_url = expected_artifacts[art_key]["url"]
                    want_sha = expected_artifacts[art_key]["sha256"].lower()
                    if si.get(f"source_{arch}") != [want_url]:
                        report.error(scope, f"source_{arch} mismatch: got {si.get(f'source_{arch}')}, want {[want_url]}")
                    if si.get(f"sha256sums_{arch}") != [want_sha]:
                        report.error(scope, f"sha256sums_{arch} mismatch")
        elif "source_tar" in expected_artifacts:
            want_url = expected_artifacts["source_tar"]["url"]
            want_sha = expected_artifacts["source_tar"]["sha256"].lower()
            srcs = si.get("source", [])
            if not any(want_url in s for s in srcs):
                report.error(scope, f"source package missing expected source URL '{want_url}'")
            if si.get("sha256sums") != [want_sha]:
                report.error(scope, f"source package sha256sums mismatch: got {si.get('sha256sums')}")

    # External offline tools (bash -n, makepkg --printsrcinfo, namcap).
    if shutil.which("bash"):
        report.record_tool("bash -n", True)
        res = subprocess.run(["bash", "-n", str(pkgbuild_path)], capture_output=True, text=True)
        if res.returncode != 0:
            report.error(scope, f"bash -n failed: {res.stderr.strip()}")
    else:
        report.record_tool("bash -n", False)

    if shutil.which("makepkg"):
        report.record_tool("makepkg --printsrcinfo", True)
        res = subprocess.run(
            ["makepkg", "--printsrcinfo"],
            cwd=str(pkg_dir),
            capture_output=True,
            text=True,
        )
        if res.returncode != 0:
            report.error(scope, f"makepkg --printsrcinfo failed: {res.stderr.strip()}")
        else:
            actual = res.stdout.strip()
            expected = srcinfo_text.strip()
            if actual != expected:
                report.error(
                    scope,
                    ".SRCINFO differs from `makepkg --printsrcinfo` output:\n"
                    f"--- generated ---\n{expected}\n--- makepkg ---\n{actual}",
                )
    else:
        report.record_tool("makepkg --printsrcinfo", False)

    if shutil.which("namcap"):
        report.record_tool("namcap", True)
        res = subprocess.run(["namcap", str(pkgbuild_path)], capture_output=True, text=True)
        for line in (res.stdout + "\n" + res.stderr).splitlines():
            if " E: " in line:
                report.error(scope, f"namcap error: {line.strip()}")
            elif " W: " in line:
                report.warn(scope, f"namcap warning: {line.strip()}")
    else:
        report.record_tool("namcap", False)


def validate_homebrew(
    hb_dir: Path,
    *,
    meta: dict[str, Any],
    expected_version: str | None,
    expected_artifacts: dict[str, dict[str, str]] | None,
    allow_local_urls: bool,
    report: ValidationReport,
) -> None:
    scope = "homebrew"
    slug = meta["package_slug"]
    formula_path = hb_dir / "Formula" / f"{slug}.rb"
    if not formula_path.is_file():
        report.error(scope, f"missing Formula/{slug}.rb")
        return

    text = formula_path.read_text(encoding="utf-8")
    check_common_text(scope, text, report, allow_local_urls=allow_local_urls)

    class_name = "".join(p.capitalize() for p in slug.split("-"))
    if f"class {class_name} < Formula" not in text:
        report.error(scope, f"missing 'class {class_name} < Formula'")

    # brew audit --strict desc rules
    m_desc = re.search(r'^\s*desc\s+"([^"]+)"', text, re.MULTILINE)
    if not m_desc:
        report.error(scope, "missing desc stanza")
    else:
        desc = m_desc.group(1)
        if len(desc) > 80:
            report.error(scope, f"desc exceeds 80 chars ({len(desc)})")
        if desc.endswith("."):
            report.error(scope, "desc must not end with a period (brew audit)")
        if desc.startswith(("A ", "An ", "The ", meta["game_name"])):
            report.error(scope, f"desc must not start with article or formula name: '{desc}'")

    m_home = re.search(r'^\s*homepage\s+"([^"]+)"', text, re.MULTILINE)
    if not m_home or m_home.group(1) != meta["homepage"]:
        report.error(scope, f"homepage mismatch (expected {meta['homepage']})")

    m_ver = re.search(r'^\s*version\s+"([^"]+)"', text, re.MULTILINE)
    if not m_ver:
        report.error(scope, "missing version stanza")
    elif expected_version is not None and m_ver.group(1) != expected_version:
        report.error(scope, f"version is '{m_ver.group(1)}', expected '{expected_version}'")

    if f'license "{meta["license_spdx"]}"' not in text:
        report.error(scope, f'missing license "{meta["license_spdx"]}"')

    urls = re.findall(r'^\s*url\s+"([^"]+)"', text, re.MULTILINE)
    shas = re.findall(r'^\s*sha256\s+"([^"]+)"', text, re.MULTILINE)
    if not urls or len(urls) != len(shas):
        report.error(scope, f"url ({len(urls)}) and sha256 ({len(shas)}) count mismatch")
    for sha in shas:
        if not SHA256_LOWER_RE.match(sha):
            report.error(scope, f"invalid lowercase sha256: '{sha}'")

    for stanza in ("def install", "def caveats", "test do"):
        if stanza not in text:
            report.error(scope, f"missing '{stanza}'")

    if f'bin.install "{meta["engine_name"]}"' not in text:
        report.error(scope, f'install missing bin.install "{meta["engine_name"]}"')
    if f'share/"{meta["engine_name"]}/content"' not in text:
        report.error(scope, "install missing bundled content package into share/farust/content")

    # Simple Ruby block balance check (works even when ruby binary is absent).
    openers = len(re.findall(r"^\s*(?:class\b|def\b|on_macos\b|on_linux\b|on_arm\b|on_intel\b|test\s+do\b)", text, re.MULTILINE))
    closers = len(re.findall(r"^\s*end\s*$", text, re.MULTILINE))
    if openers != closers:
        report.error(scope, f"unbalanced Ruby blocks: {openers} openers vs {closers} 'end'")

    if expected_artifacts is not None:
        pairs = set(zip(urls, shas))
        for art_key in ("darwin_arm64_tar", "darwin_x86_64_tar", "linux_aarch64_tar", "linux_x86_64_tar"):
            if art_key in expected_artifacts:
                want = (expected_artifacts[art_key]["url"], expected_artifacts[art_key]["sha256"].lower())
                if want not in pairs:
                    report.error(scope, f"missing expected ({art_key}) url+sha256 pair: {want}")

    if shutil.which("ruby"):
        report.record_tool("ruby -c", True)
        res = subprocess.run(["ruby", "-c", str(formula_path)], capture_output=True, text=True)
        if res.returncode != 0:
            report.error(scope, f"ruby -c failed: {res.stderr.strip()}")
    else:
        report.record_tool("ruby -c", False)


def validate_winget(
    wg_dir: Path,
    *,
    meta: dict[str, Any],
    expected_version: str | None,
    expected_artifacts: dict[str, dict[str, str]] | None,
    allow_local_urls: bool,
    report: ValidationReport,
) -> None:
    scope = "winget"
    pkg_id = meta["winget_package_id"]
    parts = pkg_id.split(".")
    base = wg_dir / "manifests" / parts[0][0].lower() / Path(*parts)
    if not base.is_dir():
        report.error(scope, f"missing manifest directory {base}")
        return

    ver_dirs = sorted(p for p in base.iterdir() if p.is_dir())
    if len(ver_dirs) != 1:
        report.error(scope, f"expected exactly 1 version directory under {base}, found {[p.name for p in ver_dirs]}")
        return
    vdir = ver_dirs[0]
    if expected_version is not None and vdir.name != expected_version:
        report.error(scope, f"version directory '{vdir.name}' != expected '{expected_version}'")

    files = {
        "version": vdir / f"{pkg_id}.yaml",
        "defaultLocale": vdir / f"{pkg_id}.locale.en-US.yaml",
        "installer": vdir / f"{pkg_id}.installer.yaml",
    }
    parsed: dict[str, dict[str, Any]] = {}
    for mtype, path in files.items():
        if not path.is_file():
            report.error(scope, f"missing {mtype} manifest: {path.name}")
            continue
        text = path.read_text(encoding="utf-8")
        check_common_text(f"{scope}/{path.name}", text, report, allow_local_urls=allow_local_urls)
        expected_schema = f"# yaml-language-server: $schema=https://aka.ms/winget-manifest.{mtype}.{WINGET_SCHEMA_VERSION}.schema.json"
        if not text.startswith(expected_schema):
            report.error(scope, f"{path.name} missing schema header '{expected_schema}'")
        try:
            doc = parse_simple_yaml(text)
        except Exception as exc:
            report.error(scope, f"{path.name} failed YAML parse: {exc}")
            continue
        if not isinstance(doc, dict):
            report.error(scope, f"{path.name} root must be a YAML mapping")
            continue
        parsed[mtype] = doc

    if len(parsed) != 3:
        return

    # Cross-file consistency
    for mtype, doc in parsed.items():
        if doc.get("PackageIdentifier") != pkg_id:
            report.error(scope, f"{mtype}: PackageIdentifier is {doc.get('PackageIdentifier')!r}, expected {pkg_id!r}")
        if doc.get("PackageVersion") != vdir.name:
            report.error(scope, f"{mtype}: PackageVersion is {doc.get('PackageVersion')!r}, expected {vdir.name!r}")
        if doc.get("ManifestType") != mtype:
            report.error(scope, f"{mtype}: ManifestType is {doc.get('ManifestType')!r}")
        if doc.get("ManifestVersion") != WINGET_SCHEMA_VERSION:
            report.error(scope, f"{mtype}: ManifestVersion is {doc.get('ManifestVersion')!r}")

    # Version manifest
    if parsed["version"].get("DefaultLocale") != "en-US":
        report.error(scope, "version manifest DefaultLocale must be 'en-US'")

    # DefaultLocale manifest
    loc = parsed["defaultLocale"]
    for req in ("PackageLocale", "Publisher", "PackageName", "License", "ShortDescription", "Description"):
        if not loc.get(req):
            report.error(scope, f"defaultLocale missing '{req}'")
    if loc.get("Publisher") != meta["publisher"]:
        report.error(scope, f"Publisher mismatch: {loc.get('Publisher')!r}")
    if loc.get("PackageName") != meta["game_name"]:
        report.error(scope, f"PackageName mismatch: {loc.get('PackageName')!r}")
    if loc.get("License") != meta["license_spdx"]:
        report.error(scope, f"License mismatch: {loc.get('License')!r}")
    if len(str(loc.get("ShortDescription", ""))) > 256:
        report.error(scope, "ShortDescription exceeds 256 chars")
    if "Forged Alliance" not in str(loc.get("Description", "")):
        report.error(scope, "Description must state Forged Alliance requirement")
    tags = loc.get("Tags")
    if not isinstance(tags, list) or not tags or len(tags) > 16:
        report.error(scope, f"Tags must be a non-empty list of <= 16 entries, got {tags!r}")

    # Installer manifest
    inst = parsed["installer"]
    if inst.get("InstallerType") not in ("wix", "msi"):
        report.error(scope, f"unexpected InstallerType: {inst.get('InstallerType')!r}")
    if inst.get("Scope") not in ("machine", "user"):
        report.error(scope, f"unexpected Scope: {inst.get('Scope')!r}")
    rdate = str(inst.get("ReleaseDate", ""))
    if not DATE_RE.match(rdate):
        report.error(scope, f"invalid ReleaseDate: {rdate!r}")

    arp = inst.get("AppsAndFeaturesEntries")
    if not isinstance(arp, list) or not arp:
        report.error(scope, "missing AppsAndFeaturesEntries")
    else:
        entry = arp[0]
        if entry.get("DisplayName") != meta["game_name"]:
            report.error(scope, f"ARP DisplayName mismatch: {entry.get('DisplayName')!r}")
        if entry.get("Publisher") != meta["publisher"]:
            report.error(scope, f"ARP Publisher mismatch: {entry.get('Publisher')!r}")
        uc = str(entry.get("UpgradeCode", ""))
        if not GUID_BRACED_RE.match(uc) or meta["msi_upgrade_code"] not in uc:
            report.error(scope, f"invalid ARP UpgradeCode: {uc!r}")
        want_msi_ver = parse_version(vdir.name).msi_version
        if str(entry.get("DisplayVersion")) != want_msi_ver:
            report.error(scope, f"ARP DisplayVersion is {entry.get('DisplayVersion')!r}, expected {want_msi_ver!r}")

    installers = inst.get("Installers")
    if not isinstance(installers, list) or not installers:
        report.error(scope, "Installers list is missing or empty")
        return

    seen_arches: set[str] = set()
    by_arch: dict[str, tuple[str, str]] = {}
    for item in installers:
        arch = item.get("Architecture")
        url = item.get("InstallerUrl")
        sha = item.get("InstallerSha256")
        if arch not in ("x64", "arm64", "x86"):
            report.error(scope, f"invalid installer Architecture: {arch!r}")
            continue
        if arch in seen_arches:
            report.error(scope, f"duplicate installer Architecture: {arch}")
        seen_arches.add(arch)
        if not isinstance(url, str) or not url.endswith(".msi"):
            report.error(scope, f"installer URL for {arch} must end with .msi: {url!r}")
        if not isinstance(sha, str) or not SHA256_UPPER_RE.match(sha):
            report.error(scope, f"InstallerSha256 for {arch} must be 64 uppercase hex chars: {sha!r}")
        by_arch[arch] = (str(url), str(sha))

    if expected_artifacts is not None:
        for arch, art_key in (("x64", "windows_x64_msi"), ("arm64", "windows_arm64_msi")):
            if art_key in expected_artifacts:
                want = (expected_artifacts[art_key]["url"], expected_artifacts[art_key]["sha256"].upper())
                if by_arch.get(arch) != want:
                    report.error(scope, f"installer {arch} mismatch: got {by_arch.get(arch)}, want {want}")


def validate_scoop(
    scoop_dir: Path,
    *,
    meta: dict[str, Any],
    expected_version: str | None,
    expected_artifacts: dict[str, dict[str, str]] | None,
    allow_local_urls: bool,
    report: ValidationReport,
) -> None:
    scope = "scoop"
    slug = meta["package_slug"]
    manifest_path = scoop_dir / "bucket" / f"{slug}.json"
    if not manifest_path.is_file():
        report.error(scope, f"missing bucket/{slug}.json")
        return

    text = manifest_path.read_text(encoding="utf-8")
    check_common_text(scope, text, report, allow_local_urls=allow_local_urls)
    try:
        doc = json.loads(text)
    except json.JSONDecodeError as exc:
        report.error(scope, f"invalid JSON: {exc}")
        return

    for key in ("version", "description", "homepage", "license", "notes", "architecture", "bin", "shortcuts", "checkver", "autoupdate"):
        if key not in doc:
            report.error(scope, f"missing required field '{key}'")

    if expected_version is not None and doc.get("version") != expected_version:
        report.error(scope, f"version is {doc.get('version')!r}, expected {expected_version!r}")

    if doc.get("homepage") != meta["homepage"]:
        report.error(scope, f"homepage mismatch: {doc.get('homepage')!r}")

    lic = doc.get("license")
    if not isinstance(lic, dict) or lic.get("identifier") != meta["license_spdx"]:
        report.error(scope, f"license mismatch: {lic!r}")

    notes = doc.get("notes")
    notes_text = " ".join(notes) if isinstance(notes, list) else str(notes or "")
    if "Forged Alliance" not in notes_text:
        report.error(scope, "notes must state Forged Alliance requirement")

    bins = doc.get("bin", [])
    for req_bin in (f"{meta['engine_name']}.exe", meta["windows_launcher_name"]):
        if req_bin not in bins:
            report.error(scope, f"bin missing '{req_bin}'")

    shortcuts = doc.get("shortcuts", [])
    if [meta["windows_launcher_name"], meta["game_name"]] not in shortcuts:
        report.error(scope, f"shortcuts missing [{meta['windows_launcher_name']!r}, {meta['game_name']!r}]")

    arch = doc.get("architecture")
    if not isinstance(arch, dict) or not arch:
        report.error(scope, "architecture must be a non-empty object")
        return

    for k, entry in arch.items():
        if k not in ("64bit", "32bit", "arm64"):
            report.error(scope, f"unknown Scoop architecture key '{k}'")
            continue
        if not isinstance(entry, dict):
            report.error(scope, f"architecture.{k} must be an object")
            continue
        if not str(entry.get("url", "")).endswith(".zip"):
            report.error(scope, f"architecture.{k}.url must end with .zip")
        if not SHA256_LOWER_RE.match(str(entry.get("hash", ""))):
            report.error(scope, f"architecture.{k}.hash must be 64 lowercase hex chars")
        if not entry.get("extract_dir"):
            report.error(scope, f"architecture.{k} missing extract_dir")

    autoupdate = doc.get("autoupdate", {})
    au_arch = autoupdate.get("architecture", {}) if isinstance(autoupdate, dict) else {}
    for k in arch:
        if k not in au_arch or "$version" not in str(au_arch[k].get("url", "")):
            report.error(scope, f"autoupdate.architecture.{k} missing $version URL template")

    if expected_artifacts is not None:
        for scoop_arch, art_key in (("64bit", "windows_x86_64_zip"), ("arm64", "windows_aarch64_zip")):
            if art_key in expected_artifacts:
                got = arch.get(scoop_arch, {})
                if got.get("url") != expected_artifacts[art_key]["url"]:
                    report.error(scope, f"{scoop_arch} url mismatch: got {got.get('url')!r}")
                if got.get("hash") != expected_artifacts[art_key]["sha256"].lower():
                    report.error(scope, f"{scoop_arch} hash mismatch")


def validate_flathub(
    fh_root: Path,
    *,
    meta: dict[str, Any],
    expected_version: str | None,
    expected_artifacts: dict[str, dict[str, str]] | None,
    expected_commit: str | None,
    allow_local_urls: bool,
    report: ValidationReport,
) -> None:
    scope = "flathub"
    appid = meta["app_id"]
    fh_dir = fh_root / appid
    yml_path = fh_dir / f"{appid}.yml"
    metainfo_path = fh_dir / f"{appid}.metainfo.xml"
    desktop_path = fh_dir / f"{appid}.desktop"
    fh_json_path = fh_dir / "flathub.json"

    for p in (yml_path, metainfo_path, desktop_path, fh_json_path):
        if not p.is_file():
            report.error(scope, f"missing {p.name}")
    if not all(p.is_file() for p in (yml_path, metainfo_path, desktop_path, fh_json_path)):
        return

    # 1. Flatpak manifest YAML
    yml_text = yml_path.read_text(encoding="utf-8")
    check_common_text(f"{scope}/{yml_path.name}", yml_text, report, allow_local_urls=allow_local_urls)
    try:
        fp = parse_simple_yaml(yml_text)
    except Exception as exc:
        report.error(scope, f"{yml_path.name} failed YAML parse: {exc}")
        fp = {}

    if not isinstance(fp, dict):
        report.error(scope, f"{yml_path.name} root must be a mapping")
        fp = {}

    if fp.get("app-id") != appid:
        report.error(scope, f"app-id is {fp.get('app-id')!r}, expected {appid!r}")
    if fp.get("runtime") != meta["flatpak_runtime"]:
        report.error(scope, f"runtime mismatch: {fp.get('runtime')!r}")
    if str(fp.get("runtime-version")) != str(meta["flatpak_runtime_version"]):
        report.error(scope, f"runtime-version mismatch: {fp.get('runtime-version')!r}")
    if fp.get("sdk") != meta["flatpak_sdk"]:
        report.error(scope, f"sdk mismatch: {fp.get('sdk')!r}")
    if fp.get("command") != meta["engine_name"]:
        report.error(scope, f"command mismatch: {fp.get('command')!r}")

    finish_args = fp.get("finish-args") or []
    forbidden_finish = ("--filesystem=host", "--filesystem=home", "--device=all", "--env=PATH=")
    for arg in finish_args:
        for bad in forbidden_finish:
            if str(arg).startswith(bad):
                report.error(scope, f"disallowed Flathub finish-arg: '{arg}'")

    modules = fp.get("modules") or []
    if not isinstance(modules, list) or not modules:
        report.error(scope, "Flatpak manifest missing modules")
    else:
        mod = modules[0]
        sources = mod.get("sources") or []
        has_upstream = False
        has_cargo_sources = False
        for src in sources:
            if isinstance(src, str) and src == "cargo-sources.json":
                has_cargo_sources = True
            elif isinstance(src, dict):
                stype = src.get("type")
                if stype == "dir":
                    report.error(scope, "Flathub manifest must not use 'type: dir' source")
                elif stype == "archive":
                    has_upstream = True
                    sha = str(src.get("sha256", ""))
                    if not SHA256_LOWER_RE.match(sha):
                        report.error(scope, f"invalid archive sha256: '{sha}'")
                    if expected_artifacts and "source_tar" in expected_artifacts:
                        if src.get("url") != expected_artifacts["source_tar"]["url"]:
                            report.error(scope, "archive url mismatch")
                        if sha != expected_artifacts["source_tar"]["sha256"].lower():
                            report.error(scope, "archive sha256 mismatch")
                elif stype == "git":
                    has_upstream = True
                    commit = str(src.get("commit", ""))
                    if not COMMIT_RE.match(commit):
                        report.error(scope, f"git source must pin a 40-hex commit, got '{commit}'")
                    if expected_commit and commit.lower() != expected_commit.lower():
                        report.error(scope, f"git commit mismatch: got {commit}, want {expected_commit}")
                    if expected_version and src.get("tag") != f"v{expected_version}":
                        report.error(scope, f"git tag mismatch: got {src.get('tag')!r}")
        if not has_upstream:
            report.error(scope, "Flatpak manifest missing upstream archive or git source")
        if not has_cargo_sources:
            report.error(scope, "Flatpak manifest missing cargo-sources.json for offline Rust build")

        cmds = " ".join(str(c) for c in (mod.get("build-commands") or []))
        if "cargo --offline" not in cmds:
            report.error(scope, "build-commands must use 'cargo --offline'")
        if "farust-content/src/*" not in cmds:
            report.error(scope, "build-commands must exclude farust-content/src/*")

    # 2. flathub.json
    try:
        fh_json = json.loads(fh_json_path.read_text(encoding="utf-8"))
        arches = fh_json.get("only-arches", [])
        if not isinstance(arches, list) or not arches or any(a not in ("x86_64", "aarch64") for a in arches):
            report.error(scope, f"flathub.json invalid only-arches: {arches!r}")
    except json.JSONDecodeError as exc:
        report.error(scope, f"flathub.json invalid JSON: {exc}")

    # 3. AppStream metainfo XML
    meta_text = metainfo_path.read_text(encoding="utf-8")
    check_common_text(f"{scope}/{metainfo_path.name}", meta_text, report, allow_local_urls=allow_local_urls)
    try:
        root = ET.fromstring(meta_text)
    except ET.ParseError as exc:
        report.error(scope, f"metainfo XML parse error: {exc}")
        root = None

    if root is not None:
        if root.tag != "component" or root.attrib.get("type") != "desktop-application":
            report.error(scope, "metainfo root must be <component type='desktop-application'>")
        if root.findtext("id") != appid:
            report.error(scope, f"metainfo <id> is {root.findtext('id')!r}, expected {appid!r}")
        if root.findtext("name") != meta["game_name"]:
            report.error(scope, f"metainfo <name> mismatch")
        summary = root.findtext("summary") or ""
        if not summary or summary.endswith("."):
            report.error(scope, f"metainfo <summary> missing or ends with period: {summary!r}")
        if root.findtext("metadata_license") != "CC0-1.0":
            report.error(scope, "metainfo <metadata_license> must be CC0-1.0")
        if root.findtext("project_license") != meta["license_spdx"]:
            report.error(scope, f"metainfo <project_license> mismatch: {root.findtext('project_license')!r}")
        url_types = {el.attrib.get("type"): el.text for el in root.findall("url")}
        for req_url in ("homepage", "bugtracker", "vcs-browser"):
            if not url_types.get(req_url, "").startswith("https://"):
                report.error(scope, f"metainfo missing https <url type='{req_url}'>")
        launch = root.find("launchable")
        if launch is None or launch.attrib.get("type") != "desktop-id" or launch.text != f"{appid}.desktop":
            report.error(scope, f"metainfo <launchable> must reference {appid}.desktop")
        if root.find("content_rating") is None:
            report.error(scope, "metainfo missing <content_rating>")
        releases = root.findall("./releases/release")
        if not releases:
            report.error(scope, "metainfo missing <releases><release>")
        else:
            rel = releases[0]
            rver = rel.attrib.get("version")
            rdate = rel.attrib.get("date", "")
            rtype = rel.attrib.get("type")
            if expected_version is not None:
                if rver != expected_version:
                    report.error(scope, f"metainfo release version is {rver!r}, expected {expected_version!r}")
                want_type = parse_version(expected_version).appstream_release_type
                if rtype != want_type:
                    report.error(scope, f"metainfo release type is {rtype!r}, expected {want_type!r}")
            if not DATE_RE.match(rdate):
                report.error(scope, f"metainfo release date invalid: {rdate!r}")

    # 4. Desktop file
    desk_text = desktop_path.read_text(encoding="utf-8")
    check_common_text(f"{scope}/{desktop_path.name}", desk_text, report, allow_local_urls=allow_local_urls)
    if not desk_text.startswith("[Desktop Entry]\n"):
        report.error(scope, "desktop file must start with [Desktop Entry]")
    desk_kv: dict[str, str] = {}
    for line in desk_text.splitlines()[1:]:
        if line.strip() and "=" in line:
            k, _, v = line.partition("=")
            desk_kv[k.strip()] = v.strip()
    expected_desk = {
        "Type": "Application",
        "Name": meta["game_name"],
        "Exec": meta["engine_name"],
        "Icon": appid,
        "StartupWMClass": appid,
        "Terminal": "false",
    }
    for k, v in expected_desk.items():
        if desk_kv.get(k) != v:
            report.error(scope, f"desktop {k} is {desk_kv.get(k)!r}, expected {v!r}")
    if not desk_kv.get("Categories", "").endswith(";"):
        report.error(scope, "desktop Categories must end with ';'")

    # External offline tools: appstreamcli & desktop-file-validate
    if shutil.which("appstreamcli"):
        report.record_tool("appstreamcli validate --no-net", True)
        res = subprocess.run(
            ["appstreamcli", "validate", "--no-net", str(metainfo_path)],
            capture_output=True,
            text=True,
        )
        if res.returncode != 0:
            report.error(scope, f"appstreamcli validate failed:\n{(res.stdout + res.stderr).strip()}")
    else:
        report.record_tool("appstreamcli validate --no-net", False)

    if shutil.which("desktop-file-validate"):
        report.record_tool("desktop-file-validate", True)
        res = subprocess.run(
            ["desktop-file-validate", str(desktop_path)],
            capture_output=True,
            text=True,
        )
        if res.returncode != 0:
            report.error(scope, f"desktop-file-validate failed:\n{(res.stdout + res.stderr).strip()}")
    else:
        report.record_tool("desktop-file-validate", False)


def validate_all(
    manifests_dir: Path,
    *,
    meta: dict[str, Any],
    expected_version: str | None = None,
    expected_artifacts: dict[str, dict[str, str]] | None = None,
    expected_commit: str | None = None,
    channels: list[str] | None = None,
    allow_local_urls: bool = False,
) -> ValidationReport:
    report = ValidationReport()
    if channels is None:
        summary_path = manifests_dir / "manifest-summary.json"
        if summary_path.is_file():
            summary = json.loads(summary_path.read_text(encoding="utf-8"))
            channels = list(summary.get("channels", ALL_CHANNELS))
            if expected_version is None:
                expected_version = summary.get("version")
            if expected_artifacts is None and isinstance(summary.get("artifacts"), dict):
                expected_artifacts = summary["artifacts"]
            if expected_commit is None:
                expected_commit = summary.get("commit")
        else:
            channels = [c for c in ALL_CHANNELS if (manifests_dir / c).is_dir()]

    if not channels:
        report.error("root", f"no channel directories found in {manifests_dir}")
        return report

    for ch in channels:
        report.channels_checked.append(ch)
        if ch == "aur":
            aur_root = manifests_dir / "aur"
            if not aur_root.is_dir():
                report.error("aur", "missing aur/ directory")
                continue
            pkg_dirs = sorted(p for p in aur_root.iterdir() if p.is_dir())
            if not pkg_dirs:
                report.error("aur", "no package directories inside aur/")
                continue
            for pdir in pkg_dirs:
                validate_aur_pkg(
                    pdir,
                    meta=meta,
                    expected_version=expected_version,
                    expected_artifacts=expected_artifacts,
                    allow_local_urls=allow_local_urls,
                    report=report,
                )
        elif ch == "homebrew":
            validate_homebrew(
                manifests_dir / "homebrew",
                meta=meta,
                expected_version=expected_version,
                expected_artifacts=expected_artifacts,
                allow_local_urls=allow_local_urls,
                report=report,
            )
        elif ch == "winget":
            validate_winget(
                manifests_dir / "winget",
                meta=meta,
                expected_version=expected_version,
                expected_artifacts=expected_artifacts,
                allow_local_urls=allow_local_urls,
                report=report,
            )
        elif ch == "scoop":
            validate_scoop(
                manifests_dir / "scoop",
                meta=meta,
                expected_version=expected_version,
                expected_artifacts=expected_artifacts,
                allow_local_urls=allow_local_urls,
                report=report,
            )
        elif ch == "flathub":
            validate_flathub(
                manifests_dir / "flathub",
                meta=meta,
                expected_version=expected_version,
                expected_artifacts=expected_artifacts,
                expected_commit=expected_commit,
                allow_local_urls=allow_local_urls,
                report=report,
            )
        else:
            report.error("root", f"unknown channel '{ch}'")

    return report


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    default_meta = Path(__file__).resolve().parent / "metadata.json"
    p = argparse.ArgumentParser(description="Validate generated distribution channel manifests offline.")
    p.add_argument("manifests_dir", type=Path, help="Output directory produced by generate_manifests.py")
    p.add_argument("--expected-version", help="Expected SemVer release version")
    p.add_argument("--expected-artifacts-json", type=Path, help="Fixture/release JSON map of expected URLs & SHA-256 sums")
    p.add_argument("--expected-commit", help="Expected 40-hex Git commit SHA")
    p.add_argument("--channels", help="Comma-separated subset of channels to validate (default: from summary/dir)")
    p.add_argument("--metadata", type=Path, default=default_meta, help="Path to metadata.json")
    p.add_argument("--allow-local-urls", action="store_true", help="Allow file:// URLs (for local makepkg tests)")
    return p.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    meta = load_metadata(args.metadata)
    expected_artifacts = None
    if args.expected_artifacts_json is not None:
        expected_artifacts = json.loads(args.expected_artifacts_json.read_text(encoding="utf-8"))
    channels = None
    if args.channels:
        channels = [c.strip().lower() for c in args.channels.split(",") if c.strip()]

    report = validate_all(
        args.manifests_dir,
        meta=meta,
        expected_version=args.expected_version,
        expected_artifacts=expected_artifacts,
        expected_commit=args.expected_commit,
        channels=channels,
        allow_local_urls=args.allow_local_urls,
    )

    print(f"Channels checked: {', '.join(report.channels_checked)}")
    print(f"External tools run: {', '.join(report.tools_run) or '(none)'}")
    print(f"External tools unavailable (skipped): {', '.join(report.tools_skipped) or '(none)'}")
    for w in report.warnings:
        print(f"WARNING: {w}")
    for e in report.errors:
        print(f"ERROR: {e}", file=sys.stderr)

    if report.errors:
        print(f"FAILED: {len(report.errors)} error(s)", file=sys.stderr)
        return 1
    print("OK: all offline schema and lint checks passed.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
