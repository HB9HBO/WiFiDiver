//! Quelle „Server“: Verbindung zu `wifidiver --server` über WebSocket (im Browser und nativ).

use wd_core::Sweep;

use crate::proto::{self, Status, ToClient, ToServer, WifiMsg};
use crate::ws::{Ev, Ws};

/// Wartezeit vor einem neuen Verbindungsversuch (s)
const RETRY_S: f64 = 2.0;
/// So lange nach einer eigenen Änderung die Einstellungen nicht vom Server übernehmen (s)
const EDIT_HOLD_S: f64 = 1.5;

pub struct Remote {
    /// host:port oder wss://… bzw. ws://… (ohne TLS)
    pub addr: String,
    /// Zugangs-Token des Servers
    pub token: String,
    /// nativ: erwarteter Fingerabdruck des Server-Zertifikats (leer = beim nächsten Verbinden merken)
    pub pin: String,
    /// Server hat die Anmeldung abgelehnt: nicht erneut versuchen, bis sich das Token ändert
    pub denied: bool,
    /// Adresse (mit Token) und Fingerabdruck des letzten Verbindungsversuchs
    used: (String, String),
    conn: Option<Ws>,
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
            token: String::new(),
            pin: String::new(),
            denied: false,
            used: Default::default(),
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
    /// WebSocket-Adresse ohne Token (ohne Schema: wss://, ohne Port: Standard-Port)
    pub fn base_url(&self) -> String {
        let a = self.addr.trim().trim_end_matches('/');
        let (scheme, a) = if let Some(r) = a.strip_prefix("ws://") {
            ("ws", r)
        } else if let Some(r) = a.strip_prefix("http://") {
            ("ws", r)
        } else {
            (
                "wss",
                a.trim_start_matches("wss://")
                    .trim_start_matches("https://"),
            )
        };
        let a = a.split('/').next().unwrap_or("");
        let host = if a.is_empty() {
            format!("127.0.0.1:{}", proto::DEFAULT_PORT)
        } else if a.contains(':') && !a.ends_with(']') {
            a.to_string()
        } else {
            format!("{a}:{}", proto::DEFAULT_PORT)
        };
        format!("{scheme}://{host}{}", proto::WS_PATH)
    }

    /// WebSocket-Adresse mit Token
    pub fn url(&self) -> String {
        let t = self.token.trim();
        if t.is_empty() {
            self.base_url()
        } else {
            // Token besteht aus Buchstaben und Ziffern; andere Zeichen kodieren
            let enc: String = t
                .bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect();
            format!("{}?token={enc}", self.base_url())
        }
    }

    /// Weichen Adresse, Token oder Fingerabdruck vom letzten Verbindungsversuch ab?
    pub fn settings_changed(&self) -> bool {
        self.used != (self.url(), self.pin.clone())
    }

    /// Adresse, Token oder Zertifikat geändert: neu verbinden
    pub fn reconnect(&mut self) {
        let want = (self.want, self.want_wifi);
        self.close();
        (self.want, self.want_wifi) = want;
        self.denied = false;
        self.error.clear();
        self.next_try = 0.0;
    }

    fn connect(&mut self, now: f64) {
        self.conn = None;
        self.connected = false;
        self.next_try = now + RETRY_S;
        self.used = (self.url(), self.pin.clone());
        match Ws::connect(&self.url(), &self.pin) {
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
            (Some(c), true) => c.send_text(t),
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
        if (self.want || self.want_wifi)
            && self.conn.is_none()
            && !self.denied
            && now >= self.next_try
        {
            self.connect(now);
        }
        let mut lost = false;
        let mut opened = false;
        let mut status = None;
        if let Some(c) = &self.conn {
            while let Some(e) = c.try_recv() {
                match e {
                    Ev::Opened => opened = true,
                    Ev::Cert(fp) => {
                        // erstes Verbinden: Zertifikat merken
                        if self.pin.is_empty() {
                            self.used.1.clone_from(&fp);
                            self.pin = fp;
                        }
                    }
                    Ev::Binary(b) => {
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
                    Ev::Text(t) => match serde_json::from_str(&t) {
                        Ok(ToClient::Status(s)) => status = Some(*s),
                        Ok(ToClient::Denied { reason }) => {
                            self.error = reason;
                            self.denied = true;
                        }
                        Err(_) => {}
                    },
                    Ev::Error(e) => {
                        self.error = e;
                        lost = true;
                    }
                    Ev::Closed => {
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
        if opened && !self.denied {
            self.connected = true;
            self.opened += 1;
            self.error.clear();
            if let Some((lo, hi)) = self.start {
                self.send(&ToServer::Start { lo, hi });
            }
            for t in std::mem::take(&mut self.pending) {
                if let Some(c) = self.conn.as_mut() {
                    c.send_text(t);
                }
            }
        }
        if self.denied {
            lost = true;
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
