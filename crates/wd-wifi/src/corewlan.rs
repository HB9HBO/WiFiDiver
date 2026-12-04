//! WLAN unter macOS über CoreWLAN: Interfaces, Scan und aktuelle Verbindung.
//!
//! CoreWLAN liefert je Netz die rohen Informationselemente des Beacons; daraus rechnet dieselbe
//! Auswertung wie unter Linux Kanalbreite, Sicherheit, Generation usw. SSID und BSSID gibt macOS
//! nur heraus, wenn das Programm die Ortungsdienste nutzen darf (siehe [`crate::location`]);
//! ohne Freigabe fehlen sie und der Scan meldet einen Hinweis.

use objc2::rc::Retained;
use objc2_core_wlan::{
    CWChannel, CWChannelBand, CWChannelWidth, CWInterface, CWNetwork, CWPHYMode, CWSecurity,
    CWWiFiClient,
};
use objc2_foundation::{NSData, NSString};
use wd_core::Band;
use wd_core::wifi::link::{LinkInfo, RateInfo, StationInfo, SurveyInfo};
use wd_core::wifi::{AccessPoint, Mac};

use crate::IfaceInfo;

/// Hinweis, wenn macOS SSID/BSSID zurückhält
pub const LOCATION_HINT: &str = "macOS gibt Netznamen und BSSIDs nur mit Ortungsdiensten heraus: \
     Systemeinstellungen → Datenschutz & Sicherheit → Ortungsdienste → WifiDiver erlauben \
     (WifiDiver als App starten, siehe docs/installation-macos.md)";

fn string(s: Option<Retained<NSString>>) -> String {
    s.map(|s| s.to_string()).unwrap_or_default()
}

fn bytes(d: Option<Retained<NSData>>) -> Vec<u8> {
    d.map(|d| d.to_vec()).unwrap_or_default()
}

fn client() -> Retained<CWWiFiClient> {
    // SAFETY: Klassenmethode ohne Vorbedingungen
    unsafe { CWWiFiClient::sharedWiFiClient() }
}

/// Interface nach Name (leer = Standard-Interface)
pub fn interface(name: &str) -> Option<Retained<CWInterface>> {
    let c = client();
    // SAFETY: einfache Abfragen am geteilten Client
    unsafe {
        if name.is_empty() {
            c.interface()
        } else {
            c.interfaceWithName(Some(&NSString::from_str(name)))
        }
    }
}

/// Verbunden = hat einen Kanal und sendet (Rate > 0)
fn is_connected(i: &CWInterface) -> bool {
    // SAFETY: Eigenschaften lesen
    unsafe { i.wlanChannel().is_some() && i.transmitRate() > 0.0 }
}

pub fn interfaces() -> Vec<IfaceInfo> {
    // SAFETY: Eigenschaften lesen
    let list = unsafe { client().interfaces() };
    list.map(|l| {
        l.iter()
            .map(|i| IfaceInfo {
                // SAFETY: Eigenschaft lesen
                name: string(unsafe { i.interfaceName() }),
                monitor: false,
                connected: is_connected(&i),
            })
            .filter(|i| !i.name.is_empty())
            .collect()
    })
    .unwrap_or_default()
}

/// Frequenz (MHz) eines CoreWLAN-Kanals
fn chan_freq(ch: &CWChannel) -> Option<f64> {
    // SAFETY: Eigenschaften lesen
    let (n, band) = unsafe { (ch.channelNumber(), ch.channelBand()) };
    let band = match band {
        CWChannelBand::Band2GHz => Band::B2g4,
        CWChannelBand::Band5GHz => Band::B5g,
        CWChannelBand::Band6GHz => Band::B6g,
        _ if (1..=14).contains(&n) => Band::B2g4,
        _ => Band::B5g,
    };
    (n > 0).then(|| band.channel_freq(n as u32))
}

fn chan_width(ch: &CWChannel) -> Option<u32> {
    // SAFETY: Eigenschaft lesen
    match unsafe { ch.channelWidth() } {
        CWChannelWidth::Width20MHz => Some(20),
        CWChannelWidth::Width40MHz => Some(40),
        CWChannelWidth::Width80MHz => Some(80),
        CWChannelWidth::Width160MHz => Some(160),
        _ => None,
    }
}

