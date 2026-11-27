//! The actual MTP read/write benchmark, run on a worker thread.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;
use std::time::Instant;

use crate::fmt;

pub const CHUNK: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Upload,
    Download,
    Both,
}

impl Dir {
    pub fn label(self) -> &'static str {
        match self {
            Dir::Upload => "upload",
            Dir::Download => "download",
            Dir::Both => "both",
        }
    }

    pub fn parse(s: &str) -> Option<Dir> {
        match s.trim().to_ascii_lowercase().as_str() {
            "up" | "upload" | "send" | "push" => Some(Dir::Upload),
            "down" | "download" | "get" | "pull" => Some(Dir::Download),
            "both" | "all" => Some(Dir::Both),
            _ => None,
        }
    }
}

/// One measured transfer phase.
#[derive(Clone, Debug)]
pub struct Report {
    pub dir: Dir,
    pub bytes: u64,
    pub secs: f64,
}

impl Report {
    /// Transfer rate in bytes per second.
    pub fn bps(&self) -> f64 {
        if self.secs <= 0.0 {
            0.0
        } else {
            self.bytes as f64 / self.secs
        }
    }

    pub fn summary(&self) -> String {
        format!(
            "{:<8} {} in {}  {}",
            self.dir.label(),
            fmt::bytes(self.bytes),
            fmt::duration(self.secs),
            fmt::speed_pair(self.bps())
        )
    }
}

