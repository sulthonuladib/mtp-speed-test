//! Application state and key handling.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

use crate::adb;
use crate::fmt;
use crate::mtp;
use crate::transfer::{self, Backend, Dir, Event, Report, Target};

pub const SIZES: [u64; 6] = [
    16 * 1024 * 1024,
    64 * 1024 * 1024,
    128 * 1024 * 1024,
    256 * 1024 * 1024,
    512 * 1024 * 1024,
    1024 * 1024 * 1024,
];
const DEFAULT_SIZE_IDX: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Default, Clone)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    pub instant_bps: f64,
    pub elapsed: f64,
}

impl Progress {
    pub fn ratio(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            (self.done as f64 / self.total as f64).clamp(0.0, 1.0)
        }
    }

    pub fn avg_bps(&self) -> f64 {
        if self.elapsed <= 0.0 {
            0.0
        } else {
            self.done as f64 / self.elapsed
        }
    }

    pub fn eta_secs(&self) -> f64 {
        let avg = self.avg_bps();
        if avg <= 1.0 || self.total <= self.done {
            return -1.0;
        }
        (self.total - self.done) as f64 / avg
    }
}

#[derive(Debug, Default, Clone)]
pub struct LastRun {
    pub reports: Vec<Report>,
    pub cancelled: bool,
    pub error: Option<String>,
    pub secs: f64,
}

pub struct Running {
    pub rx: Receiver<Event>,
    pub handle: transfer::Handle,
}

/// How the app was started.
#[derive(Clone, Debug)]
pub struct Options {
    pub backend: Option<Backend>,
    pub adb_serial: Option<String>,
    pub adb_base: String,
    pub mount: Option<PathBuf>,
    pub folder: String,
    pub keep: bool,
}

pub struct App {
    pub backend: Backend,
    pub mtp_devices: Vec<mtp::Device>,
    pub adb_devices: Vec<adb::Device>,
    /// Set when adb itself is missing or broken, so the UI can explain why.
    pub adb_note: Option<String>,
    pub adb_serial: Option<String>,
    pub adb_base: String,
    pub mount: Option<PathBuf>,
    pub folder: String,
    pub keep: bool,
    pub size_idx: usize,
    pub custom_size: Option<u64>,
    pub running: Option<Running>,
    pub phase: Option<(usize, usize, String)>,
    pub progress: Progress,
    pub speeds: Vec<u64>,
    pub peak_bps: f64,
    pub history: Vec<Report>,
    pub last: Option<LastRun>,
    pub log: Vec<String>,
    pub level: Level,
    pub show_help: bool,
    pub quit: bool,
    pub frame: u64,
}

impl App {
    pub fn new(opts: Options) -> Self {
        let backend = opts.backend.unwrap_or(Backend::Mtp);
        let mut app = App {
            backend,
            mtp_devices: Vec::new(),
            adb_devices: Vec::new(),
            adb_note: None,
            adb_serial: opts.adb_serial,
            adb_base: adb::normalize_base(&opts.adb_base),
            mount: opts.mount,
            folder: opts.folder,
            keep: opts.keep,
            size_idx: DEFAULT_SIZE_IDX,
            custom_size: None,
            running: None,
            phase: None,
            progress: Progress::default(),
            speeds: Vec::new(),
            peak_bps: 0.0,
            history: Vec::new(),
            last: None,
            log: Vec::new(),
            level: Level::Info,
            show_help: false,
            quit: false,
            frame: 0,
        };
        app.rescan(true);

        // No explicit backend: prefer MTP when a phone shows up there, otherwise adb.
        if opts.backend.is_none()
            && app.mtp_devices.is_empty()
            && app.adb_devices.iter().any(|d| d.usable())
        {
            app.backend = Backend::Adb;
            app.rescan(false);
        }
        app
    }

    pub fn size(&self) -> u64 {
        self.custom_size
            .unwrap_or_else(|| SIZES[self.size_idx.min(SIZES.len() - 1)])
    }

    /// Pin an explicit size from the command line.
    pub fn set_size(&mut self, size: u64) {
        if let Some(idx) = SIZES.iter().position(|s| *s == size) {
            self.size_idx = idx;
            self.custom_size = None;
        } else {
            self.custom_size = Some(size);
        }
    }

