//! `kessel send` — put a game on the board.
//!
//! The RP2350 firmware (`firmware/`) runs the VM but has no compiler: a game
//! is compiled here, exactly as `kessel run` compiles it, and the ROM goes
//! over the Pico's USB serial port with the firmware's `rom` command. The
//! firmware loads it and runs it on the GPU in place of whatever was running.
//!
//! ```text
//! kessel send games/gates.lua            compile, send, run
//! kessel send --demo demo3d              switch to a built-in ROM
//! kessel send --cmd game                 any firmware command; prints the reply
//! ```
//!
//! The port is `--port`, else `$HARNESS_PORT` (what the harness tools read),
//! else the one `/dev/cu.usbmodem*` / `/dev/ttyACM*` that answers `ping` as
//! the Kessel firmware. Asking each candidate matters on the i9+, whose own
//! USB bridge (CH347) shows up under the same name.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kessel_vm::VmConsole;

pub struct SendArgs {
    what: What,
    port: Option<PathBuf>,
}

enum What {
    Game(PathBuf),
    Demo(String),
    Cmd(String),
}

pub fn parse(args: &[String]) -> Result<SendArgs, String> {
    let mut what = None;
    let mut port = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("'{flag}' needs a value"))
        };
        match a.as_str() {
            "--port" | "-p" => port = Some(PathBuf::from(value("--port")?)),
            "--demo" => what = Some(What::Demo(value("--demo")?)),
            "--cmd" => what = Some(What::Cmd(value("--cmd")?)),
            s if s.starts_with('-') => return Err(format!("send: unknown option '{s}'")),
            s => what = Some(What::Game(PathBuf::from(s))),
        }
    }
    let what =
        what.ok_or("usage: kessel send <file.lua> | --demo <name> | --cmd <line> [--port <path>]")?;
    Ok(SendArgs { what, port })
}

pub fn run(args: SendArgs) -> Result<(), String> {
    let port = match args
        .port
        .or_else(|| std::env::var_os("HARNESS_PORT").map(PathBuf::from))
    {
        Some(p) => p,
        None => find_port()?,
    };
    let mut link = serial::Port::open(&port).map_err(|e| format!("{}: {e}", port.display()))?;
    let reply = match args.what {
        What::Game(path) => {
            let (rom, mode) = compile(&path)?;
            let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("rom");
            eprintln!("{name}: {} bytes, {mode:?} → {}", rom.len(), port.display());
            link.command(
                &format!("rom {} {}", rom.len(), mode.code()),
                &rom,
                Duration::from_secs(10),
            )?
        }
        What::Demo(name) => link.command(&format!("demo {name}"), &[], Duration::from_secs(5))?,
        What::Cmd(line) => link.command(&line, &[], Duration::from_secs(10))?,
    };
    println!("{reply}");
    if reply.contains("\"ok\":false") {
        return Err("the firmware refused it (see the reply)".into());
    }
    Ok(())
}

/// Compiles `path` the way `kessel run` does: its directory is the workspace,
/// so `#include` resolves beside it.
fn compile(path: &Path) -> Result<(Vec<u8>, kessel_vm::device::VideoMode), String> {
    let path = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let dir = path.parent().ok_or("no directory")?.to_path_buf();
    let file = path
        .file_name()
        .and_then(|f| f.to_str())
        .ok_or("bad file name")?
        .to_string();
    let mut console = VmConsole::new();
    console.set_root(Some(dir));
    let built = console.assemble(&file)?;
    if !built.ok() {
        let mut msg = format!("{file} does not compile:");
        for d in &built.diagnostics {
            msg += &format!("\n  {}: {}", d.location(), d.message);
        }
        return Err(msg);
    }
    console.load_rom(&file)?;
    Ok((built.rom, console.video_mode()))
}

fn find_port() -> Result<PathBuf, String> {
    let mut candidates = Vec::new();
    for dir in ["/dev"] {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with("cu.usbmodem") || name.starts_with("ttyACM") {
                    candidates.push(e.path());
                }
            }
        }
    }
    candidates.sort();
    for c in &candidates {
        if let Ok(mut p) = serial::Port::open(c) {
            if let Ok(r) = p.command("ping", &[], Duration::from_millis(500)) {
                if r.contains("\"fw\":\"kessel-firmware\"") {
                    return Ok(c.clone());
                }
            }
        }
    }
    Err(if candidates.is_empty() {
        "no /dev/cu.usbmodem* or /dev/ttyACM*: is the Pico plugged in and running the firmware (make firmware-flash)?"
            .into()
    } else {
        format!(
            "none of {} answered ping as kessel-firmware; name it with --port or $HARNESS_PORT",
            candidates
                .iter()
                .map(|c| c.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

#[cfg(unix)]
mod serial {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Write};
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;

    pub struct Port {
        f: File,
        buf: Vec<u8>,
    }

    impl Port {
        /// Opens the port raw — no echo, no line editing, no `\n` → `\r\n` —
        /// as `harness.py` does. A ROM is binary and would not survive a
        /// cooked tty.
        pub fn open(path: &Path) -> std::io::Result<Port> {
            let f = OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
                .open(path)?;
            let fd = f.as_raw_fd();
            unsafe {
                let mut t: libc::termios = std::mem::zeroed();
                if libc::tcgetattr(fd, &mut t) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                libc::cfmakeraw(&mut t);
                t.c_cflag |= libc::CREAD | libc::CLOCAL;
                t.c_cc[libc::VMIN] = 0;
                t.c_cc[libc::VTIME] = 0;
                if libc::tcsetattr(fd, libc::TCSANOW, &t) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                libc::tcflush(fd, libc::TCIOFLUSH);
            }
            Ok(Port { f, buf: Vec::new() })
        }

        /// Sends a line and its payload, and returns the first reply line
        /// that is not a `#` comment.
        pub fn command(
            &mut self,
            line: &str,
            payload: &[u8],
            timeout: Duration,
        ) -> Result<String, String> {
            let mut data = format!("{line}\n").into_bytes();
            data.extend_from_slice(payload);
            let deadline = Instant::now() + timeout;
            let mut sent = 0;
            while sent < data.len() {
                match self.f.write(&data[sent..]) {
                    Ok(n) => sent += n,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(1))
                    }
                    Err(e) => return Err(e.to_string()),
                }
                if Instant::now() > deadline {
                    return Err(format!("timeout sending '{line}'"));
                }
            }
            loop {
                while let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
                    let raw: Vec<u8> = self.buf.drain(..=i).collect();
                    let text = String::from_utf8_lossy(&raw).trim().to_string();
                    if text.is_empty() || text.starts_with('#') {
                        continue;
                    }
                    return Ok(text);
                }
                if Instant::now() > deadline {
                    return Err(format!("timeout waiting for the reply to '{line}'"));
                }
                let mut chunk = [0u8; 4096];
                match self.f.read(&mut chunk) {
                    Ok(0) => std::thread::sleep(Duration::from_millis(2)),
                    Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2))
                    }
                    Err(e) => return Err(e.to_string()),
                }
            }
        }
    }
}

#[cfg(not(unix))]
mod serial {
    use super::*;

    pub struct Port;

    impl Port {
        pub fn open(_: &Path) -> std::io::Result<Port> {
            Err(std::io::Error::other(
                "`kessel send` talks to a serial port on macOS and Linux only, so far",
            ))
        }

        pub fn command(&mut self, _: &str, _: &[u8], _: Duration) -> Result<String, String> {
            unreachable!()
        }
    }
}
