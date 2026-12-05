//! USRP über UHD (B2xx, N2xx, X3xx …): schrittweises Abstimmen, FFT (Welch) im eigenen Thread.
//!
//! libuhd wird zur Laufzeit geladen (C-API). WifiDiver lässt sich damit ohne UHD übersetzen und
//! starten; fehlt die Bibliothek, meldet nur dieses Backend einen Fehler. Suchreihenfolge:
//! Umgebungsvariable `WIFIDIVER_LIBUHD`, dann die üblichen Namen/Pfade je Plattform.
//!
//! Das Gerät bleibt zwischen zwei Starts offen (das erste Öffnen lädt das FPGA, über USB 2 bis
//! zu ~1–2 min). Ein Thread pro Gerät, gesteuert über Befehle.

use std::ffi::{CString, c_char, c_int, c_void};
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant};

use libloading::Library;
use wd_core::Sweep;
use wd_core::stepped::{Complex32, StepPlan, Welch};
use wd_core::uhd::UhdSettings;

use crate::{SdrEvent, now_s};

// ---------------------------------------------------------------------------------- C-API

type Handle = *mut c_void;
type Err = c_int;

#[repr(C)]
struct TuneRequest {
    target_freq: f64,
    rf_freq_policy: c_int,
    rf_freq: f64,
    dsp_freq_policy: c_int,
    dsp_freq: f64,
    args: *mut c_char,
}

#[repr(C)]
#[derive(Default)]
struct TuneResult {
    clipped_rf_freq: f64,
    target_rf_freq: f64,
    actual_rf_freq: f64,
    target_dsp_freq: f64,
    actual_dsp_freq: f64,
}

#[repr(C)]
struct StreamArgs {
    cpu_format: *mut c_char,
    otw_format: *mut c_char,
    args: *mut c_char,
    channel_list: *mut usize,
    n_channels: c_int,
}

#[repr(C)]
struct StreamCmd {
    stream_mode: c_int,
    num_samps: usize,
    stream_now: bool,
    time_spec_full_secs: i64,
    time_spec_frac_secs: f64,
}

const POLICY_AUTO: c_int = 65;
const MODE_STOP_CONTINUOUS: c_int = 111;
const MODE_NUM_SAMPS_AND_DONE: c_int = 100;
const MD_ERROR_TIMEOUT: c_int = 0x1;
const MD_ERROR_OVERFLOW: c_int = 0x8;

macro_rules! api {
    ($($name:ident : fn($($arg:ty),*);)*) => {
        #[allow(non_snake_case)]
        struct Api {
            _lib: Library,
            $($name: unsafe extern "C" fn($($arg),*) -> Err,)*
        }

        impl Api {
            fn load(lib: Library) -> Result<Self, String> {
                // SAFETY: Signaturen entsprechen den Deklarationen in uhd/*.h (UHD 4.x).
                unsafe {
                    $(let $name = *lib
                        .get::<unsafe extern "C" fn($($arg),*) -> Err>(concat!(stringify!($name), "\0").as_bytes())
                        .map_err(|e| format!("libuhd: {} fehlt ({e})", stringify!($name)))?;)*
                    Ok(Self { _lib: lib, $($name,)* })
                }
            }
        }
    };
}

api! {
    uhd_usrp_make: fn(*mut Handle, *const c_char);
    uhd_usrp_free: fn(*mut Handle);
    uhd_usrp_last_error: fn(Handle, *mut c_char, usize);
    uhd_get_last_error: fn(*mut c_char, usize);
    uhd_usrp_set_rx_rate: fn(Handle, f64, usize);
    uhd_usrp_get_rx_rate: fn(Handle, usize, *mut f64);
    uhd_usrp_set_rx_gain: fn(Handle, f64, usize, *const c_char);
    uhd_usrp_set_rx_freq: fn(Handle, *mut TuneRequest, usize, *mut TuneResult);
    uhd_usrp_set_rx_bandwidth: fn(Handle, f64, usize);
    uhd_usrp_set_rx_antenna: fn(Handle, *const c_char, usize);
    uhd_usrp_get_rx_freq_range: fn(Handle, usize, Handle);
    uhd_usrp_get_rx_stream: fn(Handle, *mut StreamArgs, Handle);
    uhd_rx_streamer_make: fn(*mut Handle);
    uhd_rx_streamer_free: fn(*mut Handle);
    uhd_rx_streamer_recv: fn(Handle, *mut *mut c_void, usize, *mut Handle, f64, bool, *mut usize);
    uhd_rx_streamer_issue_stream_cmd: fn(Handle, *const StreamCmd);
    uhd_rx_metadata_make: fn(*mut Handle);
    uhd_rx_metadata_free: fn(*mut Handle);
    uhd_rx_metadata_error_code: fn(Handle, *mut c_int);
    uhd_rx_metadata_end_of_burst: fn(Handle, *mut bool);
    uhd_meta_range_make: fn(*mut Handle);
    uhd_meta_range_free: fn(*mut Handle);
    uhd_meta_range_start: fn(Handle, *mut f64);
    uhd_meta_range_stop: fn(Handle, *mut f64);
}

