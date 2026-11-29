//! WifiDiver – nativer Start bzw. Einstieg im Browser (trunk).

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    use wd_core::Band;
    use wd_gui::{AppOptions, WdApp, source::SourceKind};

    let mut opts = AppOptions::default();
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
            "--source" => {
                opts.source = Some(match val().to_lowercase().as_str() {
                    "e310" => SourceKind::E310,
                    _ => SourceKind::Demo,
                })
            }
            "--host" => opts.host = Some(val()),
            "--band" => {
                opts.band = Some(match val().as_str() {
                    "5" => Band::B5g,
                    "6" => Band::B6g,
                    _ => Band::B2g4,
                })
            }
            "-h" | "--help" => {
                println!(
                    "wifidiver [--renderer glow|wgpu] [--fps N] [--rate SWEEPS/S] [--band 2.4|5|6] [--source demo|e310] [--host ADRESSE] [--reset] [--seconds N [--screenshot DATEI.ppm]]\n\
                     Angegebene Optionen haben Vorrang vor den gespeicherten Einstellungen.\n\
                     --reset:   mit Standardwerten starten, nichts speichern\n\
                     --seconds: Messlauf, gibt Bildrate und CPU-Last aus und beendet sich (speichert nichts)"
                );
                return Ok(());
            }
            other => eprintln!("unbekannte Option {other}"),
        }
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
        Box::new(|cc| Ok(Box::new(WdApp::new(cc, opts)))),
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
