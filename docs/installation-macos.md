# WifiDiver auf macOS installieren

Getestet auf einem MacBook Pro (Apple M3) mit macOS 26 (Tahoe); laufen sollte es ab macOS 13.
WifiDiver wird auf dem Mac selbst aus dem Quellcode gebaut und als `WifiDiver.app` installiert.

## Was unter macOS geht

| Funktion | macOS |
|---|---|
| Spektrum, Wasserfall, Signalerkennung, Dichte | ✅ |
| SDR: HackRF One (USB), USRP/UHD (USB), E310 (Netz) | ✅ |
| WLAN-Scan (Netztabelle, Kanalgraph, Details, Signalverlauf) | ✅ über CoreWLAN, braucht die Freigabe der **Ortungsdienste** |
| Verbindung (Signal, Rauschen, SNR, Senderate, Kanal) | ✅ (weniger Werte als unter Linux) |
| Monitormodus, Angriffserkennung | ❌ – geht unter macOS nicht; dafür mit einem Linux-Server verbinden (siehe unten) |
| Server-Modus | nicht vorgesehen (Linux) |

## 1. Werkzeuge (einmalig)

Im Terminal:

```
xcode-select --install          # Command Line Tools (Compiler, git) – oder ein volles Xcode
/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh     # Rust (rustup), Vorgaben übernehmen
```

Danach ein neues Terminal öffnen (damit `cargo` und `brew` im Suchpfad sind) und prüfen:

```
cargo --version
brew --version
```

## 2. SDR-Treiber (je nach Gerät)

**HackRF One:**

```
brew install hackrf             # hackrf_sweep
```

