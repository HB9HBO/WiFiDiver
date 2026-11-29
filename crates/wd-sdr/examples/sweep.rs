//! Kurztest einer Quelle ohne Oberfläche:
//! `cargo run --release -p wd-sdr --example sweep -- hackrf|e310|uhd [lo hi] [sekunden]`

use std::time::{Duration, Instant};

use wd_sdr::SdrEvent;

fn main() {
    // SAFETY: noch keine weiteren Threads
    unsafe { wd_sdr::uhd::prepare_env() };
    let a: Vec<String> = std::env::args().skip(1).collect();
    let kind = a.first().map(String::as_str).unwrap_or("hackrf");
    let lo: f64 = a.get(1).and_then(|v| v.parse().ok()).unwrap_or(2400.0);
    let hi: f64 = a.get(2).and_then(|v| v.parse().ok()).unwrap_or(2500.0);
    let secs: f64 = a.get(3).and_then(|v| v.parse().ok()).unwrap_or(5.0);

    let mut hk = wd_sdr::hackrf::HackrfSource::new(Default::default());
    let mut e3 = wd_sdr::e310::E310Source::new(Default::default());
    let max_rate = std::env::var("MAX_RATE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(25);
    let mut us = wd_sdr::uhd::UhdSource::new(wd_core::uhd::UhdSettings {
        max_rate,
        ..Default::default()
    });
    let started = match kind {
        "e310" => e3.start(lo, hi),
        "uhd" => us.start(lo, hi),
        _ => hk.start(lo, hi),
    };
    println!("{kind}: Bereich {started:?}");
    let t0 = Instant::now();
    let mut n = 0;
    let mut first = None;
    while t0.elapsed().as_secs_f64() < secs {
        let ev = match kind {
            "e310" => e3.poll(),
            "uhd" => us.poll(),
            _ => hk.poll(),
        };
        for e in ev {
            match e {
                SdrEvent::Sweep(s) => {
                    n += 1;
                    if first.is_none() {
                        let max = s
                            .power_db
                            .iter()
                            .copied()
                            .filter(|x| !x.is_nan())
                            .fold(f32::MIN, f32::max);
                        let nan = s.power_db.iter().filter(|x| x.is_nan()).count();
                        println!(
                            "erster Sweep nach {:.2} s: {} Werte ({nan} ohne Daten), {:.3}–{:.3} MHz, df {:.1} kHz, max {max:.1} dB",
                            t0.elapsed().as_secs_f64(),
                            s.len(),
                            s.f0_mhz,
                            s.f_end(),
                            s.df_mhz * 1000.0
                        );
                        first = Some(t0.elapsed().as_secs_f64());
                    }
                }
                other => println!("{other:?}"),
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let dt = secs - first.unwrap_or(secs);
    println!(
        "{n} Sweeps, {:.1} Sweeps/s",
        if dt > 0.0 {
            (n - 1).max(0) as f64 / dt
        } else {
            0.0
        }
    );
    hk.stop();
    e3.stop();
    us.stop();
    std::thread::sleep(Duration::from_millis(300));
}
