//! Auswahl der Bluetooth-SIG-Herstellerkennungen (Company Identifiers), die in Advertising-Daten
//! häufig vorkommen. Unbekannte werden als Zahl angezeigt.

pub fn name(id: u16) -> Option<&'static str> {
    Some(match id {
        0x0000 => "Ericsson",
        0x0001 => "Nokia",
        0x0002 => "Intel",
        0x0006 => "Microsoft",
        0x0008 => "Motorola",
        0x0009 => "Infineon",
        0x000D => "Texas Instruments",
        0x000F => "Broadcom",
        0x001D => "Qualcomm",
        0x0030 => "STMicroelectronics",
        0x0046 => "MediaTek",
        0x004C => "Apple",
        0x0059 => "Nordic Semiconductor",
        0x005D => "Realtek",
        0x0075 => "Samsung",
        0x0087 => "Garmin",
        0x009E => "Bose",
        0x00E0 => "Google",
        0x012D => "Sony",
        0x0171 => "Amazon",
        0x027D => "Huawei",
        0x02E5 => "Espressif",
        0x038F => "Xiaomi",
        0x0499 => "Ruuvi",
        _ => return None,
    })
}

/// Bekannte 16-Bit-Dienst-UUIDs (Service Data und Dienstlisten)
pub fn service(uuid: u16) -> Option<&'static str> {
    Some(match uuid {
        0x180D => "Herzfrequenz",
        0x180F => "Batterie",
        0x1816 => "Rad: Geschwindigkeit/Trittfrequenz",
        0x1818 => "Rad: Leistung",
        0x181A => "Umweltsensor",
        0x1812 => "HID (Tastatur/Maus)",
        0x1826 => "Fitnessgerät",
        0xFCD2 => "BTHome",
        0xFD6F => "Exposure Notification",
        0xFE2C => "Google Fast Pair",
        0xFE9F => "Google",
        0xFEAA => "Eddystone",
        0xFFFA => "Remote ID (Drohne)",
        _ => return None,
    })
}
