# WifiDiver neu (Rust) – Anforderungen

Stand: 2026-11-29 · Entwurf, überarbeitet aus `anforderungen-wifidiver-neu.txt` · Entwicklung im Branch `rust`

Entschieden: Open Source (GPLv3 wie bisher) · GUI egui · Heatmap als eigenes Programm · Decoder als
nachrüstbare Module · nRF52840 und ESP32 als Zusatzempfänger · Bluetooth Classic entfällt ·
Raspberry Pi vorerst kein Ziel.

Prioritäten: **P1** = Version 1 (gleicher Funktionsumfang wie die Python-Version, plus Server),
**P2** = Version 2, **P3** = später/optional. *Vorschlag* = Empfehlung, noch nicht entschieden.

---

## 1. Ziel und Grundsätze

WifiDiver ist ein passiver Analyzer für die Funkbänder 2.4 / 5 / 6 GHz: WLAN-Netze und -Clients,
HF-Spektrum und Wasserfall per SDR, Erkennung von Störungen und Angriffen, Aufnahme und Wiedergabe.

Grundsätze:

1. **Wenig CPU.** Zielgeräte sind auch ältere Notebooks. Jede Funktion wird an der CPU-Last gemessen
   (siehe §8). Ein Raspberry Pi ist vorerst kein Ziel, soll aber nicht verbaut werden (kein x86-only-Code).
2. **Sensor und Anzeige getrennt.** Die Erfassung (WLAN-Adapter, SDR, Decoder) läuft in einem Kern, der
   lokal im selben Prozess oder als Server ohne Bildschirm betrieben werden kann. Die Oberfläche ist immer
   nur ein Client dieses Kerns.
3. **Module abschaltbar.** Jede Funktion (WLAN-Scan, Monitormodus, SDR, Signalerkennung, jeder Decoder,
   Aufnahme, Heatmap, WLC) ist ein eigenes Modul, das sich einzeln ein- und ausschalten lässt. Ein
   abgeschaltetes Modul kostet keine CPU und belegt keine Hardware.
4. **Rein passiv.** Es wird nichts gesendet (keine Deauths, keine Probe-Requests über das Nötige hinaus,
   kein TX über SDR).
5. **Portabel, wo es die Plattform erlaubt.** Plattformspezifischer Code sitzt in klar abgegrenzten
   Modulen. Wo eine Plattform eine Funktion nicht hergibt, wird das in der Oberfläche angezeigt und nicht
   simuliert (siehe §3).

## 2. Funktionsumfang der bisherigen Version (Pflicht, P1)

Alles, was die Python-Version heute kann, muss die Rust-Version auch können:

- **AP-Tabelle:** SSID, BSSID, Hersteller (OUI), Band, Kanal (inkl. DFS), Breite, Mittenfrequenz, Signal,
  Sicherheit (WPA2/WPA3/OWE/Enterprise/802.11r), Wi-Fi-Generation, Kanalauslastung, Clients, zuletzt
  gesehen. Sortieren, Textfilter, nur aktuelles Band.
- **Kanalgraph** pro Band mit AP-Kurven über die echte Kanalbreite (20–320 MHz), DFS-Bereich,
  6-GHz-PSC-Markierungen, Auswahl per Klick.
- **SDR-Spektrum** (Live, Peak-Hold, Mittelwert) im Kanalgraph und **Wasserfall** darunter, mit gemeinsamer
  Frequenzachse (Zoom/Pan synchron), Markierung des ausgewählten AP, Mauszeiger mit Frequenz/Kanal/Pegel.
  Sweep-Bereich einschränkbar (Ganzes Band, Ausgewählter AP, Sichtbereich), je Band gespeichert.
- **Überlagerung anderer Funkdienste** (Bluetooth/BLE, 802.15.4, Mikrowelle, Wetterradar, ITS-G5,
  FPV, UWB).
