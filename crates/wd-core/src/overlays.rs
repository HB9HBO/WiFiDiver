//! Kanalraster anderer Funkdienste innerhalb der WLAN-Bänder (Überlagerung im Spektrum), wie in
//! der Python-Version. Nur Dienste, die in den WLAN-Bändern liegen und WLAN stören bzw. im
//! SDR-Wasserfall auftauchen können.

use crate::Band;

#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    /// MHz
    pub center: f64,
    /// MHz
    pub width: f64,
    /// Kurzbezeichnung im Graph ("" = nur Raster)
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// hervorgehobene Bereiche mit Beschriftung oben
    Region,
    /// Strichleiste am unteren Rand
    Raster,
}

#[derive(Clone, Debug)]
pub struct Overlay {
    pub key: &'static str,
    /// Anzeigename (Checkbox)
    pub name: &'static str,
    pub band: Band,
    pub color: [u8; 3],
    pub style: Style,
    pub channels: Vec<Channel>,
    /// Tooltip
    pub hint: &'static str,
    /// für die Mauszeiger-Info, z.B. "BLE"
    pub prefix: &'static str,
    /// Präfix der Beschriftung im Graph, z.B. "Z" → "Z15"
    pub tag: &'static str,
    /// statt Einzelbeschriftung eine gemeinsame (schmale Kanäle)
    pub group_label: &'static str,
}

/// Standardmässig eingeschaltet
pub const DEFAULT_ON: [&str; 2] = ["ble_adv", "zigbee"];

pub const BLE_ADV: [(u32, f64); 3] = [(37, 2402.0), (38, 2426.0), (39, 2480.0)];

/// BLE-Kanalnummer (0–39) → Mittenfrequenz; 37/38/39 sind die Advertising-Kanäle
pub fn ble_channel_freq(ch: u32) -> f64 {
    match ch {
        37 => 2402.0,
        38 => 2426.0,
        39 => 2480.0,
        0..=10 => 2404.0 + 2.0 * ch as f64,
        _ => 2428.0 + 2.0 * (ch as f64 - 11.0),
    }
}

/// IEEE 802.15.4 (Zigbee/Thread/Matter) Kanal 11–26 → Mittenfrequenz
pub fn zigbee_channel_freq(ch: u32) -> f64 {
    2405.0 + 5.0 * (ch as f64 - 11.0)
}

fn ch(center: f64, width: f64, label: impl Into<String>) -> Channel {
    Channel {
        center,
        width,
        label: label.into(),
    }
}

