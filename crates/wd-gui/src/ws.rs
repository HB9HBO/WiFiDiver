//! WebSocket der Oberfläche zum Server: im Browser über ewebsock, nativ ein eigener Thread mit
//! tungstenite und rustls (Zertifikat über den Fingerabdruck geprüft, siehe [`crate::tls`]).

pub enum Ev {
    Opened,
    Text(String),
    Binary(Vec<u8>),
    Error(String),
    Closed,
    /// nativ, TLS: Fingerabdruck des Server-Zertifikats
    Cert(String),
}

#[cfg(target_arch = "wasm32")]
pub struct Ws {
    tx: ewebsock::WsSender,
    rx: ewebsock::WsReceiver,
}

#[cfg(target_arch = "wasm32")]
impl Ws {
    /// `pin` gilt nur nativ; im Browser prüft der Browser das Zertifikat
    pub fn connect(url: &str, _pin: &str) -> Result<Self, String> {
        let (tx, rx) = ewebsock::connect(url, ewebsock::Options::default())?;
        Ok(Self { tx, rx })
    }

    pub fn send_text(&mut self, t: String) {
        self.tx.send(ewebsock::WsMessage::Text(t));
    }

    pub fn try_recv(&self) -> Option<Ev> {
        use ewebsock::{WsEvent, WsMessage};
        loop {
            return Some(match self.rx.try_recv()? {
                WsEvent::Opened => Ev::Opened,
                WsEvent::Message(WsMessage::Text(t)) => Ev::Text(t),
                WsEvent::Message(WsMessage::Binary(b)) => Ev::Binary(b),
                WsEvent::Message(_) => continue,
                WsEvent::Error(e) => Ev::Error(e),
                WsEvent::Closed => Ev::Closed,
            });
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::Ws;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::io::{self, Read, Write};
    use std::net::{TcpStream, ToSocketAddrs};
    use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tungstenite::{Error, Message, WebSocket};

    use super::Ev;

    trait Stream: Read + Write + Send {}
    impl<T: Read + Write + Send> Stream for T {}

    /// Verbindung; `Drop` schliesst sie (der Thread endet)
    pub struct Ws {
        tx: Sender<String>,
        rx: Receiver<Ev>,
    }

    impl Ws {
        pub fn connect(url: &str, pin: &str) -> Result<Self, String> {
            let (tx, out) = mpsc::channel();
            let (ev, rx) = mpsc::channel();
            let (url, pin) = (url.to_string(), pin.to_string());
            std::thread::Builder::new()
                .name("wd-server-verbindung".into())
                .spawn(move || run(&url, &pin, out, ev))
                .map_err(|e| e.to_string())?;
            Ok(Self { tx, rx })
        }

        pub fn send_text(&mut self, t: String) {
            let _ = self.tx.send(t);
        }

        pub fn try_recv(&self) -> Option<Ev> {
            self.rx.try_recv().ok()
        }
    }

    fn run(url: &str, pin: &str, out: Receiver<String>, ev: Sender<Ev>) {
        let mut ws = match open(url, pin, &ev) {
            Ok(ws) => ws,
            Err(e) => {
                let _ = ev.send(Ev::Error(e));
                return;
            }
        };
        if ev.send(Ev::Opened).is_err() {
            return;
        }
        let would_block = |e: &Error| matches!(e, Error::Io(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut));
        loop {
            loop {
                match out.try_recv() {
                    Ok(t) => {
                        if let Err(e) = ws.write(Message::Text(t))
                            && !would_block(&e)
                        {
                            let _ = ev.send(Ev::Error(e.to_string()));
                            return;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        // Oberfläche hat die Verbindung verworfen
                        let _ = ws.close(None);
                        let _ = ws.flush();
                        return;
                    }
                }
            }
            if let Err(e) = ws.flush()
                && !would_block(&e)
            {
                let _ = ev.send(Ev::Error(e.to_string()));
                return;
            }
            let sent = match ws.read() {
                Ok(Message::Text(t)) => ev.send(Ev::Text(t)),
                Ok(Message::Binary(b)) => ev.send(Ev::Binary(b)),
                Ok(Message::Close(_)) => {
                    let _ = ev.send(Ev::Closed);
                    return;
                }
                Ok(_) => Ok(()),
                Err(e) if would_block(&e) => Ok(()),
                Err(Error::ConnectionClosed | Error::AlreadyClosed) => {
                    let _ = ev.send(Ev::Closed);
                    return;
                }
                Err(e) => {
                    let _ = ev.send(Ev::Error(e.to_string()));
                    return;
                }
            };
            if sent.is_err() {
                return; // niemand hört mehr zu
            }
        }
    }

    fn open(url: &str, pin: &str, ev: &Sender<Ev>) -> Result<WebSocket<Box<dyn Stream>>, String> {
        let (tls, rest) = if let Some(r) = url.strip_prefix("wss://") {
            (true, r)
        } else if let Some(r) = url.strip_prefix("ws://") {
            (false, r)
        } else {
            return Err(format!("ungültige Adresse {url}"));
        };
        let hostport = rest.split('/').next().unwrap_or("");
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) if !h.is_empty() && !p.contains(']') => (
                h,
                p.parse::<u16>()
                    .map_err(|_| format!("ungültiger Port in {url}"))?,
            ),
            _ => (hostport, if tls { 443 } else { 80 }),
        };
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let addr = (host, port)
            .to_socket_addrs()
            .map_err(|e| format!("{host}: {e}"))?
            .next()
            .ok_or_else(|| format!("{host}: keine Adresse"))?;
        let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(4))
            .map_err(|e| format!("{addr}: {e}"))?;
        let _ = tcp.set_nodelay(true);
        let sock = tcp.try_clone().map_err(|e| e.to_string())?;
        sock.set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        let stream: Box<dyn Stream> = if tls {
            let seen = Arc::new(Mutex::new(None));
            let cfg = crate::tls::client_config(pin, seen.clone())?;
            let name = rustls::pki_types::ServerName::try_from(host.to_string())
                .map_err(|e| e.to_string())?;
            let conn =
                rustls::ClientConnection::new(Arc::new(cfg), name).map_err(|e| e.to_string())?;
            let mut s = rustls::StreamOwned::new(conn, tcp);
            let hs = (|| {
                while s.conn.is_handshaking() {
                    s.conn.complete_io(&mut s.sock)?;
                }
                Ok::<_, io::Error>(())
            })();
            if let Some(fp) = seen.lock().ok().and_then(|mut x| x.take()) {
                let _ = ev.send(Ev::Cert(fp));
            }
            hs.map_err(|e| format!("TLS: {e}"))?;
            Box::new(s)
        } else {
            Box::new(tcp)
        };
        let (ws, _) = tungstenite::client(url, stream).map_err(|e| match e {
            tungstenite::HandshakeError::Failure(e) => e.to_string(),
            tungstenite::HandshakeError::Interrupted(_) => "Zeitüberschreitung".into(),
        })?;
        // kurze Lesezeit: dazwischen werden ausgehende Nachrichten verschickt
        sock.set_read_timeout(Some(Duration::from_millis(20)))
            .map_err(|e| e.to_string())?;
        Ok(ws)
    }
}