#[derive(Debug)]
pub enum Event {
    Phase {
        index: usize,
        total: usize,
        label: String,
    },
    Progress {
        label: String,
        done: u64,
        total: u64,
        instant_bps: f64,
        elapsed: f64,
    },
    PhaseDone(Report),
    Log(String),
    Finished(Outcome),
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub reports: Vec<Report>,
    pub cancelled: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Config {
    /// Storage root on the device (a gvfs mount sub-directory).
    pub storage: std::path::PathBuf,
    /// Folder to place the test file in (created if missing).
    pub folder: String,
    pub size: u64,
    pub dir: Dir,
    pub keep: bool,
}

pub struct Handle {
    cancel: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Handle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub fn join(mut self) {
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// Start a benchmark run on a background thread.
pub fn start(cfg: Config, tx: Sender<Event>) -> Handle {
    let cancel = Arc::new(AtomicBool::new(false));
    let worker = Arc::clone(&cancel);
    let join = std::thread::Builder::new()
        .name("mtp-transfer".to_string())
        .spawn(move || {
            let outcome = run(&cfg, &tx, &worker);
            let _ = tx.send(Event::Finished(outcome));
        })
        .ok();
    Handle { cancel, join }
}

enum Abort {
    Cancelled,
    Failed(String),
}

impl From<io::Error> for Abort {
    fn from(e: io::Error) -> Self {
        Abort::Failed(e.to_string())
    }
}

struct Meter {
    start: Instant,
    last: Instant,
    last_bytes: u64,
}

impl Meter {
    fn new() -> Self {
        let now = Instant::now();
        Meter {
            start: now,
            last: now,
            last_bytes: 0,
        }
    }

    fn elapsed(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    fn tick(&mut self, done: u64, total: u64, label: &str, tx: &Sender<Event>) {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f64();
        if dt < 0.1 {
            return;
        }
        let instant = (done.saturating_sub(self.last_bytes)) as f64 / dt;
        self.last = now;
        self.last_bytes = done;
        let _ = tx.send(Event::Progress {
            label: label.to_string(),
            done,
            total,
            instant_bps: instant,
            elapsed: self.start.elapsed().as_secs_f64(),
        });
    }

    fn finish(&self, done: u64, total: u64, label: &str, tx: &Sender<Event>) {
        let secs = self.elapsed();
        let instant = if secs > 0.0 { done as f64 / secs } else { 0.0 };
        let _ = tx.send(Event::Progress {
            label: label.to_string(),
            done,
            total,
            instant_bps: instant,
            elapsed: secs,
        });
    }
}

fn run(cfg: &Config, tx: &Sender<Event>, cancel: &AtomicBool) -> Outcome {
    let mut outcome = Outcome::default();
    match run_inner(cfg, tx, cancel, &mut outcome) {
        Ok(()) => {}
        Err(Abort::Cancelled) => {
            outcome.cancelled = true;
            let _ = tx.send(Event::Log("cancelled".to_string()));
        }
        Err(Abort::Failed(e)) => outcome.error = Some(e),
    }
    outcome
}

fn run_inner(
    cfg: &Config,
    tx: &Sender<Event>,
    cancel: &AtomicBool,
    outcome: &mut Outcome,
) -> Result<(), Abort> {
    let log = |msg: String| {
        let _ = tx.send(Event::Log(msg));
    };

    // Resolve the device folder, falling back to the storage root if it cannot be created.
    let mut folder = cfg.storage.join(&cfg.folder);
    if let Err(e) = fs::create_dir_all(&folder) {
        log(format!(
            "cannot create {} ({e}), using storage root instead",
            folder.display()
        ));
        folder = cfg.storage.clone();
    }
    let file_name = format!("mtp-speedtest-{}.bin", fmt::size_short(cfg.size));
    let device_file = folder.join(&file_name);

    let existing = fs::metadata(&device_file).ok().map(|m| m.len());
    let prefill = cfg.dir == Dir::Download && existing != Some(cfg.size);

    let steps = match cfg.dir {
        Dir::Upload => 1,
        Dir::Both => 2,
        Dir::Download => {
            if prefill {
                2
            } else {
                1
            }
        }
    };

    let result = (|| -> Result<(), Abort> {
        let mut step = 0usize;

        if prefill {
            step += 1;
            log("uploading a test file first (untimed setup for the download test)".to_string());
            phase_upload(
                &device_file,
                cfg.size,
                step,
                steps,
                "preparing file on device",
                tx,
                cancel,
            )?;
        }

        if matches!(cfg.dir, Dir::Upload | Dir::Both) {
            step += 1;
            let report = phase_upload(
                &device_file,
                cfg.size,
                step,
                steps,
                "upload host -> device",
                tx,
                cancel,
            )?;
            let _ = tx.send(Event::PhaseDone(report.clone()));
            outcome.reports.push(report);
        }

        if matches!(cfg.dir, Dir::Download | Dir::Both) {
            step += 1;
            let report = phase_download(
                &device_file,
                cfg.size,
                step,
                steps,
                "download device -> host",
                tx,
                cancel,
            )?;
            let _ = tx.send(Event::PhaseDone(report.clone()));
            outcome.reports.push(report);
        }
        Ok(())
    })();

    let cancelled = matches!(result, Err(Abort::Cancelled));
    if result.is_ok() || cancelled {
        if cfg.keep && result.is_ok() {
            log(format!("kept {}", device_file.display()));
        } else {
            match fs::remove_file(&device_file) {
                Ok(()) => log(format!("removed {}", device_file.display())),
                Err(e) => log(format!("cannot remove {}: {e}", device_file.display())),
            }
            // Only removes the folder when it is empty.
            let _ = fs::remove_dir(&folder);
        }
    }

    result
}

/// Endless pseudo-random payload, so uploads are not compressed or cached anywhere.
struct Pattern {
    remaining: u64,
    state: u64,
}

impl Pattern {
    fn new(size: u64) -> Self {
        Pattern {
            remaining: size,
            state: 0x9E37_79B9_7F4A_7C15 ^ u64::from(std::process::id()),
        }
    }
}

impl Read for Pattern {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = out.len().min(self.remaining as usize);
        if n == 0 {
            return Ok(0);
        }
        let (words, tail) = out[..n].as_chunks_mut::<8>();
        for word in words {
            self.state ^= self.state << 13;
            self.state ^= self.state >> 7;
            self.state ^= self.state << 17;
            word.copy_from_slice(&self.state.to_le_bytes());
        }
        if !tail.is_empty() {
            self.state ^= self.state << 13;
            self.state ^= self.state >> 7;
            self.state ^= self.state << 17;
            let bytes = self.state.to_le_bytes();
            tail.copy_from_slice(&bytes[..tail.len()]);
        }
        self.remaining -= n as u64;
        Ok(n)
    }
}

#[allow(clippy::too_many_arguments)]
fn phase_upload(
    dest: &Path,
    total: u64,
    index: usize,
    steps: usize,
    label: &str,
    tx: &Sender<Event>,
    cancel: &AtomicBool,
) -> Result<Report, Abort> {
    let _ = tx.send(Event::Phase {
        index,
        total: steps,
        label: label.to_string(),
    });
    let _ = tx.send(Event::Progress {
        label: label.to_string(),
        done: 0,
        total,
        instant_bps: 0.0,
        elapsed: 0.0,
    });

    // Remove first: some MTP stacks misbehave when truncating an existing object.
    let _ = fs::remove_file(dest);
    let mut output = File::create(dest)
        .map_err(|e| Abort::Failed(format!("cannot create {}: {e}", dest.display())))?;

    let mut source = Pattern::new(total);
    let mut buf = vec![0u8; CHUNK];
    let mut meter = Meter::new();
    let mut done = 0u64;

    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(output);
            let _ = fs::remove_file(dest);
            return Err(Abort::Cancelled);
        }
        let n = match source.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => {
                drop(output);
                let _ = fs::remove_file(dest);
                return Err(Abort::Failed(format!("generating test data: {e}")));
            }
        };
        if n == 0 {
            break;
        }
        output
            .write_all(&buf[..n])
            .map_err(|e| Abort::Failed(format!("writing {}: {e}", dest.display())))?;
        done += n as u64;
        meter.tick(done, total, label, tx);
    }