- **Signalerkennung** im Wasserfall (WLAN mit SSID, BLE-Advertising, Bluetooth-Frequenzsprung,
  Zigbee/Thread, Mikrowelle, FPV, ITS-G5, Radar-Pulse, Dauerträger).
- **Details-Tab** (aufbereitete Informationselemente der Beacons, Rohdaten).
- **Verbindung-Tab** (aktuelle Verbindung: Signal pro Antenne, SNR, Raten, Durchsatz, Roaming-Kandidaten).
- **SSID-Liste** (eigene Netze markieren, Muster, Filter).
- **Monitormodus** mit Kanalauslastung, Clients, versteckten SSIDs, Deauth-Zählern, PMF und
  **Angriffserkennung** (Deauth-Fluten, gefälschte Deauths, Evil Twin, Karma, Beacon-Fluten).
- **Signalverlauf** pro BSSID.
- **Demo-Modus** für WLAN und SDR.
- **SDR-Backends:** HackRF, UHD (B210-Klon), E310 über das Netz (bestehendes `e310d`-Protokoll, Port 7355).
- **Einstellungen** werden gespeichert; Bildrate und Sweep-Rate einstellbar (CPU-Last).
- **Rechte:** Die Anwendung läuft nicht als root. Privilegierte Teile (Monitormodus) laufen in einem kleinen
  Hilfsprogramm mit Capabilities, wie heute `helper/`.

## 3. Plattformen

| Funktion | Linux | macOS | Windows |
|---|---|---|---|
| Server (ohne Bildschirm) | **P1** | P3 | P3 |
| Desktop-GUI / Client | **P1** | **P2** | P2 |
| Web-Client im Browser | **P1** (jede Plattform mit Browser) | | |
| WLAN-Scan | iw/nl80211 | CoreWLAN, braucht Ortungsfreigabe | WlanAPI |
| WLAN-Verbindungsdaten | voll | eingeschränkt | eingeschränkt |
| Monitormodus | **ja** | nein (nicht mehr möglich) | nur Npcap mit wenigen Adaptern, P3 |
| SDR HackRF | ja | ja | ja |
| SDR UHD (B210) | ja | ja | ja |
| SDR E310 (Netz) | ja | ja | ja |
| Heatmap | ja | ja | ja |

Konsequenz: Für Monitormodus und Angriffserkennung auf Mac/Windows wird ein Linux-Sensor (z.B.
Notebook mit Adapter) im Netz betrieben; Mac/Windows verbinden sich als Client.

Zielarchitekturen: x86_64 und aarch64 (Apple Silicon). aarch64-Linux (Pi u.ä.) P3 – ein Pi braucht als
Server am E310 kein USB 3 (Ethernet), das bleibt als Option im Hinterkopf.

## 4. Architektur (Vorschlag)

```
 ┌──────────────────────────── Kern (Rust-Bibliothek) ─────────────────────────────┐
 │                                                                                  │
 │  Quellen                      Verarbeitung                 Speicher              │
 │  ─────────                    ─────────────                ─────────             │
 │  WLAN-Scan  (iw/CoreWLAN/…)   AP-/Client-Modell            Einstellungen         │
 │  Monitor    (Hilfsprog.)  ──► Angriffserkennung        ──► Aufnahme pcapng       │
 │  SDR-Sweep  (HackRF/UHD/E310) Spektrum, Signalerkennung    Aufnahme SigMF (IQ)   │
 │  SDR-IQ     (B210/E310/HackRF)Decoder (Module)             Sitzungsdatei         │
 │  Wiedergabe (pcapng/SigMF)                                                       │
 │                                                                                  │
 │                    gemeinsame Zeitbasis, Ereignisbus, Module ein/aus             │
 └───────────────────────────────────┬──────────────────────────────────────────────┘
                                     │ Client-Protokoll (Abo pro Datenstrom)
            ┌────────────────────────┼─────────────────────────┐
            │ im selben Prozess      │ WebSocket (Netz)        │
      Desktop-App (egui)       Web-Client (egui als WASM)   weitere Clients
                                                            (Heatmap-App, Skripte)
```

