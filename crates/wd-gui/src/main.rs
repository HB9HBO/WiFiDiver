//! WifiDiver – nativer Start bzw. Einstieg im Browser (trunk).

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    use wd_core::Band;
    use wd_gui::{AppOptions, WdApp, source::SourceKind};

    // SAFETY: noch keine weiteren Threads (UHD_IMAGES_DIR setzen, z.B. unter sudo)
    unsafe { wd_sdr::uhd::prepare_env() };

    let mut opts = AppOptions::default();
    let mut server = false;
    let mut srv = wd_gui::server::ServerOptions::default();
    let (mut tls_cert, mut tls_key) = (None::<String>, None::<String>);
    let mut renderer = eframe::Renderer::Glow;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().unwrap_or_default();
        match a.as_str() {
            "--renderer" => {
                renderer = match val().as_str() {
                    "wgpu" => eframe::Renderer::Wgpu,
                    _ => eframe::Renderer::Glow,
                }
            }
            "--fps" => opts.fps = val().parse().ok(),
            "--rate" => opts.sweep_rate = val().parse().ok(),
            "--seconds" => {
                opts.bench_seconds = val().parse().ok();
                opts.no_save = true; // Messläufe verändern die Einstellungen nicht
            }
            "--reset" => {
                opts.reset = true;
                opts.no_save = true;
            }
            "--screenshot" => opts.screenshot = Some(val()),
            "--source" => opts.source = Some(SourceKind::from_key(&val())),
            "--host" => opts.host = Some(val()),
            "--scale" => {
                opts.scale = val()
                    .trim_end_matches('%')
                    .parse::<f32>()
                    .ok()
                    .map(|v| if v > 5.0 { v / 100.0 } else { v })
            }
            "--details" => opts.details = Some(val()),
            "--tab" => opts.tab = Some(val()),
            "--monitor" => opts.monitor = Some(val()),
            "--aux" => opts.aux = Some(val()),
            "--server" => server = true,
            "--listen" => {
                let v = val();
                // nur Port angegeben → auf allen Schnittstellen
                srv.listen = if v.parse::<u16>().is_ok() {
                    format!("0.0.0.0:{v}")
                } else {
                    v
                };
            }
            "--web" => srv.web = val().into(),
            "--no-tls" => srv.tls = wd_gui::server::Tls::Off,
            "--tls-cert" => tls_cert = Some(val()),
            "--tls-key" => tls_key = Some(val()),
            "--token" => {
                let t = val();
                srv.token = Some(t.clone());
                opts.token = Some(t);
            }
            "--no-auth" => srv.token = Some(String::new()),
            "--allow-public" => srv.allow_public = true,
            "--wifi" => {
                opts.wifi = Some(match val().as_str() {
                    "demo" => "demo".into(),
                    "server" => "server".into(),
                    "monitor" => "monitor".into(),
                    _ => "system".into(),
                })
            }
            "--range" => {
                let v = val();
                opts.range = v
                    .split_once(':')
                    .and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?)));
                if opts.range.is_none() {
                    eprintln!("--range erwartet MIN:MAX in MHz, z.B. 2400:2440");
                }
            }
            "--band" => {
                opts.band = Some(match val().as_str() {
                    "5" => Band::B5g,
                    "6" => Band::B6g,
                    _ => Band::B2g4,
                })
            }
            "-h" | "--help" => {
                println!(
                    "wifidiver [--renderer glow|wgpu] [--fps N] [--rate SWEEPS/S] [--band 2.4|5|6] [--source demo|hackrf|uhd|e310|server] [--host ADRESSE] [--range MIN:MAX] [--wifi demo|system|server] [--scale 1.25|125%] [--details BSSID] [--tab netze|verlauf|details|verbindung|monitor|funk] [--monitor IFACE] [--aux auto|ANSCHLUSS] [--reset] [--seconds N [--screenshot DATEI.ppm]]\n\
                     wifidiver --server [--listen [ADRESSE:]PORT] [--web DIST-VERZEICHNIS] [--no-tls | --tls-cert PEM --tls-key PEM] [--token TOKEN | --no-auth] [--allow-public]\n\
                     Angegebene Optionen haben Vorrang vor den gespeicherten Einstellungen.\n\
                     --reset:   mit Standardwerten starten, nichts speichern\n\
                     --seconds: Messlauf, gibt Bildrate und CPU-Last aus und beendet sich (speichert nichts)\n\
                     --server:  ohne Fenster; Oberfläche im Browser unter https://RECHNER:8090/?token=… (steht in der Ausgabe)\n\
                     --source server --host RECHNER[:PORT] --token TOKEN: diese Oberfläche mit einem Server verbinden"
                );
                return Ok(());
            }
            other => eprintln!("unbekannte Option {other}"),
        }
    }
    if server {
        match (tls_cert, tls_key) {
            (Some(c), Some(k)) => {
                srv.tls = wd_gui::server::Tls::Files {
                    cert: c.into(),
                    key: k.into(),
                }
            }
            (None, None) => {}
            _ => {
                eprintln!("--tls-cert und --tls-key nur zusammen angeben");
                std::process::exit(2);
            }
        }
        if let Err(e) = wd_gui::server::run(srv) {
            eprintln!("Server: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    opts.renderer = match renderer {
        eframe::Renderer::Wgpu => "wgpu".into(),
        _ => "glow".into(),
    };
    let native = eframe::NativeOptions {
        renderer,
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("WifiDiver")
            .with_app_id("wifidiver")
            .with_inner_size([1400.0, 850.0]),
        ..Default::default()
    };
    eframe::run_native(
        "WifiDiver",
        native,
        Box::new(|cc| {
            // macOS: SSIDs/BSSIDs nur mit Ortungsdiensten; Anfrage auf dem Hauptthread
            #[cfg(target_os = "macos")]
            wd_wifi::location::request();
            Ok(Box::new(WdApp::new(cc, opts)))
        }),
    )
}

#[cfg(target_arch = "wasm32")]
fn main() {
    use eframe::wasm_bindgen::JsCast as _;

    wasm_bindgen_futures::spawn_local(async {
        let document = web_sys::window()
            .expect("kein window")
            .document()
            .expect("kein document");
        let canvas = document
            .get_element_by_id("wifidiver")
            .expect("canvas #wifidiver fehlt")
            .dyn_into::<web_sys::HtmlCanvasElement>()
            .expect("#wifidiver ist kein canvas");
        let opts = wd_gui::AppOptions {
            renderer: "WebGL".into(),
            ..Default::default()
        };
        eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(|cc| Ok(Box::new(wd_gui::WdApp::new(cc, opts)))),
            )
            .await
            .expect("Start im Browser fehlgeschlagen");
    });
}