**USRP (B200/B210 u.a.):** Empfohlen ist UHD aus [MacPorts](https://www.macports.org/install.php)
(Version 3.15). Das UHD 4.11 von Homebrew konnte auf einem MacBook M3 mit macOS 26 das FPGA eines
B210 nicht laden (Fehler „fx3 is in state 5“); mit MacPorts lief er sofort.

```
sudo port install uhd
sudo python3 /opt/local/share/uhd/utils/uhd_images_downloader.py -t b2xx   # FPGA-/Firmware-Images
```

(Fehlt dem Download-Skript das Modul `requests`: `sudo port install py310-requests` und das Skript
mit `/opt/local/bin/python3.10` aufrufen.) WifiDiver findet die MacPorts-Bibliothek
`/opt/local/lib/libuhd.dylib` selbst und nimmt die dazu passenden Images aus
`/opt/local/share/uhd/images`.

Mit Homebrew (`brew install uhd`) lädt `crates/wd-gui/packaging/macos/uhd-images.sh` die Images nach
`~/Library/Application Support/wifidiver/uhd-images` (das Download-Programm von Homebrew liegt nicht
im Suchpfad und braucht `requests`). Sind Homebrew- und MacPorts-UHD installiert, nimmt WifiDiver
Homebrew – dann Homebrew-UHD entfernen (`brew uninstall uhd`) oder WifiDiver aus dem Terminal mit
`WIFIDIVER_LIBUHD=/opt/local/lib/libuhd.dylib` starten.

Prüfen, ob das USRP erkannt wird: `uhd_find_devices`, danach `uhd_usrp_probe` (lädt das FPGA).

Für den E310 ist am Mac nichts nötig – er wird über das Netz angesprochen (Einrichtung des Geräts:
[README](../README.md#e310-über-das-netz)).

## 3. WifiDiver bauen und installieren

```
git clone https://github.com/HB9HBO/WiFiDiver.git ~/wifidiver
cd ~/wifidiver
crates/wd-gui/packaging/macos/make-app.sh
```

Das Skript baut das Programm (beim ersten Mal einige Minuten), legt `/Applications/WifiDiver.app`
an, signiert sie für diesen Mac (ad hoc, ohne Apple-Konto) und lädt die Herstellerliste (IEEE OUI)
nach `~/Library/Application Support/wifidiver/oui.txt`. Anderer Zielordner: Ordner als Argument,
z.B. `make-app.sh ~/Applications`.

## 4. Erster Start und Ortungsdienste

WifiDiver aus dem Ordner *Programme* (oder per Spotlight) starten. Beim ersten Start fragt macOS:
*„WifiDiver“ möchte deinen Standort verwenden* → **Erlauben**.

Warum: macOS gibt beim WLAN-Scan Netznamen (SSID) und BSSIDs nur an Programme heraus, die die
Ortungsdienste nutzen dürfen. WifiDiver bestimmt keinen Standort. Ohne Freigabe bleibt die
Netztabelle leer und unten erscheint ein Hinweis.

Später ändern: *Systemeinstellungen → Datenschutz & Sicherheit → Ortungsdienste → WifiDiver*.
Die Ortungsdienste müssen dort auch insgesamt eingeschaltet sein.

Ohne Hardware ausprobieren: Seitenleiste *Quelle → Demo* und *WLAN → Quelle → Demo*.

## 5. Aktualisieren

```
cd ~/wifidiver
git pull
crates/wd-gui/packaging/macos/make-app.sh
```

Weil die App bei jedem Bauen neu (ad hoc) signiert wird, kann macOS danach erneut nach den
Ortungsdiensten fragen.

## Mit einem Linux-Server verbinden

Monitormodus und Angriffserkennung gibt es nur unter Linux. Läuft auf einem Linux-Rechner
`wifidiver --server`, zeigt der Mac alles an:

- im Browser: die vom Server ausgegebene Adresse `https://RECHNER:8090/?token=…` öffnen, oder
- in der App: Seitenleiste *Quelle → Server (Netz)* und *WLAN → Quelle → Server (Netz)*, Adresse und
  Token eintragen. Aus dem Terminal auch direkt:
  `/Applications/WifiDiver.app/Contents/MacOS/wifidiver --source server --wifi server --host RECHNER --token TOKEN`

## Hinweise und Fehlersuche

- **Netztabelle leer, Hinweis „Ortungsdienste“:** Freigabe fehlt (siehe Schritt 4). WifiDiver muss
  dafür als App gestartet werden; das nackte Programm aus dem Terminal bekommt keine Freigabe.
- **Scan-Intervall:** macOS scannt auf Anfrage aktiv (1–3 s). Kürzere Intervalle als ~5 s bringen
  kaum neue Daten und stören eine laufende Verbindung leicht.
- **HackRF „hackrf_sweep nicht gefunden“:** `brew install hackrf`; WifiDiver sucht auch in
  `/opt/homebrew/bin`.
- **USRP wird nicht gefunden, „Could not load firmware … record handler returned failure code“**
  (USB-Timeouts beim Laden der Firmware): USRP aus- und wieder einstecken (B210 mit Netzteil:
  auch dieses), möglichst direkt am Mac statt über einen Hub, dann `uhd_find_devices`.
- **USRP „fx3 is in state 5“:** Das FPGA lässt sich nicht laden – mit Homebrew-UHD 4.11 auf
  macOS 26 gesehen. UHD aus MacPorts verwenden (siehe Schritt 2); passen Images und UHD-Version
  nicht zusammen, tritt der Fehler ebenfalls auf.
- **USRP „libuhd nicht gefunden“:** UHD installieren (Schritt 2); anderer Ort über die Umgebungsvariable
  `WIFIDIVER_LIBUHD=/pfad/libuhd.dylib`.
- **Einstellungen** liegen in `~/Library/Application Support/wifidiver/`.
- **Messlauf** (Bildrate, CPU-Last) aus dem Terminal:
  `/Applications/WifiDiver.app/Contents/MacOS/wifidiver --source demo --seconds 15`

## Entfernen

```
rm -rf /Applications/WifiDiver.app "$HOME/Library/Application Support/wifidiver"
```
