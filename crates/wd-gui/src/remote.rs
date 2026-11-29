//! Quelle „Server“: Verbindung zu `wifidiver --server` über WebSocket (im Browser und nativ).

use ewebsock::{WsEvent, WsMessage, WsReceiver, WsSender};
use wd_core::Sweep;

use crate::proto::{self, Status, ToClient, ToServer, WifiMsg};

/// Wartezeit vor einem neuen Verbindungsversuch (s)
const RETRY_S: f64 = 2.0;
/// So lange nach einer eigenen Änderung die Einstellungen nicht vom Server übernehmen (s)
const EDIT_HOLD_S: f64 = 1.5;

pub struct Remote {
    /// host:port oder ws://…
    pub addr: String,
    conn: Option<(WsSender, WsReceiver)>,
    pub connected: bool,
    pub status: Option<Status>,
    /// Fehler der Verbindung
    pub error: String,
    /// soll verbunden sein (Quelle gestartet)
    want: bool,
    /// WLAN über den Server gewünscht (verbindet auch ohne SDR-Quelle „Server“)
    pub want_wifi: bool,
    /// empfangene WLAN-Nachrichten (holt die WLAN-Seite ab)
    pub wifi_in: Vec<WifiMsg>,
    /// zählt hergestellte Verbindungen (danach Befehle erneut senden)
    pub opened: u64,
    /// vor dem Verbindungsaufbau gegebene Befehle (werden danach gesendet)
    pending: Vec<String>,
    next_try: f64,
    /// Bereich des letzten Starts (nach dem Wiederverbinden erneut senden)
    start: Option<(f64, f64)>,
    pub last_edit: f64,
    /// Zeilen pro Sekunde (Anzeige)
    rows: std::collections::VecDeque<f64>,
}

impl Default for Remote {
    fn default() -> Self {
        Self {
            addr: String::new(),
            conn: None,
            connected: false,
            status: None,
            error: String::new(),
            want: false,
            want_wifi: false,
            wifi_in: Vec::new(),
            opened: 0,
            pending: Vec::new(),
            next_try: 0.0,
            start: None,
            last_edit: f64::NEG_INFINITY,
            rows: Default::default(),
        }
    }
}

impl Remote {
    /// WebSocket-Adresse aus `addr` (ohne Schema: ws://, ohne Port: Standard-Port)
    pub fn url(&self) -> String {
        let a = self.addr.trim().trim_end_matches('/');
        if a.starts_with("ws://") || a.starts_with("wss://") {
            return a.to_string();
        }
        let a = a
            .trim_start_matches("http://")
            .trim_start_matches("https://");
        let host = if a.is_empty() {
            format!("127.0.0.1:{}", proto::DEFAULT_PORT)
        } else if a.contains(':') && !a.ends_with(']') {
            a.to_string()
        } else {
            format!("{a}:{}", proto::DEFAULT_PORT)
        };
        format!("ws://{host}{}", proto::WS_PATH)
    }

    fn connect(&mut self, now: f64) {
        self.conn = None;
        self.connected = false;
        self.next_try = now + RETRY_S;
        match ewebsock::connect(self.url(), ewebsock::Options::default()) {
            Ok(c) => self.conn = Some(c),
            Err(e) => self.error = e,
        }
    }

    /// SDR-Quelle „Server“ beenden; die Verbindung bleibt, solange das WLAN sie braucht
    pub fn disconnect(&mut self) {
        self.want = false;
        self.start = None;
        if !self.want_wifi {
            self.close();
        }
    }

    /// Verbindung schliessen; die Quellen am Server laufen weiter
    pub fn close(&mut self) {
        self.pending.clear();
        self.conn = None;
        self.connected = false;
        self.status = None;
    }

    /// Befehl senden; vor dem Verbindungsaufbau vormerken (höchstens einige)
    pub fn send(&mut self, cmd: &ToServer) {
        let Ok(t) = serde_json::to_string(cmd) else {
            return;
        };
        match (self.conn.as_mut(), self.connected) {
            (Some((tx, _)), true) => tx.send(WsMessage::Text(t)),
            _ if self.pending.len() < 16 => self.pending.push(t),
            _ => {}
        }
    }

    /// Quelle am Server für den Bereich starten (verbindet bei Bedarf)
    pub fn start(&mut self, lo: f64, hi: f64, now: f64) {
        self.want = true;
        self.start = Some((lo, hi));
        if self.conn.is_none() {
            self.connect(now);
        } else if self.connected {
            self.send(&ToServer::Start { lo, hi });
        } // sonst sendet der Verbindungsaufbau den Bereich
    }

    pub fn stop(&mut self) {
        self.start = None;
        self.send(&ToServer::Stop);
    }

    /// Ereignisse abholen; empfangene Zeilen als Sweeps nach `out`
    pub fn poll(&mut self, now: f64, out: &mut Vec<Sweep>) {
        if (self.want || self.want_wifi) && self.conn.is_none() && now >= self.next_try {
            self.connect(now);
        }
        let mut lost = false;
        let mut opened = false;
        let mut status = None;
        if let Some((_, rx)) = &self.conn {
            while let Some(e) = rx.try_recv() {
                match e {
                    WsEvent::Opened => opened = true,
                    WsEvent::Message(WsMessage::Binary(b)) => {
                        if let Some(s) = proto::decode_row(&b, now) {
                            // Zeilen nur, solange die SDR-Quelle „Server“ läuft
                            if self.want {
                                out.push(s);
                                self.rows.push_back(now);
                            }
                        } else if let Some(m) = proto::decode_wifi(&b)
                            && self.want_wifi
                        {
                            self.wifi_in.push(m);
                        }
                    }
                    WsEvent::Message(WsMessage::Text(t)) => {
                        if let Ok(ToClient::Status(s)) = serde_json::from_str(&t) {
                            status = Some(*s);
                        }
                    }
                    WsEvent::Message(_) => {}
                    WsEvent::Error(e) => {
                        self.error = e;
                        lost = true;
                    }
                    WsEvent::Closed => {
                        if self.error.is_empty() {
                            self.error = "Verbindung geschlossen".into();
                        }
                        lost = true;
                    }
                }
            }
        }
        if let Some(s) = status {
            self.take_status(s, now);
        }
        if opened {
            self.connected = true;
            self.opened += 1;
            self.error.clear();
            if let Some((lo, hi)) = self.start {
                self.send(&ToServer::Start { lo, hi });
            }
            for t in std::mem::take(&mut self.pending) {
                if let Some((tx, _)) = self.conn.as_mut() {
                    tx.send(WsMessage::Text(t));
                }
            }
        }
        if lost {
            self.conn = None;
            self.connected = false;
            self.next_try = now + RETRY_S;
        }
        while self.rows.front().is_some_and(|&t| t < now - 2.0) {
            self.rows.pop_front();
        }
    }

    fn take_status(&mut self, mut s: Status, now: f64) {
        // Einstellungen, die gerade bearbeitet werden, nicht überschreiben
        if now - self.last_edit < EDIT_HOLD_S
            && let Some(old) = &self.status
        {
            s.e310 = old.e310.clone();
            s.hackrf = old.hackrf.clone();
            s.uhd = old.uhd.clone();
            s.demo_rate = old.demo_rate;
        }
        self.status = Some(s);
    }

    /// Zeilen pro Sekunde (Mittel über 2 s)
    pub fn row_rate(&self) -> f64 {
        self.rows.len() as f64 / 2.0
    }

    /// Schlüssel der Quelle am Server (für den Pegel-Offset)
    pub fn kind(&self) -> &str {
        self.status.as_ref().map_or("", |s| s.kind.as_str())
    }
}
