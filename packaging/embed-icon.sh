#!/usr/bin/env bash
# Regenerate packaging/pitagames.svg from the shipped mascot PNG.
#
# Only a raster of the brand mark exists (the designer's mascot), and the icon
# theme installs a single file at hicolor/scalable/apps/pitagames.svg. This
# script embeds assets/branding/pita-launcher-mascot-256.png into that SVG as a
# data URL so `Icon=pitagames` keeps resolving. Run it after replacing the PNG.
#
# Usage: packaging/embed-icon.sh   (from the repository root)
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
png="$root/assets/branding/pita-launcher-mascot-256.png"
svg="$root/packaging/pitagames.svg"

if [ ! -f "$png" ]; then
  echo "missing $png" >&2
  exit 1
fi

# `base64 -w0` on GNU coreutils; `base64 -i` on BSD. Produce one unwrapped line.
b64=$(base64 <"$png" | tr -d '\n')

cat >"$svg" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!--
  Pita Launcher theme icon.

  The brand mark is a raster (the designer's mascot); no vector exists. The
  PNG below is \`assets/branding/pita-launcher-mascot-256.png\` embedded as a
  data URL, so \`Icon=pitagames\` still resolves against this single file at
  \`hicolor/scalable/apps/pitagames.svg\` (see AGENTS.md, docs/m1-packaging.md
  and ADR-0032). The window and tray icons decode the same PNG at runtime
  (crates/app/src/icon.rs). Regenerate this file with
  \`packaging/embed-icon.sh\` after replacing the PNG.
-->
<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="256" height="256" viewBox="0 0 256 256" role="img" aria-label="Pita Launcher">
  <image x="0" y="0" width="256" height="256" preserveAspectRatio="xMidYMid meet" xlink:href="data:image/png;base64,$b64"/>
</svg>
EOF

echo "wrote $svg"
