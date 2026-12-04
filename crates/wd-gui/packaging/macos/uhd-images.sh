#!/bin/sh
# Lädt die FPGA-/Firmware-Images für USRPs (Standard: B200/B210) nach
#   ~/Library/Application Support/wifidiver/uhd-images
# Dort findet WifiDiver sie, und ein „brew upgrade uhd“ löscht sie nicht.
# Das Download-Skript von UHD braucht das Python-Modul „requests“; es wird in eine temporäre
# Umgebung installiert (das System-Python bleibt unverändert).
#   crates/wd-gui/packaging/macos/uhd-images.sh [TYP]     (TYP z.B. b2xx, usrp1, x3xx; Standard b2xx)
set -eu

TYPE=${1:-b2xx}
DEST="$HOME/Library/Application Support/wifidiver/uhd-images"
PREFIX=$(brew --prefix uhd 2>/dev/null || true)
SCRIPT=$(ls "$PREFIX"/lib/uhd/utils/uhd_images_downloader.py 2>/dev/null | head -1)
if [ -z "$SCRIPT" ]; then
    echo "uhd_images_downloader.py nicht gefunden – zuerst: brew install uhd" >&2
    exit 1
fi

VENV=$(mktemp -d)
trap 'rm -rf "$VENV"' EXIT
python3 -m venv "$VENV"
"$VENV/bin/pip" install -q requests
mkdir -p "$DEST"
"$VENV/bin/python" "$SCRIPT" -t "$TYPE" -i "$DEST"
echo "Images in: $DEST"