- **Kern:** Eine Bibliothek ohne Oberfläche. Läuft als Teil der Desktop-App oder als Server-Dienst
  (systemd).
- **Client-Protokoll:** Clients abonnieren nur die Datenströme, die sie anzeigen (z.B. Spektrum nur des
  sichtbaren Bandes, auf die Anzeigebreite reduziert). So bleibt die Datenrate klein, wie heute beim E310.
- **Oberfläche:** *Vorschlag* egui/eframe. Dieselbe Oberfläche läuft nativ und als WebAssembly im
  Browser; damit gibt es nur eine GUI für Desktop und Server. Spektrum und Wasserfall werden auf der GPU
  gezeichnet (wgpu), die Wasserfall-Textur wird zeilenweise aktualisiert.
- **Hilfsprogramme mit Rechten:** Monitormodus (Linux) als eigenes kleines Programm mit
  `CAP_NET_ADMIN`/`CAP_NET_RAW`, wie heute.
- **Gerätenahe Server:** `e310d` bleibt (C, bewährt) und bekommt einen IQ-Modus (§5.4). Eine Rust-Version
  für armv7 ist möglich, aber kein Ziel.

## 5. Funktionale Anforderungen

### 5.1 WLAN

| ID | Anforderung | Prio |
|---|---|---|
| W1 | Interner oder externer Adapter, Auswahl in der Oberfläche | P1 |
| W2 | Scan ohne root (Kernel-Scan-Cache, Scan auslösen über NetworkManager oder Capability) | P1 |
| W3 | Monitormodus auf eigenem Adapter, Kanalwechsel automatisch oder fest | P1 |
| W4 | Mehrere Monitor-Adapter gleichzeitig (z.B. je ein Band) | P2 |
| W5 | **Kanalanalyse:** Überlappung (Nachbarkanäle 2.4 GHz, breite Kanäle 5/6 GHz), Auslastung pro Kanal, Anzahl APs/Clients pro Kanal, Bewertung „überlastet“ mit Begründung | P1 |
| W6 | **Probleme erkennen:** schwaches Signal/SNR, viele Wiederholungen, Co-Channel-Interference, falsche Kanalbreite für die Umgebung, fehlendes PMF, WEP/offen, Roaming-Probleme (fehlendes 11k/v/r), DFS-Wechsel | P2 |
| W7 | **Angriffe erkennen:** wie heute (§2), dazu PMKID-/Handshake-Abgreifen (auffällige Assoc-Muster), Rogue-AP (unbekannte BSSID mit eigener SSID, über SSID-Liste) | P1 / P2 |
| W8 | Remote ID von Drohnen (WLAN-Beacons/NAN) | P2 |
| W9 | ESP-NOW und andere Vendor-Action-Frames erkennen und Absender anzeigen | P2 |

### 5.2 Pakete aufzeichnen, abspielen, auswerten

| ID | Anforderung | Prio |
|---|---|---|
| R1 | Monitor-Frames als **pcapng** aufzeichnen (mit Radiotap, Kanal, Zeitstempel). Standard wie heute: Management-Frames voll, von Daten-Frames nur der Kopf; volle Frames nur auf ausdrücklichen Wunsch | P1 |
| R2 | pcapng abspielen: die ganze Oberfläche (Tabelle, Monitor, Ereignisse) läuft auf der Aufnahme wie live, mit Pause, Geschwindigkeit, Sprung | P1 |
| R3 | Pcapng-Dateien anderer Werkzeuge (Wireshark, Kismet) öffnen | P2 |
| R4 | Auswertung einer Aufnahme: Ereignisliste, Statistik pro Kanal/AP/Client, Export CSV | P2 |
| R5 | Ringpuffer: die letzten N Minuten ständig mitschneiden und bei einem Ereignis speichern | P2 |

### 5.3 SDR: Spektrum und Wasserfall

