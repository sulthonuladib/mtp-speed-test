//! The benchmark itself: orchestrates one run and does the byte pumping.
//!
//! Two backends exist:
//! * [`Backend::Mtp`] — plain file I/O on the GVfs MTP FUSE mount.
//! * [`Backend::Adb`] — streams through `adb shell cat > …` / `adb exec-out cat …`.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;
use std::time::Instant;

use crate::adb;
use crate::fmt;

pub const CHUNK: usize = 1 << 20;

/// How the bytes travel to the phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Mtp,
    Adb,
}

impl Backend {
    pub fn label(self) -> &'static str {
        match self {
            Backend::Mtp => "mtp",
            Backend::Adb => "adb",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Backend::Mtp => "MTP",
            Backend::Adb => "ADB",
        }
    }

    pub fn parse(s: &str) -> Option<Backend> {
        match s.trim().to_ascii_lowercase().as_str() {
            "mtp" | "gvfs" => Some(Backend::Mtp),
            "adb" | "usb" => Some(Backend::Adb),
            _ => None,
        }
    }
}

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

/// Where a run reads/writes.
#[derive(Clone, Debug)]
pub enum Target {
    /// A storage directory inside a GVfs MTP mount.
    Mtp { storage: PathBuf },
    /// An adb device plus the directory tree to test in (usually `/sdcard`).
    Adb { serial: String, base: String },
}

/// One measured transfer phase.
#[derive(Clone, Debug)]
pub struct Report {
    pub backend: Backend,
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
            "{} via {}  {} in {}  {}",
            self.dir.label(),
            self.backend.label(),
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
    pub target: Target,
    /// Folder for the test file, relative to the backend root.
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
        .name("transfer".to_string())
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

fn failed(msg: impl Into<String>) -> Abort {
    Abort::Failed(msg.into())
}

fn emit_phase(tx: &Sender<Event>, index: usize, steps: usize, label: &str, total: u64) {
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

    fn finish(&self, done: u64, total: u64, label: &str, secs: f64, tx: &Sender<Event>) {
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
    let mut job = Job::new(cfg, tx, cancel);
    job.prepare()?;

    let existing = job.existing_size();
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

    let mut step = 0usize;
    let result = (|| -> Result<(), Abort> {
        if prefill {
            step += 1;
            job.log("uploading a test file first (untimed setup for the download test)");
            job.upload(cfg.size, step, steps, "preparing file on device")?;
        }

        if matches!(cfg.dir, Dir::Upload | Dir::Both) {
            step += 1;
            let report = job.upload(cfg.size, step, steps, "upload host -> device")?;
            let _ = tx.send(Event::PhaseDone(report.clone()));
            outcome.reports.push(report);
        }

        if matches!(cfg.dir, Dir::Download | Dir::Both) {
            step += 1;
            let report = job.download(cfg.size, step, steps, "download device -> host")?;
            let _ = tx.send(Event::PhaseDone(report.clone()));
            outcome.reports.push(report);
        }
        Ok(())
    })();

    if result.is_ok() || matches!(result, Err(Abort::Cancelled)) {
        job.cleanup();
    }
    result
}

/// One run: resolves the backend-specific paths and dispatches the byte pumping.
struct Job<'a> {
    cfg: &'a Config,
    tx: &'a Sender<Event>,
    cancel: &'a AtomicBool,
    file_name: String,
    mtp_dir: Option<PathBuf>,
    adb_dir: Option<String>,
}

impl<'a> Job<'a> {
    fn new(cfg: &'a Config, tx: &'a Sender<Event>, cancel: &'a AtomicBool) -> Self {
        let file_name = format!("mtp-speedtest-{}.bin", fmt::size_short(cfg.size));
        let (mtp_dir, adb_dir) = match &cfg.target {
            Target::Mtp { storage } => (Some(storage.join(&cfg.folder)), None),
            Target::Adb { base, .. } => (None, Some(adb::join_remote(base, &cfg.folder))),
        };
        Job {
            cfg,
            tx,
            cancel,
            file_name,
            mtp_dir,
            adb_dir,
        }
    }