fn lib_candidates() -> Vec<String> {
    let mut v = Vec::new();
    if let Ok(p) = std::env::var("WIFIDIVER_LIBUHD") {
        v.push(p);
    }
    if cfg!(target_os = "macos") {
        // feste Pfade zuerst (Homebrew, MacPorts, /usr/local), damit `prepare_env` die zur
        // Bibliothek passenden Images wählen kann
        v.extend(
            [
                "/opt/homebrew/lib/libuhd.dylib",
                "/opt/local/lib/libuhd.dylib",
                "/usr/local/lib/libuhd.dylib",
                "libuhd.dylib",
            ]
            .map(String::from),
        );
    } else if cfg!(windows) {
        v.push("uhd.dll".into());
    } else {
        v.push("libuhd.so".into());
        // ohne Entwicklerpaket gibt es nur die versionierte Datei (libuhd.so.4.8.0)
        for dir in [
            "/usr/lib/x86_64-linux-gnu",
            "/usr/lib/aarch64-linux-gnu",
            "/usr/lib64",
            "/usr/lib",
            "/usr/local/lib",
        ] {
            if let Ok(rd) = std::fs::read_dir(dir) {
                let mut found: Vec<String> = rd
                    .filter_map(|e| e.ok())
                    .map(|e| e.path().to_string_lossy().into_owned())
                    .filter(|p| {
                        p.rsplit('/')
                            .next()
                            .is_some_and(|n| n.starts_with("libuhd.so."))
                    })
                    .collect();
                found.sort();
                v.extend(found.into_iter().rev());
            }
        }
    }
    v
}

fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(|| {
        let mut last = String::from("nicht gefunden");
        for name in lib_candidates() {
            // SAFETY: Laden einer Systembibliothek; ihre Initialisierung hat keine Vorbedingungen.
            match unsafe { Library::new(&name) } {
                Ok(lib) => return Api::load(lib),
                Err(e) => last = e.to_string(),
            }
        }
        Err(format!("libuhd nicht gefunden – UHD installieren (Debian: libuhd4.x, macOS: Homebrew oder MacPorts uhd) ({last})"))
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// Ist libuhd ladbar? (für die Anzeige der verfügbaren Quellen)
pub fn available() -> Result<(), String> {
    api().map(|_| ())
}

/// `UHD_IMAGES_DIR` setzen, falls nicht vorhanden (z.B. weil sudo die Umgebung zurücksetzt;
/// Debian legt die Images versioniert ab: /usr/share/uhd/<ver>/images).
///
/// # Safety
/// Muss vor dem Start weiterer Threads aufgerufen werden (verändert die Umgebung).
pub unsafe fn prepare_env() {
    if std::env::var_os("UHD_IMAGES_DIR").is_some_and(|d| std::path::Path::new(&d).is_dir()) {
        return;
    }
    // Images müssen zur UHD-Version passen: zuerst die der Bibliothek, die geladen wird
    // (<präfix>/lib/libuhd.* → <präfix>/share/uhd/images)
    let lib_images = lib_candidates()
        .into_iter()
        .map(std::path::PathBuf::from)
        .find(|p| p.is_absolute() && p.is_file())
        .and_then(|p| Some(p.parent()?.parent()?.join("share/uhd/images")));
    let mut cands: Vec<std::path::PathBuf> = lib_images.into_iter().collect();
    cands.extend::<Vec<std::path::PathBuf>>(
        [
            "/usr/share/uhd/images",
            "/usr/local/share/uhd/images",
            "/opt/uhd/share/uhd/images",
            "/opt/homebrew/share/uhd/images",
        ]
        .iter()
        .map(Into::into)
        .collect(),
    );
    // eigene Kopie im Benutzerverzeichnis (macOS: packaging/macos/uhd-images.sh)
    if let Some(h) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
        cands.push(h.join("Library/Application Support/wifidiver/uhd-images"));
        cands.push(h.join(".local/share/wifidiver/uhd-images"));
    }
    for base in ["/usr/share/uhd", "/usr/local/share/uhd"] {
        if let Ok(rd) = std::fs::read_dir(base) {
            let mut v: Vec<_> = rd
                .filter_map(|e| e.ok())
                .map(|e| e.path().join("images"))
                .collect();
            v.sort();
            cands.extend(v.into_iter().rev());
        }
    }
    let has_images = |d: &std::path::Path| {
        std::fs::read_dir(d).is_ok_and(|rd| {
            rd.filter_map(|e| e.ok())
                .any(|e| e.file_name().to_string_lossy().starts_with("usrp_"))
        })
    };
    if let Some(d) = cands.into_iter().find(|d| has_images(d)) {
        // SAFETY: laut Aufrufvertrag noch keine anderen Threads
        unsafe { std::env::set_var("UHD_IMAGES_DIR", d) };
    }
}

fn cstr_buf_to_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).trim().to_string()
}

