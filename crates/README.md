# WifiDiver – ausführliche Beschreibung

Überblick, Bauen und Einrichten: [README im Hauptordner](../README.md). Hier: alle Einstellungen,
Messwerte und Interna. Entstanden als Neubau nach `anforderungen-wifidiver-neu.md` (Meilensteine M1–M4).

| Crate | Inhalt |
|---|---|
| `wd-core` | Datenmodell (Sweep, Anzeigeraster, Bänder), Demo-SDR, Protokoll von `e310d`, Parser für `hackrf_sweep -B`, Abstimmplan und Welch-FFT für schrittweises Sweepen; ohne Oberfläche, läuft auch als WebAssembly |
| `wd-sdr` | SDR-Quellen mit Threads/Netzwerk (nur nativ): E310 über `e310d` (helper/e310), HackRF über `hackrf_sweep`, USRP über libuhd (zur Laufzeit geladen) |
| `wd-wifi` | WLAN-Scan (nur nativ): Linux über nl80211 direkt per Netlink (ohne `iw`), Herstellerliste (`ieee-data`) |
| `wd-gui` | Oberfläche mit egui: Spektrum (Live gefüllt, Mittelwert, Peak-Hold), Frequenzachse mit Kanälen, Wasserfall als Ringpuffer-Textur, Zoom per Mausmarkierung = Sweep-Bereich |

Voraussetzung: Rust ab 1.95 (über rustup; das Debian-Paket ist zu alt).

## Nativ

```
cargo run --release -p wd-gui -- --band 5
```

Einstellungen (Quelle, Adresse, alle E310-Parameter, Band, Pegel je Band, Darstellung, Seitenleiste,
ob die Quelle lief) werden beim Beenden und alle 30 s gespeichert: Linux `~/.local/share/wifidiver/app.ron`,
macOS `~/Library/Application Support/wifidiver`, im Browser im localStorage. Optionen auf der
Kommandozeile haben Vorrang; `--reset` startet mit Standardwerten, Messläufe (`--seconds`) speichern nichts.

Optionen: `--renderer glow|wgpu`, `--fps N`, `--rate SWEEPS/S` (Demo), `--band 2.4|5|6`,
`--source demo|hackrf|uhd|e310`, `--host ADRESSE` (E310, Standard 192.168.10.11), `--range MIN:MAX` (Sweep-Bereich in MHz für das Startband), `--wifi demo|system`, `--scale 125` (Skalierung in %; auch Seitenleiste *Darstellung* oder Strg +/−/0).

Darstellung: Spektrum als Kurve oder Dichte (Häufigkeit der Pegel: blau selten … rot sehr oft, Nachleuchten
1–30 s), Farbe und Sichtbarkeit von Live, Peak-Hold und Mittelwert, Abfall der Live-Kurve (dB/s),
Pegel-Offset je Quelle (Standard HackRF −30 dB, UHD −20 dB), Farbskala des Wasserfalls (Klassisch,
Inferno, Viridis, Magma, Plasma, Turbo, Graustufen), Wasserfall-Zeilen, Deckkraft der WLAN-Kanäle.
Die Linie unter der Frequenzachse lässt sich ziehen (Höhe Spektrum/Wasserfall), Doppelklick setzt zurück.

Sweep-Bereich (Seitenleiste): Min/Max per Schieberegler (Neustart nach kurzer Pause) oder mit `<`/`>`
kanalweise auf den unteren/oberen Rand eines 20-MHz-Kanals; *Ganzes Band*, *Ausgew. AP*. Je Band gespeichert. Ansicht, Anzeigeraster (1500 Punkte) und Wasserfall folgen dem Bereich.
Ein schmaler Bereich bringt mehr Sweeps/s (HackRF 2430–2470 MHz:
~200/s statt ~80/s) und feinere Auflösung.

