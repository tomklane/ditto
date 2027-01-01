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

/// Which backup set a drive belongs to: (the same for every drive in it, its name, which copy).
/// "Backup7 A", "BACKUP_07_2" and "backup007" are all set 7, however they're written.
pub fn set_of(drive: &str) -> Option<(String, String, String)> {
    let t = drive.trim();
    let gap = |c: char| c == ' ' || c == '_' || c == '-';
    let word = t.find(|c: char| !c.is_alphabetic())?;
    if word > 1 {
        let rest = t[word..].trim_start_matches(gap);
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let (n, copy) = rest.split_at(digits);
        let apart = copy.trim_start_matches(gap);
        let one_letter = apart.len() == 1 && apart.chars().all(|c| c.is_ascii_alphabetic());
        let small = copy != apart
            && apart.len() <= 2
            && !apart.is_empty()
            && apart.chars().all(|c| c.is_ascii_digit());
        if !n.is_empty() && n.len() <= 6 && (apart.is_empty() || one_letter || small) {
            let base = t[..t.len() - copy.len()].to_string();
            let key = format!(
                "{}{}",
                t[..word].to_lowercase(),
                n.trim_start_matches('0').parse::<u32>().unwrap_or(0)
            );
            return Some((key, base, apart.to_uppercase()));
        }
    }
    // A name of another sort, with the copy behind it.
    other_of_pair(t)?;
    let (base, copy) = t.rsplit_once(' ')?;
    Some((base.trim().to_lowercase(), base.trim().into(), copy.into()))
}

/// Drives in the order they're shown, with the ones of a set together: (name of the set, drives).
/// A drive on its own has no set name.
pub fn sets<T>(all: Vec<(String, T)>) -> Vec<(Option<String>, Vec<(String, T)>)> {
    let mut out: Vec<(Option<String>, Option<String>, Vec<(String, T)>)> = Vec::new();
    for (name, x) in all {
        let Some((key, base, copy)) = set_of(&name) else {
            out.push((None, None, vec![(name, x)]));
            continue;
        };
        match out.iter_mut().find(|o| o.0.as_ref() == Some(&key)) {
            Some(o) => {
                // "Backup7" reads better than "BACKUP_18".
                if copy.chars().any(|c| c.is_alphabetic()) {
                    o.1 = Some(base);
                }
                o.2.push((name, x));
            }
            None => out.push((Some(key), Some(base), vec![(name, x)])),
        }
    }
    out.into_iter()
        .map(|(_, base, mut v)| {
            v.sort_by_cached_key(|(n, _)| {
                let copy = set_of(n).map(|s| s.2).unwrap_or_default();
                (copy.chars().any(|c| c.is_ascii_digit()), copy)
            });
            (base.filter(|_| v.len() > 1), v)
        })
        .collect()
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
    fn backup_sets() {
        let k = |n: &str| set_of(n).map(|s| (s.0, s.2));
        let is = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!(k("Backup7 A"), is("backup7", "A"));
        assert_eq!(k("BACKUP_07_2"), is("backup7", "2"));
        assert_eq!(k("backup007"), is("backup7", ""));
        assert_eq!(k("Backup7b"), is("backup7", "B"));
        assert_eq!(k("Backup70"), is("backup70", ""));
        assert_eq!(k("Finals B"), is("finals", "B"));
        for alone in [
            "4TB_Studio",
            "grading_files",
            "Samsung T7 blue",
            "WORK SSD",
            "",
            "A 1 2 3",
        ] {
            assert_eq!(k(alone), None, "{alone}");
        }
        let v = [
            "BACKUP_07_2",
            "Backup03 A",
            "Backup7 A",
            "WORK",
            "backup003",
            "Backup4 A",
        ];
        let v = sets(v.iter().map(|n| (n.to_string(), ())).collect());
        let v: Vec<_> = v
            .into_iter()
            .map(|(s, d)| (s, d.into_iter().map(|d| d.0).collect::<Vec<_>>().join("+")))
            .collect();
        assert_eq!(
            v,
            [
                (Some("Backup7".into()), "Backup7 A+BACKUP_07_2".to_string()),
                (Some("Backup03".into()), "backup003+Backup03 A".into()),
                (None, "WORK".into()),
                (None, "Backup4 A".into()),
            ]
        );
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
