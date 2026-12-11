#!/usr/bin/env python3
"""Phase 112: offline test suite for distribution channel manifest generation and validation."""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

CHANNELS_DIR = Path(__file__).resolve().parent
REPO_ROOT = CHANNELS_DIR.parent.parent
if str(CHANNELS_DIR) not in sys.path:
    sys.path.insert(0, str(CHANNELS_DIR))

import generate_manifests as gen  # noqa: E402
import validate_manifests as val  # noqa: E402


def fake_sha(seed: str) -> str:
    return hashlib.sha256(seed.encode("utf-8")).hexdigest()


def make_fixture_artifacts(version: str, base_url: str) -> dict[str, dict[str, str]]:
    out: dict[str, dict[str, str]] = {}
    for key, pattern in gen.ARTIFACT_PATTERNS.items():
        fname = pattern.format(version=version)
        out[key] = {
            "url": f"{base_url}/{fname}",
            "sha256": fake_sha(f"{version}:{key}"),
            "filename": fname,
        }
    out["source_tar"] = {
        "url": f"{base_url}/farust-{version}-src.tar.gz",
        "sha256": fake_sha(f"{version}:source_tar"),
        "filename": f"farust-{version}-src.tar.gz",
    }
    return out


class ChannelManifestTests(unittest.TestCase):
    def setUp(self) -> None:
        self.meta = gen.load_metadata(CHANNELS_DIR / "metadata.json")
        self.tmp = Path(tempfile.mkdtemp(prefix="farust-channels-test-"))

    def tearDown(self) -> None:
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_fixture_prerelease_all_channels_archive_source(self) -> None:
        version = "0.0.0-fixture.1"
        base_url = f"https://example.invalid/pittigs/farust/releases/download/v{version}"
        artifacts = make_fixture_artifacts(version, base_url)
        art_json = self.tmp / "fixture.json"
        art_json.write_text(json.dumps(artifacts, indent=2), encoding="utf-8")
        out_dir = self.tmp / "out"

        rc = gen.main([
            "--version", version,
            "--artifacts-json", str(art_json),
            "--release-date", "2026-12-11",
            "--require-all-arches",
            "--out", str(out_dir),
        ])
        self.assertEqual(rc, 0)

        report = val.validate_all(
            out_dir,
            meta=self.meta,
            expected_version=version,
            expected_artifacts=artifacts,
        )
        self.assertEqual(report.errors, [], "\n".join(report.errors))
        self.assertEqual(set(report.channels_checked), set(gen.ALL_CHANNELS))

        # Spot-check version/URL/hash mapping details across all 5 channels.
        bin_pkgbuild = (out_dir / "aur" / "frontier-rift-bin" / "PKGBUILD").read_text(encoding="utf-8")
        self.assertIn("pkgver=0.0.0_fixture.1", bin_pkgbuild)
        self.assertIn("_relver='0.0.0-fixture.1'", bin_pkgbuild)
        self.assertIn(artifacts["linux_x86_64_tar"]["sha256"], bin_pkgbuild)
        self.assertIn(artifacts["linux_aarch64_tar"]["sha256"], bin_pkgbuild)

        src_pkgbuild = (out_dir / "aur" / "frontier-rift" / "PKGBUILD").read_text(encoding="utf-8")
        self.assertIn(artifacts["source_tar"]["url"], src_pkgbuild)
        self.assertIn(artifacts["source_tar"]["sha256"], src_pkgbuild)

        formula = (out_dir / "homebrew" / "Formula" / "frontier-rift.rb").read_text(encoding="utf-8")
        for key in ("darwin_arm64_tar", "darwin_x86_64_tar", "linux_aarch64_tar", "linux_x86_64_tar"):
            self.assertIn(artifacts[key]["url"], formula)
            self.assertIn(artifacts[key]["sha256"], formula)

        wg_dir = out_dir / "winget" / "manifests" / "f" / "FrontierRift" / "FrontierRift" / version
        wg_inst = (wg_dir / "FrontierRift.FrontierRift.installer.yaml").read_text(encoding="utf-8")
        self.assertIn("DisplayVersion: 0.0.0", wg_inst)
        self.assertIn(artifacts["windows_x64_msi"]["sha256"].upper(), wg_inst)
        self.assertIn(artifacts["windows_arm64_msi"]["sha256"].upper(), wg_inst)

        scoop = json.loads((out_dir / "scoop" / "bucket" / "frontier-rift.json").read_text(encoding="utf-8"))
        self.assertEqual(scoop["version"], version)
        self.assertEqual(scoop["architecture"]["64bit"]["hash"], artifacts["windows_x86_64_zip"]["sha256"])
        self.assertEqual(scoop["architecture"]["arm64"]["hash"], artifacts["windows_aarch64_zip"]["sha256"])

        metainfo = (out_dir / "flathub" / self.meta["app_id"] / f"{self.meta['app_id']}.metainfo.xml").read_text(encoding="utf-8")
        self.assertIn('version="0.0.0-fixture.1" date="2026-12-11" type="development"', metainfo)

    def test_dist_dir_and_git_commit_stable_release(self) -> None:
        version = "9.9.9"
        commit = "0123456789abcdef0123456789abcdef01234567"
        dist_dir = self.tmp / "dist"
        dist_dir.mkdir()
        expected: dict[str, dict[str, str]] = {}
        base_url = f"https://example.invalid/pittigs/farust/releases/download/v{version}"
        for key, pattern in gen.ARTIFACT_PATTERNS.items():
            fname = pattern.format(version=version)
            payload = f"fixture-bytes:{key}:{version}".encode("utf-8")
            (dist_dir / fname).write_bytes(payload)
            expected[key] = {
                "url": f"{base_url}/{fname}",
                "sha256": hashlib.sha256(payload).hexdigest(),
            }

        out_dir = self.tmp / "out-dist"
        sums_path = self.tmp / "SHA256SUMS.txt"
        rc = gen.main([
            "--version", version,
            "--dist-dir", str(dist_dir),
            "--base-url", base_url,
            "--commit", commit,
            "--release-date", "2026-12-11",
            "--checksums-out", str(sums_path),
            "--require-all-arches",
            "--out", str(out_dir),
        ])
        self.assertEqual(rc, 0)
        self.assertTrue(sums_path.is_file())

        sums_text = sums_path.read_text(encoding="utf-8")
        for key, info in expected.items():
            fname = gen.ARTIFACT_PATTERNS[key].format(version=version)
            self.assertIn(f"{info['sha256']}  {fname}\n", sums_text)

        report = val.validate_all(
            out_dir,
            meta=self.meta,
            expected_version=version,
            expected_artifacts=expected,
            expected_commit=commit,
        )
        self.assertEqual(report.errors, [], "\n".join(report.errors))

        # Stable release marks AppStream release type="stable" and Flathub uses git+commit.
        fh_dir = out_dir / "flathub" / self.meta["app_id"]
        metainfo = (fh_dir / f"{self.meta['app_id']}.metainfo.xml").read_text(encoding="utf-8")
        self.assertIn('version="9.9.9" date="2026-12-11" type="stable"', metainfo)
        fp_yml = (fh_dir / f"{self.meta['app_id']}.yml").read_text(encoding="utf-8")
        self.assertIn("type: git", fp_yml)
        self.assertIn(f"commit: {commit}", fp_yml)

    def test_builtin_yaml_fallback_without_pyyaml(self) -> None:
        version = "0.0.0-fixture.2"
        base_url = f"https://example.invalid/releases/v{version}"
        artifacts = make_fixture_artifacts(version, base_url)
        art_json = self.tmp / "fixture.json"
        art_json.write_text(json.dumps(artifacts), encoding="utf-8")
        out_dir = self.tmp / "out-noyaml"

        gen.main([
            "--version", version,
            "--artifacts-json", str(art_json),
            "--release-date", "2026-12-11",
            "--out", str(out_dir),
        ])

        # Force fallback pure-stdlib YAML parser and confirm full validation passes.
        with mock.patch.object(val, "_pyyaml", None):
            report = val.validate_all(
                out_dir,
                meta=self.meta,
                expected_version=version,
                expected_artifacts=artifacts,
            )
        self.assertEqual(report.errors, [], "\n".join(report.errors))

    def test_generator_rejects_bad_inputs(self) -> None:
        with self.assertRaises(ValueError):
            gen.parse_version("v1.0.0")
        with self.assertRaises(ValueError):
            gen.parse_version("1.0")
        with self.assertRaises(ValueError):
            gen.parse_version("256.0.0").msi_version
        with self.assertRaises(ValueError):
            gen.validate_sha256("not-a-hash", "test")
        with self.assertRaises(ValueError):
            gen.validate_url("file:///tmp/x.tar.gz", "test", allow_local_urls=False)
        self.assertEqual(
            gen.validate_url("file:///tmp/x.tar.gz", "test", allow_local_urls=True),
            "file:///tmp/x.tar.gz",
        )

    def test_validator_catches_tampered_manifests(self) -> None:
        version = "0.0.0-fixture.3"
        base_url = f"https://example.invalid/releases/v{version}"
        artifacts = make_fixture_artifacts(version, base_url)
        art_json = self.tmp / "fixture.json"
        art_json.write_text(json.dumps(artifacts), encoding="utf-8")
        out_dir = self.tmp / "out-tamper"

        gen.main([
            "--version", version,
            "--artifacts-json", str(art_json),
            "--release-date", "2026-12-11",
            "--out", str(out_dir),
        ])

        # 1. Tamper with winget SHA-256 casing (lowercase instead of uppercase).
        wg_inst = (
            out_dir / "winget" / "manifests" / "f" / "FrontierRift" / "FrontierRift"
            / version / "FrontierRift.FrontierRift.installer.yaml"
        )
        wg_inst.write_text(
            wg_inst.read_text(encoding="utf-8").replace(
                artifacts["windows_x64_msi"]["sha256"].upper(),
                artifacts["windows_x64_msi"]["sha256"].lower(),
            ),
            encoding="utf-8",
        )
        # 2. Tamper with Flathub manifest to sneak in `type: dir` and `--filesystem=host`.
        fp_yml = out_dir / "flathub" / self.meta["app_id"] / f"{self.meta['app_id']}.yml"
        fp_yml.write_text(
            fp_yml.read_text(encoding="utf-8")
            .replace("type: archive", "type: dir")
            .replace("--device=dri", "--filesystem=host"),
            encoding="utf-8",
        )
        # 3. Tamper with Scoop JSON to reference an FA asset.
        scoop_json = out_dir / "scoop" / "bucket" / "frontier-rift.json"
        scoop_json.write_text(
            scoop_json.read_text(encoding="utf-8").replace("farust.exe", "units.scd"),
            encoding="utf-8",
        )
        # 4. Tamper with AUR .SRCINFO hash.
        srcinfo = out_dir / "aur" / "frontier-rift-bin" / ".SRCINFO"
        srcinfo.write_text(
            srcinfo.read_text(encoding="utf-8").replace(
                artifacts["linux_x86_64_tar"]["sha256"],
                "0" * 64,
            ),
            encoding="utf-8",
        )

        report = val.validate_all(
            out_dir,
            meta=self.meta,
            expected_version=version,
            expected_artifacts=artifacts,
        )
        joined = "\n".join(report.errors)
        self.assertIn("[winget]", joined)
        self.assertIn("uppercase", joined)
        self.assertIn("[flathub]", joined)
        self.assertIn("type: dir", joined)
        self.assertIn("--filesystem=host", joined)
        self.assertIn("[scoop]", joined)
        self.assertIn("units.scd", joined)
        self.assertIn("[aur/frontier-rift-bin]", joined)

    def test_macos_signing_script_skips_cleanly_without_secrets(self) -> None:
        script = REPO_ROOT / "packaging" / "macos" / "sign-and-notarise.sh"
        env = {
            k: v for k, v in os.environ.items()
            if not k.startswith("APPLE_")
        }
        dummy = self.tmp / "farust"
        dummy.write_bytes(b"dummy")
        res = subprocess.run(
            ["bash", str(script), str(dummy)],
            env=env,
            capture_output=True,
            text=True,
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn("skipping codesign", res.stdout)

    def test_windows_signing_script_skips_cleanly_without_secrets(self) -> None:
        if not shutil.which("pwsh"):
            self.skipTest("pwsh not installed")
        script = REPO_ROOT / "packaging" / "windows" / "sign.ps1"
        env = {
            k: v for k, v in os.environ.items()
            if not k.startswith("WINDOWS_")
        }
        dummy = self.tmp / "farust.exe"
        dummy.write_bytes(b"dummy")
        res = subprocess.run(
            ["pwsh", "-NoProfile", "-File", str(script), str(dummy)],
            env=env,
            capture_output=True,
            text=True,
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn("skipping Authenticode signing", res.stdout)

    def test_signing_scripts_fail_closed_when_partly_configured(self) -> None:
        # A dummy value, not a key: the scripts must refuse before decoding or using it, and must
        # never print it.
        dummy_value = "dummy-value-for-test-not-a-secret"
        cases = [
            (["bash", str(REPO_ROOT / "packaging" / "macos" / "sign-and-notarise.sh")], "APPLE_",
             {"APPLE_CERT_P12_BASE64": dummy_value}),
            (["bash", str(REPO_ROOT / "packaging" / "macos" / "sign-and-notarise.sh")], "APPLE_",
             {"APPLE_ID": dummy_value}),
        ]
        if shutil.which("pwsh"):
            cases.append((
                ["pwsh", "-NoProfile", "-File", str(REPO_ROOT / "packaging" / "windows" / "sign.ps1")],
                "WINDOWS_",
                {"WINDOWS_CERT_PFX_BASE64": dummy_value},
            ))
        dummy = self.tmp / "farust"
        dummy.write_bytes(b"dummy")
        for cmd, prefix, extra in cases:
            env = {k: v for k, v in os.environ.items() if not k.startswith(prefix)}
            env.update(extra)
            res = subprocess.run([*cmd, str(dummy)], env=env, capture_output=True, text=True)
            self.assertNotEqual(res.returncode, 0, f"{cmd[-1]} with {list(extra)} must fail closed")
            self.assertIn("refusing to continue", res.stdout + res.stderr)
            self.assertNotIn(dummy_value, res.stdout + res.stderr)


if __name__ == "__main__":
    unittest.main()
