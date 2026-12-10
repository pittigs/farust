#!/usr/bin/env bash
# Phase 167: regenerates the WixUI bitmaps of the Windows installer from the branding assets
# (ImageMagick). Committed output, so Windows CI needs no image tools:
#   dialog.bmp  493x312  Welcome / Exit dialogs: dark brand panel (left 164 px), white text area
#   banner.bmp  493x58   top banner of the inner dialogs: white, emblem on the right
set -euo pipefail
cd "$(dirname "$0")/../.."
out=packaging/windows
b=assets/branding
magick -size 493x312 xc:white \
  \( -size 164x312 gradient:'#1b1a18-#0c0d10' \) -geometry +0+0 -composite \
  \( "$b/logo.png" -resize 148x \) -gravity northwest -geometry +8+64 -composite \
  -alpha off -type truecolor "BMP3:$out/dialog.bmp"
magick -size 493x58 xc:white \
  \( "$b/icons/icon-48.png" \) -gravity east -geometry +8+0 -composite \
  -alpha off -type truecolor "BMP3:$out/banner.bmp"
echo "$out/dialog.bmp $out/banner.bmp"