| ID | Anforderung | Prio |
|---|---|---|
| S1 | Backends HackRF, UHD (B210), E310 (Netz), Demo | P1 |
| S2 | Wasserfall/Spektrum ausblendbar; ohne SDR verhält sich die App wie ein reiner WLAN-Analyzer und braucht keine SDR-Bibliotheken zur Laufzeit | P1 |
| S3 | Mehrere SDR gleichzeitig mit festen Rollen: **Sweeper** (Spektrum) und **Empfänger** (fest abgestimmt, für Decoder und IQ-Aufnahme) | P2 |
| S4 | Mit nur einem SDR: Umschalten zwischen Sweep und Empfang (Zeitmultiplex), mit Anzeige der Lücken | P2 |
| S5 | Grobe Pegelkalibrierung (Offset pro Gerät/Band, optional Messung gegen bekannten AP) | P2 |

### 5.4 IQ-Daten

| ID | Anforderung | Prio |
|---|---|---|
| Q1 | IQ aufzeichnen als **SigMF** (Datei + Metadaten: Frequenz, Rate, Gerät, Gain, Zeit) | P2 |
| Q2 | IQ abspielen: Spektrum und Wasserfall aus der Aufnahme, **zeitgleich mit einer pcapng-Aufnahme** über die gemeinsame Zeitbasis | P2 |
| Q3 | Decoder auf aufgezeichnete IQ-Daten anwenden | P2 |
| Q4 | Ausschnitt aus dem Wasserfall markieren → IQ dieses Bereichs speichern (aus Ringpuffer des Empfängers) | P3 |
| Q5 | E310: neuer Modus in `e310d` für schmalbandiges IQ-Streaming (int16, optional int8), max. ca. 10 MS/s über Ethernet | P2 |

### 5.5 Decoder (nachrüstbare Module, einzeln abschaltbar)

Decoder liefern **Geräteadressen, Kanal, Pegel, Zeit** und, wo möglich, Inhalte der Kopfzeilen.

**Modulschnittstelle (P1, auch wenn in V1 noch kein Decoder enthalten ist):**

- Ein Decoder ist ein eigenes Crate, das eine feste Schnittstelle (Trait) des Kerns umsetzt. Neue Decoder
  – auch für Protokolle, die hier nicht aufgeführt sind – kommen dazu, ohne den Kern zu ändern.
- Eingänge, die ein Decoder anfordern kann: IQ-Strom (Mittenfrequenz, Rate), 802.11-Frames vom
  Monitormodus, Pakete eines Zusatzempfängers (nRF52840, ESP32). Ausgang: einheitliche Ereignisse
  (Gerät, Protokoll, Adresse, Kanal, Pegel, Zeit, Felder als Schlüssel/Wert).
- Der Kern teilt Empfänger und Abstimmung zu; mehrere Decoder können denselben IQ-Strom nutzen.
- Jeder Decoder funktioniert live und auf Aufnahmen (SigMF, pcapng).
- Oberfläche generisch: Geräteliste, Ereignisliste, Markierung im Wasserfall – ohne eigene GUI pro
  Decoder. Eigene Detailansichten sind optional.
- Einbindung zunächst beim Übersetzen (Cargo-Features). Laden zur Laufzeit (dynamische Bibliothek oder
  WASM-Plugin) P3 – Rust hat keine stabile ABI, das lohnt sich erst bei fremden Decodern.