    fn log(&self, msg: impl Into<String>) {
        let _ = self.tx.send(Event::Log(msg.into()));
    }

    fn local_file(&self) -> Option<PathBuf> {
        self.mtp_dir.as_ref().map(|d| d.join(&self.file_name))
    }

    fn remote_file(&self) -> Option<String> {
        self.adb_dir
            .as_ref()
            .map(|d| format!("{d}/{}", self.file_name))
    }

    fn prepare(&mut self) -> Result<(), Abort> {
        match &self.cfg.target {
            Target::Mtp { storage } => {
                let dir = self.mtp_dir.clone().unwrap_or_else(|| storage.clone());
                if let Err(e) = fs::create_dir_all(&dir) {
                    self.log(format!(
                        "cannot create {} ({e}), using storage root instead",
                        dir.display()
                    ));
                    self.mtp_dir = Some(storage.clone());
                }
                if let Some(dir) = &self.mtp_dir {
                    self.log(format!("using {}", dir.display()));
                }
            }
            Target::Adb { serial, base } => {
                let dir = self.adb_dir.clone().unwrap_or_else(|| base.clone());
                adb::mkdir_p(serial, &dir)
                    .map_err(|e| failed(format!("cannot create {dir} on device: {e}")))?;
                self.log(format!("using {serial}:{dir}"));
            }
        }
        Ok(())
    }

    fn existing_size(&self) -> Option<u64> {
        match &self.cfg.target {
            Target::Mtp { .. } => fs::metadata(self.local_file()?).ok().map(|m| m.len()),
            Target::Adb { serial, .. } => adb::remote_size(serial, &self.remote_file()?),
        }
    }

    fn upload(
        &mut self,
        total: u64,
        index: usize,
        steps: usize,
        label: &str,
    ) -> Result<Report, Abort> {
        let report = match &self.cfg.target {
            Target::Mtp { .. } => {
                let dest = self
                    .local_file()
                    .ok_or_else(|| failed("no device folder"))?;
                local_upload(&dest, total, index, steps, label, self.tx, self.cancel)?
            }
            Target::Adb { serial, .. } => {
                let dest = self
                    .remote_file()
                    .ok_or_else(|| failed("no device folder"))?;
                adb_upload(
                    serial,
                    &dest,
                    total,
                    index,
                    steps,
                    label,
                    self.tx,
                    self.cancel,
                )?
            }
        };
        Ok(report)
    }

    fn download(
        &mut self,
        total: u64,
        index: usize,
        steps: usize,
        label: &str,
    ) -> Result<Report, Abort> {
        let report = match &self.cfg.target {
            Target::Mtp { .. } => {
                let src = self
                    .local_file()
                    .ok_or_else(|| failed("no device folder"))?;
                local_download(&src, total, index, steps, label, self.tx, self.cancel)?
            }
            Target::Adb { serial, .. } => {
                let src = self
                    .remote_file()
                    .ok_or_else(|| failed("no device folder"))?;
                adb_download(
                    serial,
                    &src,
                    total,
                    index,
                    steps,
                    label,
                    self.tx,
                    self.cancel,
                )?
            }
        };
        Ok(report)
    }

