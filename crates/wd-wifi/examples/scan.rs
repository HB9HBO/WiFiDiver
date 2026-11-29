//! WLAN-Scan auf der Kommandozeile: `cargo run -p wd-wifi --example scan [-- IFACE]`
fn main() {
    let iface = std::env::args().nth(1).unwrap_or_default();
    println!("Interfaces: {:?}", wd_wifi::interfaces());
    let s = wd_wifi::WifiScanner::start(&iface, 3.0, false);
    let t0 = std::time::Instant::now();
    let mut rounds = 0;
    let mut conn = wd_core::wifi::link::ConnectionView::default();
    let mut last_aps = Vec::new();
    while t0.elapsed().as_secs() < 8 {
        for e in s.poll() {
            match e {
                wd_wifi::WifiEvent::Aps { iface, mut aps } => {
                    rounds += 1;
                    aps.sort_by(|a, b| b.signal_dbm.total_cmp(&a.signal_dbm));
                    println!("--- {iface}: {} APs (Runde {rounds})", aps.len());
                    if rounds > 1 {
                        last_aps = aps;
                        continue;
                    }
                    for a in &aps {
                        println!(
                            "{} {:<24} ch{:>3} {:>3} MHz Mitte {:>6} {:>6.1} dBm {:<8} {:<34} {:?} {}",
                            a.bssid,
                            a.display_ssid(),
                            a.channel(),
                            a.width,
                            a.center,
                            a.signal_dbm,
                            a.generation_label(),
                            a.security,
                            a.utilization.map(|u| u.round()),
                            a.vendor
                        );
                    }
                    last_aps = aps;
                }
                wd_wifi::WifiEvent::Link(l) => conn.push(*l),
                other => println!("{other:?}"),
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let (title, sections) = conn.sections(&last_aps);
    println!("\n=== {title}");
    for sec in sections {
        println!("[{}]", sec.title);
        for (k, v) in sec.rows {
            println!("  {k:<28} {v}");
        }
    }
}
