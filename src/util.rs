//! Small shared helpers.

use std::path::PathBuf;

/// Folder for the catalog and settings. `DITTO_HOME` overrides it (used by tests).
pub fn data_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("DITTO_HOME") {
        return PathBuf::from(p);
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("DITTO")
}

/// Decimal units, the way drives are sold and Finder counts.
pub fn size(bytes: u64) -> String {
    const U: [&str; 6] = ["bytes", "KB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 999.5 && i < U.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if v >= 100.0 {
        format!("{v:.0} {}", U[i])
    } else if v >= 10.0 {
        format!("{v:.1} {}", U[i])
    } else {
        format!("{v:.2} {}", U[i])
    }
}

/// 1234567 → "1,234,567"
pub fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", count(n), if n == 1 { one } else { many })
}

pub fn date(secs: i64) -> String {
    use chrono::TimeZone;
    if secs <= 0 {
        return String::new();
    }
    chrono::Local
        .timestamp_opt(secs, 0)
        .single()
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

pub fn date_time(secs: i64) -> String {
    use chrono::TimeZone;
    if secs <= 0 {
        return String::new();
    }
    chrono::Local
        .timestamp_opt(secs, 0)
        .single()
        .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub fn duration(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min", s.div_ceil(60))
    } else {
        format!("{} h {} min", s / 3600, (s % 3600) / 60)
    }
}

/// Names that differ only in case, spaces or punctuation get the same key.
pub fn name_key(s: &str) -> String {
    let k: String = s
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect();
    if k.is_empty() {
        s.trim().to_lowercase()
    } else {
        k
    }
}

/// "Backup07 A" and "Backup07 B" are two copies of one set: both give "backup07".
pub fn pair_key(drive: &str) -> String {
    let t = drive.trim();
    let base = t
        .strip_suffix(" A")
        .or_else(|| t.strip_suffix(" B"))
        .or_else(|| t.strip_suffix(" a"))
        .or_else(|| t.strip_suffix(" b"))
        .unwrap_or(t);
    base.trim().to_lowercase()
}

/// The other disk of a pair, if the name ends in A or B.
pub fn other_of_pair(drive: &str) -> Option<String> {
    let t = drive.trim();
    if let Some(b) = t.strip_suffix(" A") {
        Some(format!("{b} B"))
    } else {
        t.strip_suffix(" B").map(|b| format!("{b} A"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(size(0), "0 bytes");
        assert_eq!(size(999), "999 bytes");
        assert_eq!(size(3_000_592_982_016), "3.00 TB");
        assert_eq!(size(999_999), "1.00 MB");
        assert_eq!(count(1234567), "1,234,567");
        assert_eq!(count(12), "12");
        assert_eq!(plural(1, "file", "files"), "1 file");
    }

    #[test]
    fn keys() {
        assert_eq!(name_key("paper_moon"), name_key("PaperMoon"));
        assert_ne!(name_key("lanternfish"), name_key("lanternfish_ep2"));
        assert_eq!(name_key("??"), "??");
        assert_eq!(pair_key("Backup07 A"), pair_key("Backup07 B"));
        assert_ne!(pair_key("Backup07 A"), pair_key("Backup08 A"));
        assert_eq!(other_of_pair("Backup07 A").as_deref(), Some("Backup07 B"));
        assert_eq!(other_of_pair("Finals"), None);
    }
}