    fn cleanup(&mut self) {
        let keep = self.cfg.keep;
        match &self.cfg.target {
            Target::Mtp { .. } => {
                let Some(file) = self.local_file() else {
                    return;
                };
                if keep {
                    self.log(format!("kept {}", file.display()));
                    return;
                }
                match fs::remove_file(&file) {
                    Ok(()) => self.log(format!("removed {}", file.display())),
                    Err(e) => self.log(format!("cannot remove {}: {e}", file.display())),
                }
                if let Some(dir) = &self.mtp_dir {
                    let _ = fs::remove_dir(dir);
                }
            }
            Target::Adb { serial, .. } => {
                let Some(file) = self.remote_file() else {
                    return;
                };
                if keep {
                    self.log(format!("kept {serial}:{file}"));
                    return;
                }
                adb::remove(serial, &file);
                if let Some(dir) = &self.adb_dir {
                    adb::remove_dir(serial, dir);
                }
                self.log(format!("removed {serial}:{file}"));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// MTP backend: plain file I/O on the gvfs FUSE mount.
// ---------------------------------------------------------------------------

fn local_upload(
    dest: &Path,
    total: u64,
    index: usize,
    steps: usize,
    label: &str,
    tx: &Sender<Event>,
    cancel: &AtomicBool,
) -> Result<Report, Abort> {
    emit_phase(tx, index, steps, label, total);

    // Remove first: some MTP stacks misbehave when truncating an existing object.
    let _ = fs::remove_file(dest);
    let mut output =
        File::create(dest).map_err(|e| failed(format!("cannot create {}: {e}", dest.display())))?;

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
                return Err(failed(format!("generating test data: {e}")));
            }
        };
        if n == 0 {
            break;
        }
        output
            .write_all(&buf[..n])
            .map_err(|e| failed(format!("writing {}: {e}", dest.display())))?;
        done += n as u64;
        meter.tick(done, total, label, tx);
    }

    let _ = output.flush();
    let _ = output.sync_all();
    drop(output);
    let secs = meter.elapsed();
    meter.finish(done, total, label, secs, tx);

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
        backend: Backend::Mtp,
        dir: Dir::Upload,
        bytes: done,
        secs,
    })
}

fn local_download(
    source: &Path,
    total: u64,
    index: usize,
    steps: usize,
    label: &str,
    tx: &Sender<Event>,
    cancel: &AtomicBool,
) -> Result<Report, Abort> {
    emit_phase(tx, index, steps, label, total);

    let mut input =
        File::open(source).map_err(|e| failed(format!("cannot open {}: {e}", source.display())))?;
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
            Err(e) => return Err(failed(format!("reading {}: {e}", source.display()))),
        };
        if n == 0 {
            break;
        }
        sink.write_all(&buf[..n])?;
        done += n as u64;
        meter.tick(done, total, label, tx);
    }

    let secs = meter.elapsed();
    meter.finish(done, total, label, secs, tx);

    if total > 0 && done < total {
        let _ = tx.send(Event::Log(format!(
            "note: device returned only {} of {}",
            fmt::bytes(done),
            fmt::bytes(total)
        )));
    }

    Ok(Report {
        backend: Backend::Mtp,
        dir: Dir::Download,
        bytes: done,
        secs,
    })
}

// ---------------------------------------------------------------------------
// ADB backend: stream through the adb transport.
// ---------------------------------------------------------------------------

type Drain = Option<JoinHandle<String>>;

fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> Drain {
    pipe.map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).trim().to_string()
        })
    })
}

fn join_drain(handle: Drain) -> String {
    handle.and_then(|h| h.join().ok()).unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
fn adb_upload(
    serial: &str,
    remote: &str,
    total: u64,
    index: usize,
    steps: usize,
    label: &str,
    tx: &Sender<Event>,
    cancel: &AtomicBool,
) -> Result<Report, Abort> {
    emit_phase(tx, index, steps, label, total);

    // `cat > file` truncates, so no cleanup of an older file is needed first.
    let mut child = adb::command(serial)
        .arg("shell")
        .arg(format!("cat > {}", adb::quote(remote)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| failed(format!("cannot run adb: {e}")))?;

    let stdout_drain = drain(child.stdout.take());
    let stderr_drain = drain(child.stderr.take());
    let mut stdin: std::process::ChildStdin = child
        .stdin
        .take()
        .ok_or_else(|| failed("adb did not provide stdin"))?;

    let mut source = Pattern::new(total);
    let mut buf = vec![0u8; CHUNK];
    let mut meter = Meter::new();
    let mut done = 0u64;
    let mut write_error: Option<String> = None;

    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(stdin);
            let _ = child.kill();
            let _ = child.wait();
            let _ = join_drain(stdout_drain);
            let _ = join_drain(stderr_drain);
            adb::remove(serial, remote);
            return Err(Abort::Cancelled);
        }
        let n = match source.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                write_error = Some(format!("generating test data: {e}"));
                break;
            }
        };
        if let Err(e) = stdin.write_all(&buf[..n]) {
            write_error = Some(format!("writing to adb: {e}"));
            break;
        }
        done += n as u64;
        meter.tick(done, total, label, tx);
    }

    // Closing stdin makes the remote `cat` exit, which flushes the file.
    drop(stdin);
    let status = child.wait();
    let secs = meter.elapsed();
    meter.finish(done, total, label, secs, tx);
    let err_out = join_drain(stderr_drain);
    let _ = join_drain(stdout_drain);

    if let Some(e) = write_error {
        return Err(failed(e));
    }
    match status {
        Ok(status) if status.success() => {}
        Ok(status) => {
            return Err(failed(if err_out.is_empty() {
                format!("adb shell cat exited with {status}")
            } else {
                err_out
            }));
        }
        Err(e) => return Err(failed(format!("waiting for adb: {e}"))),
    }

    if let Some(remote_size) = adb::remote_size(serial, remote)
        && remote_size != done
    {
        let _ = tx.send(Event::Log(format!(
            "note: device reports {} for {remote} (sent {})",
            fmt::bytes(remote_size),
            fmt::bytes(done)
        )));
    }

    Ok(Report {
        backend: Backend::Adb,
        dir: Dir::Upload,
        bytes: done,
        secs,
    })
}