| ID | Protokoll | Weg | Aufwand | Prio |
|---|---|---|---|---|
| D1 | 802.15.4 (Zigbee, Thread, ISA100.11a, gleiche Funktechnik) | SDR, 2 MHz pro Kanal; nRF52840; ESP32-C6/H2 | mittel | P2 |
| D2 | BLE-Advertising (Kanäle 37/38/39) | SDR, nRF52840 oder ESP32 (Scan) | mittel | P2 |
| D3 | Drohnen-Remote-ID über BLE | wie D2 | klein (auf D2) | P2 |
| D4 | ANT/ANT+ | SDR (GFSK) oder nRF52 | mittel | P3 |
| D5 | 802.11 über SDR (OFDM, nur Kopfdaten/Adressen) | SDR, 20 MS/s lückenlos, B210 | hoch | P3 |
| D6 | BLE-Verbindungen (Frequenzsprung folgen) | nRF52840 oder breitbandiges SDR | hoch | P3 |
| D8 | DJI DroneID / OcuSync | SDR | Forschungsniveau | offen |
| D9 | Unbekannte Signale: Merkmale (Modulation grob, Symbolrate, Burst-Muster) ermitteln und in der Signalerkennung anzeigen | SDR | mittel | P2 |

Bluetooth Classic wird nicht dekodiert (entschieden). Die Signalerkennung zeigt Frequenzsprung-Verkehr
weiterhin als „Bluetooth“ an.

**Grundsatz:** Was ein WLAN-Adapter im Monitormodus empfängt (802.11, ESP-NOW, Remote ID über WLAN),
wird über den Adapter dekodiert, nicht über das SDR.

### 5.5a Zusatzempfänger (Quellen-Module)

| ID | Gerät | Kann | Prio |
|---|---|---|---|
| Z1 | **nRF52840**-Stick (Nordic-Sniffer-Firmware oder eigene) | 802.15.4 roh auf einem Kanal, BLE-Advertising roh, BLE-Verbindungen folgen | P2 |
| Z2 | **ESP32** (alle Varianten mit BLE) mit eigener Firmware | BLE-Advertising (als Scanner: Adresse, Pegel, Daten – keine rohen Pakete, keine Verbindungen) | P2 |
| Z3 | **ESP32-C6 / ESP32-H2** mit eigener Firmware | zusätzlich 802.15.4 roh (Zigbee/Thread) | P2 |
| Z4 | ESP32 als zweiter WLAN-Empfänger (Promiscuous-Modus, nur 2.4 GHz, ESP32-C5: auch 5 GHz) | ESP-NOW, Beacons, Remote ID; Ergänzung, kein Ersatz für den Monitor-Adapter | P3 |

- Anschluss über USB-Seriell, einheitliches Protokoll (Pakete mit Zeitstempel, Kanal, Pegel), Firmware
  im Projekt (`firmware/esp32`), unter macOS/Windows ohne Treiber nutzbar.
- Vorhanden: ESP32 (Original) und ESP32-C3 → BLE-Advertising und WLAN 2.4 GHz. Für 802.15.4 und WLAN
  5 GHz ist ein ESP32-C5 vorgesehen (evtl. Anschaffung). nRF52840 nachrüsten, sobald verfügbar.
- Die Firmware wird so geschrieben, dass sie je nach Chip nur die vorhandenen Funktionen meldet.

### 5.6 Heatmap (eigener Reiter oder eigenes Programm auf demselben Kern)

| ID | Anforderung | Prio |
|---|---|---|
| H1 | Grundriss laden (PNG/JPG/PDF), Maßstab über zwei Punkte und bekannten Abstand | P2 |
| H2 | Mehrere Stockwerke pro Projekt, Stockwerke untereinander ausrichtbar | P2 |
| H3 | Messen: Position per Mausklick, an jedem Punkt Scan (mehrere Durchgänge mitteln); Laufweg zwischen Punkten optional als Gerade interpolieren | P2 |
| H4 | Layer 2.4 / 5 / 6 GHz, Filter nach SSID/BSSID, Anzeige stärkster AP, zweitstärkster AP (Roaming), Anzahl APs, SNR | P2 |
| H5 | Interpolation zwischen Messpunkten (IDW), Wände nicht modelliert | P2 |
| H6 | Optional SDR-Pegel als Layer (Störer orten) | P3 |
| H7 | Projekt speichern, Bericht exportieren (PDF/PNG) | P3 |

Die Heatmap braucht nur den WLAN-Scan und funktioniert daher auch auf Mac und Windows.

