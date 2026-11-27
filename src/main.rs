//! mtp-speed-test - measure real USB transfer speed to an Android phone.

mod adb;
mod app;
mod fmt;
mod mtp;
mod transfer;
mod ui;

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use ratatui::crossterm::event::{
    self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};

use app::App;
use transfer::{Backend, Config, Dir, Event, Target};

const DEFAULT_FOLDER: &str = "MTP_Speedtest";

struct Args {
    size: Option<u64>,
    dir: Option<Dir>,
    backend: Option<Backend>,
    adb_serial: Option<String>,
    adb_path: String,
    mount: Option<PathBuf>,
    folder: String,
    keep: bool,
    plain: bool,
    list: bool,
    help: bool,
    version: bool,
}

impl Default for Args {
    fn default() -> Self {
        Args {
            size: None,
            dir: None,
            backend: None,
            adb_serial: None,
            adb_path: adb::DEFAULT_BASE.to_string(),
            mount: None,
            folder: DEFAULT_FOLDER.to_string(),
            keep: false,
            plain: false,
            list: false,
            help: false,
            version: false,
        }
    }
}

fn usage() -> String {
    format!(
        "\
mtp-speed-test - measure USB transfer speed to an Android phone (MTP or adb)

Usage:
  mtp-speed-test [options]

Backend:
  -b, --backend <NAME>   mtp | adb          (default: mtp, or adb when no MTP device)
      --adb-serial <SER> pick one adb device (default: first usable one)
      --adb-path <DIR>   directory to test in on the device (default /sdcard)
      --mount <PATH>     use this gvfs MTP mount instead of auto-detecting

Options:
  -s, --size <SIZE>      test file size, e.g. 256M, 512M, 1G  (default 256M)
  -d, --direction <DIR>  upload | download | both  (plain mode; default both)
      --folder <NAME>    folder on the device          (default {DEFAULT_FOLDER})
      --keep             keep the test file on the device
      --plain            no TUI: run once, print progress and results
      --list             list detected MTP/adb devices and exit
  -h, --help             show this help
  -V, --version          print the version

MTP needs the phone unlocked with \"File transfer / MTP\" (gvfs + libmtp).
ADB needs USB debugging enabled, the prompt accepted, and adb in PATH.

In the TUI:
  u upload   d download   b both   a backend   s size   k keep files
  r rescan   ? help   esc cancel   q quit
"
    )
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| -> Result<String, String> {
            it.next().ok_or_else(|| format!("{name} needs a value"))
        };
        match arg.as_str() {
            "-h" | "--help" => args.help = true,
            "-V" | "--version" => args.version = true,
            "--plain" => args.plain = true,
            "--list" => args.list = true,
            "--keep" => args.keep = true,
            "-s" | "--size" => args.size = Some(fmt::parse_size(&value("--size")?)?),
            "-d" | "--direction" | "--dir" => {
                let v = value("--direction")?;
                args.dir = Some(Dir::parse(&v).ok_or_else(|| {
                    format!("unknown direction {v:?} (use upload, download or both)")
                })?);
            }
            "-b" | "--backend" => {
                let v = value("--backend")?;
                args.backend = Some(
                    Backend::parse(&v)
                        .ok_or_else(|| format!("unknown backend {v:?} (use mtp or adb)"))?,
                );
            }
            "--adb-serial" => args.adb_serial = Some(value("--adb-serial")?),
            "--adb-path" => args.adb_path = adb::normalize_base(&value("--adb-path")?),
            "--mount" => args.mount = Some(PathBuf::from(value("--mount")?)),
            "--folder" => {
                let v = value("--folder")?;
                if v.trim().is_empty() {
                    return Err("--folder cannot be empty".to_string());
                }
                args.folder = v;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if args.list && args.plain {
        return Err("--list and --plain are mutually exclusive".to_string());
    }
    if args.mount.is_some() && args.backend == Some(Backend::Adb) {
        return Err("--mount only applies to the MTP backend".to_string());
    }
    Ok(args)
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}\n\n{}", usage());
            std::process::exit(2);
        }
    };

    if args.version {
        println!("mtp-speed-test {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if args.help {
        println!("{}", usage());
        return;
    }
    if args.list {
        std::process::exit(list_mode(&args));
    }
    if args.plain {
        std::process::exit(plain_mode(&args));
    }
    if let Err(e) = tui_mode(&args) {
        eprintln!("mtp-speed-test: {e}");
        std::process::exit(1);
    }
}

// ---------------------------------------------------------------------------
// Device selection (non-interactive modes).
// ---------------------------------------------------------------------------

enum Chosen {
    Mtp(mtp::Device),
    Adb(adb::Device),
}

fn print_log(lines: &[String]) {
    for line in lines {
        eprintln!("{line}");
    }
}