#[allow(clippy::too_many_arguments)]
fn adb_download(
    serial: &str,
    remote: &str,
    total: u64,
    index: usize,
    steps: usize,
    label: &str,
    tx: &Sender<Event>,
    cancel: &AtomicBool,
) -> Result<Report, Abort> {
    emit_phase(tx, index, steps, label, total);

    let mut child = adb::command(serial)
        .arg("exec-out")
        .arg(format!("cat {}", adb::quote(remote)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| failed(format!("cannot run adb: {e}")))?;

    let stderr_drain = drain(child.stderr.take());
    let mut stdout: ChildStdout = child
        .stdout
        .take()
        .ok_or_else(|| failed("adb did not provide stdout"))?;

    let mut sink = io::sink();
    let mut buf = vec![0u8; CHUNK];
    let mut meter = Meter::new();
    let mut done = 0u64;
    let mut read_error: Option<String> = None;

    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = join_drain(stderr_drain);
            return Err(Abort::Cancelled);
        }
        match stdout.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                sink.write_all(&buf[..n])?;
                done += n as u64;
                meter.tick(done, total, label, tx);
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => {
                read_error = Some(format!("reading from adb: {e}"));
                break;
            }
        }
    }

    let status = child.wait();
    let secs = meter.elapsed();
    meter.finish(done, total, label, secs, tx);
    let err_out = join_drain(stderr_drain);

    if let Some(e) = read_error {
        return Err(failed(e));
    }
    match status {
        Ok(status) if status.success() => {}
        Ok(status) => {
            return Err(failed(if err_out.is_empty() {
                format!("adb exec-out cat exited with {status}")
            } else {
                err_out
            }));
        }
        Err(e) => return Err(failed(format!("waiting for adb: {e}"))),
    }

    if total > 0 && done < total {
        let _ = tx.send(Event::Log(format!(
            "note: device returned only {} of {}",
            fmt::bytes(done),
            fmt::bytes(total)
        )));
    }

    Ok(Report {
        backend: Backend::Adb,
        dir: Dir::Download,
        bytes: done,
        secs,
    })
}

// ---------------------------------------------------------------------------
// Payload generator.
// ---------------------------------------------------------------------------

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
    fn direction_and_backend_parsing() {
        assert_eq!(Dir::parse("up"), Some(Dir::Upload));
        assert_eq!(Dir::parse("DOWNLOAD"), Some(Dir::Download));
        assert_eq!(Dir::parse("both"), Some(Dir::Both));
        assert_eq!(Dir::parse("sideways"), None);

        assert_eq!(Backend::parse("adb"), Some(Backend::Adb));
        assert_eq!(Backend::parse("MTP"), Some(Backend::Mtp));
        assert_eq!(Backend::parse("carrier-pigeon"), None);
    }
}
