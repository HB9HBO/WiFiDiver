#!/bin/sh
# Baut WifiDiver.app (macOS): Programm, Info.plist mit Begründung für die Ortungsdienste,
# Ad-hoc-Signatur. Aufruf aus dem Repo-Hauptordner:
#   crates/wd-gui/packaging/macos/make-app.sh [ZIELORDNER]      (Standard: /Applications)
set -eu

DEST=${1:-/Applications}
ROOT=$(cd "$(dirname "$0")/../../../.." && pwd)
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
APP="$DEST/WifiDiver.app"

cd "$ROOT"
cargo build --release -p wd-gui

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/wifidiver "$APP/Contents/MacOS/wifidiver"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>WifiDiver</string>
  <key>CFBundleDisplayName</key><string>WifiDiver</string>
  <key>CFBundleIdentifier</key><string>io.github.hb9hbo.wifidiver</string>
  <key>CFBundleExecutable</key><string>wifidiver</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSLocationWhenInUseUsageDescription</key>
  <string>macOS gibt Netznamen (SSID) und Access-Point-Adressen (BSSID) beim WLAN-Scan nur mit Ortungsdiensten heraus. WifiDiver bestimmt keinen Standort.</string>
  <key>NSLocationUsageDescription</key>
  <string>macOS gibt Netznamen (SSID) und Access-Point-Adressen (BSSID) beim WLAN-Scan nur mit Ortungsdiensten heraus. WifiDiver bestimmt keinen Standort.</string>
</dict>
</plist>
PLIST

# Ad-hoc signieren (ohne Apple-Konto); nötig, damit macOS die Freigaben der App zuordnet
codesign --force --deep --sign - "$APP"

# Herstellerliste (IEEE OUI) für die Netztabelle, falls noch nicht vorhanden
OUI="$HOME/Library/Application Support/wifidiver/oui.txt"
if [ ! -s "$OUI" ]; then
    mkdir -p "$(dirname "$OUI")"
    curl -fsSL -o "$OUI" https://standards-oui.ieee.org/oui/oui.txt \
        || echo "Hinweis: Herstellerliste nicht geladen (ohne sie bleibt die Spalte Hersteller leer)"
fi

echo "Fertig: $APP"