fn pick_adb(args: &Args) -> Result<Chosen, String> {
    let devices = adb::list()?;
    let chosen = match &args.adb_serial {
        Some(serial) => devices
            .iter()
            .find(|d| &d.serial == serial)
            .cloned()
            .ok_or_else(|| format!("adb device {serial} not found (check `adb devices`)"))?,
        None => devices
            .iter()
            .find(|d| d.usable())
            .cloned()
            .or_else(|| devices.first().cloned())
            .ok_or_else(|| {
                "no adb device connected (enable USB debugging, check `adb devices`)".to_string()
            })?,
    };
    if !chosen.usable() {
        return Err(format!(
            "adb device {} is {} (authorise it on the phone)",
            chosen.serial, chosen.state
        ));
    }
    let mut chosen = chosen;
    adb::refresh_details(&mut chosen, &args.adb_path);
    Ok(Chosen::Adb(chosen))
}

fn choose(args: &Args) -> Result<Chosen, String> {
    let mtp_device = |log: &mut Vec<String>| -> Option<Chosen> {
        match &args.mount {
            Some(path) => mtp::scan_explicit(path).ok().map(Chosen::Mtp),
            None => {
                let (devices, messages) = mtp::discover(true);
                log.extend(messages);
                devices.into_iter().next().map(Chosen::Mtp)
            }
        }
    };

    match args.backend {
        Some(Backend::Mtp) => {
            let mut log = Vec::new();
            let chosen = mtp_device(&mut log);
            print_log(&log);
            chosen.ok_or_else(|| {
                "no MTP device found (unlock the phone, choose \"File transfer / MTP\")".to_string()
            })
        }
        Some(Backend::Adb) => pick_adb(args),
        None => {
            let mut log = Vec::new();
            if let Some(chosen) = mtp_device(&mut log) {
                return Ok(chosen);
            }
            match pick_adb(args) {
                Ok(chosen) => Ok(chosen),
                Err(adb_err) => {
                    print_log(&log);
                    Err(format!("no MTP device and no adb device ({adb_err})"))
                }
            }
        }
    }
}

fn list_mode(args: &Args) -> i32 {
    let mut found = false;

    if args.backend != Some(Backend::Adb) {
        let devices = match &args.mount {
            Some(path) => match mtp::scan_explicit(path) {
                Ok(device) => vec![device],
                Err(e) => {
                    eprintln!("error: {e}");
                    return 1;
                }
            },
            None => {
                let (devices, log) = mtp::discover(true);
                print_log(&log);
                devices
            }
        };
        if !devices.is_empty() {
            println!("MTP devices:");
            for (i, d) in devices.iter().enumerate() {
                println!("  [{i}] {}", d.summary());
                println!("      mount:   {}", d.mount.display());
                println!("      storage: {}", d.storage.display());
                println!("      space:   {}", d.space_text());
            }
            found = true;
        }
    }

    if args.backend != Some(Backend::Mtp) {
        match adb::list() {
            Ok(mut devices) => {
                for device in devices.iter_mut() {
                    adb::refresh_details(device, &args.adb_path);
                }
                if !devices.is_empty() {
                    println!("ADB devices:");
                    for (i, d) in devices.iter().enumerate() {
                        println!("  [{i}] {} [{}]", d.summary(), d.state);
                        println!("      serial: {}", d.serial);
                        println!(
                            "      test:   {}:{}",
                            d.serial,
                            adb::join_remote(&args.adb_path, &args.folder)
                        );
                        println!("      space:  {}", d.space_text());
                    }
                    found = true;
                }
            }
            Err(e) => eprintln!("adb: {e}"),
        }
    }

    if !found {
        eprintln!("no MTP or adb devices found");
        return 1;
    }
    0
}

