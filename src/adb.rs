//! Thin wrapper around the `adb` CLI: device discovery, shell helpers and quoting.
//!
//! The benchmark itself streams data through `adb shell` / `adb exec-out`, so this module
//! only provides the small read-only commands (list devices, stat, df, mkdir, rm).

use std::process::Command;

/// Where test files land when the user does not pass `--adb-path`.
pub const DEFAULT_BASE: &str = "/sdcard";

/// One entry from `adb devices -l`.
#[derive(Clone, Debug, Default)]
pub struct Device {
    pub serial: String,
    /// `device`, `unauthorized`, `offline`, ...
    pub state: String,
    /// `model:` field from adb, underscores replaced by spaces.
    pub model: String,
    /// Android release, filled in by [`refresh_details`].
    pub android: String,
    pub free: Option<u64>,
    pub total: Option<u64>,
}

impl Device {
    pub fn usable(&self) -> bool {
        self.state == "device"
    }

    pub fn summary(&self) -> String {
        if self.android.is_empty() {
            format!("{} (adb)", self.model)
        } else {
            format!("{} (adb, Android {})", self.model, self.android)
        }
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

/// Parse `adb devices -l` output.
pub fn parse_devices(text: &str) -> Vec<Device> {
    let mut devices = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty()
            || line.starts_with("List of devices")
            || line.starts_with('*')
            || line.starts_with("adb server")
        {
            continue;
        }
        let mut fields = line.split_whitespace();
        let (Some(serial), Some(state)) = (fields.next(), fields.next()) else {
            continue;
        };
        let mut model = String::new();
        for field in fields {
            if let Some(value) = field.strip_prefix("model:") {
                model = value.replace('_', " ");
            }
        }
        if model.is_empty() {
            model = serial.to_string();
        }
        devices.push(Device {
            serial: serial.to_string(),
            state: state.to_string(),
            model,
            ..Device::default()
        });
    }
    devices
}

/// All devices adb currently knows about.
pub fn list() -> Result<Vec<Device>, String> {
    let output = Command::new("adb")
        .args(["devices", "-l"])
        .output()
        .map_err(|e| format!("cannot run adb: {e}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("adb devices failed: {}", err.trim()));
    }
    Ok(parse_devices(&String::from_utf8_lossy(&output.stdout)))
}

/// Quote a string for the device's `sh`.
pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// Build `adb -s <serial> ...` for streaming calls.
pub fn command(serial: &str) -> Command {
    let mut cmd = Command::new("adb");
    cmd.args(["-s", serial]);
    cmd
}

/// Run a command in the device shell and return stdout, or the device's stderr on failure.
pub fn shell(serial: &str, script: &str) -> Result<String, String> {
    let output = command(serial)
        .arg("shell")
        .arg(script)
        .output()
        .map_err(|e| format!("cannot run adb shell: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        let err = String::from_utf8_lossy(&output.stderr);
        let out = String::from_utf8_lossy(&output.stdout);
        let detail = if err.trim().is_empty() { out } else { err };
        Err(format!("adb shell `{script}` failed: {}", detail.trim()))
    }
}

/// What `refresh_details` learns about a device.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Details {
    pub android: String,
    /// Marketing name when the phone exposes one, otherwise `ro.product.model`.
    pub model: String,
    pub free: Option<u64>,
    pub total: Option<u64>,
}

/// Fill in Android version, a friendly model name and free space for a usable device.
pub fn refresh_details(device: &mut Device, base: &str) {
    if !device.usable() {
        return;
    }
    let script = format!(
        "getprop ro.build.version.release; getprop ro.product.marketname; \
         getprop ro.product.model; df -k {}",
        quote(base)
    );
    let Ok(out) = shell(&device.serial, &script) else {
        return;
    };
    let details = parse_details(&out);
    if !details.android.is_empty() {
        device.android = details.android;
    }
    if !details.model.is_empty() {
        device.model = details.model;
    }
    device.free = details.free;
    device.total = details.total;
}

/// Parse the output of the `refresh_details` shell snippet.
pub fn parse_details(out: &str) -> Details {
    let mut details = Details::default();
    let mut lines = out.lines();
    details.android = lines.next().unwrap_or_default().trim().to_string();
    let market = lines.next().unwrap_or_default().trim();
    let model = lines.next().unwrap_or_default().trim();
    let friendly = if market.is_empty() { model } else { market };
    details.model = friendly.replace('_', " ");

    for line in lines {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        let (Ok(total_kb), Ok(free_kb)) = (fields[1].parse::<u64>(), fields[3].parse::<u64>())
        else {
            continue;
        };
        details.total = Some(total_kb.saturating_mul(1024));
        details.free = Some(free_kb.saturating_mul(1024));
        break;
    }
    details
}

/// Size of a file on the device, if it exists.
pub fn remote_size(serial: &str, path: &str) -> Option<u64> {
    let script = format!("stat -c %s {} 2>/dev/null", quote(path));
    let out = shell(serial, &script).ok()?;
    out.lines().next()?.trim().parse().ok()
}

/// `mkdir -p` on the device.
pub fn mkdir_p(serial: &str, dir: &str) -> Result<(), String> {
    shell(serial, &format!("mkdir -p {}", quote(dir))).map(|_| ())
}

/// Best-effort `rm -f`.
pub fn remove(serial: &str, path: &str) {
    let _ = shell(serial, &format!("rm -f {}", quote(path)));
}

/// Best-effort `rmdir` (fails harmlessly when the directory is not empty).
pub fn remove_dir(serial: &str, dir: &str) {
    let _ = shell(serial, &format!("rmdir {} 2>/dev/null || true", quote(dir)));
}

/// Force `base` into an absolute device path without a trailing slash.
pub fn normalize_base(base: &str) -> String {
    let trimmed = base.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        DEFAULT_BASE.to_string()
    } else {
        format!("/{}", trimmed.trim_start_matches('/'))
    }
}

/// `base` joined with `child`, without duplicate slashes.
pub fn join_remote(base: &str, child: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        child.trim_start_matches('/')
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_devices_output() {
        let text = "\
List of devices attached
a17469c8               device usb:1-1 product:vermeer_global model:POCO_F7_Ultra device:vermeer transport_id:1
emulator-5554          offline
192.168.1.5:5555       unauthorized usb:1-2
";
        let devices = parse_devices(text);
        assert_eq!(devices.len(), 3);
        assert_eq!(devices[0].serial, "a17469c8");
        assert_eq!(devices[0].state, "device");
        assert_eq!(devices[0].model, "POCO F7 Ultra");
        assert!(devices[0].usable());
        assert!(!devices[1].usable());
        assert_eq!(devices[2].state, "unauthorized");
    }

    #[test]
    fn normalizes_base_paths() {
        assert_eq!(normalize_base("/sdcard/"), "/sdcard");
        assert_eq!(normalize_base("sdcard"), "/sdcard");
        assert_eq!(normalize_base("/sdcard/Download/"), "/sdcard/Download");
        assert_eq!(normalize_base(""), "/sdcard");
    }

    #[test]
    fn parses_details_output() {
        let text = "\
16
POCO F7 Ultra
24122RKC7G
Filesystem     1K-blocks      Used Available Use% Mounted on
/dev/fuse      502005760 261602880 240402880  53% /storage/emulated
";
        let details = parse_details(text);
        assert_eq!(details.android, "16");
        assert_eq!(details.model, "POCO F7 Ultra");
        assert_eq!(details.total, Some(502_005_760 * 1024));
        assert_eq!(details.free, Some(240_402_880 * 1024));

        // No market name: fall back to ro.product.model, underscores expanded.
        let text = "14

Pixel_7a
";
        let details = parse_details(text);
        assert_eq!(details.android, "14");
        assert_eq!(details.model, "Pixel 7a");
        assert_eq!(details.free, None);
    }

    #[test]
    fn quotes_paths_for_the_device_shell() {
        assert_eq!(quote("/sdcard/MTP_Speedtest"), "'/sdcard/MTP_Speedtest'");
        assert_eq!(quote("/sdcard/it's here"), r"'/sdcard/it'\''s here'");
        assert_eq!(
            join_remote("/sdcard/", "/MTP_Speedtest"),
            "/sdcard/MTP_Speedtest"
        );
        assert_eq!(join_remote("/sdcard/Download", "x"), "/sdcard/Download/x");
    }
}
