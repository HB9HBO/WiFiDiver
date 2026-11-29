# WifiDiver in Rust (in Arbeit)

Neubau nach `anforderungen-wifidiver-neu.md`. Stand: **M1, erster Schritt** – Prototyp mit
Spektrum und Wasserfall aus Demo-Daten, nativ und im Browser.

| Crate | Inhalt |
|---|---|
| `wd-core` | Datenmodell (Sweep, Anzeigeraster, Bänder), Demo-SDR; ohne Oberfläche, läuft auch als WebAssembly |
| `wd-gui` | Oberfläche mit egui: Spektrum (Live gefüllt, Mittelwert, Peak-Hold), Frequenzachse mit Kanälen, Wasserfall als Ringpuffer-Textur, Zoom/Pan synchron |

Voraussetzung: Rust ab 1.95 (über rustup; das Debian-Paket ist zu alt).

## Nativ

```
cargo run --release -p wd-gui -- --band 5
```

Optionen: `--renderer glow|wgpu`, `--fps N`, `--rate SWEEPS/S`, `--band 2.4|5|6`.
Mausrad = Zoom, Ziehen = Verschieben, Doppelklick = ganzes Band.

Messlauf: `--seconds 15` gibt Bildrate, Zeit pro Bild und CPU-Last des Prozesses aus und beendet sich;
mit `--screenshot bild.ppm` zusätzlich ein Bildschirmfoto.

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
