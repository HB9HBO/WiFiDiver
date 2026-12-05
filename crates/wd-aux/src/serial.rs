//! Serieller Anschluss ohne Fremdbibliothek: termios im Rohmodus (Linux, macOS).
//! Unter Windows noch nicht umgesetzt.

#[cfg(unix)]
mod imp {
    use std::ffi::CString;
    use std::io;

    pub struct Port {
        fd: libc::c_int,
    }

    impl Port {
        pub fn open(path: &str) -> io::Result<Self> {
            let c = CString::new(path).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
            // SAFETY: gültiger C-String; Rückgabe wird geprüft
            let fd =
                unsafe { libc::open(c.as_ptr(), libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            let p = Port { fd };
            // SAFETY: fd ist offen; termios wird vollständig von tcgetattr gefüllt
            unsafe {
                let mut t: libc::termios = std::mem::zeroed();
                if libc::tcgetattr(fd, &mut t) != 0 {
                    return Err(io::Error::last_os_error());
                }
                libc::cfmakeraw(&mut t);
                t.c_cflag |= libc::CLOCAL | libc::CREAD;
                // beim Schliessen DTR/RTS nicht fallen lassen (das setzt manche ESP32 zurück)
                t.c_cflag &= !libc::HUPCL;
                // read kehrt nach höchstens 0,1 s zurück, auch ohne Daten
                t.c_cc[libc::VMIN] = 0;
                t.c_cc[libc::VTIME] = 1;
                libc::cfsetispeed(&mut t, libc::B115200);
                libc::cfsetospeed(&mut t, libc::B115200);
                if libc::tcsetattr(fd, libc::TCSANOW, &t) != 0 {
                    return Err(io::Error::last_os_error());
                }
                // USB-Serial-JTAG des ESP32: RTS vor DTR wegnehmen, sonst löst die Kombination
                // RTS=1/DTR=0 einen Reset aus
                let rts = libc::TIOCM_RTS;
                libc::ioctl(fd, libc::TIOCMBIC, &rts);
                let dtr = libc::TIOCM_DTR;
                libc::ioctl(fd, libc::TIOCMBIC, &dtr);
                libc::tcflush(fd, libc::TCIFLUSH);
            }
            Ok(p)
        }

        pub fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            // SAFETY: Puffer gültig und gross genug
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    return Ok(0);
                }
                return Err(e);
            }
            if n == 0 && !self.alive() {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "Gerät getrennt",
                ));
            }
            Ok(n as usize)
        }

        /// abgezogenes USB-Gerät: read liefert dauernd 0, die Modemleitungen sind nicht mehr lesbar
        fn alive(&self) -> bool {
            let mut st: libc::c_int = 0;
            // SAFETY: fd offen, st gültig
            unsafe { libc::ioctl(self.fd, libc::TIOCMGET, &mut st) == 0 }
        }

        pub fn write(&mut self, d: &[u8]) -> io::Result<()> {
            let mut off = 0;
            while off < d.len() {
                // SAFETY: Bereich liegt in d
                let n = unsafe { libc::write(self.fd, d[off..].as_ptr().cast(), d.len() - off) };
                if n < 0 {
                    return Err(io::Error::last_os_error());
                }
                off += n as usize;
            }
            Ok(())
        }
    }

    impl Drop for Port {
        fn drop(&mut self) {
            // SAFETY: fd gehört uns
            unsafe { libc::close(self.fd) };
        }
    }

    /// Anschlüsse, an denen ein ESP32 hängen kann; Espressif-Geräte zuerst
    pub fn list_ports() -> Vec<String> {
        let mut v = Vec::new();
        #[cfg(target_os = "linux")]
        {
            if let Ok(rd) = std::fs::read_dir("/dev/serial/by-id") {
                let mut es: Vec<_> = rd.flatten().collect();
                es.sort_by_key(|e| e.file_name());
                for e in es {
                    let name = e.file_name().to_string_lossy().to_string();
                    if name.contains("Espressif")
                        && let Ok(t) = std::fs::canonicalize(e.path())
                    {
                        v.push(t.to_string_lossy().to_string());
                    }
                }
            }
            for p in glob_dev("ttyACM") {
                if !v.contains(&p) {
                    v.push(p);
                }
            }
        }
        #[cfg(target_os = "macos")]
        v.extend(glob_dev("cu.usbmodem"));
        v
    }

    fn glob_dev(prefix: &str) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir("/dev")
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .filter(|n| n.starts_with(prefix))
                    .map(|n| format!("/dev/{n}"))
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }
}

#[cfg(not(unix))]
mod imp {
    use std::io;

    pub struct Port;

    impl Port {
        pub fn open(_: &str) -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "auf diesem System noch nicht umgesetzt",
            ))
        }
        pub fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
        pub fn write(&mut self, _: &[u8]) -> io::Result<()> {
            Ok(())
        }
    }

    pub fn list_ports() -> Vec<String> {
        Vec::new()
    }
}

pub use imp::{Port, list_ports};
