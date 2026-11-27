//! Human readable formatting helpers (binary units for sizes, decimal for MB/s).

pub const KIB: f64 = 1024.0;

/// `256.0 MiB`, `1.5 GiB`, `512 B`
pub fn bytes(n: u64) -> String {
    let f = n as f64;
    if n < 1024 {
        return format!("{n} B");
    }
    let units = ["KiB", "MiB", "GiB", "TiB"];
    let mut v = f / KIB;
    let mut i = 0;
    while v >= KIB && i + 1 < units.len() {
        v /= KIB;
        i += 1;
    }
    format!("{v:.1} {}", units[i])
}

/// `24.8 MiB/s`
pub fn rate(bps: f64) -> String {
    if !bps.is_finite() || bps <= 0.0 {
        return "0.0 MiB/s".to_string();
    }
    if bps < KIB * KIB {
        return format!("{:.0} KiB/s", bps / KIB);
    }
    format!("{:.1} MiB/s", bps / (KIB * KIB))
}

/// `24.8 MiB/s (26.0 MB/s)`
pub fn speed_pair(bps: f64) -> String {
    format!("{} ({:.1} MB/s)", rate(bps), bps / 1_000_000.0)
}

/// `10.32 s`, `1:02`
pub fn duration(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "-".to_string();
    }
    if secs < 60.0 {
        format!("{secs:.2} s")
    } else {
        let m = (secs / 60.0).floor();
        let s = secs - m * 60.0;
        format!("{m:.0}m {s:04.1}s")
    }
}

/// `00:06`
pub fn eta(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "--:--".to_string();
    }
    let total = secs.round() as u64;
    if total >= 3600 {
        format!(
            "{:02}:{:02}:{:02}",
            total / 3600,
            (total % 3600) / 60,
            total % 60
        )
    } else {
        format!("{:02}:{:02}", total / 60, total % 60)
    }
}

/// Parse `128`, `128K`, `64M`, `1G`, `512MiB` into bytes.
pub fn parse_size(s: &str) -> Result<u64, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("empty size".to_string());
    }
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '_'))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let num: f64 = num
        .replace('_', "")
        .parse()
        .map_err(|_| format!("invalid size: {s}"))?;
    if num <= 0.0 {
        return Err(format!("size must be positive: {s}"));
    }
    let mult = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "k" | "kb" | "kib" => KIB,
        "m" | "mb" | "mib" => KIB * KIB,
        "g" | "gb" | "gib" => KIB * KIB * KIB,
        other => return Err(format!("unknown size unit: {other}")),
    };
    Ok((num * mult) as u64)
}

/// Short device-friendly label for a size: `256M`, `1G`.
pub fn size_short(n: u64) -> String {
    let units = [(1u64 << 30, "G"), (1 << 20, "M"), (1 << 10, "K")];
    for (m, suffix) in units {
        if n >= m && n.is_multiple_of(m) {
            return format!("{}{suffix}", n / m);
        }
    }
    format!("{n}")
}

/// Shorten a path from the middle so it fits in `max` chars.
pub fn middle_ellipsis(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max || max < 8 {
        return s.to_string();
    }
    let keep_left = (max - 3) / 2;
    let keep_right = max - 3 - keep_left;
    let left: String = chars[..keep_left].iter().collect();
    let right: String = chars[chars.len() - keep_right..].iter().collect();
    format!("{left}...{right}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sizes() {
        assert_eq!(parse_size("1024").unwrap(), 1024);
        assert_eq!(parse_size("1K").unwrap(), 1024);
        assert_eq!(parse_size("256M").unwrap(), 256 * 1024 * 1024);
        assert_eq!(parse_size("1G").unwrap(), 1024 * 1024 * 1024);
        assert_eq!(parse_size("512 MiB").unwrap(), 512 * 1024 * 1024);
        assert!(parse_size("12X").is_err());
    }

    #[test]
    fn formats_speeds() {
        assert_eq!(rate(1024.0 * 1024.0 * 24.8), "24.8 MiB/s");
        assert_eq!(bytes(256 * 1024 * 1024), "256.0 MiB");
        assert_eq!(eta(6.4), "00:06");
        assert_eq!(size_short(1024 * 1024 * 1024), "1G");
    }
}
