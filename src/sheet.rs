//! Imports a simple backup list: one column per drive, folder names underneath.

use anyhow::{bail, Context, Result};
use calamine::{open_workbook_auto, Data, Reader};
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct ListedDrive {
    /// The heading as written, for example "Backup1 - 3TB".
    pub heading: String,
    /// The name DITTO will use, for example "Backup01 A".
    pub name: String,
    pub capacity: Option<u64>,
    pub folders: Vec<String>,
}

/// "Backup1 - 3TB" → ("Backup01 A", 3 TB). Numbers get two digits so names line up.
pub fn drive_name(heading: &str) -> (String, Option<u64>) {
    let mut base = heading.trim().to_string();
    let mut cap = None;
    if let Some(at) = base.rfind(['-', '(', ',']) {
        let tail: String = base[at + 1..]
            .trim()
            .trim_end_matches(')')
            .to_uppercase()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let unit = if tail.ends_with("TB") {
            1e12
        } else if tail.ends_with("GB") {
            1e9
        } else {
            0.0
        };
        if unit > 0.0 {
            if let Ok(n) = tail[..tail.len() - 2].parse::<f64>() {
                cap = Some((n * unit) as u64);
                base = base[..at].trim().to_string();
            }
        }
    }
    let digits = base
        .bytes()
        .rev()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits == 1 {
        base.insert(base.len() - 1, '0');
    }
    if digits > 0 {
        base.push_str(" A");
    }
    (base, cap)
}

fn from_rows(rows: Vec<Vec<String>>) -> Result<Vec<ListedDrive>> {
    let head = rows
        .iter()
        .position(|r| r.iter().any(|c| !c.trim().is_empty()))
        .context("The file is empty")?;
    let mut out: Vec<ListedDrive> = Vec::new();
    for (c, h) in rows[head].iter().enumerate() {
        if h.trim().is_empty() {
            continue;
        }
        let (name, capacity) = drive_name(h);
        let folders: Vec<String> = rows[head + 1..]
            .iter()
            .filter_map(|r| r.get(c))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        match out.iter_mut().find(|d| d.name.eq_ignore_ascii_case(&name)) {
            Some(d) => d.folders.extend(folders),
            None => out.push(ListedDrive {
                heading: h.trim().to_string(),
                name,
                capacity,
                folders,
            }),
        }
    }
    if out.iter().all(|d| d.folders.is_empty()) {
        bail!(
            "No folder names found. DITTO expects one column per drive, with folder names below."
        );
    }
    Ok(out)
}

pub fn read(path: &Path) -> Result<Vec<ListedDrive>> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if ext == "csv" || ext == "tsv" || ext == "txt" {
        let mut r = csv::ReaderBuilder::new()
            .has_headers(false)
            .flexible(true)
            .delimiter(if ext == "csv" { b',' } else { b'\t' })
            .from_path(path)?;
        let rows = r
            .byte_records()
            .map(|r| {
                r.map(|r| {
                    r.iter()
                        .map(|c| {
                            String::from_utf8_lossy(c)
                                .trim_start_matches('\u{feff}')
                                .to_string()
                        })
                        .collect()
                })
            })
            .collect::<Result<Vec<Vec<String>>, _>>()?;
        return from_rows(rows);
    }
    let mut wb = open_workbook_auto(path).context("Can't open that spreadsheet")?;
    let name = wb
        .sheet_names()
        .first()
        .cloned()
        .context("The spreadsheet has no sheets")?;
    let range = wb.worksheet_range(&name)?;
    from_rows(
        range
            .rows()
            .map(|r| {
                r.iter()
                    .map(|c| match c {
                        Data::Empty => String::new(),
                        c => c.to_string(),
                    })
                    .collect()
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings() {
        assert_eq!(
            drive_name("Backup1 - 3TB"),
            ("Backup01 A".into(), Some(3_000_000_000_000))
        );
        assert_eq!(
            drive_name("Backup18 - 3TB"),
            ("Backup18 A".into(), Some(3_000_000_000_000))
        );
        assert_eq!(drive_name("Finals"), ("Finals".into(), None));
        assert_eq!(
            drive_name("RAID (500 GB)"),
            ("RAID".into(), Some(500_000_000_000))
        );
    }

    #[test]
    fn columns_become_drives() {
        let rows = vec![
            vec!["Backup1 - 3TB".into(), "Backup2 - 3TB".into()],
            vec!["".into(), "charlie".into()],
            vec!["alpha".into(), "luts, old".into()],
            vec!["bravo ".into()],
        ];
        let d = from_rows(rows).unwrap();
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].folders, ["alpha", "bravo"]);
        assert_eq!(d[1].folders, ["charlie", "luts, old"]);
        assert!(from_rows(vec![vec!["x".into()]]).is_err());
    }
}
