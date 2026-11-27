//! Application state and key handling.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

use crate::fmt;
use crate::mtp::{self, Device};
use crate::transfer::{self, Dir, Event, Report};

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
    pub dir: Option<Dir>,
    pub reports: Vec<Report>,
    pub cancelled: bool,
    pub error: Option<String>,
    pub secs: f64,
}

pub struct Running {
    pub rx: Receiver<Event>,
    pub handle: transfer::Handle,
}

pub struct App {
    pub device: Option<Device>,
    pub explicit_mount: Option<PathBuf>,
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
    pub fn new(explicit_mount: Option<PathBuf>, folder: String, keep: bool) -> Self {
        let mut app = App {
            device: None,
            explicit_mount,
            folder,
            keep,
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

    pub fn rescan(&mut self, try_mount: bool) {
        if self.is_running() {
            return;
        }
        if let Some(path) = self.explicit_mount.clone() {
            match mtp::scan_explicit(&path) {
                Ok(dev) => {
                    self.push_log(format!("device: {}", dev.summary()), Level::Info);
                    self.device = Some(dev);
                }
                Err(e) => {
                    self.push_log(e, Level::Error);
                    self.device = None;
                }
            }
            return;
        }
        let (devices, mut log) = mtp::discover(try_mount);
        match devices.first() {
            Some(dev) => {
                if log.is_empty() {
                    self.push_log(format!("device: {}", dev.summary()), Level::Info);
                } else {
                    log.push(format!("device: {}", dev.summary()));
                    self.push_log(log.join("; "), Level::Info);
                }
                if devices.len() > 1 {
                    self.push_log(
                        format!(
                            "{} storages visible, using {}",
                            devices.len(),
                            dev.storage_name
                        ),
                        Level::Info,
                    );
                }
                self.device = Some(dev.clone());
            }
            None => {
                if log.is_empty() {
                    log.push(
                        "no MTP device found - enable \"File transfer / MTP\" on the phone and press r"
                            .to_string(),
                    );
                }
                self.push_log(log.join("; "), Level::Warn);
                self.device = None;
            }
        }
    }

    /// Re-read free space without remounting.
    pub fn refresh_device(&mut self) {
        if let Some(current) = self.device.clone()
            && let Some(fresh) = mtp::scan_mounted()
                .into_iter()
                .find(|d| d.storage == current.storage)
        {
            self.device = Some(fresh);
        }
    }

    pub fn start(&mut self, dir: Dir) {
        if self.is_running() {
            self.push_log("a test is already running (Esc to cancel)", Level::Warn);
            return;
        }
        let Some(device) = self.device.clone() else {
            self.push_log("no MTP device - connect it and press r", Level::Error);
            return;
        };
        let needed = self.size() + 8 * 1024 * 1024;
        if let Some(free) = device.free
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
            storage: device.storage.clone(),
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
                "starting {} test with {} on {}",
                dir.label(),
                fmt::bytes(cfg.size),
                device.storage_name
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
                false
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
                false
            }
            Event::PhaseDone(report) => {
                self.history.push(report.clone());
                self.last
                    .get_or_insert_with(LastRun::default)
                    .reports
                    .push(report);
                false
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
                false
            }
            Event::Finished(outcome) => {
                let last = self.last.get_or_insert_with(LastRun::default);
                last.reports = outcome.reports;
                last.cancelled = outcome.cancelled;
                last.error = outcome.error.clone();
                last.secs = last.reports.iter().map(|r| r.secs).sum();
                last.dir = last.reports.first().map(|r| r.dir).or(last.dir);
                if let Some(err) = &outcome.error {
                    self.push_log(err.clone(), Level::Error);
                } else if outcome.cancelled {
                    self.push_log("test cancelled", Level::Warn);
                } else {
                    let summary = last
                        .reports
                        .iter()
                        .map(|r| format!("{} {}", r.dir.label(), fmt::rate(r.bps())))
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.push_log(format!("done: {summary}"), Level::Info);
                }
                self.refresh_device();
                true
            }
        }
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
            device: Some(Device {
                mount: PathBuf::from("/run/user/1000/gvfs/mtp:host=Pixel_7a"),
                storage: PathBuf::from(
                    "/run/user/1000/gvfs/mtp:host=Pixel_7a/Internal shared storage",
                ),
                storage_name: "Internal shared storage".to_string(),
                label: "Pixel 7a".to_string(),
                free: Some(40 * 1024 * 1024 * 1024),
                total: Some(128 * 1024 * 1024 * 1024),
            }),
            explicit_mount: None,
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