E310: `e310d` muss auf dem Gerät laufen (siehe [Haupt-README](../README.md), *E310 über das Netz*). In der Oberfläche
Seitenleiste *Einstellungen*: *E310 (Netz)* wählen, Adresse eintragen, *Start*. Alle Geräteparameter
(Abtastrate, Verstärkung, Gain, FFT, Mittelungen, Bandbreite, Einschwingzeit, Max. Sweeps/s, Max. Werte)
gehen bei Änderung sofort an das Gerät – nur die geänderten Werte; Adresse, Port und RF-Port erst beim
nächsten Start. *Auto-Pegel* setzt die
Wasserfallfarben und den Spektrumbereich (geschieht auch automatisch nach dem Start); eine neue
Farbskala gilt auch für die schon gezeichneten Zeilen.
Ziehen = Bereich markieren und darauf zoomen – das wird zugleich der Sweep-Bereich; Doppelklick oder *Ganzes Band* = ganzes Band. Die Ansicht entspricht immer dem Sweep-Bereich (kein Verschieben, kein Mausrad).

HackRF One: braucht das Programm `hackrf_sweep` (Paket `hackrf`). Bricht es ab (USB-Fehler) oder
liefert es 3 s keine Daten, wird es neu gestartet. Geänderte Parameter starten es nach kurzer Pause neu.
Etwa 80 Sweeps/s auf 2.4 GHz, 10 auf 5 GHz.

USRP (B210 u.a.): libuhd wird erst beim Start geladen – WifiDiver lässt sich ohne UHD übersetzen und
starten. Andere Bibliothek: `WIFIDIVER_LIBUHD=/pfad/libuhd.so`. `UHD_IMAGES_DIR` wird gesucht, falls
nicht gesetzt (z.B. unter sudo). Das Gerät bleibt bis zum Beenden offen; das erste Öffnen lädt das
FPGA. Gain, Antenne, Mittelungen, Einschwingzeit und Max. Sweeps/s wirken sofort, Rate/FFT/Bandbreite
mit neuem Abstimmplan. B210 an USB 3 mit 56 MS/s: ~86 Sweeps/s auf 2.4 GHz, 2.7 auf 5 GHz;
Standard ist auf 25/s begrenzt (ungebremst etwa dreimal so viel CPU).