// ---------------------------------------------------------------------------------- Gerät

struct Device {
    api: &'static Api,
    usrp: Handle,
    streamer: Handle,
    md: Handle,
    has_stream: bool,
    args: String,
    rate: f64,
    fmin: f64,
    fmax: f64,
    tuned: Option<f64>,
}

// SAFETY: Die Handles werden nur im Gerätethread benutzt, der das Device besitzt.
unsafe impl Send for Device {}

impl Device {
    fn check(&self, code: Err, what: &str) -> Result<(), String> {
        if code == 0 {
            return Ok(());
        }
        let mut buf = [0u8; 512];
        // SAFETY: Puffer mit Länge; UHD schreibt nullterminiert hinein.
        unsafe { (self.api.uhd_usrp_last_error)(self.usrp, buf.as_mut_ptr().cast(), buf.len()) };
        let msg = cstr_buf_to_string(&buf);
        Err(if msg.is_empty() {
            format!("{what} fehlgeschlagen (UHD-Fehler {code})")
        } else {
            format!("{what}: {msg}")
        })
    }

    fn open(args: &str) -> Result<Self, String> {
        let api = api()?;
        let cargs = CString::new(args).map_err(|_| "ungültige Geräte-Argumente".to_string())?;
        let mut usrp: Handle = std::ptr::null_mut();
        // SAFETY: Ausgabezeiger auf lokale Variable, Argumente nullterminiert.
        let code = unsafe { (api.uhd_usrp_make)(&mut usrp, cargs.as_ptr()) };
        if code != 0 || usrp.is_null() {
            let mut buf = [0u8; 512];
            unsafe { (api.uhd_get_last_error)(buf.as_mut_ptr().cast(), buf.len()) };
            let img = std::env::var("UHD_IMAGES_DIR").unwrap_or_else(|_| "nicht gesetzt".into());
            return Err(format!(
                "USRP nicht gefunden ({}) – UHD_IMAGES_DIR: {img}",
                cstr_buf_to_string(&buf)
            ));
        }
        let mut d = Self {
            api,
            usrp,
            streamer: std::ptr::null_mut(),
            md: std::ptr::null_mut(),
            has_stream: false,
            args: args.to_string(),
            rate: 0.0,
            fmin: 70e6,
            fmax: 6000e6,
            tuned: None,
        };
        unsafe {
            let c = (api.uhd_rx_streamer_make)(&mut d.streamer);
            d.check(c, "Streamer anlegen")?;
            let c = (api.uhd_rx_metadata_make)(&mut d.md);
            d.check(c, "Metadaten anlegen")?;
            let mut range: Handle = std::ptr::null_mut();
            if (api.uhd_meta_range_make)(&mut range) == 0 {
                if (api.uhd_usrp_get_rx_freq_range)(d.usrp, 0, range) == 0 {
                    (api.uhd_meta_range_start)(range, &mut d.fmin);
                    (api.uhd_meta_range_stop)(range, &mut d.fmax);
                }
                (api.uhd_meta_range_free)(&mut range);
            }
        }
        Ok(d)
    }

