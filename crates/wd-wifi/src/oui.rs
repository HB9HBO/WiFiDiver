//! Hersteller zur MAC-Adresse über die IEEE-OUI-Liste (Debian: Paket `ieee-data`).

use std::collections::HashMap;

use wd_core::wifi::Mac;

const PATHS: [&str; 4] = [
    "/usr/share/ieee-data/oui.txt",
    "/usr/share/misc/oui.txt",
    "/var/lib/ieee-data/oui.txt",
    "/opt/homebrew/share/ieee-data/oui.txt",
];

#[derive(Default)]
pub struct OuiDb {
    map: HashMap<u32, String>,
}

impl OuiDb {
    /// Erste gefundene Liste laden (leer, wenn keine da ist)
    pub fn load() -> Self {
        // eigene Kopie im Benutzerverzeichnis (macOS: von make-app.sh geladen)
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        let user = home.iter().flat_map(|h| {
            [
                h.join("Library/Application Support/wifidiver/oui.txt"),
                h.join(".local/share/wifidiver/oui.txt"),
            ]
        });
        for p in PATHS.iter().map(std::path::PathBuf::from).chain(user) {
            if let Ok(text) = std::fs::read_to_string(p) {
                let db = Self::parse(&text);
                if !db.map.is_empty() {
                    return db;
                }
            }
        }
        Self::default()
    }

    /// Zeilen der Form `A42BB0     (base 16)    TP-LINK TECHNOLOGIES CO.,LTD.`
    pub fn parse(text: &str) -> Self {
        let mut map = HashMap::new();
        for line in text.lines() {
            if let Some((pre, name)) = line.split_once("(base 16)")
                && let Ok(oui) = u32::from_str_radix(pre.trim(), 16)
            {
                map.insert(oui, name.trim().to_string());
            }
        }
        Self { map }
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn lookup(&self, mac: &Mac) -> String {
        match self.map.get(&mac.oui()) {
            Some(n) => n.clone(),
            None if mac.is_local() => "(lokal verwaltet)".into(),
            None => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_lookup() {
        let db = OuiDb::parse(
            "A4-2B-B0   (hex)\t\tTP-LINK\nA42BB0     (base 16)\t\tTP-LINK TECHNOLOGIES CO.,LTD.\n",
        );
        assert_eq!(
            db.lookup(&Mac::parse("a4:2b:b0:00:00:01").unwrap()),
            "TP-LINK TECHNOLOGIES CO.,LTD."
        );
        assert_eq!(
            db.lookup(&Mac::parse("02:00:00:00:00:01").unwrap()),
            "(lokal verwaltet)"
        );
        assert_eq!(db.lookup(&Mac::parse("00:00:01:00:00:01").unwrap()), "");
    }
}
