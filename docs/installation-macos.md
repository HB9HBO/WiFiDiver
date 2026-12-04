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

```
brew install hackrf             # HackRF One (hackrf_sweep)
brew install uhd                # USRP B200/B210 u.a.
```

Das USRP braucht zusätzlich die FPGA- und Firmware-Images. Homebrew bringt das Download-Programm
mit, legt es aber nicht in den Suchpfad, und ihm fehlt das Python-Modul `requests`. Das erledigt
ein Skript (nach Schritt 3 im WifiDiver-Ordner ausführen; ohne Angabe für B200/B210/B200mini):

```
crates/wd-gui/packaging/macos/uhd-images.sh
```

Die Images landen in `~/Library/Application Support/wifidiver/uhd-images` – dort findet WifiDiver
sie, und `brew upgrade uhd` löscht sie nicht. Andere Geräte: Typ als Argument, z.B. `uhd-images.sh x3xx`.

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
  auch dieses), möglichst direkt am Mac statt über einen Hub. Prüfen mit
  `UHD_IMAGES_DIR="$HOME/Library/Application Support/wifidiver/uhd-images" uhd_find_devices`.
- **USRP „libuhd nicht gefunden“:** `brew install uhd`; anderer Ort über die Umgebungsvariable
  `WIFIDIVER_LIBUHD=/pfad/libuhd.dylib`.
- **Einstellungen** liegen in `~/Library/Application Support/wifidiver/`.
- **Messlauf** (Bildrate, CPU-Last) aus dem Terminal:
  `/Applications/WifiDiver.app/Contents/MacOS/wifidiver --source demo --seconds 15`

## Entfernen

```
rm -rf /Applications/WifiDiver.app "$HOME/Library/Application Support/wifidiver"
```