    fn set_gain(&self, gain: f32) -> Result<(), String> {
        let name = c"";
        self.check(
            unsafe { (self.api.uhd_usrp_set_rx_gain)(self.usrp, gain as f64, 0, name.as_ptr()) },
            "RX-Gain",
        )
    }

    fn set_antenna(&self, ant: &str) -> Result<(), String> {
        let a = CString::new(ant).map_err(|_| "ungültige Antenne".to_string())?;
        self.check(
            unsafe { (self.api.uhd_usrp_set_rx_antenna)(self.usrp, a.as_ptr(), 0) },
            "Antenne",
        )
    }

    fn configure(&mut self, s: &UhdSettings) -> Result<(), String> {
        let api = self.api;
        unsafe {
            self.check(
                (api.uhd_usrp_set_rx_rate)(
                    self.usrp,
                    s.rate_msps.min(wd_core::uhd::RATE_MAX_MSPS) as f64 * 1e6,
                    0,
                ),
                "Abtastrate",
            )?;
            let mut rate = 0.0;
            self.check(
                (api.uhd_usrp_get_rx_rate)(self.usrp, 0, &mut rate),
                "Abtastrate lesen",
            )?;
            self.rate = rate;
            // nicht jedes Gerät kann die Bandbreite einstellen
            let _ = (api.uhd_usrp_set_rx_bandwidth)(self.usrp, self.rate.min(56e6), 0);
        }
        self.set_gain(s.gain_db)?;
        if !s.antenna.trim().is_empty() {
            self.set_antenna(s.antenna.trim())?;
        }
        if !self.has_stream {
            let mut chans = [0usize];
            let (cpu, otw, args) = (c"fc32", c"sc16", c"");
            let mut sa = StreamArgs {
                cpu_format: cpu.as_ptr().cast_mut(),
                otw_format: otw.as_ptr().cast_mut(),
                args: args.as_ptr().cast_mut(),
                channel_list: chans.as_mut_ptr(),
                n_channels: 1,
            };
            self.check(
                unsafe { (api.uhd_usrp_get_rx_stream)(self.usrp, &mut sa, self.streamer) },
                "RX-Stream",
            )?;
            self.has_stream = true;
        }
        self.tuned = None;
        Ok(())
    }

    fn tune(&mut self, fc: f64) -> Result<bool, String> {
        if self.tuned == Some(fc) {
            return Ok(false);
        }
        let args = c"";
        let mut req = TuneRequest {
            target_freq: fc,
            rf_freq_policy: POLICY_AUTO,
            rf_freq: 0.0,
            dsp_freq_policy: POLICY_AUTO,
            dsp_freq: 0.0,
            args: args.as_ptr().cast_mut(),
        };
        let mut res = TuneResult::default();
        self.check(
            unsafe { (self.api.uhd_usrp_set_rx_freq)(self.usrp, &mut req, 0, &mut res) },
            "Abstimmen",
        )?;
        self.tuned = Some(fc);
        Ok(true)
    }

    /// `buf.len()` Samples aufnehmen; `false` bei Zeitüberschreitung, Überlauf o.ä.
    fn capture(&mut self, buf: &mut [Complex32]) -> Result<bool, String> {
        let total = buf.len();
        let cmd = StreamCmd {
            stream_mode: MODE_NUM_SAMPS_AND_DONE,
            num_samps: total,
            stream_now: true,
            time_spec_full_secs: 0,
            time_spec_frac_secs: 0.0,
        };
        self.check(
            unsafe { (self.api.uhd_rx_streamer_issue_stream_cmd)(self.streamer, &cmd) },
            "Stream starten",
        )?;
        let mut got = 0;
        let mut ok = true;
        while got < total {
            let mut ptr = buf[got..].as_mut_ptr().cast::<c_void>();
            let mut n = 0usize;
            let mut ec: c_int = 0;
            let mut eob = false;
            unsafe {
                let c = (self.api.uhd_rx_streamer_recv)(
                    self.streamer,
                    &mut ptr,
                    total - got,
                    &mut self.md,
                    0.5,
                    false,
                    &mut n,
                );
                self.check(c, "Empfang")?;
                (self.api.uhd_rx_metadata_error_code)(self.md, &mut ec);
                (self.api.uhd_rx_metadata_end_of_burst)(self.md, &mut eob);
            }
            if ec == MD_ERROR_TIMEOUT {
                ok = false;
                break;
            }
            if ec != 0 {
                ok = false;
                if ec != MD_ERROR_OVERFLOW {
                    break;
                }
            }
            got += n;
            if eob {
                break;
            }
        }
        if !ok || got < total {
            self.flush(buf);
            self.tuned = None;
            return Ok(false);
        }
        Ok(true)
    }