fn plain_mode(args: &Args) -> i32 {
    let chosen = match choose(args) {
        Ok(chosen) => chosen,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };

    let (target, summary, free, path, backend) = match chosen {
        Chosen::Mtp(d) => (
            Target::Mtp {
                storage: d.storage.clone(),
            },
            d.summary(),
            d.free,
            d.storage.display().to_string(),
            Backend::Mtp,
        ),
        Chosen::Adb(d) => {
            let base = adb::normalize_base(&args.adb_path);
            let folder = adb::join_remote(&base, &args.folder);
            (
                Target::Adb {
                    serial: d.serial.clone(),
                    base,
                },
                d.summary(),
                d.free,
                format!("{}:{folder}", d.serial),
                Backend::Adb,
            )
        }
    };

    let dir = args.dir.unwrap_or(Dir::Both);
    let size = args.size.unwrap_or(256 * 1024 * 1024);

    if matches!(dir, Dir::Upload | Dir::Both)
        && let Some(free) = free
        && free > 0
        && free < size + 8 * 1024 * 1024
    {
        eprintln!(
            "error: only {} free on the device, need about {}",
            fmt::bytes(free),
            fmt::bytes(size + 8 * 1024 * 1024)
        );
        return 1;
    }

    let cfg = Config {
        target,
        folder: args.folder.clone(),
        size,
        dir,
        keep: args.keep,
    };

    println!("device: {summary}");
    println!("path:   {path}");
    println!(
        "test:   {} {} via {}",
        dir.label(),
        fmt::bytes(size),
        backend.label()
    );

    let (tx, rx) = std::sync::mpsc::channel();
    let handle = transfer::start(cfg, tx);

    let mut outcome = transfer::Outcome::default();
    let mut stderr = std::io::stderr();
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(Event::Progress {
                label,
                done,
                total,
                instant_bps,
                elapsed,
            }) => {
                let avg = if elapsed > 0.0 {
                    done as f64 / elapsed
                } else {
                    0.0
                };
                let eta = if avg > 1.0 && total > done {
                    fmt::eta((total - done) as f64 / avg)
                } else {
                    "--:--".to_string()
                };
                let ratio = if total > 0 {
                    done as f64 / total as f64 * 100.0
                } else {
                    0.0
                };
                let _ = write!(
                    stderr,
                    "\r\x1b[K[{label}] {:>5.1}%  {} / {}  avg {}  now {}  ETA {}   ",
                    ratio,
                    fmt::bytes(done),
                    fmt::bytes(total),
                    fmt::rate(avg),
                    fmt::rate(instant_bps),
                    eta
                );
                let _ = stderr.flush();
            }
            Ok(Event::Phase {
                index,
                total,
                label,
            }) => {
                let _ = write!(stderr, "\r\x1b[Kphase {index}/{total}: {label}\n");
                let _ = stderr.flush();
            }
            Ok(Event::Log(msg)) => {
                let _ = write!(stderr, "\r\x1b[K{msg}\n");
                let _ = stderr.flush();
            }
            Ok(Event::PhaseDone(report)) => {
                let _ = write!(stderr, "\r\x1b[K{}\n", report.summary());
                let _ = stderr.flush();
            }
            Ok(Event::Finished(o)) => {
                outcome = o;
                break;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    handle.join();
    let _ = write!(stderr, "\r\x1b[K");
    let _ = stderr.flush();

    if let Some(err) = &outcome.error {
        eprintln!("error: {err}");
        return 1;
    }
    if outcome.cancelled {
        eprintln!("cancelled");
        return 130;
    }
    if outcome.reports.is_empty() {
        eprintln!("no data transferred");
        return 1;
    }

    for report in &outcome.reports {
        println!("{}", report.summary());
    }
    if outcome.reports.len() > 1 {
        let bytes: u64 = outcome.reports.iter().map(|r| r.bytes).sum();
        let secs: f64 = outcome.reports.iter().map(|r| r.secs).sum();
        let bps = if secs > 0.0 { bytes as f64 / secs } else { 0.0 };
        println!(
            "combined: {} in {}  {}",
            fmt::bytes(bytes),
            fmt::duration(secs),
            fmt::speed_pair(bps)
        );
    }
    0
}

// ---------------------------------------------------------------------------
// TUI.
// ---------------------------------------------------------------------------

fn tui_mode(args: &Args) -> std::io::Result<()> {
    let mut app = App::new(app::Options {
        backend: args.backend,
        adb_serial: args.adb_serial.clone(),
        adb_base: args.adb_path.clone(),
        mount: args.mount.clone(),
        folder: args.folder.clone(),
        keep: args.keep,
    });
    if let Some(size) = args.size {
        app.set_size(size);
    }
    let mut terminal = ratatui::init();
    let result = event_loop(&mut terminal, &mut app);
    app.shutdown();
    ratatui::restore();
    result
}

fn event_loop(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> std::io::Result<()> {
    loop {
        app.poll();
        terminal.draw(|frame| ui::draw(frame, app))?;
        if app.quit {
            return Ok(());
        }
        if event::poll(Duration::from_millis(60))?
            && let TermEvent::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            handle_key(app, key);
        }
    }
}

fn handle_key(app: &mut App, key: KeyEvent) {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        app.cancel();
        return;
    }
    if app.show_help {
        match key.code {
            KeyCode::Char('?') | KeyCode::Esc | KeyCode::Enter => app.show_help = false,
            KeyCode::Char('q') => app.quit = true,
            _ => {}
        }
        return;
    }
    match key.code {
        KeyCode::Char('q') => app.quit = true,
        KeyCode::Esc => {
            if app.is_running() {
                app.cancel();
            }
        }
        KeyCode::Char('?') => app.show_help = true,
        KeyCode::Char('u') => app.start(Dir::Upload),
        KeyCode::Char('d') => app.start(Dir::Download),
        KeyCode::Char('b') => app.start(Dir::Both),
        KeyCode::Char('a') => app.switch_backend(),
        KeyCode::Char('s') => app.cycle_size(),
        KeyCode::Char('k') => {
            app.keep = !app.keep;
            let msg = if app.keep {
                "test files will be kept on the device"
            } else {
                "test files will be deleted after each run"
            };
            app.push_log(msg, app::Level::Info);
        }
        KeyCode::Char('r') => app.rescan(true),
        _ => {}
    }
}
