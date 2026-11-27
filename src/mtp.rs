//! MTP device discovery through the GVfs MTP backend.
//!
//! A device exposed by gvfs lives under `$XDG_RUNTIME_DIR/gvfs/mtp:host=<...>` and each
//! storage (internal storage, SD card) shows up as a sub-directory. All I/O is plain file
//! I/O on those FUSE mount points: gvfsd-mtp talks libmtp under the hood.

#[cfg(unix)]
use std::ffi::CString;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// One mountable storage on a connected MTP device.
#[derive(Clone, Debug, Default)]
pub struct Device {
    /// `/run/user/1000/gvfs/mtp:host=...`
    pub mount: PathBuf,
    /// Mount root or one of its storage sub-directories.
    pub storage: PathBuf,
    pub storage_name: String,
    /// Best-effort human label derived from the gvfs mount name.
    pub label: String,
    pub free: Option<u64>,
    pub total: Option<u64>,
}

impl Device {
    pub fn summary(&self) -> String {
        format!("{} - {}", self.label, self.storage_name)
    }

    pub fn space_text(&self) -> String {
        match (self.free, self.total) {
            (Some(f), Some(t)) if t > 0 => {
                format!("{} free of {}", crate::fmt::bytes(f), crate::fmt::bytes(t))
            }
            _ => "space unknown".to_string(),
        }
    }
}

/// This tool drives the GVfs MTP backend, which only exists on Linux.
pub const SUPPORTED: bool = cfg!(target_os = "linux");

const UNSUPPORTED: &str = "MTP transfers go through the Linux GVfs/libmtp stack; this build cannot reach a phone over MTP";

#[cfg(unix)]
fn uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

#[cfg(not(unix))]
fn uid() -> u32 {
    0
}

pub fn gvfs_root() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir).join("gvfs");
    }
    PathBuf::from(format!("/run/user/{}/gvfs", uid()))
}

fn is_mtp_mount(dir: &Path) -> bool {
    dir.file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.starts_with("mtp:"))
        .unwrap_or(false)
}

fn label_from_mount(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("MTP device");
    name.strip_prefix("mtp:host=")
        .unwrap_or(name)
        .replace('_', " ")
}

#[cfg(unix)]
fn statvfs_space(path: &Path) -> Option<(u64, u64)> {
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs only writes into the provided struct and reads a valid C string.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let frsize = if st.f_frsize > 0 {
        st.f_frsize as u64
    } else {
        st.f_bsize as u64
    };
    if frsize == 0 {
        return None;
    }
    let free = (st.f_bavail as u64).saturating_mul(frsize);
    let total = (st.f_blocks as u64).saturating_mul(frsize);
    Some((free, total))
}

#[cfg(not(unix))]
fn statvfs_space(_path: &Path) -> Option<(u64, u64)> {
    None
}

/// Build a `Device` for a gvfs mtp mount directory, picking its primary storage.
fn device_from_mount(mount: &Path) -> Option<Device> {
    let mut storages: Vec<PathBuf> = std::fs::read_dir(mount)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    storages.sort();

    let storage = storages
        .iter()
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| {
                    let n = n.to_ascii_lowercase();
                    n.contains("internal") || n.contains("shared storage")
                })
                .unwrap_or(false)
        })
        .or_else(|| storages.first())
        .cloned()
        .unwrap_or_else(|| mount.to_path_buf());

    let storage_name = storage
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("storage")
        .to_string();
    let (free, total) = match statvfs_space(&storage) {
        Some((f, t)) => (Some(f), Some(t)),
        None => (None, None),
    };

    Some(Device {
        mount: mount.to_path_buf(),
        storage,
        storage_name,
        label: label_from_mount(mount),
        free,
        total,
    })
}

/// All MTP storages currently mounted by gvfs.
pub fn scan_mounted() -> Vec<Device> {
    let root = gvfs_root();
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(&root) else {
        return out;
    };
    let mut mounts: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir() && is_mtp_mount(p))
        .collect();
    mounts.sort();
    for mount in mounts {
        if let Some(dev) = device_from_mount(&mount) {
            out.push(dev);
        }
    }
    out
}

/// Run `gio mount -li` and pull out `activation_root=mtp://...` URIs.
fn discover_uris() -> Vec<String> {
    let Ok(out) = Command::new("gio")
        .args(["mount", "-li"])
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut uris = Vec::new();
    for line in text.lines() {
        if let Some(idx) = line.find("activation_root=mtp://") {
            let uri = line[idx + "activation_root=".len()..].trim().to_string();
            if !uri.is_empty() && !uris.contains(&uri) {
                uris.push(uri);
            }
        }
    }
    uris
}

/// Spawn `gio mount <uri>` and wait at most `secs` for it.
fn gio_mount(uri: &str, secs: u64) -> (bool, String) {
    let child = Command::new("gio")
        .args(["mount", uri])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return (false, format!("cannot run gio: {e}")),
    };
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut err = String::new();
                if let Some(mut s) = child.stderr.take() {
                    use std::io::Read;
                    let _ = s.read_to_string(&mut err);
                }
                let err = err.trim().to_string();
                return (status.success(), err);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return (false, "timed out mounting device".to_string());
                }
                std::thread::sleep(Duration::from_millis(120));
            }
            Err(e) => return (false, format!("gio mount failed: {e}")),
        }
    }
}

/// Try to mount every MTP device gvfs knows about. Returns log lines for the UI.
pub fn automount() -> Vec<String> {
    if !SUPPORTED {
        return vec![UNSUPPORTED.to_string()];
    }
    let mut log = Vec::new();
    let uris = discover_uris();
    if uris.is_empty() {
        log.push(
            "no MTP device reported by gvfs - unlock the phone, choose \"File transfer / MTP\" in its USB notification, check the cable, then press r"
                .to_string(),
        );
        return log;
    }
    for uri in uris {
        log.push(format!("mounting {uri} ..."));
        let (ok, err) = gio_mount(&uri, 15);
        if ok {
            log.push(format!("mounted {uri}"));
        } else if err.is_empty() {
            log.push(format!("gio mount {uri} failed"));
        } else {
            log.push(format!("gio mount {uri}: {err}"));
        }
    }
    log
}

/// Mounted devices, or attempt to mount one if nothing is visible yet.
pub fn scan_explicit(path: &Path) -> Result<Device, String> {
    if !SUPPORTED {
        return Err(UNSUPPORTED.to_string());
    }
    if !path.exists() {
        return Err(format!("not a directory: {}", path.display()));
    }
    device_from_mount(path).ok_or_else(|| format!("cannot inspect {}", path.display()))
}

/// Resolve the device list, mounting on demand when `try_mount` is set.
pub fn discover(try_mount: bool) -> (Vec<Device>, Vec<String>) {
    if !SUPPORTED {
        return (Vec::new(), vec![UNSUPPORTED.to_string()]);
    }
    let mut log = Vec::new();
    let mut devices = scan_mounted();
    if devices.is_empty() && try_mount {
        log.extend(automount());
        devices = scan_mounted();
    }
    (devices, log)
}