pub struct Scan {
    pub aps: Vec<AccessPoint>,
    /// Netze ohne BSSID (Ortungsdienste nicht freigegeben)
    pub hidden_by_os: usize,
}

/// Aktiven Scan ausführen (blockiert 1–3 s)
pub fn scan(i: &CWInterface) -> Result<Scan, String> {
    // SAFETY: Scan am Interface; Ergebnis ist eine Menge von CWNetwork
    let set = unsafe { i.scanForNetworksWithName_error(None) }
        .map_err(|e| e.localizedDescription().to_string())?;
    let mut out = Scan {
        aps: Vec::new(),
        hidden_by_os: 0,
    };
    for net in set.iter() {
        match network(&net) {
            Some(ap) => out.aps.push(ap),
            None => out.hidden_by_os += 1,
        }
    }
    Ok(out)
}

fn network(net: &CWNetwork) -> Option<AccessPoint> {
    // SAFETY: Eigenschaften lesen
    unsafe {
        let bssid = Mac::parse(&string(net.bssid()))?;
        let ch = net.wlanChannel()?;
        let freq = chan_freq(&ch)?;
        // CoreWLAN kennt das Capability-Feld nicht: „verschlüsselt“ aus den Sicherheitsarten
        let privacy = !net.supportsSecurity(CWSecurity::None);
        let cap = if privacy { 0x0010 } else { 0 };
        let mut ap = AccessPoint::from_scan(
            bssid,
            freq,
            net.rssiValue() as f32,
            cap,
            bytes(net.informationElementData()),
        )?;
        if ap.ssid.is_empty() {
            ap.ssid = string(net.ssid());
        }
        // ohne Elemente: Breite wenigstens aus dem Kanal
        if ap.ies.is_empty()
            && let Some(w) = chan_width(&ch)
        {
            ap.width = w;
        }
        if ap.country.is_empty() {
            ap.country = string(net.countryCode());
        }
        let bi = net.beaconInterval();
        ap.beacon_interval = (bi > 0).then_some(bi as u16);
        Some(ap)
    }
}

fn phy_generation(m: CWPHYMode) -> u8 {
    match m {
        CWPHYMode::Mode11n => 4,
        CWPHYMode::Mode11ac => 5,
        CWPHYMode::Mode11ax => 6,
        // neuere macOS-Versionen: 802.11be
        m if m.0 >= 7 => 7,
        _ => 0,
    }
}

/// Aktuelle Verbindung (Signal, Rauschen, Senderate, Kanal)
pub fn link(i: &CWInterface, t: f64) -> LinkInfo {
    // SAFETY: Eigenschaften lesen
    unsafe {
        let name = string(i.interfaceName());
        let ch = i.wlanChannel();
        let freq = ch.as_deref().and_then(chan_freq).map(|f| f.round() as u32);
        let rate = i.transmitRate();
        let mut info = LinkInfo {
            iface: name,
            ssid: string(i.ssid()),
            freq,
            t,
            ..Default::default()
        };
        if rate <= 0.0 {
            return info; // nicht verbunden
        }
        let rssi = i.rssiValue();
        let noise = i.noiseMeasurement();
        info.station = Some(StationInfo {
            // ohne Ortungsdienste keine BSSID: Nulladresse
            mac: Mac::parse(&string(i.bssid())).unwrap_or(Mac([0; 6])),
            signal: (rssi != 0).then_some(rssi as i8),
            tx_rate: Some(RateInfo {
                rate: (rate * 10.0).round() as u32,
                generation: phy_generation(i.activePHYMode()),
                width: ch.as_deref().and_then(chan_width),
                ..Default::default()
            }),
            ..Default::default()
        });
        info.survey = freq.map(|f| SurveyInfo {
            freq: f,
            noise: (noise != 0).then_some(noise as i8),
            ..Default::default()
        });
        info
    }
}
