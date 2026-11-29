#!/bin/sh
# WifiDiver-Server bauen und als systemd-Benutzerdienst einrichten.
# Aufruf aus dem Projektverzeichnis: crates/wd-gui/packaging/install-server.sh
set -e
cd "$(dirname "$0")/../../.."

cargo build --release -p wd-gui
(cd crates/wd-gui && trunk build --release)

install -Dm755 target/release/wifidiver "$HOME/.local/bin/wifidiver"
web="$HOME/.local/share/wifidiver/web"
rm -rf "$web"
mkdir -p "$web"
cp -r crates/wd-gui/dist/. "$web/"
install -Dm644 crates/wd-gui/packaging/wifidiver-server.service \
    "$HOME/.config/systemd/user/wifidiver-server.service"
systemctl --user daemon-reload

cat <<TXT

Installiert. Weiter:
  systemctl --user enable --now wifidiver-server      # starten und beim Anmelden starten
  sudo loginctl enable-linger $USER                   # auch ohne Anmeldung (nach dem Booten)
  journalctl --user -u wifidiver-server -n 20         # Adresse mit Token, Fingerabdruck
Nach Änderungen am Code dieses Skript erneut ausführen und
  systemctl --user restart wifidiver-server
TXT