### 5.7 WLAN-Controller (P3, noch auszuarbeiten)

- Anbindung an Cisco WLC: Catalyst 9800 über RESTCONF/NETCONF oder Telemetrie, AireOS über SNMP.
- Nutzen: AP-Namen, Standorte, Client-Zuordnung, RRM-Daten, Rogue-Listen des Controllers.
- Nur im Server, Zugangsdaten verschlüsselt gespeichert.

## 6. Datenformate und Zeit

- Pakete: **pcapng** mit Radiotap. IQ: **SigMF**. Beides mit Wireshark bzw. Inspectrum lesbar.
- Sitzungsdatei: verweist auf alle Aufnahmen einer Messung (pcapng, SigMF, Spektrum, Ereignisse).
- Spektrum-Aufnahme: eigenes kompaktes Format (int16 in 0.01 dB wie das E310-Protokoll).
- **Gemeinsame Zeitbasis:** Alle Quellen stempeln mit derselben Uhr (monotone Zeit plus Bezug zur
  Systemzeit). E310: Uhrabgleich beim Verbinden. Ziel: unter 10 ms Versatz zwischen WLAN und SDR.

## 7. Module und Konfiguration

- Jedes Modul: ein/aus, eigene Einstellungen, Zustand und Fehler in der Oberfläche sichtbar.
- Einstellungen als Datei (TOML) im Benutzerverzeichnis; der Server liest dieselbe Datei.
- Server: Zugang nur mit Anmeldung (Token), TLS optional. Standard: nur im lokalen Netz lauschen.
- Sprache der Oberfläche: Deutsch, Englisch vorbereitet (P2).

## 8. Leistung (messbar)

Bezugsgerät: Notebook mit **Intel Core i7-7500U** (2 Kerne / 4 Threads, 2016), schwächstes Testgerät.

| Szenario | Ziel |
|---|---|
| Server, WLAN-Scan + Monitor + E310-Spektrum 2.4 GHz, ohne Client | < 10 % eines Kerns |
| Dasselbe mit Web-Client im Browser eines anderen Rechners | Server < 15 % eines Kerns |
| Desktop-App, B210-Spektrum 25 Sweeps/s, 15 Bilder/s | < 50 % eines Kerns |
| Desktop-App, E310-Spektrum, 15 Bilder/s | < 20 % eines Kerns |
| Datenrate Server → Client, Spektrum + Wasserfall eines Bandes | < 2 Mbit/s |
| Abgeschaltetes Modul | ~0 % CPU |

Messungen werden als wiederholbarer Test (Demo-Daten, feste Dauer) ins Projekt aufgenommen.

## 9. Hardware

| Gerät | Rolle |
|---|---|
| E310 (AD9361, Ethernet) | Sweeper im Netz, ohne CPU-Last am Rechner; später IQ schmalbandig |
| B210-Klon (USB 3, 56 MHz, 2 RX) | Empfänger für Decoder und IQ-Aufnahmen, bester Kandidat für 802.11 über SDR |
| HackRF One | mobil, schneller Sweep, IQ 20 MS/s (8 bit) |
| WLAN-Adapter mit Monitormodus (z.B. mt7921) | 802.11 einschließlich ESP-NOW und Remote ID |
| nRF52840-Stick (~10 €, noch nicht vorhanden) | 802.15.4 und BLE roh |
| ESP32 Original + ESP32-C3 (vorhanden), ESP32-C5 (evtl.) | BLE-Advertising, WLAN 2.4 GHz; C5 zusätzlich 802.15.4 und 5 GHz |

## 10. Technik (Vorschläge)