    /// Rest eines Bursts verwerfen, damit der nächste Schritt sauber startet
    fn flush(&mut self, buf: &mut [Complex32]) {
        let cmd = StreamCmd {
            stream_mode: MODE_STOP_CONTINUOUS,
            num_samps: 0,
            stream_now: true,
            time_spec_full_secs: 0,
            time_spec_frac_secs: 0.0,
        };
        unsafe {
            (self.api.uhd_rx_streamer_issue_stream_cmd)(self.streamer, &cmd);
            for _ in 0..100 {
                let mut ptr = buf.as_mut_ptr().cast::<c_void>();
                let mut n = 0usize;
                (self.api.uhd_rx_streamer_recv)(
                    self.streamer,
                    &mut ptr,
                    buf.len(),
                    &mut self.md,
                    0.05,
                    false,
                    &mut n,
                );
                if n == 0 {
                    break;
                }
            }
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            if !self.md.is_null() {
                (self.api.uhd_rx_metadata_free)(&mut self.md);
            }
            if !self.streamer.is_null() {
                (self.api.uhd_rx_streamer_free)(&mut self.streamer);
            }
            (self.api.uhd_usrp_free)(&mut self.usrp);
        }
    }
}

// ---------------------------------------------------------------------------------- Thread

enum Cmd {
    Start {
        lo: f64,
        hi: f64,
        settings: UhdSettings,
    },
    Stop,
    Update(UhdSettings),
}

/// Wie es nach einem Befehl weitergeht
#[derive(PartialEq)]
enum Flow {
    Continue,
    /// Sweep mit neuem Plan neu beginnen
    Restart,
    /// nicht mehr sweepen
    Idle,
    /// Thread beenden
    Quit,
}

struct Worker {
    cmds: Receiver<Cmd>,
    tx: Sender<SdrEvent>,
    dev: Option<Device>,
    settings: UhdSettings,
    range: (f64, f64),
    active: bool,
}

impl Worker {
    fn handle(&mut self, cmd: Cmd) -> Flow {
        match cmd {
            Cmd::Start { lo, hi, settings } => {
                self.range = (lo, hi);
                self.settings = settings;
                self.active = true;
                Flow::Restart
            }
            Cmd::Stop => {
                self.active = false;
                Flow::Idle
            }
            Cmd::Update(s) => {
                let re = s.needs_reconfigure(&self.settings);
                if let Some(d) = &self.dev
                    && !re
                {
                    if s.gain_db != self.settings.gain_db
                        && let Err(e) = d.set_gain(s.gain_db)
                    {
                        self.tx.send(SdrEvent::Error(format!("USRP: {e}"))).ok();
                    }
                    if s.antenna != self.settings.antenna
                        && let Err(e) = d.set_antenna(s.antenna.trim())
                    {
                        self.tx.send(SdrEvent::Error(format!("USRP: {e}"))).ok();
                    }
                }
                self.settings = s;
                if re && self.active {
                    Flow::Restart
                } else {
                    Flow::Continue
                }
            }
        }
    }

    /// Alle anstehenden Befehle abarbeiten; liefert die „stärkste“ Anweisung.
    fn poll(&mut self) -> Flow {
        let mut flow = Flow::Continue;
        loop {
            match self.cmds.try_recv() {
                Ok(c) => {
                    let f = self.handle(c);
                    if f != Flow::Continue {
                        flow = f;
                    }
                }
                Err(TryRecvError::Empty) => return flow,
                Err(TryRecvError::Disconnected) => return Flow::Quit,
            }
        }
    }

    fn run(mut self) {
        loop {
            if !self.active {
                match self.cmds.recv() {
                    Ok(c) => {
                        self.handle(c);
                    }
                    Err(_) => return,
                }
                continue;
            }
            match self.sweep_loop() {
                Ok(Flow::Quit) => return,
                Ok(_) => {}
                Err(e) => {
                    self.active = false;
                    self.dev = None; // beim nächsten Start neu öffnen
                    self.tx.send(SdrEvent::Error(format!("USRP: {e}"))).ok();
                    self.tx.send(SdrEvent::Stopped).ok();
                }
            }
        }
    }

