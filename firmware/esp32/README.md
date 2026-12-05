# WifiDiver-Zusatzempfänger (ESP32)

Firmware für einen ESP32 als Zusatzempfänger (Anforderungen §5.5a). Sie meldet über USB
(USB-Serial-JTAG) jedes empfangene Paket als Textzeile; WifiDiver dekodiert es im Reiter
**Funkgeräte**.

| Chip | BLE-Advertising | IEEE 802.15.4 (Zigbee, Thread) |
|---|---|---|
| ESP32-C5, ESP32-C6, ESP32-H2 | ja | ja, roh (Promiscuous), ein Kanal oder Durchlauf 11–26 |
| ESP32-C3, ESP32-S3 | ja | – |

ANT/ANT+ kann kein ESP32 empfangen (eigenes Funkprotokoll; dafür braucht es einen nRF52 oder ein SDR).

## Bauen und aufspielen

ESP-IDF ab 6.1 (`. ~/esp/esp-idf/export.sh`), dann:

```
cd firmware/esp32
idf.py set-target esp32c5        # oder esp32c6, esp32h2, esp32c3, …
idf.py build
idf.py -p /dev/ttyACM0 flash
```

Startet die Firmware dauernd neu und verschwindet der Anschluss dabei vom USB, reicht meist die
Stromversorgung nicht: Bei der ersten HF-Kalibrierung zieht der Funkteil kurz viel Strom, und der
Brownout-Detektor setzt den Chip zurück (beobachtet mit einem Seeed XIAO ESP32C5 an einem passiven
Hub). Abhilfe: direkt am Rechner oder an einem Hub mit Netzteil anschliessen. Um eine
Firmware auf ein Gerät in dieser Schleife zu spielen: BOOT halten, RESET drücken, BOOT loslassen.

## Protokoll

Eine Zeile pro Meldung; Zeilen ohne `WD ` (Systemausgaben) ignoriert WifiDiver.

Gerät → Rechner:

```
WD I chip=<name> fw=<version> caps=ble[,154]
WD B <t_us> <rssi> <addr_type> <adresse, 12 hex> <props hex> <phy1> <phy2> <AD-Daten hex>
WD Z <t_us> <kanal> <rssi> <lqi> <PSDU ohne FCS, hex>
WD S kanal=<k> ble=<n> z=<n> verloren=<n>        (jede Sekunde, Zähler seit dem Start)
```

Rechner → Gerät: `?` (Kennung), `c <11..26>` (fester Kanal), `h <ms>` (Kanaldurchlauf, 0 = aus),
`b 0|1` (BLE), `z 0|1` (802.15.4).