WLAN (M2, in Arbeit): Der Scan liest den Scan-Cache des Kernels über nl80211 – ohne root. Neue Scans
löst WifiDiver direkt aus, wenn es CAP_NET_ADMIN hat, sonst über das Hilfsprogramm
(`wifidiver-monitor --scan IFACE`, hat die Capability; einmalig `cd helper && make && sudo make
install`), sonst über NetworkManager (`nmcli dev wifi rescan`), sonst wird nur der Cache gelesen.
Ein ausgeschaltetes Interface (z.B. nicht von NetworkManager verwaltet) schaltet das Hilfsprogramm
für den Scan ein.
Ein `setcap` auf die Programmdatei ist damit nicht nötig (und ginge bei jedem Bauen verloren). Die Beacon-Elemente werten wir selbst aus (SSID, Kanal,
Breite 20–320 MHz, Sicherheit inkl. WPA3/OWE/802.11r, PMF, Generation, Auslastung, Clients).
AP-Tabelle unten (sortierbar per Klick auf den Spaltenkopf, Textfilter, nur aktuelles Band),
AP-Kurven im Spektrum (Klick wählt aus), Doppelklick in der Tabelle: Band wechseln, Sweep-Bereich
und Ansicht auf den Kanal des AP. Ohne WLAN-Adapter: Seitenleiste *WLAN → Quelle → Demo*.
Reiter *Details* (unten): aufbereitete Angaben zum ausgewählten AP direkt aus den Beacon-Elementen –
Funk/PHY (räumliche Ströme, geschätzte max. Rate, Raten, Beamforming, TWT, BSS-Color), Sendeleistung
(TPC, 802.11d-Grenzwerte, 6-GHz-Leistungsklasse), Sicherheit (Cipher, AKM, PMF, RSNX/H2E, WPS),
Roaming (802.11k/v/r) und Auslastung, Hersteller-IEs; Rohdaten aufklappbar.
`--details BSSID` wählt beim Start einen AP und zeigt seine Details.
Reiter *Signalverlauf*: Pegel je BSSID über 1–30 min (Fenster wählbar); Klick auf eine Kurve wählt den AP.
*SSID-Liste*: eigene Netze (Namen oder Muster mit `*`/`?`), in der Tabelle mit Stern markiert;
„Nur Liste“ / „Liste ausblenden“ schränkt Tabelle, Kanalgraph und Signalverlauf ein. Rechtsklick auf
eine Zeile fügt die SSID hinzu oder entfernt sie. Reiter *Verbindung*: aktuelle Verbindung dieses Geräts, jede Sekunde über nl80211 abgefragt (ohne
besondere Rechte): Signal je Antenne, Rauschboden, SNR, Kanalbelegung, RX/TX-Rate mit MCS/Strömen/Breite,
aktueller Verkehr, Wiederholungen, Roaming-Kandidaten mit gleicher SSID. In der Demo eine simulierte
Verbindung. `cargo run --release -p wd-wifi --example scan` zeigt sie auch auf der Kommandozeile.
Signalerkennung (Seitenleiste, Port von `python/wifidiver/sdr/classify.py` nach `wd-core::classify`): jede
Wasserfallzeile gegen einen gleitenden Rauschboden, Bursts über mehrere Zeilen verfolgt und nach
Frequenzraster, Breite, Dauer und Wiederholung eingeordnet (WLAN mit SSID, BLE-Advertising,
Zigbee/Thread, Bluetooth-Sprünge, Mikrowelle, FPV, ITS-G5, Radar, Dauerträger). Ergebnisliste in der
Seitenleiste, Markierungen im Wasserfall (Punkt = schmal, Quadrat = breit; Mauszeiger zeigt Details).
Abweichung: schmale Stücke am Rand des Sweep-Bereichs werden verworfen (abgeschnittene Flanken).
Kosten: ~0,1 ms pro Wasserfallzeile.
Seitenleiste *Andere Funkdienste*: Kanalraster im Spektrum wie in der Python-Version (Bluetooth,
BLE-Daten und -Advertising, Zigbee/Thread, Mikrowelle; Wetterradar, ITS-G5, FPV; UWB), die
Mausinfo nennt den Dienst an der Frequenz.

Reiter *Monitor* (Linux): Monitormodus über das Hilfsprogramm `helper/wifidiver-monitor` (dasselbe wie
in der Python-Version; einmalig `cd helper && make && sudo make install`). Kanäle reihum oder fest,
Kanalauslastung, Clients (mit gesuchten Netzen), Netze (Beacons, PMF, Deauth-Zähler) und Ereignisse der
Angriffserkennung (Deauth-/Disassoc-Fluten und Fälschungen, Beacon-Flut, Evil Twin, Karma) mit Ortung.
Die Auswertung der Frames läuft unprivilegiert in `wd-core` (Radiotap, Statistik, Erkennung, mit Tests).
WLAN-Quelle *Monitormodus* füllt Tabelle und Kanalgraph aus dem Monitor; der System-Scan pausiert,
solange der Monitor läuft. Kommandozeile: `cargo run --release -p wd-wifi --example monitor -- IFACE 10`.
`--tab netze|verlauf|details|verbindung|monitor` wählt den Reiter beim Start, `--monitor IFACE` startet
den Monitormodus gleich.

Messlauf: `--seconds 15` gibt Bildrate, Zeit pro Bild und CPU-Last des Prozesses aus und beendet sich;
mit `--screenshot bild.ppm` zusätzlich ein Bildschirmfoto.

## Server ohne Bildschirm (M4)

```
cd crates/wd-gui && trunk build --release && cd ../..   # Web-Oberfläche (einmalig bzw. nach Änderungen)
cargo run --release -p wd-gui -- --server                # lauscht auf 0.0.0.0:8090
```