    /// Sweept bis zu einem Befehl, der Neustart/Stopp verlangt.
    fn sweep_loop(&mut self) -> Result<Flow, String> {
        let s = self.settings.clone();
        if self.dev.as_ref().is_none_or(|d| d.args != s.args) {
            self.dev = None;
            self.tx
                .send(SdrEvent::State(
                    "Öffne USRP … (erstes Öffnen lädt das FPGA, über USB 2 bis zu 1–2 min)".into(),
                ))
                .ok();
            let d = Device::open(&s.args)?;
            let mut info = std::collections::BTreeMap::new();
            info.insert("fmin_mhz".to_string(), format!("{:.3}", d.fmin / 1e6));
            info.insert("fmax_mhz".to_string(), format!("{:.3}", d.fmax / 1e6));
            self.tx.send(SdrEvent::Info(info)).ok();
            self.dev = Some(d);
            // Befehle während des Öffnens berücksichtigen
            match self.poll() {
                Flow::Continue => {}
                f => return Ok(f),
            }
        }
        let dev = self.dev.as_mut().unwrap();
        dev.configure(&self.settings)?;
        let (lo, hi) = (self.range.0 * 1e6, self.range.1 * 1e6);
        let (lo_c, hi_c) = (lo.max(dev.fmin), hi.min(dev.fmax));
        if hi_c - lo_c < 1e6 {
            return Err(format!(
                "Bereich {:.0}–{:.0} MHz außerhalb des Geräts ({:.0}–{:.0} MHz)",
                lo / 1e6,
                hi / 1e6,
                dev.fmin / 1e6,
                dev.fmax / 1e6
            ));
        }
        let fft = self.settings.fft_size.clamp(64, 65536) as usize;
        let plan = StepPlan::new(
            lo_c,
            hi_c,
            dev.rate,
            fft,
            self.settings.usable as f64,
            dev.fmin,
            dev.fmax,
        );
        let mut welch = Welch::new(fft);
        let mut spec = vec![0.0f32; fft];
        let mut buf: Vec<Complex32> = Vec::new();
        let mut fails = 0u32;
        let mut first = true;
        loop {
            let t0 = Instant::now();
            let avg = self.settings.averages.clamp(1, 512) as usize;
            let settle =
                (self.settings.settle_ms.max(0.0) as f64 * 1e-3 * dev_rate(&self.dev)) as usize;
            let mut p = vec![f32::NAN; plan.n];
            let mut got_any = false;
            for st in &plan.steps {
                match self.poll() {
                    Flow::Continue => {}
                    f => return Ok(f),
                }
                let dev = self.dev.as_mut().unwrap();
                let retuned = dev.tune(st.fc_hz)?;
                let discard = if retuned { settle } else { 0 };
                buf.resize(fft * avg + discard, Complex32::default());
                let mut ok = false;
                for _ in 0..3 {
                    if dev.capture(&mut buf)? {
                        ok = true;
                        break;
                    }
                    dev.tune(st.fc_hz)?;
                }
                if !ok {
                    continue;
                }
                welch.psd_with(&buf[discard..], &mut spec, self.settings.peak);
                p[st.g0..st.g0 + st.count].copy_from_slice(&spec[st.j0..st.j0 + st.count]);
                got_any = true;
            }
            if !got_any {
                fails += 1;
                self.tx
                    .send(SdrEvent::State(format!(
                        "Keine Daten vom USRP ({fails} Sweeps ohne Samples)"
                    )))
                    .ok();
                if fails >= 5 {
                    return Err("keine Samples vom Gerät".into());
                }
                continue;
            }
            fails = 0;
            if first {
                first = false;
                self.tx.send(SdrEvent::State(String::new())).ok();
            }
            let sweep = Sweep {
                f0_mhz: plan.f0_hz / 1e6,
                df_mhz: plan.bin_hz / 1e6,
                power_db: p,
                f_lo: self.range.0,
                f_hi: self.range.1,
                timestamp: now_s(),
                duration: t0.elapsed().as_secs_f32(),
            };
            if self.tx.send(SdrEvent::Sweep(sweep)).is_err() {
                return Ok(Flow::Quit);
            }
            // optional begrenzen: spart CPU (USB, UHD) auf schwachen Rechnern
            let max_rate = self.settings.max_rate;
            if max_rate > 0 {
                let until = t0 + Duration::from_secs_f64(1.0 / max_rate as f64);
                while let Some(rest) = until.checked_duration_since(Instant::now()) {
                    match self.cmds.recv_timeout(rest.min(Duration::from_millis(50))) {
                        Ok(c) => match self.handle(c) {
                            Flow::Continue => {}
                            f => return Ok(f),
                        },
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return Ok(Flow::Quit),
                    }
                }
            }
        }
    }
}

