//! TLS für Server und native Oberfläche (rustls mit ring).
//!
//! Der Server erzeugt ohne eigenes Zertifikat einmalig ein selbstsigniertes. Die native Oberfläche
//! prüft es nicht gegen eine Zertifizierungsstelle, sondern über seinen SHA-256-Fingerabdruck:
//! beim ersten Verbinden wird er gemerkt (wie bei SSH), danach muss er übereinstimmen.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, ring as provider};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme};

/// SHA-256 eines Zertifikats, z.B. "AB:12:…"
pub fn fingerprint(der: &[u8]) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, der);
    d.as_ref()
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

#[derive(Debug)]
struct Pinned {
    /// erwarteter Fingerabdruck; leer = jeden annehmen (erstes Verbinden)
    pin: String,
    /// Fingerabdruck des Servers (für die Anzeige und zum Merken)
    seen: Arc<Mutex<Option<String>>>,
    algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint(end_entity);
        if let Ok(mut s) = self.seen.lock() {
            *s = Some(fp.clone());
        }
        if self.pin.is_empty() || self.pin.eq_ignore_ascii_case(&fp) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "Zertifikat des Servers hat sich geändert – nur wenn das erwartet ist (Server neu \
                 eingerichtet), unter Quelle „Zertifikat vergessen“"
                    .into(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

/// Client-Konfiguration mit Fingerabdruck-Prüfung; `seen` erhält den Fingerabdruck des Servers
pub fn client_config(pin: &str, seen: Arc<Mutex<Option<String>>>) -> Result<ClientConfig, String> {
    let p = Arc::new(provider::default_provider());
    let algs = p.signature_verification_algorithms;
    Ok(ClientConfig::builder_with_provider(p)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned {
            pin: pin.trim().to_string(),
            seen,
            algs,
        }))
        .with_no_client_auth())
}

/// Server-Konfiguration aus PEM-Dateien; dazu der Fingerabdruck des Zertifikats
pub fn server_config(cert: &Path, key: &Path) -> Result<(Arc<ServerConfig>, String), String> {
    let certs = CertificateDer::pem_file_iter(cert)
        .and_then(|it| it.collect::<Result<Vec<_>, _>>())
        .map_err(|e| format!("Zertifikat {}: {e}", cert.display()))?;
    let first = certs
        .first()
        .ok_or_else(|| format!("kein Zertifikat in {}", cert.display()))?;
    let fp = fingerprint(first);
    let key = PrivateKeyDer::from_pem_file(key)
        .map_err(|e| format!("Schlüssel {}: {e}", key.display()))?;
    let cfg = ServerConfig::builder_with_provider(Arc::new(provider::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| e.to_string())?;
    Ok((Arc::new(cfg), fp))
}

/// Selbstsigniertes Zertifikat in `dir` anlegen, falls noch keines da ist; (Zertifikat, Schlüssel)
pub fn self_signed(dir: &Path, names: Vec<String>) -> Result<(PathBuf, PathBuf), String> {
    let cert = dir.join("server-cert.pem");
    let key = dir.join("server-key.pem");
    if cert.is_file() && key.is_file() {
        return Ok((cert, key));
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let ck = rcgen::generate_simple_self_signed(names).map_err(|e| e.to_string())?;
    write_private(&key, ck.signing_key.serialize_pem().as_bytes())?;
    std::fs::write(&cert, ck.cert.pem()).map_err(|e| e.to_string())?;
    Ok((cert, key))
}

/// Datei nur für den Besitzer lesbar schreiben (Schlüssel, Token)
pub fn write_private(path: &Path, data: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    f.write_all(data).map_err(|e| e.to_string())
}

/// Zufälliges Token (32 Zeichen aus A–Z, a–z, 0–9)
pub fn random_token() -> String {
    use ring::rand::SecureRandom;
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut b = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut b)
        .expect("Zufallsquelle");
    // 248 = 4 · 62: ohne Verzerrung, verworfene Bytes kommen praktisch nie vor
    let mut out = String::new();
    let mut pool = b.to_vec();
    while out.len() < 32 {
        if pool.is_empty() {
            let mut more = [0u8; 32];
            ring::rand::SystemRandom::new()
                .fill(&mut more)
                .expect("Zufallsquelle");
            pool.extend_from_slice(&more);
        }
        let x = pool.pop().unwrap();
        if x < 248 {
            out.push(ABC[(x % 62) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_and_fingerprint() {
        let t = random_token();
        assert_eq!(t.len(), 32);
        assert!(t.bytes().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(t, random_token());
        let fp = fingerprint(b"abc");
        assert!(fp.starts_with("BA:78:16:BF"), "{fp}");
        assert_eq!(fp.len(), 32 * 3 - 1);
    }

    #[test]
    fn self_signed_roundtrip() {
        let dir = std::env::temp_dir().join(format!("wd-tls-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (c, k) = self_signed(&dir, vec!["localhost".into()]).unwrap();
        let (_, fp) = server_config(&c, &k).unwrap();
        assert_eq!(fp.len(), 95);
        // zweiter Aufruf: dasselbe Zertifikat
        let (c2, k2) = self_signed(&dir, vec!["x".into()]).unwrap();
        assert_eq!(server_config(&c2, &k2).unwrap().1, fp);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
