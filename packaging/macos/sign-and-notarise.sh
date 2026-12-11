#!/usr/bin/env bash
# Phase 112: optional macOS Developer ID signing and Apple notarisation.
#
# Usage:
#   bash packaging/macos/sign-and-notarise.sh target/release/farust
#
# Runs only when signing secrets are present in the environment; exits 0 cleanly
# when they are unset (no certificates configured yet). Never prints secret values.
#
# Signing secrets (all three required to sign):
#   APPLE_CERT_P12_BASE64   Base64-encoded Developer ID Application .p12 certificate
#   APPLE_CERT_PASSWORD     Password for the .p12 certificate
#   APPLE_SIGNING_IDENTITY  Signing identity, e.g. "Developer ID Application: Name (TEAMID)"
#
# Notarisation secrets (optional; all three required to notarise after signing):
#   APPLE_ID                Apple ID email for notarytool
#   APPLE_APP_PASSWORD      App-specific password for notarytool
#   APPLE_TEAM_ID           10-character Apple Developer Team ID
set -euo pipefail

if [[ $# -lt 1 ]]; then
  echo "usage: $0 <file> [<file> ...]" >&2
  exit 2
fi

missing_sign=()
[[ -n "${APPLE_CERT_P12_BASE64:-}" ]] || missing_sign+=(APPLE_CERT_P12_BASE64)
[[ -n "${APPLE_CERT_PASSWORD:-}" ]] || missing_sign+=(APPLE_CERT_PASSWORD)
[[ -n "${APPLE_SIGNING_IDENTITY:-}" ]] || missing_sign+=(APPLE_SIGNING_IDENTITY)

# Fail closed: no secret at all means "signing not set up yet" and is skipped; some but not all
# of them is a misconfiguration and must not quietly ship an unsigned or un-notarised build.
if [[ ${#missing_sign[@]} -eq 3 ]]; then
  for v in APPLE_ID APPLE_APP_PASSWORD APPLE_TEAM_ID; do
    if [[ -n "${!v:-}" ]]; then
      echo "[sign] $v is set but the signing secrets are not; refusing to continue." >&2
      exit 1
    fi
  done
  echo "[sign] macOS signing secrets not configured; skipping codesign and notarisation."
  exit 0
fi
if [[ ${#missing_sign[@]} -gt 0 ]]; then
  echo "[sign] macOS signing partly configured (unset: ${missing_sign[*]}); refusing to continue." >&2
  exit 1
fi

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "[sign] macOS signing requested on non-Darwin host ($(uname -s)); aborting." >&2
  exit 1
fi

for target in "$@"; do
  if [[ ! -e "$target" ]]; then
    echo "[sign] target not found: $target" >&2
    exit 1
  fi
done

tmp_dir="$(mktemp -d)"
chmod 700 "$tmp_dir"
keychain="$tmp_dir/frontier-rift-signing.keychain-db"
cert_p12="$tmp_dir/cert.p12"
keychain_pw="$(openssl rand -hex 24)"

prev_keychains=()
while IFS= read -r line; do
  trimmed="$(echo "$line" | sed -E 's/^[[:space:]]*"?([^"]+)"?[[:space:]]*$/\1/')"
  [[ -n "$trimmed" ]] && prev_keychains+=("$trimmed")
done < <(security list-keychains -d user)

cleanup() {
  security delete-keychain "$keychain" >/dev/null 2>&1 || true
  if [[ ${#prev_keychains[@]} -gt 0 ]]; then
    security list-keychains -d user -s "${prev_keychains[@]}" >/dev/null 2>&1 || true
  fi
  rm -rf "$tmp_dir"
}
trap cleanup EXIT

if base64 --decode </dev/null >/dev/null 2>&1; then
  printf '%s' "$APPLE_CERT_P12_BASE64" | base64 --decode > "$cert_p12"
else
  printf '%s' "$APPLE_CERT_P12_BASE64" | base64 -D > "$cert_p12"
fi
chmod 600 "$cert_p12"

security create-keychain -p "$keychain_pw" "$keychain"
security set-keychain-settings -lut 21600 "$keychain"
security unlock-keychain -p "$keychain_pw" "$keychain"
security list-keychains -d user -s "$keychain" "${prev_keychains[@]}"
security import "$cert_p12" \
  -k "$keychain" \
  -P "$APPLE_CERT_PASSWORD" \
  -T /usr/bin/codesign \
  -T /usr/bin/security >/dev/null
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$keychain_pw" "$keychain" >/dev/null

for target in "$@"; do
  echo "[sign] codesign: $target"
  codesign --force --options runtime --timestamp \
    --keychain "$keychain" \
    --sign "$APPLE_SIGNING_IDENTITY" \
    "$target"
  codesign --verify --deep --strict --verbose=2 "$target"
done

missing_notary=()
[[ -n "${APPLE_ID:-}" ]] || missing_notary+=(APPLE_ID)
[[ -n "${APPLE_APP_PASSWORD:-}" ]] || missing_notary+=(APPLE_APP_PASSWORD)
[[ -n "${APPLE_TEAM_ID:-}" ]] || missing_notary+=(APPLE_TEAM_ID)

if [[ ${#missing_notary[@]} -eq 3 ]]; then
  echo "[sign] notarisation secrets not configured; signed but not notarised."
  exit 0
fi
if [[ ${#missing_notary[@]} -gt 0 ]]; then
  echo "[sign] notarisation partly configured (unset: ${missing_notary[*]}); refusing to continue." >&2
  exit 1
fi

idx=0
for target in "$@"; do
  idx=$((idx + 1))
  zip_path="$tmp_dir/notarise-${idx}.zip"
  ditto -c -k --keepParent "$target" "$zip_path"
  echo "[sign] notarytool submit: $target"
  xcrun notarytool submit "$zip_path" \
    --apple-id "$APPLE_ID" \
    --password "$APPLE_APP_PASSWORD" \
    --team-id "$APPLE_TEAM_ID" \
    --wait
  case "$target" in
    *.app|*.dmg|*.pkg)
      xcrun stapler staple "$target"
      ;;
    *)
      # Bare Mach-O executables cannot be stapled; Apple stores the ticket by CDHash online.
      echo "[sign] notarised bare binary (ticket stored online by CDHash): $target"
      ;;
  esac
done
