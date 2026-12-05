//! Zusatzempfänger (§5.5a) über USB-Seriell. Zurzeit: ESP32 mit der Firmware aus
//! `firmware/esp32` (BLE-Scan, auf ESP32-C5/C6/H2 zusätzlich 802.15.4 roh).
//!
//! Ein Hintergrund-Thread liest die Textzeilen des Geräts, wandelt sie in [`wd_decode::Packet`]
//! und reicht sie über einen Kanal weiter; Befehle (Kanal, Durchlauf, BLE/802.15.4 ein/aus) gehen
//! den umgekehrten Weg. Verschwindet der Anschluss, versucht der Thread alle 2 s neu zu verbinden.

mod serial;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wd_decode::{Medium, Packet};

pub use serial::list_ports;

/// Kennung des Geräts (Zeile „WD I“)
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceInfo {
    pub port: String,
    pub chip: String,
    pub firmware: String,
    pub ble: bool,
    pub ieee802154: bool,
}

/// Zählerstand (Zeile „WD S“, einmal pro Sekunde)
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub channel: u16,
    pub ble: u64,
    pub ieee802154: u64,
    pub lost: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AuxMsg {
    Info(DeviceInfo),
    Status(Status),
    /// Paket; `t` ist die Empfangszeit in Sekunden seit dem Start des Empfängers
    Packet(Packet),
    /// Verbindung verloren oder nicht möglich (Text für die Statuszeile)
    Error(String),
}

/// Befehle an die Firmware
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AuxCmd {
    Channel(u16),
    /// Kanaldurchlauf mit dieser Verweildauer (0 = aus)
    Hop(u32),
    Ble(bool),
    Ieee802154(bool),
}

impl AuxCmd {
    fn line(self) -> String {
        match self {
            AuxCmd::Channel(c) => format!("c {c}\n"),
            AuxCmd::Hop(ms) => format!("h {ms}\n"),
            AuxCmd::Ble(on) => format!("b {}\n", on as u8),
            AuxCmd::Ieee802154(on) => format!("z {}\n", on as u8),
        }
    }
}