    let _ = output.flush();
    let _ = output.sync_all();
    drop(output);
    let secs = meter.elapsed();
    meter.finish(done, total, label, tx);

    match fs::metadata(dest) {
        Ok(meta) if meta.len() != done => {
            let _ = tx.send(Event::Log(format!(
                "note: device reports {} for {} (sent {})",
                fmt::bytes(meta.len()),
                dest.display(),
                fmt::bytes(done)
            )));
        }
        Err(e) => {
            let _ = tx.send(Event::Log(format!(
                "note: cannot stat {}: {e}",
                dest.display()
            )));
        }
        _ => {}
    }

    Ok(Report {
        dir: Dir::Upload,
        bytes: done,
        secs,
    })
}

#[allow(clippy::too_many_arguments)]
fn phase_download(
    source: &Path,
    total: u64,
    index: usize,
    steps: usize,
    label: &str,
    tx: &Sender<Event>,
    cancel: &AtomicBool,
) -> Result<Report, Abort> {
    let _ = tx.send(Event::Phase {
        index,
        total: steps,
        label: label.to_string(),
    });
    let _ = tx.send(Event::Progress {
        label: label.to_string(),
        done: 0,
        total,
        instant_bps: 0.0,
        elapsed: 0.0,
    });

    let mut input = File::open(source)
        .map_err(|e| Abort::Failed(format!("cannot open {}: {e}", source.display())))?;
    // Sink discards bytes without touching the host disk.
    let mut sink = io::sink();

    let mut buf = vec![0u8; CHUNK];
    let mut meter = Meter::new();
    let mut done = 0u64;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Abort::Cancelled);
        }
        let n = match input.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(Abort::Failed(format!("reading {}: {e}", source.display())));
            }
        };
        if n == 0 {
            break;
        }
        sink.write_all(&buf[..n])?;
        done += n as u64;
        meter.tick(done, total, label, tx);
    }

    let secs = meter.elapsed();
    meter.finish(done, total, label, tx);

    if total > 0 && done < total {
        let _ = tx.send(Event::Log(format!(
            "note: device returned only {} of {}",
            fmt::bytes(done),
            fmt::bytes(total)
        )));
    }

    Ok(Report {
        dir: Dir::Download,
        bytes: done,
        secs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pattern_matches_size_and_is_not_constant() {
        let mut p = Pattern::new(4096);
        let mut buf = vec![0u8; 1000];
        let mut total = 0;
        let mut first = Vec::new();
        loop {
            let n = p.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            if total == 0 {
                first.extend_from_slice(&buf[..n]);
            }
            total += n;
        }
        assert_eq!(total, 4096);
        assert!(first.windows(8).any(|w| w != &first[..8]));
    }

    #[test]
    fn direction_parsing() {
        assert_eq!(Dir::parse("up"), Some(Dir::Upload));
        assert_eq!(Dir::parse("DOWNLOAD"), Some(Dir::Download));
        assert_eq!(Dir::parse("both"), Some(Dir::Both));
        assert_eq!(Dir::parse("sideways"), None);
    }
}