| Bereich | Vorschlag | Anmerkung |
|---|---|---|
| GUI | egui/eframe, nativ + WASM | Alternative Tauri + Web-Frontend (zwei Sprachen) |
| Asynchron/Netz | tokio, axum (WebSocket) | |
| WLAN Linux | nl80211 direkt (neli o.ä.) statt `iw` aufrufen | weniger Prozesse, weniger CPU |
| Paketmitschnitt | eigenes Hilfsprogramm (AF_PACKET), pcapng selbst schreiben | kein libpcap nötig |
| SDR-Abstraktion | eigene Trait-Schicht; prüfen: seify / FutureSDR | FutureSDR enthält Beispiele für 802.11 und 802.15.4 (zu verifizieren) |
| HackRF | reiner Rust-Treiber über nusb (zu prüfen) oder libhackrf | |
| UHD | C-API über FFI | GPLv3, siehe §11 |
| FFT | rustfft (SIMD, auch NEON) | |
| Builds | GitHub Actions für Linux x86_64/aarch64, macOS, Windows | |

## 11. Lizenz und Vertrieb

**Entschieden:** Open Source unter **GPLv3** (wie das bestehende Projekt). Damit darf UHD (GPLv3) direkt
eingebunden werden; alle übrigen Bibliotheken unten sind damit vereinbar. Verteilt wird über GitHub
(Releases für Linux, notarisierte macOS-App, Windows); ein Eintrag im Mac App Store ist kein Ziel.

Kenntnisstand, keine Rechtsberatung:

| Bibliothek | Lizenz | Folge |
|---|---|---|
| libhackrf | BSD | unproblematisch |
| libusb, libiio | LGPL-2.1 | dynamisch linken; im App Store heikel |
| UHD | GPLv3 (kommerzielle Lizenz bei NI/Ettus) | mit App-Store-Bedingungen nicht vereinbar; zwingt bei Weitergabe das ganze Programm unter GPLv3 |
| FutureSDR, rustfft, egui, tokio | Apache/MIT | unproblematisch |

- **App Store (macOS):** Sandbox erlaubt keinen Paketmitschnitt, Monitormodus gibt es ohnehin nicht,
  USB-Zugriff nur mit Berechtigung. Realistisch nur als abgespeckter Client ohne UHD.
- Notarisierung mit Developer ID braucht ein Apple-Entwicklerkonto (99 USD/Jahr); ohne startet die App
  nur nach Freigabe in den Systemeinstellungen.

## 12. Rechtliches

- Nur passiver Empfang. Aufzeichnungen fremder Daten-Frames standardmäßig ohne Nutzdaten (§5.2 R1).
- Hinweis in der Oberfläche beim Einschalten von Vollmitschnitt und IQ-Aufnahme.

## 13. Entwicklung

- **Branch `rust`** im bestehenden Repository. Der Rust-Workspace liegt neben der Python-Version, die bis
  zum Gleichstand (M3) unverändert lauffähig bleibt. Danach wird Python entfernt und `rust` nach `main`
  gemergt.
- **Entwickeln auf Linux** (diesem Rechner): Monitormodus, alle SDRs, Hilfsprogramme.
- **MacBook Pro M3:** regelmäßig bauen und testen (Client, CoreWLAN-Scan, SDR über USB), macOS-Builds.
- Python-Version bleibt bis zur Gleichwertigkeit die Referenz. Gemeinsame Testdaten (Demo, aufgezeichnete
  pcapng/Spektren) prüfen, dass beide dieselben Ergebnisse liefern (Parser, Klassifizierung, Angriffe).

## 14. Meilensteine (Vorschlag)