fn dev_rate(d: &Option<Device>) -> f64 {
    d.as_ref().map_or(0.0, |d| d.rate)
}

// ---------------------------------------------------------------------------------- Quelle

pub struct UhdSource {
    pub settings: UhdSettings,
    cmds: Option<Sender<Cmd>>,
    events: Option<Receiver<SdrEvent>>,
    running: bool,
    range: (f64, f64),
    pub f_min_mhz: f64,
    pub f_max_mhz: f64,
}

impl UhdSource {
    pub fn new(settings: UhdSettings) -> Self {
        Self {
            settings,
            cmds: None,
            events: None,
            running: false,
            range: (0.0, 0.0),
            f_min_mhz: 10.0,
            f_max_mhz: 6000.0,
        }
    }

    pub fn running(&self) -> bool {
        self.running
    }

    pub fn range(&self) -> (f64, f64) {
        self.range
    }

    fn send(&mut self, c: Cmd) {
        if self.cmds.is_none() {
            let (ctx, crx) = mpsc::channel();
            let (etx, erx) = mpsc::channel();
            let w = Worker {
                cmds: crx,
                tx: etx,
                dev: None,
                settings: self.settings.clone(),
                range: (0.0, 0.0),
                active: false,
            };
            std::thread::Builder::new()
                .name("sdr-uhd".into())
                .spawn(move || w.run())
                .expect("Thread für USRP");
            self.cmds = Some(ctx);
            self.events = Some(erx);
        }
        if let Some(tx) = &self.cmds
            && tx.send(c).is_err()
        {
            self.cmds = None; // Thread beendet → beim nächsten Mal neu
            self.events = None;
        }
    }

    pub fn start(&mut self, lo: f64, hi: f64) -> Option<(f64, f64)> {
        if let Err(e) = available() {
            // Fehler über poll() melden wie bei den anderen Quellen
            let (etx, erx) = mpsc::channel();
            etx.send(SdrEvent::Error(format!("USRP: {e}"))).ok();
            etx.send(SdrEvent::Stopped).ok();
            self.events = Some(erx);
            self.cmds = None;
            self.running = true;
            return Some((lo, hi));
        }
        let (lo, hi) = (lo.max(self.f_min_mhz), hi.min(self.f_max_mhz));
        if hi - lo < 1.0 {
            return None;
        }
        self.range = (lo, hi);
        self.running = true;
        // alte Meldungen verwerfen
        if let Some(rx) = &self.events {
            while rx.try_recv().is_ok() {}
        }
        self.send(Cmd::Start {
            lo,
            hi,
            settings: self.settings.clone(),
        });
        Some((lo, hi))
    }

    pub fn stop(&mut self) {
        if self.running {
            self.send(Cmd::Stop);
        }
        self.running = false;
    }

    /// Neue Einstellungen; Gain/Antenne/Mittelungen/Einschwingzeit/Max. Sweeps/s wirken sofort,
    /// Rate/FFT/Bandbreite/Geräte-Args mit einem Neustart des Sweeps (im Thread).
    pub fn apply(&mut self, s: UhdSettings) {
        if s != self.settings {
            self.settings = s.clone();
            if self.cmds.is_some() {
                self.send(Cmd::Update(s));
            }
        }
    }

    pub fn poll(&mut self) -> Vec<SdrEvent> {
        let Some(rx) = &self.events else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for e in rx.try_iter() {
            match e {
                // Sweep eines früheren Bereichs verwerfen
                SdrEvent::Sweep(ref s) if (s.f_lo, s.f_hi) != self.range => continue,
                SdrEvent::Stopped => self.running = false,
                SdrEvent::Info(ref i) => {
                    if let Some(v) = i.get("fmin_mhz").and_then(|v| v.parse().ok()) {
                        self.f_min_mhz = v;
                    }
                    if let Some(v) = i.get("fmax_mhz").and_then(|v| v.parse().ok()) {
                        self.f_max_mhz = v;
                    }
                }
                _ => {}
            }
            out.push(e);
        }
        if !self.running {
            out.retain(|e| !matches!(e, SdrEvent::Sweep(_)));
        }
        out
    }
}
