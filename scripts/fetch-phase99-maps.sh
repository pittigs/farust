#!/usr/bin/env bash
# Phase 99: Reproducibly fetch and SHA-256-verify the 10 pinned FA community script maps
# into a git-ignored directory (default: fa-unpack/community-maps).
#
# Third-party map files are never committed to the repository.
set -euo pipefail

OUT_DIR="${1:-fa-unpack/community-maps}"
ZIPS_DIR="${OUT_DIR}/zips"
mkdir -p "${ZIPS_DIR}"

# Format: "<id> <zip_name> <sha256>"
MAPS=(
  "survival_5thdimension.v0001 survival_5thdimension.v0001.zip d2bdaf7a655dff47372b1789c8f3279527391382b2c49551487bd696f7efb0f3"
  "survival_5th_dimension_center_ee.v0007 survival_5th_dimension_center_ee.v0007.zip a3dbb7414d6e34dbffa590b2127b250ba15f242a39cdffbe0233f188949d01a0"
  "survival_extreme.v0002 survival_extreme.v0002.zip da75be5dd66cdfd9270ffbe09bf4fb1006d67e8020fa73a7644d88d6d54bf561"
  "survival_horde.v0005 survival_horde.v0005.zip 8f5ef4a9b0a0d07b196eedee2114c32805602b9fe981f194be075bc43f1db142"
  "survival_horde_ee.v0021 survival_horde_ee.v0021.zip f4970afdf84dd040478a40737ebb1949db1adb5ead963e6e94d433774ee13da6"
  "aeon_illuminate_survival.v0011 aeon_illuminate_survival.v0011.zip ee5e79ada3640174e3e0ef58f6c5002a6b25d74b522e5fffd1eb4b53a633d602"
  "beach_survival_ee.v0005 beach_survival_ee.v0005.zip e8b7dae9c884218a4225659e562aed938f5f901f17d41fddb1368eafff2a2dcb"
  "survival_versus.v0028 survival_versus.v0028.zip 6054adc8049ac20e9d0b9fc0ff6a8a0d6bd0493dd2664fdaf2035b021201ad2a"
  "adaptive_canis_river.v0001 adaptive_canis_river.v0001.zip 75398bdda45fa6603218d2948085fd8342453f177c53de7c84dad47b68a506cc"
  "faf_coop_theban_colony.v0001 faf_coop_theban_colony.v0001.zip 394885e08e860054f750fde29b9790ce1b88d949cefb1cddd19b14bb838175ad"
)

for entry in "${MAPS[@]}"; do
  read -r id zip sha <<< "${entry}"
  zip_path="${ZIPS_DIR}/${zip}"
  url="https://content.faforever.com/maps/${zip}"

  if [[ ! -f "${zip_path}" ]]; then
    echo "Downloading ${url}..."
    curl -fsSL -o "${zip_path}.part" "${url}"
    mv "${zip_path}.part" "${zip_path}"
  fi

  actual="$(sha256sum "${zip_path}" | awk '{print $1}')"
  if [[ "${actual}" != "${sha}" ]]; then
    echo "ERROR: SHA-256 mismatch for ${zip}: expected ${sha}, got ${actual}" >&2
    rm -f "${zip_path}"
    exit 1
  fi

  dest="${OUT_DIR}/${id}"
  if ! find "${dest}" -maxdepth 1 -iname '*_scenario.lua' -quit 2>/dev/null | grep -q .; then
    rm -rf "${dest}"
    tmp_dir="$(mktemp -d)"
    unzip -q "${zip_path}" -d "${tmp_dir}"
    # Flatten single top-level directory if present.
    entries=("${tmp_dir}"/*)
    if [[ ${#entries[@]} -eq 1 && -d "${entries[0]}" ]]; then
      mv "${entries[0]}" "${dest}"
    else
      mv "${tmp_dir}" "${dest}"
    fi
    rm -rf "${tmp_dir}"
  fi
  echo "OK  ${id} (${sha:0:12}..)"
done

echo "All ${#MAPS[@]} Phase 99 community maps ready in ${OUT_DIR}."
