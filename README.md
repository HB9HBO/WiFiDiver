# WifiDiver

WLAN-Analyzer für Linux mit **SDR-Spektrum und Wasserfall**: Neben der Liste der Netze zeigt
WifiDiver das echte HF-Spektrum eines SDR (HackRF One, USRP/UHD oder ein AD9361-Gerät wie der
HamGeek E310 über das Netz) – Beacons, Bursts, Bluetooth, Zigbee, Mikrowelle & Co. sieht man direkt.
Geschrieben in Rust mit [egui](https://github.com/emilk/egui); läuft nativ und als Web-Oberfläche
im Browser (Server ohne Bildschirm, z.B. auf einem Raspberry Pi oder Mini-PC).

![WifiDiver mit Demo-Daten: Spektrum als Dichte, Wasserfall mit Signalerkennung, Netztabelle](docs/wifidiver.png)

## Funktionen

- **Spektrum** als Kurve (Live mit einstellbarem Abfall, Peak-Hold, Mittelwert, Füllung) oder als
  **Dichte** (wie oft welcher Pegel vorkommt, mit Nachleuchten), **Wasserfall** mit wählbarer
  Farbskala, gemeinsame Frequenzachse mit Kanalnummern, Zoom per Mausmarkierung = Sweep-Bereich,
  Auto-Pegel, Pegel-Offset je Quelle.
- **Netztabelle**: SSID, BSSID, Hersteller (OUI), Band, Kanal (inkl. DFS), Breite (20–320 MHz),
  Mittenfrequenz, Signal, Sicherheit (WPA2/WPA3/OWE/Enterprise/802.11r), Wi-Fi-Generation,
  Kanalauslastung, Clients. Sortieren, Textfilter, nur aktuelles Band, eigene SSID-Liste.
  AP-Kurven im Spektrum, Klick wählt aus.
- **Details** zum ausgewählten AP direkt aus den Beacon-Elementen (PHY, Ströme, max. Rate,
  Beamforming, TWT, BSS-Color, Sendeleistung, Cipher/AKM/PMF, 802.11k/v/r, Hersteller-IEs),
  **Signalverlauf** je BSSID, **Verbindung** dieses Geräts (Signal je Antenne, SNR, Raten, Roaming-Kandidaten).
- **Monitormodus** (zweiter Adapter): Kanalauslastung, Clients mit gesuchten Netzen, versteckte SSIDs,
  Deauth-Zähler und PMF, **Angriffserkennung** (Deauth-/Disassoc-Fluten und Fälschungen, Beacon-Flut,
  Evil Twin, Karma) mit Ortungshilfe. WifiDiver selbst läuft dabei ohne root.
- **Signalerkennung** im Wasserfall: WLAN (mit SSID), BLE-Advertising, Bluetooth-Frequenzsprung,
  Zigbee/Thread, Mikrowellenherd, FPV-Video, ITS-G5, Radar-Pulse, Dauerträger.
- **Andere Funkdienste** als Kanalraster im Spektrum (Bluetooth, BLE, Zigbee, Wetterradar, ITS-G5,
  FPV, UWB).
- **Server und Web-Oberfläche**: `wifidiver --server` betreibt SDR, WLAN-Scan und Monitormodus;
  beliebig viele Browser oder native Oberflächen verbinden sich über HTTPS/WSS mit Token.
- Demo-Daten für SDR und WLAN – alles lässt sich ohne Hardware ausprobieren.
- Sparsam: Messungen und Optimierungen für ältere Notebooks (z.B. i7-7500U) und kleine Rechner.

## Bauen

Voraussetzung: Rust ab 1.95 über [rustup](https://rustup.rs) (das Debian-Paket ist zu alt).

```
cargo build --release -p wd-gui          # Programm: target/release/wifidiver
./target/release/wifidiver               # Einstellungen werden gespeichert
./target/release/wifidiver --source demo --wifi demo    # ganz ohne Hardware
```

Je nach Hardware zusätzlich (Debian/Ubuntu):

```
sudo apt install ieee-data          # Herstellernamen in der Netztabelle
sudo apt install hackrf             # HackRF One (hackrf_sweep)
sudo apt install uhd-host && sudo uhd_images_downloader   # USRP (libuhd wird erst beim Start geladen)
```

Wichtige Optionen: `--band 2.4|5|6`, `--source demo|hackrf|uhd|e310|server`, `--host ADRESSE`,
`--wifi demo|system|server`, `--range MIN:MAX`, `--scale 125`, `--fps N`, `--reset` (Standardwerte,
nichts speichern), `--seconds N` (Messlauf: Bildrate und CPU-Last). `wifidiver --help` zeigt alle.

**macOS** (Apple Silicon, ab macOS 13): Anleitung in [docs/installation-macos.md](docs/installation-macos.md) –
WLAN-Scan über CoreWLAN, SDR, Verbindung; ohne Monitormodus.

## Server und Web-Oberfläche

```
rustup target add wasm32-unknown-unknown         # einmalig
cargo install --locked trunk                     # einmalig
cd crates/wd-gui && trunk build --release && cd ../..   # Web-Oberfläche (nach jeder Änderung)
cargo build --release -p wd-gui
./target/release/wifidiver --server              # lauscht auf 0.0.0.0:8090
```

Die Ausgabe nennt die Adresse mit Token (`https://RECHNER:8090/?token=…`) und den Fingerabdruck des
selbst erzeugten Zertifikats. Die Adresse im Browser eines anderen Geräts öffnen und die Zertifikatswarnung
einmal bestätigen. Nur Geräte aus lokalen Netzen werden angenommen. Native Oberfläche als Client:
`wifidiver --source server --wifi server --host RECHNER --token TOKEN`.
Als Dienst (systemd, Benutzer): `crates/wd-gui/packaging/install-server.sh`.

## Hilfsprogramm (Monitormodus, Scans)

Monitormodus und das Auslösen neuer Scans brauchen Rechte. Damit WifiDiver selbst **nicht als root**
läuft, erledigt das ein kleines Hilfsprogramm in C, das einmalig mit den Capabilities `CAP_NET_ADMIN`
und `CAP_NET_RAW` installiert wird:

```
sudo apt install build-essential libcap2-bin
cd helper && make && sudo make install   # -> /usr/local/lib/wifidiver/wifidiver-monitor (Gruppe netdev)
```

Ausführen dürfen es root und die Gruppe `netdev` (`sudo adduser $USER netdev`, danach neu anmelden).

- Es richtet nur das Interface ein, wechselt Kanäle und reicht gekürzte Frames weiter (Management-Frames,
  von Daten-Frames nur den MAC-Kopf) – **keine Nutzdaten**. Ausgewertet wird im unprivilegierten Programm.
- Ein Adapter, der mit einem Netz verbunden ist, hält die Karte auf dessen Kanal – für den Monitormodus
  einen anderen Adapter nehmen oder die Verbindung trennen (`nmcli device disconnect IFACE`). Am besten
  den Monitor-Adapter von NetworkManager ausnehmen (`nmcli device set IFACE managed no`).
- Ein ausgeschaltetes Interface schaltet das Hilfsprogramm für Scans selbst ein.
- **mt7921 (z.B. ALFA AWUS036AXML) mit Kernel 6.17/6.18:** ein Treiberfehler lässt im Monitormodus nach
  dem Kanalwechsel keine Beacons durch. Behoben in 6.19 und neueren 6.17.y/6.18.y; 6.12 ist nicht betroffen.
- **6 GHz** ist nur mit gesetzter Regulierungsdomäne nutzbar (`sudo iw reg set CH`).

## SDR

| Gerät | Umsetzung | Typische Rate |
|---|---|---|
| HackRF One | `hackrf_sweep -B` (Binärausgabe), Neustart bei USB-Abbruch | 2.4 GHz ~80 Sweeps/s, 5 GHz ~10/s |
| USRP (B210 u.a.) | libuhd, schrittweises Abstimmen und Zusammensetzen der FFTs | B210 an USB 3, 56 MS/s: 2.4 GHz ~86/s, 5 GHz ~3/s (Standard: max. 25/s) |
| E310 (AD9361, Pluto-/ANTSDR-Firmware, Ethernet) | `e310d` auf dem Gerät rechnet die Spektren, übertragen werden nur die Werte | 2.4 GHz ~58/s, 5 GHz ~9/s (zwei Kerne) |

Die SDR-Werte sind **nicht kalibriert**; mit dem *Pegel-Offset* lassen sie sich grob auf die dBm-Skala
der APs legen. Ein schmaler Sweep-Bereich bringt mehr Sweeps/s und feinere Auflösung.

### E310 über das Netz

Auf dem Gerät läuft ein kleiner Server (`helper/e310/e310d`): Er stimmt den AD9361 direkt über sysfs ab,
rechnet Fenster, FFT (pffft, NEON) und Mittelung und schickt pro Sweep nur die Leistungswerte
(2.4 GHz mit 25 Sweeps/s: ~1.3 Mbit/s). Einrichten (einmalig):

1. Ethernet-Adresse in `config.txt` auf dem USB-Laufwerk des Geräts eintragen (`[NETWORK]`, `ipaddr_eth`,
   `netmask_eth`), **Laufwerk auswerfen** und das Gerät neu starten.
2. SSH-Schlüssel hinterlegen: `ssh-copy-id root@<adresse>` (Passwort `analog`).
3. Übersetzen und installieren (braucht `gcc-arm-linux-gnueabihf`): `make -C helper/e310 install HOST=<adresse>`

Der Server startet danach bei jedem Booten (`/mnt/jffs2/autorun.sh`). Port 7355, ohne Anmeldung – nur
im eigenen Netz betreiben. Mit `fw_setenv maxcpus 2` und Neustart nutzt die Pluto-Firmware beide Kerne
(2.4 GHz: 33 → 58 Sweeps/s).

## Aufbau

```
crates/
  wd-core/   Datenmodell, Bänder, Demo-SDR, Signalerkennung, Monitor-Auswertung (auch WebAssembly)
  wd-sdr/    SDR-Quellen: E310, HackRF, USRP (nur nativ)
  wd-wifi/   WLAN-Scan und Verbindung über nl80211, Monitormodus über das Hilfsprogramm
  wd-gui/    Oberfläche (egui), Server, Web-Oberfläche
helper/      wifidiver-monitor.c (Hilfsprogramm), e310/ (Spektrum-Server für den E310)
python/      frühere Python/Qt-Version (abgelöst, nicht mehr weiterentwickelt)
```

Ausführliche Beschreibung aller Einstellungen, Messwerte und Interna: [crates/README.md](crates/README.md).
Tests: `cargo test`.

## Lizenz

GPL-3.0 – siehe [LICENSE](LICENSE).