Die Ausgabe nennt die Adresse mit Token, z.B. `https://192.168.10.8:8090/?token=…`, und den
SHA-256-Fingerabdruck des Zertifikats. Diese Adresse im Browser eines anderen Geräts öffnen: Die
Seite verbindet sich selbst mit dem Server und merkt sich das Token (es verschwindet danach aus der
Adresszeile). Der Server betreibt die SDR-Quelle (Demo, E310, HackRF, USRP), rastert die Sweeps und
schickt 25 Zeilen/s mit 1 Byte pro Wert; Spektrum, Wasserfall und Signalerkennung rechnet die
Oberfläche. Quelle und Einstellungen werden in der Seitenleiste am Server geändert und dort
gespeichert (`~/.local/share/wifidiver/server.json`). Native Oberfläche:
`wifidiver --source server --wifi server --host RECHNER --token TOKEN`.

**WLAN:** WLAN-Quelle *Server (Netz)* (im vom Server geladenen Browser automatisch). Scan,
Verbindung und Monitormodus laufen am Server; Scan-Listen, Verbindungsdaten und
Monitor-Schnappschüsse kommen binär (postcard). Der Scan läuft nur, solange eine Oberfläche
verbunden ist; ein gestarteter Monitormodus läuft weiter, bis ihn jemand stoppt (Ereignisse werden
auch ohne Zuschauer gesammelt), und füllt währenddessen die Netztabelle.

**Sicherheit:**
- TLS (HTTPS/WSS) ist eingeschaltet. Ohne eigenes Zertifikat erzeugt der Server einmalig ein
  selbstsigniertes (`~/.local/share/wifidiver/server-cert.pem`, Schlüssel daneben, nur für den
  Besitzer lesbar). Der Browser warnt beim ersten Aufruf: Fingerabdruck mit der Ausgabe vergleichen
  und die Ausnahme zulassen. Eigenes Zertifikat: `--tls-cert PEM --tls-key PEM`. `http://` an den
  Port wird auf `https://` umgeleitet.
- Die native Oberfläche merkt sich den Fingerabdruck beim ersten Verbinden (wie SSH) und verweigert
  danach ein anderes Zertifikat (Quelle → Zertifikat „vergessen“ nach einer Neueinrichtung).
- Daten gibt es nur mit Token (`~/.local/share/wifidiver/server-token`, zufällig erzeugt;
  `--token` setzt ein eigenes). Die Web-Oberfläche selbst (HTML/JS/WASM) ist ohne Token abrufbar.
- Nur Geräte aus lokalen Netzen (privat, Link-local, Loopback, 100.64/10 z.B. Tailscale, IPv6-ULA)
  werden angenommen; `--allow-public` hebt das auf.
- Zum Testen: `--no-tls`, `--no-auth`.

**Dienst (systemd, als Benutzer):** `crates/wd-gui/packaging/install-server.sh` baut alles,
installiert nach `~/.local/bin` bzw. `~/.local/share/wifidiver/web` und richtet
`wifidiver-server.service` ein. Danach `systemctl --user enable --now wifidiver-server`, für den
Start ohne Anmeldung `sudo loginctl enable-linger $USER`; Token und Adresse stehen in
`journalctl --user -u wifidiver-server`.

**Gemessen** (Ryzen 3700X, E310 2.4 GHz, mit TLS): Server 0,2 % CPU ohne, 0,5 % mit einer
Oberfläche (inkl. WLAN-Scan). Datenrate je Oberfläche ~350 kbit/s, mit Monitormodus ~450 kbit/s
(`WIFIDIVER_DEBUG=1` gibt sie alle 10 s aus).

## Im Browser

```
rustup target add wasm32-unknown-unknown
cargo install --locked trunk
cd crates/wd-gui && trunk serve --release      # http://127.0.0.1:8080
```

## Tests

```
cargo test
```