/// Laufender Empfänger; beim Fallenlassen wird der Thread beendet
pub struct AuxReceiver {
    rx: Receiver<AuxMsg>,
    cmd: Sender<AuxCmd>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AuxReceiver {
    /// `port` leer = ersten passenden Anschluss suchen. `init` wird nach jeder (Wieder-)Verbindung
    /// gesendet (gewünschter Zustand).
    pub fn start(port: &str, init: Vec<AuxCmd>) -> Self {
        let (tx, rx) = channel();
        let (cmd, cmd_rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let port = port.to_string();
        let thread = std::thread::Builder::new()
            .name("wd-aux".into())
            .spawn(move || run(&port, init, &tx, &cmd_rx, &st))
            .ok();
        Self {
            rx,
            cmd,
            stop,
            thread,
        }
    }

    pub fn send(&self, c: AuxCmd) {
        let _ = self.cmd.send(c);
    }

    /// alle seit dem letzten Aufruf eingegangenen Meldungen
    pub fn drain(&self) -> Vec<AuxMsg> {
        self.rx.try_iter().collect()
    }
}

impl Drop for AuxReceiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(
    want: &str,
    init: Vec<AuxCmd>,
    tx: &Sender<AuxMsg>,
    cmd_rx: &Receiver<AuxCmd>,
    stop: &AtomicBool,
) {
    let t0 = Instant::now();
    // aktueller Sollzustand: Anfangsbefehle, ergänzt um spätere Befehle (für Wiederverbindung)
    let mut state = init;
    while !stop.load(Ordering::Relaxed) {
        let port = if want.is_empty() {
            list_ports().into_iter().next()
        } else {
            Some(want.to_string())
        };
        let Some(port) = port else {
            let _ = tx.send(AuxMsg::Error("kein ESP32 gefunden".into()));
            sleep_unless(stop, 2000);
            continue;
        };
        let mut sp = match serial::Port::open(&port) {
            Ok(p) => p,
            Err(e) => {
                let _ = tx.send(AuxMsg::Error(format!("{port}: {e}")));
                sleep_unless(stop, 2000);
                continue;
            }
        };
        let mut out = String::from("?\n");
        for c in &state {
            out += &c.line();
        }
        let _ = sp.write(out.as_bytes());
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut last_data = Instant::now();
        loop {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            for c in cmd_rx.try_iter() {
                merge(&mut state, c);
                let _ = sp.write(c.line().as_bytes());
            }
            match sp.read(&mut chunk) {
                Ok(0) => {
                    // Die Firmware meldet sich jede Sekunde; 5 s Stille = Gerät hängt oder fehlt
                    if last_data.elapsed() > Duration::from_secs(5) {
                        let _ = tx.send(AuxMsg::Error(format!("{port}: keine Daten")));
                        break;
                    }
                }
                Ok(n) => {
                    last_data = Instant::now();
                    buf.extend_from_slice(&chunk[..n]);
                    while let Some(i) = buf.iter().position(|&b| b == b'\n') {
                        let line: Vec<u8> = buf.drain(..=i).collect();
                        let t = t0.elapsed().as_secs_f64();
                        if let Some(m) = parse_line(&String::from_utf8_lossy(&line), t, &port) {
                            let _ = tx.send(m);
                        }
                    }
                    if buf.len() > 8192 {
                        buf.clear();
                    }
                }
                Err(e) => {
                    let _ = tx.send(AuxMsg::Error(format!("{port}: {e}")));
                    break;
                }
            }
        }
        sleep_unless(stop, 1000);
    }
}

/// Befehl in den Sollzustand übernehmen (je Art nur der letzte; Kanal und Durchlauf schliessen
/// sich aus)
fn merge(state: &mut Vec<AuxCmd>, c: AuxCmd) {
    let same = |a: &AuxCmd| {
        matches!(
            (a, &c),
            (
                AuxCmd::Channel(_) | AuxCmd::Hop(_),
                AuxCmd::Channel(_) | AuxCmd::Hop(_)
            ) | (AuxCmd::Ble(_), AuxCmd::Ble(_))
                | (AuxCmd::Ieee802154(_), AuxCmd::Ieee802154(_))
        )
    };
    state.retain(|a| !same(a));
    state.push(c);
}

fn sleep_unless(stop: &AtomicBool, ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Eine Zeile der Firmware auswerten; fremde Zeilen (Systemausgaben) ergeben `None`
pub fn parse_line(line: &str, t: f64, port: &str) -> Option<AuxMsg> {
    let line = line.trim();
    let rest = line.strip_prefix("WD ")?;
    let mut it = rest.split_ascii_whitespace();
    match it.next()? {
        "I" => {
            let mut info = DeviceInfo {
                port: port.into(),
                ..Default::default()
            };
            for kv in it {
                match kv.split_once('=') {
                    Some(("chip", v)) => info.chip = v.into(),
                    Some(("fw", v)) => info.firmware = v.into(),
                    Some(("caps", v)) => {
                        info.ble = v.split(',').any(|c| c == "ble");
                        info.ieee802154 = v.split(',').any(|c| c == "154");
                    }
                    _ => {}
                }
            }
            Some(AuxMsg::Info(info))
        }
        "S" => {
            let mut s = Status::default();
            for kv in it {
                let Some((k, v)) = kv.split_once('=') else {
                    continue;
                };
                let n: u64 = v.parse().unwrap_or(0);
                match k {
                    "kanal" => s.channel = n as u16,
                    "ble" => s.ble = n,
                    "z" => s.ieee802154 = n,
                    "verloren" => s.lost = n,
                    _ => {}
                }
            }
            Some(AuxMsg::Status(s))
        }
        "B" => {
            let t_us: i64 = it.next()?.parse().ok()?;
            let rssi: f32 = it.next()?.parse().ok()?;
            let addr_type: u8 = it.next()?.parse().ok()?;
            let a = unhex(it.next()?)?;
            let props = u8::from_str_radix(it.next()?, 16).ok()?;
            let phy1: u8 = it.next()?.parse().ok()?;
            let phy2: u8 = it.next()?.parse().ok()?;
            let data = unhex(it.next().unwrap_or(""))?;
            Some(AuxMsg::Packet(Packet {
                t,
                t_dev_us: Some(t_us),
                channel: None,
                rssi: Some(rssi),
                medium: Medium::BleAdv {
                    addr: a.try_into().ok()?,
                    addr_type,
                    props,
                    phy: (phy1, phy2),
                },
                data,
            }))
        }
        "Z" => {
            let t_us: i64 = it.next()?.parse().ok()?;
            let ch: u16 = it.next()?.parse().ok()?;
            let rssi: f32 = it.next()?.parse().ok()?;
            let lqi: u8 = it.next()?.parse().ok()?;
            let data = unhex(it.next().unwrap_or(""))?;
            Some(AuxMsg::Packet(Packet {
                t,
                t_dev_us: Some(t_us),
                channel: Some(ch),
                rssi: Some(rssi),
                medium: Medium::Ieee802154 { lqi },
                data,
            }))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines() {
        let m = parse_line("WD I chip=esp32c5 fw=0.1 caps=ble,154\r\n", 0.0, "p").unwrap();
        assert!(matches!(m, AuxMsg::Info(ref i) if i.ieee802154 && i.ble && i.chip == "esp32c5"));
        let m = parse_line("WD S kanal=18 ble=256 z=3 verloren=0", 0.0, "p").unwrap();
        assert!(matches!(m, AuxMsg::Status(ref s) if s.channel == 18 && s.ble == 256));
        let m = parse_line(
            "WD B 4235305 -51 1 469dcf678b5c 10 1 0 02011a17ff4c0009",
            1.5,
            "p",
        )
        .unwrap();
        let AuxMsg::Packet(p) = m else { panic!() };
        assert_eq!(p.rssi, Some(-51.0));
        assert!(matches!(
            p.medium,
            Medium::BleAdv {
                addr: [0x46, ..],
                props: 0x10,
                ..
            }
        ));
        let m = parse_line("WD Z 99 15 -70 210 02002a", 0.0, "p").unwrap();
        assert!(
            matches!(m, AuxMsg::Packet(ref p) if p.channel == Some(15) && p.data == [2, 0, 0x2a])
        );
        assert!(parse_line("W (138) spi_flash: ...", 0.0, "p").is_none());
        assert!(parse_line("WD B 1 2", 0.0, "p").is_none());
        assert!(parse_line("WD Z 1 15 -70 210 0g", 0.0, "p").is_none());
    }

    #[test]
    fn merge_keeps_last() {
        let mut s = vec![AuxCmd::Channel(15), AuxCmd::Ble(true)];
        merge(&mut s, AuxCmd::Hop(300));
        merge(&mut s, AuxCmd::Ble(false));
        assert_eq!(s, vec![AuxCmd::Hop(300), AuxCmd::Ble(false)]);
    }
}