/// Alle Überlagerungen (Reihenfolge der Anzeige)
pub fn all() -> Vec<Overlay> {
    vec![
        // --- 2.4 GHz
        Overlay {
            key: "bt_classic",
            name: "Bluetooth Classic (79 × 1 MHz)",
            band: Band::B2g4,
            color: [80, 170, 255],
            style: Style::Raster,
            channels: (0..79).map(|k| ch(2402.0 + k as f64, 1.0, "")).collect(),
            hint: "Frequenzsprungverfahren über 79 Kanäle à 1 MHz (2402–2480 MHz), ~1600 Sprünge/s",
            prefix: "BT",
            tag: "",
            group_label: "",
        },
        Overlay {
            key: "ble_data",
            name: "BLE Datenkanäle (37 × 2 MHz)",
            band: Band::B2g4,
            color: [120, 220, 255],
            style: Style::Raster,
            channels: (0..37).map(|c| ch(ble_channel_freq(c), 2.0, "")).collect(),
            hint: "Bluetooth Low Energy, Datenkanäle 0–36 (Frequenzsprung nach Verbindungsaufbau)",
            prefix: "BLE",
            tag: "",
            group_label: "",
        },
        Overlay {
            key: "ble_adv",
            name: "BLE Advertising (37/38/39)",
            band: Band::B2g4,
            color: [0, 200, 255],
            style: Style::Region,
            channels: BLE_ADV
                .iter()
                .map(|&(c, f)| ch(f, 2.0, c.to_string()))
                .collect(),
            hint: "Advertising-Kanäle 37/38/39 (2402/2426/2480 MHz) – absichtlich neben WLAN-Kanal \
                   1/6/11",
            prefix: "BLE Adv.",
            tag: "BLE ",
            group_label: "",
        },
        Overlay {
            key: "zigbee",
            name: "Zigbee / Thread (802.15.4)",
            band: Band::B2g4,
            color: [120, 230, 90],
            style: Style::Region,
            channels: (11..27)
                .map(|c| ch(zigbee_channel_freq(c), 2.0, c.to_string()))
                .collect(),
            hint: "IEEE 802.15.4, Kanäle 11–26 im 5-MHz-Raster, 2 MHz breit (Zigbee, \
                   Thread/Matter). 15, 20, 25, 26 liegen zwischen WLAN 1/6/11.",
            prefix: "802.15.4",
            tag: "Z",
            group_label: "",
        },
        Overlay {
            key: "microwave",
            name: "Mikrowellenherd (typ. Bereich)",
            band: Band::B2g4,
            color: [255, 140, 60],
            style: Style::Region,
            channels: vec![ch(2455.0, 30.0, "Mikrowelle")],
            hint: "Magnetron um ~2450 MHz, gepulst im Takt der Netzfrequenz; Bereich ist \
                   geräteabhängig",
            prefix: "Mikrowelle",
            tag: "",
            group_label: "",
        },
        // --- 5 GHz
        Overlay {
            key: "weather_radar",
            name: "Wetterradar (C-Band)",
            band: Band::B5g,
            color: [255, 90, 90],
            style: Style::Region,
            channels: vec![ch(5625.0, 50.0, "Wetterradar")],
            hint: "5600–5650 MHz: Wetterradare; WLAN-Kanäle 120–128 hier mit langer \
                   DFS-Wartezeit bzw. gesperrt",
            prefix: "Wetterradar",
            tag: "",
            group_label: "",
        },
        Overlay {
            key: "its_g5",
            name: "ITS-G5 / 802.11p (Car2X)",
            band: Band::B5g,
            color: [255, 200, 60],
            style: Style::Region,
            channels: (0..7)
                .map(|k| ch(5860.0 + 10.0 * k as f64, 10.0, (172 + 2 * k).to_string()))
                .collect(),
            hint: "Fahrzeugkommunikation 5855–5925 MHz, 10-MHz-Kanäle 172–184",
            prefix: "ITS-G5",
            tag: "",
            group_label: "ITS-G5",
        },
        Overlay {
            key: "fpv",
            name: "FPV-Video 5.8 GHz (Raceband)",
            band: Band::B5g,
            color: [230, 110, 255],
            style: Style::Region,
            channels: [5658., 5695., 5732., 5769., 5806., 5843., 5880., 5917.]
                .iter()
                .enumerate()
                .map(|(i, &f)| ch(f, 18.0, format!("R{}", i + 1)))
                .collect(),
            hint: "Analoges Drohnen-Video, Raceband R1–R8, je ca. 18 MHz belegt",
            prefix: "FPV",
            tag: "",
            group_label: "",
        },
        // --- 6 GHz
        Overlay {
            key: "uwb",
            name: "UWB (Kanal 5 / 6)",
            band: Band::B6g,
            color: [255, 170, 60],
            style: Style::Region,
            channels: vec![ch(6489.6, 499.2, "UWB 5"), ch(6988.8, 499.2, "UWB 6")],
            hint: "Ultra-Wideband (IEEE 802.15.4z): Ortung, AirTags, Smartphones, \
                   Autoschlüssel. Sehr geringe Leistungsdichte, kurze Impulse",
            prefix: "UWB",
            tag: "",
            group_label: "",
        },
    ]
}

pub fn for_band(band: Band) -> Vec<Overlay> {
    all().into_iter().filter(|o| o.band == band).collect()
}

/// Texte der eingeschalteten Überlagerungen an dieser Frequenz (für die Mauszeiger-Info)
pub fn describe(overlays: &[Overlay], f: f64, enabled: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out = Vec::new();
    for o in overlays.iter().filter(|o| enabled(o.key)) {
        if let Some((idx, c)) = o
            .channels
            .iter()
            .enumerate()
            .find(|(_, c)| (f - c.center).abs() <= c.width / 2.0)
        {
            out.push(match o.style {
                Style::Raster => format!("{} {idx}", o.prefix),
                Style::Region if c.label.starts_with(o.prefix) || c.label == o.name => {
                    c.label.clone()
                }
                Style::Region => format!("{} {}", o.prefix, c.label).trim().to_string(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_and_describe() {
        assert_eq!(ble_channel_freq(0), 2404.0);
        assert_eq!(ble_channel_freq(11), 2428.0);
        assert_eq!(zigbee_channel_freq(26), 2480.0);
        let o = for_band(Band::B2g4);
        let d = describe(&o, 2426.3, |_| true);
        assert!(d.contains(&"BLE Adv. 38".to_string()), "{d:?}");
        assert!(d.iter().any(|x| x.starts_with("BT ")), "{d:?}");
        assert_eq!(
            describe(&o, 2426.3, |k| k == "zigbee"),
            Vec::<String>::new()
        );
        let o5 = for_band(Band::B5g);
        assert_eq!(describe(&o5, 5660.0, |k| k == "fpv"), vec!["FPV R1"]);
        assert_eq!(describe(&o5, 5620.0, |_| true), vec!["Wetterradar"]);
    }
}
