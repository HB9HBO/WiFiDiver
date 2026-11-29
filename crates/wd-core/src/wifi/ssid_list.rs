//! Eigene SSID-Liste: exakte Namen oder Muster mit `*` und `?` (z.B. „FRITZ!Box*“).

/// Wie die Liste die Anzeige einschränkt
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SsidMode {
    #[default]
    All,
    Only,
    Hide,
}

impl SsidMode {
    pub const ALL: [SsidMode; 3] = [SsidMode::All, SsidMode::Only, SsidMode::Hide];

    pub fn label(self) -> &'static str {
        match self {
            SsidMode::All => "Alle SSIDs",
            SsidMode::Only => "Nur Liste",
            SsidMode::Hide => "Liste ausblenden",
        }
    }
}

/// Muster mit `*` (beliebig viele Zeichen) und `?` (ein Zeichen), Gross-/Kleinschreibung beachtet
pub fn glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    // klassischer Abgleich mit Rücksprung zum letzten '*'
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while j < t.len() {
        if i < p.len() && (p[i] == '?' || p[i] == t[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if let Some((si, sj)) = star {
            i = si + 1;
            j = sj + 1;
            star = Some((si, sj + 1));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == '*')
}

/// Steht `ssid` in der Liste (exakt oder über ein Muster)? Leere SSIDs nie.
pub fn matches(entries: &[String], ssid: &str) -> bool {
    !ssid.is_empty()
        && entries
            .iter()
            .any(|e| e == ssid || ((e.contains('*') || e.contains('?')) && glob(e, ssid)))
}

/// Wird ein Netz mit dieser SSID im gewählten Modus angezeigt?
pub fn accepts(entries: &[String], mode: SsidMode, ssid: &str) -> bool {
    match mode {
        SsidMode::All => true,
        SsidMode::Only => matches(entries, ssid),
        SsidMode::Hide => !matches(entries, ssid),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globbing() {
        assert!(glob("FRITZ!Box*", "FRITZ!Box 7590"));
        assert!(glob("*Box*", "FRITZ!Box 7590"));
        assert!(glob("Gast?", "Gast5"));
        assert!(!glob("Gast?", "Gast"));
        assert!(glob("a*b*c", "axxbyyc"));
        assert!(!glob("a*b*c", "axxbyy"));
        assert!(glob("*", ""));
        assert!(!glob("fritz*", "FRITZ!Box"));
    }

    #[test]
    fn modes() {
        let l = vec!["Heimnetz".to_string(), "FRITZ*".to_string()];
        assert!(matches(&l, "Heimnetz"));
        assert!(matches(&l, "FRITZ!Box 7590"));
        assert!(!matches(&l, "Heimnetz-5G"));
        assert!(!matches(&l, ""));
        assert!(accepts(&l, SsidMode::Only, "Heimnetz"));
        assert!(!accepts(&l, SsidMode::Hide, "Heimnetz"));
        assert!(accepts(&l, SsidMode::Hide, "Gast"));
        assert!(accepts(&l, SsidMode::All, "Gast"));
    }
}
