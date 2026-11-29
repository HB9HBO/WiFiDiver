//! Monitormodus auf der Kommandozeile:
//! `cargo run --release -p wd-wifi --example monitor -- IFACE [SEKUNDEN] [MHz,MHz,…]`
#[cfg(target_os = "linux")]
fn main() {
    use wd_wifi::monitor::{Monitor, MonitorEvent, allowed_freqs};
    let args: Vec<String> = std::env::args().collect();
    let iface = args.get(1).cloned().unwrap_or_default();
    let secs: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(10);
    let freqs: Vec<u32> = match args.get(3) {
        Some(l) => l.split(',').filter_map(|f| f.parse().ok()).collect(),
        None => allowed_freqs(&iface)
            .into_iter()
            .filter(|&f| f < 5900)
            .collect(),
    };
    println!("{iface}: {} Kanäle", freqs.len());
    let m = match Monitor::start(&iface, &freqs, 250) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let t0 = std::time::Instant::now();
    let mut last = None;
    while t0.elapsed().as_secs() < secs {
        for e in m.poll() {
            match e {
                MonitorEvent::Snapshot(s) => last = Some(s),
                MonitorEvent::End(r) => {
                    println!("Ende: {r}");
                    return;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    drop(m);
    let Some(s) = last else {
        println!("kein Schnappschuss");
        return;
    };
    println!(
        "{:?}  Frames {}  Beacons {}  fehlerhaft {}  verworfen {}  Durchlauf {:.1} s",
        s.ready, s.frames, s.beacons, s.bad, s.drops, s.cycle_s
    );
    for m in &s.messages {
        println!("Meldung: {m}");
    }
    let mut bss: Vec<_> = s.bss.iter().filter(|(_, b)| b.ap.is_some()).collect();
    bss.sort_by(|a, b| {
        b.1.signal
            .unwrap_or(-200.0)
            .total_cmp(&a.1.signal.unwrap_or(-200.0))
    });
    println!("--- {} Netze, {} Clients", bss.len(), s.sta.len());
    for (k, b) in bss.iter().take(15) {
        let ap = b.ap.as_ref().unwrap();
        println!(
            "{k} {:<24} ch{:>3} {:>5.0} dBm  Beacons {:>4}  Daten {:>5}  Clients {:>2}  {}",
            ap.display_ssid(),
            ap.channel(),
            b.signal.unwrap_or(f32::NAN),
            b.beacons,
            b.frames,
            b.clients,
            ap.security
        );
    }
    println!("--- Kanäle");
    for (f, c) in &s.chan {
        println!(
            "{f} MHz  belegt {:>3.0} %  {:>5.0} Frames/s  Wiederh. {:>3.0} %  beobachtet {:.1} s",
            c.busy.unwrap_or(0.0),
            c.fps,
            c.retry,
            c.observed
        );
    }
    println!("--- {} Ereignisse", s.events.len());
    for e in &s.events {
        println!(
            "{} {} {} x{} {:?}",
            e.kind.label(),
            e.verdict,
            e.bssid,
            e.count,
            e.hints
        );
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("nur unter Linux");
}