| # | Inhalt | Ergebnis |
|---|---|---|
| M1 | Kern, Datenmodell, Demo-Quellen, E310-Backend, egui mit Kanalgraph, Spektrum, Wasserfall | lauffähige Desktop-App mit Demo und E310 |
| M2 | WLAN-Scan Linux (nl80211), AP-Tabelle, Details, Verbindung, SSID-Liste, HackRF, UHD | Scan-Funktionen wie Python-Version |
| M3 | Monitormodus-Hilfsprogramm, Monitor-Tab, Angriffserkennung, Signalerkennung | **Gleichstand mit der Python-Version** |
| M4 | Server + Web-Client (WASM), Anmeldung, Module ein/aus | **Version 1** |
| M5 | pcapng aufzeichnen/abspielen, Kanalanalyse (W5), macOS-Client und -Scan | |
| M6 | Zweites SDR als Empfänger, SigMF, IQ-Modus in e310d, gemeinsame Wiedergabe | |
| M7 | ESP32-Firmware und -Quelle, Decoder 802.15.4 und BLE-Advertising, Remote ID; nRF52840 sobald vorhanden | |
| M8 | Heatmap (eigenes Programm) | |
| später | weitere Decoder, Windows-Monitormodus, WLC, aarch64-Linux | |

M1 beginnt mit einem kleinen egui-Prototyp (Wasserfall 1500 Punkte × 25 Zeilen/s, nativ und im
Browser), um CPU-Last und Bildrate auf dem älteren Notebook zu bestätigen.

Prototyp (2026-11-29, Ryzen 7 3700X, Demo 2.4 GHz, 25 Bilder/s, Wasserfall an): 0.26 ms pro Bild für die
Oberfläche, ~2–3 % CPU für den ganzen Prozess (glow und wgpu gleich). Zum Vergleich die Python-Version
mit Demo-Daten: ~14 % (dort mit AP-Tabelle und WLAN-Demo, nicht ganz vergleichbar). Im Browser (WebGL)
läuft derselbe Code; WASM 3.9 MB, komprimiert 1.5 MB.

Bezugsgerät i7-7500U (Messlauf, CPU-Mittel inkl. Start):

| Einstellung | Bilder/s | Oberfläche | Demo-Daten | Prozess-CPU |
|---|---|---|---|---|
| Energiesparen, glow, 25 Bilder/s | 24.0 | 1.64 ms | 0.25 ms | 15.4 % |
| Leistung, glow, 25 Bilder/s | 24.8 | 0.36 ms | 0.05 ms | 5.1 % |
| Leistung, wgpu, 25 Bilder/s | 24.7 | 0.35 ms | 0.05 ms | 5.2 % |
| Leistung, glow, 10 Bilder/s | 10.2 | 0.43 ms | 0.11 ms | 2.5 % |

Folgerungen: Ziel (< 20 %) erreicht; glow und wgpu gleichwertig; Energiesparmodus taktet herunter
(gleiche Arbeit, höhere Prozentwerte). Die Bildrate wirkt fast linear auf die CPU-Last → bleibt
einstellbar.

E310-Backend (2026-11-29, echter E310, Ryzen 7 3700X, 25 Bilder/s): 2.4 GHz 25 Sweeps/s (Begrenzung
`max_rate`), 5 GHz 9 Sweeps/s, Prozess ~3 % CPU, Oberfläche 0.33 ms/Bild, Daten 0.06 ms/Bild.

## 15. Entscheidungen

| # | Frage | Entscheidung (2026-11-29) |
|---|---|---|
| 1 | Open Source oder Verkauf | Open Source, GPLv3 |
| 2 | GUI | egui (nativ + WASM) |
| 3 | Heatmap | eigenes Programm auf demselben Kern |
| 4 | Zusatzempfänger | nRF52840 aufnehmen; ESP32 (vorhanden) zuerst |
| 5 | Bluetooth Classic / OcuSync | Bluetooth Classic entfällt; OcuSync offen. Decoder als nachrüstbare Module, auch für weitere Protokolle |
| 6 | Repository | neuer Branch `rust` |
| 7 | Raspberry Pi | vorerst kein Ziel (kein Pi mit USB 3 vorhanden); als E310-Server über Ethernet denkbar, ohne Priorität |
| 8 | Bezugsgerät Leistung | Intel Core i7-7500U |
| 9 | ESP32 | drin lassen; vorhanden Original + C3, C5 evtl. |

Noch offen:

- DJI OcuSync/DroneID
- Name des Projekts in Rust (gleich bleiben „WifiDiver“?)