    /// Cycle through the built-in sizes.
    pub fn cycle_size(&mut self) {
        self.custom_size = None;
        self.size_idx = (self.size_idx + 1) % SIZES.len();
        self.push_log(
            format!("test size: {}", fmt::bytes(self.size())),
            Level::Info,
        );
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub fn message(&self) -> &str {
        self.log.last().map(|s| s.as_str()).unwrap_or("")
    }

    pub fn push_log(&mut self, msg: impl Into<String>, level: Level) {
        let msg = msg.into();
        self.log.push(msg);
        if self.log.len() > 40 {
            self.log.remove(0);
        }
        self.level = level;
    }

    pub fn mtp_device(&self) -> Option<&mtp::Device> {
        self.mtp_devices.first()
    }

    /// The adb device we would use: `--adb-serial` first, then the first usable one.
    pub fn adb_device(&self) -> Option<&adb::Device> {
        if let Some(serial) = &self.adb_serial
            && let Some(device) = self.adb_devices.iter().find(|d| &d.serial == serial)
        {
            return Some(device);
        }
        self.adb_devices
            .iter()
            .find(|d| d.usable())
            .or_else(|| self.adb_devices.first())
    }

    pub fn device_summary(&self) -> Option<String> {
        match self.backend {
            Backend::Mtp => self.mtp_device().map(|d| d.summary()),
            Backend::Adb => self.adb_device().map(|d| d.summary()),
        }
    }

    /// Folder shown in the UI: a plain name for MTP, an absolute remote path for adb.
    pub fn folder_label(&self) -> String {
        match self.backend {
            Backend::Mtp => self.folder.clone(),
            Backend::Adb => adb::join_remote(&self.adb_base, &self.folder),
        }
    }

    pub fn path_text(&self) -> Option<String> {
        match self.backend {
            Backend::Mtp => self.mtp_device().map(|d| d.storage.display().to_string()),
            Backend::Adb => self.adb_device().map(|d| {
                format!(
                    "{}:{}",
                    d.serial,
                    adb::join_remote(&self.adb_base, &self.folder)
                )
            }),
        }
    }

    pub fn rescan(&mut self, try_mount: bool) {
        if self.is_running() {
            return;
        }
        let mut notes: Vec<String> = Vec::new();

        let (mtp_devices, mut log) = match &self.mount {
            Some(path) => match mtp::scan_explicit(path) {
                Ok(device) => (vec![device], Vec::new()),
                Err(e) => {
                    notes.push(e);
                    (Vec::new(), Vec::new())
                }
            },
            None => mtp::discover(try_mount && self.backend == Backend::Mtp),
        };
        self.mtp_devices = mtp_devices;
        notes.append(&mut log);

        match adb::list() {
            Ok(mut devices) => {
                if self.adb_serial.is_none() {
                    self.adb_serial = devices
                        .iter()
                        .find(|d| d.usable())
                        .map(|d| d.serial.clone());
                }
                let selected = self.adb_serial.clone();
                if let Some(serial) = &selected
                    && let Some(device) = devices.iter_mut().find(|d| &d.serial == serial)
                {
                    adb::refresh_details(device, &self.adb_base);
                }
                let unauthorized: Vec<String> = devices
                    .iter()
                    .filter(|d| d.state == "unauthorized")
                    .map(|d| d.serial.clone())
                    .collect();
                if !unauthorized.is_empty() {
                    notes.push(format!(
                        "adb device {} unauthorized - accept the USB debugging prompt, then press r",
                        unauthorized.join(", ")
                    ));
                }
                self.adb_devices = devices;
                self.adb_note = None;
            }
            Err(e) => {
                self.adb_devices.clear();
                self.adb_note = Some(e.clone());
                notes.push(format!("adb: {e}"));
            }
        }

        let (message, level) = match self.backend {
            Backend::Mtp => match self.mtp_devices.first() {
                Some(device) => (format!("MTP device: {}", device.summary()), Level::Info),
                None => (
                    "no MTP device - set \"File transfer / MTP\" on the phone and press r (a: adb)"
                        .to_string(),
                    Level::Warn,
                ),
            },
            Backend::Adb => match self.adb_devices.iter().find(|d| d.usable()) {
                Some(device) => (format!("adb device: {}", device.summary()), Level::Info),
                None => (
                    if let Some(note) = &self.adb_note {
                        format!("{note} (press a for MTP)")
                    } else if let Some(device) = self.adb_devices.first() {
                        format!(
                            "adb device {} is {} - authorise it on the phone, then press r",
                            device.serial, device.state
                        )
                    } else {
                        "no adb device - enable USB debugging and press r (a: MTP)".to_string()
                    },
                    Level::Warn,
                ),
            },
        };
        notes.push(message);
        self.push_log(notes.join("; "), level);
    }

    /// Switch between the gvfs MTP mount and adb.
    pub fn switch_backend(&mut self) {
        if self.is_running() {
            self.push_log(
                "cancel the running test before switching backends",
                Level::Warn,
            );
            return;
        }
        self.backend = match self.backend {
            Backend::Mtp => Backend::Adb,
            Backend::Adb => Backend::Mtp,
        };
        self.rescan(self.backend == Backend::Mtp);
    }

    /// Re-read free space without remounting.
    pub fn refresh_device(&mut self) {
        match self.backend {
            Backend::Mtp => {
                if let Some(current) = self.mtp_device().cloned()
                    && let Some(fresh) = mtp::scan_mounted()
                        .into_iter()
                        .find(|d| d.storage == current.storage)
                {
                    self.mtp_devices = vec![fresh];
                }
            }
            Backend::Adb => {
                let Some(serial) = self.adb_device().map(|d| d.serial.clone()) else {
                    return;
                };
                if let Some(device) = self.adb_devices.iter_mut().find(|d| d.serial == serial) {
                    adb::refresh_details(device, &self.adb_base);
                }
            }
        }
    }

    pub fn start(&mut self, dir: Dir) {
        if self.is_running() {
            self.push_log("a test is already running (Esc to cancel)", Level::Warn);
            return;
        }

        let (target, summary, free) = match self.backend {
            Backend::Mtp => match self.mtp_devices.first() {
                Some(device) => (
                    Target::Mtp {
                        storage: device.storage.clone(),
                    },
                    device.summary(),
                    device.free,
                ),
                None => {
                    self.push_log("no MTP device - connect it and press r", Level::Error);
                    return;
                }
            },
            Backend::Adb => match self.adb_devices.iter().find(|d| d.usable()) {
                Some(device) => (
                    Target::Adb {
                        serial: device.serial.clone(),
                        base: self.adb_base.clone(),
                    },
                    device.summary(),
                    device.free,
                ),
                None => {
                    self.push_log(
                        "no usable adb device - enable USB debugging and press r",
                        Level::Error,
                    );
                    return;
                }
            },
        };

        let needed = self.size() + 8 * 1024 * 1024;
        if let Some(free) = free
            && free > 0
            && matches!(dir, Dir::Upload | Dir::Both)
            && free < needed
        {
            self.push_log(
                format!(
                    "only {} free on the device, need about {} (pick a smaller size with s)",
                    fmt::bytes(free),
                    fmt::bytes(needed)
                ),
                Level::Error,
            );
            return;
        }

        let cfg = transfer::Config {
            target,
            folder: self.folder.clone(),
            size: self.size(),
            dir,
            keep: self.keep,
        };
        self.progress = Progress {
            total: cfg.size,
            ..Default::default()
        };
        self.phase = None;
        self.speeds.clear();
        self.peak_bps = 0.0;
        self.last = None;
        self.push_log(
            format!(
                "starting {} test with {} via {} on {}",
                dir.label(),
                fmt::bytes(cfg.size),
                self.backend.label(),
                summary
            ),
            Level::Info,
        );

        let (tx, rx) = mpsc::channel();
        let handle = transfer::start(cfg, tx);
        self.running = Some(Running { rx, handle });
    }

    pub fn cancel(&mut self) {
        if let Some(run) = &self.running {
            run.handle.cancel();
            self.push_log("cancelling ...", Level::Warn);
        }
    }

    pub fn poll(&mut self) {
        let mut events = Vec::new();
        let mut disconnected = false;
        if let Some(run) = &self.running {
            loop {
                match run.rx.try_recv() {
                    Ok(ev) => events.push(ev),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        let mut finished = false;
        for ev in events {
            finished |= self.apply(ev);
        }
        if finished || disconnected {
            if let Some(run) = self.running.take() {
                run.handle.join();
            }
            self.frame = self.frame.wrapping_add(1);
            return;
        }
        self.frame = self.frame.wrapping_add(1);
    }

    fn apply(&mut self, ev: Event) -> bool {
        match ev {
            Event::Phase {
                index,
                total,
                label,
            } => {
                self.phase = Some((index, total, label));
                let planned = self.progress.total;
                self.progress = Progress {
                    total: planned,
                    ..Default::default()
                };
                self.speeds.clear();
                self.peak_bps = 0.0;
            }
            Event::Progress {
                done,
                total,
                instant_bps,
                elapsed,
                ..
            } => {
                self.progress = Progress {
                    done,
                    total,
                    instant_bps,
                    elapsed,
                };
                if instant_bps > 0.0 {
                    self.peak_bps = self.peak_bps.max(instant_bps);
                    let sample = (instant_bps / (1024.0 * 1024.0)).round() as u64;
                    self.speeds.push(sample);
                    if self.speeds.len() > 240 {
                        self.speeds.remove(0);
                    }
                }
            }
            Event::PhaseDone(report) => {
                self.history.push(report.clone());
                self.last
                    .get_or_insert_with(LastRun::default)
                    .reports
                    .push(report);
            }
            Event::Log(msg) => {
                let level = if msg.contains("error") || msg.contains("cannot") {
                    Level::Error
                } else if msg.contains("warning") || msg.contains("cancel") {
                    Level::Warn
                } else {
                    Level::Info
                };
                self.push_log(msg, level);
            }
            Event::Finished(outcome) => {
                let last = self.last.get_or_insert_with(LastRun::default);
                last.reports = outcome.reports;
                last.cancelled = outcome.cancelled;
                last.error = outcome.error.clone();
                last.secs = last.reports.iter().map(|r| r.secs).sum();
                if let Some(err) = &outcome.error {
                    self.push_log(err.clone(), Level::Error);
                } else if outcome.cancelled {
                    self.push_log("test cancelled", Level::Warn);
                } else {
                    let summary = last
                        .reports
                        .iter()
                        .map(|r| {
                            format!(
                                "{} {} {}",
                                r.dir.label(),
                                r.backend.label(),
                                fmt::rate(r.bps())
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.push_log(format!("done: {summary}"), Level::Info);
                }
                self.refresh_device();
                return true;
            }
        }
        false
    }

    pub fn shutdown(&mut self) {
        if let Some(run) = self.running.take() {
            run.handle.cancel();
            run.handle.join();
        }
    }
}

#[cfg(test)]
impl App {
    /// Deterministic state without touching any device (used by UI tests).
    pub fn for_test() -> Self {
        App {
            backend: Backend::Mtp,
            mtp_devices: vec![mtp::Device {
                mount: PathBuf::from("/run/user/1000/gvfs/mtp:host=Pixel_7a"),
                storage: PathBuf::from(
                    "/run/user/1000/gvfs/mtp:host=Pixel_7a/Internal shared storage",
                ),
                storage_name: "Internal shared storage".to_string(),
                label: "Pixel 7a".to_string(),
                free: Some(40 * 1024 * 1024 * 1024),
                total: Some(128 * 1024 * 1024 * 1024),
            }],
            adb_devices: vec![adb::Device {
                serial: "a17469c8".to_string(),
                state: "device".to_string(),
                model: "Pixel 7a".to_string(),
                android: "16".to_string(),
                free: Some(40 * 1024 * 1024 * 1024),
                total: Some(128 * 1024 * 1024 * 1024),
            }],
            adb_note: None,
            adb_serial: None,
            adb_base: adb::DEFAULT_BASE.to_string(),
            mount: None,
            folder: "MTP_Speedtest".to_string(),
            keep: false,
            size_idx: DEFAULT_SIZE_IDX,
            custom_size: None,
            running: None,
            phase: None,
            progress: Progress::default(),
            speeds: Vec::new(),
            peak_bps: 0.0,
            history: Vec::new(),
            last: None,
            log: vec!["device: Pixel 7a - Internal shared storage".to_string()],
            level: Level::Info,
            show_help: false,
            quit: false,
            frame: 0,
        }
    }
}
