//! Erases and formats a whole disk. The most dangerous thing DITTO does, so there are three
//! separate checks:
//!
//! 1. [`look`] refuses a disk with anything on it that isn't verified on two other drives, or that
//!    can't be read. A failing disk, or one in another system's format, can look empty.
//! 2. [`format`] looks again right before it starts.
//! 3. [`erase_now`] does the work, with administrator rights on Windows. It lists the disks once
//!    more and stops unless the one it was given is the same in every detail, and a disk that
//!    claims to have nothing on it is read in many places to see if that's true.

use crate::catalog::Catalog;
use crate::delete;
use crate::disk::{self, Buf};
use crate::safety::{self, path_key, Judge};
use crate::scan::{self, Progress, FILE, SEQUENCE};
use crate::util::size;
use crate::volumes::{self, Volume};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(any(windows, target_os = "macos"))]
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Disk {
    /// "3" on Windows, "disk4" on a Mac. Can belong to another disk after a replug.
    pub at: String,
    pub name: String,
    pub serial: String,
    pub size: u64,
    /// How it's connected: USB, SATA, Thunderbolt.
    pub bus: String,
    /// The computer needs it to run.
    pub system: bool,
    pub internal: bool,
    /// A disk image and not a real disk.
    pub image: bool,
    /// It has no partition table: new, or damaged.
    pub raw: bool,
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub size: u64,
    pub fs: String,
    pub label: String,
    /// Where it can be read, if it can.
    pub mount: Option<PathBuf>,
    /// Small ones that systems make for themselves. They hold nothing of yours.
    pub reserved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fs {
    ExFat,
    Ntfs,
    Apfs,
    Hfs,
}

impl Fs {
    pub const ALL: [Fs; 4] = [Fs::ExFat, Fs::Ntfs, Fs::Apfs, Fs::Hfs];

    pub fn label(self) -> &'static str {
        match self {
            Fs::ExFat => "exFAT",
            Fs::Ntfs => "NTFS",
            Fs::Apfs => "APFS",
            Fs::Hfs => "Mac OS Extended (Journaled), HFS+",
        }
    }
    pub fn about(self) -> &'static str {
        match self {
            Fs::ExFat => "Works on Mac and Windows. Best for your backups. Always eject it first.",
            Fs::Ntfs => "For Windows. Macs can open it, but can't add files.",
            Fs::Apfs => "For Macs only. Windows can't open it.",
            Fs::Hfs => "For Macs only, and good for spinning drives. Windows can't open it.",
        }
    }
    /// Can this computer make it?
    pub fn here(self) -> bool {
        match self {
            Fs::ExFat => true,
            Fs::Ntfs => cfg!(windows),
            Fs::Apfs | Fs::Hfs => cfg!(target_os = "macos"),
        }
    }
}

impl Disk {
    /// Is this still what somebody looked at and agreed to erase? An ordinary person on Windows
    /// can't see every partition, so one that turns up now that has the rights stops it.
    pub fn changed_since(&self, seen: &Disk) -> Option<&'static str> {
        let only = |d: &Disk| Disk {
            parts: vec![],
            ..d.clone()
        };
        let yours =
            |d: &Disk| -> Vec<Part> { d.parts.iter().filter(|p| !p.reserved).cloned().collect() };
        let (now, then) = (yours(self), yours(seen));
        if now.iter().any(|p| !then.contains(p) && p.mount.is_none()) {
            return Some(
                "There's another part on this disk that this computer can't open. It may hold \
                 files from a Mac or another system",
            );
        }
        let same = now.len() == then.len() && now.iter().all(|p| then.contains(p));
        (only(self) != only(seen) || !same)
            .then_some("The disk changed since DITTO looked at it. Look at it again")
    }
}

/// The name a disk shows in Finder or File Explorer. exFAT only has room for 11 characters; the
/// whole name is in DITTO's label.
pub fn short_name(name: &str, fs: Fs) -> String {
    let max = if fs == Fs::ExFat { 11 } else { 27 };
    let s: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || " -_".contains(*c))
        .take(max)
        .collect();
    let s = s.trim().to_string();
    if s.is_empty() {
        "Backup".into()
    } else {
        s
    }
}

// ----- listing --------------------------------------------------------------------------------

/// Real disks that could be formatted. Leaves out the one the computer runs from.
pub fn list() -> Result<Vec<Disk>> {
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var_os("DITTO_TEST_DISKS") {
        return Ok(serde_json::from_slice(&fs::read(p)?)?);
    }
    Ok(all()?
        .into_iter()
        .filter(|d| !d.system && !d.image && !(cfg!(target_os = "macos") && d.internal))
        .collect())
}

#[cfg(windows)]
pub(crate) fn powershell(script: &str) -> Result<String> {
    use std::os::windows::process::CommandExt;
    // Given as encoded text, so nothing in it can be taken for something else on the way.
    let full = format!("$ProgressPreference='SilentlyContinue'; [Console]::OutputEncoding=[Text.Encoding]::UTF8; $ErrorActionPreference='Stop'; {script}");
    let bytes: Vec<u8> = full.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let o = Command::new(format!(
        r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe"
    ))
    .args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-EncodedCommand",
        &base64(&bytes),
    ])
    .creation_flags(0x0800_0000)
    .output()
    .context("Can't start PowerShell")?;
    if !o.status.success() {
        let e = String::from_utf8_lossy(&o.stderr);
        bail!("{}", plain_error(&e));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// PowerShell wraps its errors in XML when nobody is looking.
#[cfg(any(windows, test))]
fn plain_error(e: &str) -> String {
    let t: String = if e.contains("<S S=\"Error\">") {
        e.split("<S S=\"Error\">")
            .skip(1)
            .filter_map(|p| p.split("</S>").next())
            .collect::<String>()
            .replace("_x000D__x000A_", "\n")
    } else {
        e.to_string()
    };
    t.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("#<"))
        .unwrap_or("Windows gave no reason")
        .to_string()
}

#[cfg(any(windows, test))]
fn base64(b: &[u8]) -> String {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i <= c.len() {
                ABC[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    s
}

/// Every disk, whatever it is.
#[cfg(windows)]
pub fn all() -> Result<Vec<Disk>> {
    let t = powershell(
        r#"
        # Only administrators may list partitions. Everybody else gets the ones with a letter.
        $seen = @(Get-Partition -ErrorAction SilentlyContinue)
        $link = @(); $part = @(); $vol = @{}
        if ($seen.Count -eq 0) {
            $part = @(Get-CimInstance Win32_DiskPartition)
            $link = @(Get-CimInstance Win32_LogicalDiskToPartition)
            Get-CimInstance Win32_LogicalDisk | ForEach-Object { $vol[$_.DeviceID] = $_ }
        }
        $out = @(Get-Disk | ForEach-Object {
            $d = $_
            if ($seen.Count -gt 0) {
                $parts = @($seen | Where-Object DiskNumber -eq $d.Number | ForEach-Object {
                    $p = $_
                    $v = $p | Get-Volume -ErrorAction SilentlyContinue
                    $l = if ($p.DriveLetter -and [int][char]$p.DriveLetter -ne 0) { "$($p.DriveLetter)" } else { "" }
                    [pscustomobject]@{ type="$($p.Type)"; size=[uint64]$p.Size; letter=$l;
                        fs="$($v.FileSystem)"; label="$($v.FileSystemLabel)" }
                })
            } else {
                $parts = @($part | Where-Object DiskIndex -eq $d.Number | ForEach-Object {
                    $p = $_
                    $l = @($link | Where-Object { $_.Antecedent.DeviceID -eq $p.DeviceID } | ForEach-Object { $_.Dependent.DeviceID })[0]
                    $v = if ($l) { $vol[$l] } else { $null }
                    $t = if ("$($p.Type)" -eq "GPT: System") { "System" } else { "$($p.Type)" }
                    [pscustomobject]@{ type=$t; size=[uint64]$p.Size; letter="$l".TrimEnd(':');
                        fs="$($v.FileSystem)"; label="$($v.VolumeName)" }
                })
            }
            [pscustomobject]@{ number="$($d.Number)"; name="$($d.FriendlyName)".Trim();
                serial=("$($d.SerialNumber)".Trim() + "|" + "$($d.UniqueId)".Trim()); size=[uint64]$d.Size;
                bus="$($d.BusType)"; system=([bool]$d.IsBoot -or [bool]$d.IsSystem);
                style="$($d.PartitionStyle)"; parts=$parts }
        })
        ConvertTo-Json -InputObject $out -Depth 6 -Compress
        "#,
    )?;
    let v: serde_json::Value = serde_json::from_str(t.trim_start_matches('\u{feff}').trim())
        .context("Can't list disks")?;
    let text = |v: &serde_json::Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
    Ok(v.as_array()
        .into_iter()
        .flatten()
        .map(|d| {
            let bus = text(d, "bus");
            Disk {
                at: text(d, "number"),
                name: text(d, "name"),
                serial: text(d, "serial"),
                size: d["size"].as_u64().unwrap_or(0),
                image: bus.contains("Virtual"),
                internal: !["USB", "1394", "SD", "MMC"].contains(&bus.as_str()),
                bus,
                // Anything odd counts as needed by the computer.
                system: d["system"].as_bool().unwrap_or(true),
                raw: text(d, "style") == "RAW",
                parts: d["parts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|p| {
                        let (kind, letter, fs) =
                            (text(p, "type"), text(p, "letter"), text(p, "fs"));
                        let size = p["size"].as_u64().unwrap_or(0);
                        let known = !fs.is_empty() && fs != "Unknown" && fs != "RAW";
                        Part {
                            size,
                            label: text(p, "label"),
                            mount: (known && letter.len() == 1)
                                .then(|| PathBuf::from(format!("{letter}:\\"))),
                            reserved: ["Reserved", "System"].contains(&kind.as_str())
                                && size <= 1_100_000_000
                                && letter.is_empty(),
                            fs,
                        }
                    })
                    .collect(),
            }
        })
        .collect())
}

/// A property list as JSON.
#[cfg(any(target_os = "macos", test))]
fn plist(text: &str) -> Result<serde_json::Value> {
    use serde_json::Value;
    fn one(n: roxmltree::Node) -> Value {
        let kids = || n.children().filter(|c| c.is_element());
        match n.tag_name().name() {
            "dict" => {
                let mut m = serde_json::Map::new();
                let mut key = String::new();
                for c in kids() {
                    if c.tag_name().name() == "key" {
                        key = c.text().unwrap_or_default().to_string();
                    } else {
                        m.insert(std::mem::take(&mut key), one(c));
                    }
                }
                Value::Object(m)
            }
            "array" => Value::Array(kids().map(one).collect()),
            "integer" => n
                .text()
                .and_then(|t| t.trim().parse::<u64>().ok())
                .map_or(Value::Null, Value::from),
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => Value::String(n.text().unwrap_or_default().to_string()),
        }
    }
    let opt = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let d = roxmltree::Document::parse_with_options(text, opt)?;
    let top = d
        .root_element()
        .children()
        .find(|c| c.is_element())
        .context("Empty list")?;
    Ok(one(top))
}

#[cfg(target_os = "macos")]
fn diskutil(args: &[&str]) -> Result<String> {
    let o = Command::new("/usr/sbin/diskutil")
        .args(args)
        .output()
        .context("Can't start diskutil")?;
    if !o.status.success() {
        let t = format!(
            "{}{}",
            String::from_utf8_lossy(&o.stderr),
            String::from_utf8_lossy(&o.stdout)
        );
        bail!(
            "{}",
            t.lines()
                .map(str::trim)
                .rfind(|l| !l.is_empty())
                .unwrap_or("macOS gave no reason")
        );
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

#[cfg(target_os = "macos")]
pub(crate) fn info(at: &str) -> Result<serde_json::Value> {
    plist(&diskutil(&["info", "-plist", at])?)
}

/// Every disk, whatever it is.
#[cfg(target_os = "macos")]
pub fn all() -> Result<Vec<Disk>> {
    let v = plist(&diskutil(&["list", "-plist"])?)?;
    let root = info("/")?;
    let text = |v: &serde_json::Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
    let whole = |at: &str| -> String {
        match at.get(4..).and_then(|r| r.find('s')) {
            Some(i) => at[..4 + i].to_string(),
            None => at.to_string(),
        }
    };
    // Every disk the running system has a part on.
    let mut needed = vec![text(&root, "ParentWholeDisk")];
    let all = v["AllDisksAndPartitions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    // APFS containers show up as disks of their own: store → volumes in it.
    let mut inside: HashMap<String, Vec<serde_json::Value>> = HashMap::new();
    for d in &all {
        for s in d["APFSPhysicalStores"].as_array().into_iter().flatten() {
            let store = text(s, "DeviceIdentifier");
            if needed.contains(&text(d, "DeviceIdentifier")) {
                needed.push(whole(&store));
            }
            inside
                .entry(store)
                .or_default()
                .extend(d["APFSVolumes"].as_array().cloned().unwrap_or_default());
        }
    }
    let mut out = Vec::new();
    for d in &all {
        if d["APFSPhysicalStores"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
        {
            continue;
        }
        let at = text(d, "DeviceIdentifier");
        let i = info(&at)?;
        let bus = text(&i, "BusProtocol");
        let mut parts = Vec::new();
        for p in d["Partitions"].as_array().into_iter().flatten() {
            let id = text(p, "DeviceIdentifier");
            let kind = text(p, "Content");
            let bytes = p["Size"].as_u64().unwrap_or(0);
            let reserved = [
                "EFI",
                "Microsoft Reserved",
                "Apple_Boot",
                "Apple_partition_map",
            ]
            .contains(&kind.as_str())
                && bytes <= 1_100_000_000;
            match inside.get(&id) {
                Some(v) if !v.is_empty() => {
                    for x in v {
                        parts.push(Part {
                            size: x["CapacityInUse"].as_u64().unwrap_or(bytes),
                            fs: "APFS".into(),
                            label: text(x, "VolumeName"),
                            mount: x["MountPoint"].as_str().map(PathBuf::from),
                            reserved: false,
                        });
                    }
                }
                _ => {
                    let k = info(&id)
                        .map(|i| text(&i, "FilesystemType"))
                        .unwrap_or_default();
                    parts.push(Part {
                        size: bytes,
                        fs: if k.is_empty() { kind } else { k },
                        label: text(p, "VolumeName"),
                        mount: p["MountPoint"]
                            .as_str()
                            .filter(|m| !m.is_empty())
                            .map(PathBuf::from),
                        reserved,
                    });
                }
            }
        }
        // A whole disk with a file system and no partitions.
        if let Some(m) = d["MountPoint"].as_str().filter(|m| !m.is_empty()) {
            parts.push(Part {
                size: d["Size"].as_u64().unwrap_or(0),
                fs: text(&i, "FilesystemType"),
                label: text(d, "VolumeName"),
                mount: Some(m.into()),
                reserved: false,
            });
        }
        let content = text(d, "Content");
        out.push(Disk {
            name: {
                let n = text(&i, "MediaName");
                if n.is_empty() {
                    text(&i, "IORegistryEntryName")
                } else {
                    n
                }
            },
            // diskutil gives no serial number. The place it's plugged into and its table do.
            serial: format!("{}|{}", text(&i, "DeviceTreePath"), text(&i, "DiskUUID")),
            size: i["TotalSize"].as_u64().or(d["Size"].as_u64()).unwrap_or(0),
            system: needed.contains(&at) || i["SystemImage"].as_bool() == Some(true),
            internal: i["Internal"].as_bool().unwrap_or(true),
            image: bus == "Disk Image" || text(&i, "VirtualOrPhysical") == "Virtual",
            raw: parts.is_empty() && content.is_empty(),
            bus,
            at,
            parts,
        });
    }
    Ok(out)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn all() -> Result<Vec<Disk>> {
    Ok(vec![])
}

// ----- may it be erased? ----------------------------------------------------------------------

/// Files that came with a new disk: no more than this, and only on a disk DITTO never labelled.
const FEW: usize = 500;
const SMALL: u64 = 1_000_000_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    /// What's in the way: (what, why).
    pub locked: Vec<(String, String)>,
    /// A few files nobody has a backup of, as on a new disk. Fine once a person says so.
    pub extras: Vec<(String, u64)>,
    /// Files with two verified copies on other drives.
    pub archived: u64,
    /// The names it has in the index.
    pub known: Vec<(i64, String)>,
    /// Something is in its trash, which the index leaves out.
    pub trash: bool,
    /// It says it's blank. That's checked by reading it, right before it's formatted.
    pub raw: bool,
}

impl Found {
    pub fn empty(&self) -> bool {
        self.locked.is_empty() && self.extras.is_empty() && self.archived == 0
    }
}

/// Is there anything in the trash? Each person has a folder of their own in it.
fn trash(mount: &Path) -> bool {
    let inside = |p: PathBuf| fs::read_dir(p).into_iter().flatten().flatten();
    ["$RECYCLE.BIN", ".Trashes"]
        .into_iter()
        .flat_map(|t| inside(mount.join(t)))
        .filter(|e| e.path().is_dir())
        .flat_map(|e| inside(e.path()))
        .any(|e| !scan::is_system_file(&e.file_name().to_string_lossy()))
}

/// What's on a disk, and whether it can go.
pub fn look(
    catalog: &Path,
    d: &Disk,
    mounted: &[(i64, Volume)],
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<Found> {
    let cat = Catalog::open(catalog)?;
    let mut out = Found {
        raw: d.raw,
        ..Default::default()
    };
    if d.system {
        out.locked
            .push((d.name.clone(), "This computer runs from it".into()));
        return Ok(out);
    }
    if !d.raw && d.parts.is_empty() {
        out.locked.push((
            d.name.clone(),
            "It has been used before, but DITTO can't see what's on it".into(),
        ));
        return Ok(out);
    }
    // Everything on this disk goes at once, so none of it counts as a copy of the rest.
    let here: Vec<&PathBuf> = d.parts.iter().filter_map(|p| p.mount.as_ref()).collect();
    let going: Vec<(i64, String)> = mounted
        .iter()
        .filter(|(_, v)| here.iter().any(|m| **m == v.mount))
        .map(|(i, _)| (*i, String::new()))
        .collect();
    let items: Vec<PathBuf> = here.iter().map(|m| m.to_path_buf()).collect();
    let judge = Judge::new(&cat, going.clone())?
        .look(mounted, &items)
        .by_record()?;
    let mut labelled = false;
    let (mut extras, mut extra_size) = (Vec::new(), 0u64);
    let mut reasons: HashMap<String, (String, u64, u64)> = HashMap::new();
    for p in d.parts.iter().filter(|p| !p.reserved) {
        let Some(mount) = &p.mount else {
            out.locked.push((
                if p.label.is_empty() {
                    format!("A part of {}", size(p.size))
                } else {
                    p.label.clone()
                },
                "This computer can't read it. It may be in a Mac format, encrypted, or failing"
                    .into(),
            ));
            continue;
        };
        labelled |= disk::read_label(mount).is_some();
        let drive = going
            .iter()
            .find(|(i, _)| mounted.iter().any(|(j, v)| i == j && v.mount == *mount))
            .map(|g| g.0);
        if let Some(i) = drive {
            if let Some(x) = cat.drives()?.into_iter().find(|x| x.id == i) {
                out.known.push((i, x.name));
            }
        }
        out.trash |= trash(mount);
        let held = mount.join(disk::HOLD_DIR);
        if fs::read_dir(&held).is_ok_and(|mut r| r.next().is_some()) {
            out.locked.push((
                disk::HOLD_DIR.into(),
                "Things are waiting in here. Put them back or erase them first".into(),
            ));
        }
        let s = scan::scan(mount, progress, cancel)?;
        for (p, why) in s.problems.into_iter().take(20) {
            out.locked.push((
                if p.is_empty() {
                    mount.display().to_string()
                } else {
                    p
                },
                format!("Can't be read: {why}"),
            ));
        }
        let tree: HashMap<String, _> = match drive {
            Some(i) => cat
                .paths(i)?
                .into_iter()
                .map(|(e, p)| (path_key(&p), e))
                .collect(),
            None => HashMap::new(),
        };
        let mut paths: Vec<String> = Vec::with_capacity(s.nodes.len());
        for n in &s.nodes {
            let p = match n.parent {
                Some(i) => scan::join(&paths[i], &n.name),
                None => n.name.clone(),
            };
            paths.push(p.clone());
            if n.kind != FILE && n.kind != SEQUENCE {
                continue;
            }
            let at = match drive {
                Some(_) => p.clone(),
                None => mount.join(&p).display().to_string(),
            };
            let why = match delete::known_hash(&cat, &tree, drive.unwrap_or(0), &at, n)? {
                None => "Not verified, so DITTO can't tell whether it's backed up".to_string(),
                Some(h) => match judge.copies(n.kind, n.size, &h)? {
                    Ok(_) => {
                        out.archived += n.files;
                        continue;
                    }
                    Err(why) => why,
                },
            };
            let r = reasons.entry(why).or_insert_with(|| (p.clone(), 0, 0));
            r.1 += n.files;
            r.2 += n.size;
            extra_size += n.size;
            if extras.len() <= FEW {
                extras.push((p, n.size));
            }
        }
    }
    if extras.is_empty() {
        return Ok(out);
    }
    if !labelled && extras.len() <= FEW && extra_size <= SMALL && out.archived == 0 {
        out.extras = extras;
        return Ok(out);
    }
    let mut v: Vec<_> = reasons.into_iter().collect();
    v.sort_by_key(|(_, (_, _, z))| std::cmp::Reverse(*z));
    for (why, (first, n, z)) in v {
        out.locked.push((
            if n == 1 {
                first
            } else {
                format!(
                    "{first} and {} more ({})",
                    crate::util::count(n - 1),
                    size(z)
                )
            },
            why,
        ));
    }
    Ok(out)
}

// ----- erasing --------------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub disk: Disk,
    pub fs: Fs,
    pub label: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Answer {
    /// Where it can be read now.
    mount: Option<PathBuf>,
    error: String,
    /// The disk may have been changed.
    touched: bool,
}

/// The error, and whether the disk may have been changed by then.
#[derive(Debug)]
pub struct Failed {
    pub why: String,
    pub touched: bool,
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        if self.touched {
            write!(
                f,
                "{}. The disk is no longer usable as it is. Try again",
                self.why
            )
        } else {
            write!(f, "Nothing was erased. {}", self.why)
        }
    }
}
impl std::error::Error for Failed {}

fn before(e: impl std::fmt::Display) -> Failed {
    Failed {
        why: e.to_string(),
        touched: false,
    }
}

/// Is a disk without a partition table really blank? Reads the start, the end and many places in
/// between. A disk with a damaged table has something somewhere.
pub fn blank(at: &str, bytes: u64) -> Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    let path = if cfg!(windows) {
        format!(r"\\.\PhysicalDrive{at}")
    } else {
        format!("/dev/r{at}")
    };
    let mut f = fs::File::open(&path).with_context(|| "Can't read this disk")?;
    const STEP: u64 = 1 << 20;
    // Every format keeps its header near the start of its part, and parts start within the first
    // few hundred MB. The rest is sampled, which is all of it on a small disk.
    const START: u64 = 512;
    let steps = bytes / STEP;
    let mut places: Vec<u64> = (0..steps.min(START)).collect();
    let rest = steps.saturating_sub(START);
    let n = rest.min(600);
    places.extend((0..n).map(|i| START + rest * i / n));
    places.extend((steps.saturating_sub(16)..steps).filter(|p| *p >= START));
    places.dedup();
    // Sector by sector reads need the memory lined up too.
    let mut buf = Buf::new(STEP as usize);
    for p in places {
        f.seek(SeekFrom::Start(p * STEP))
            .context("Can't read this disk")?;
        f.read_exact(&mut buf).context("Can't read this disk")?;
        let first = buf[0];
        if !(first == 0 || first == 0xff) || buf.iter().any(|b| *b != first) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Does the work on this very process's rights. `images` allows disk images, for tests.
pub fn erase_now(j: &Job, images: bool) -> Result<PathBuf, Failed> {
    let now = all().map_err(before)?;
    let d = now
        .iter()
        .find(|d| d.at == j.disk.at)
        .ok_or_else(|| before("The disk isn't there any more"))?;
    if let Some(why) = d.changed_since(&j.disk) {
        return Err(before(why));
    }
    if d.system || (d.image && !images) || (cfg!(target_os = "macos") && d.internal && !images) {
        return Err(before("This disk can't be formatted here"));
    }
    if !j.fs.here() {
        return Err(before("This computer can't make that format"));
    }
    if d.raw && !blank(&d.at, d.size).map_err(|e| before(format!("{e:#}")))? {
        return Err(before(
            "The disk says it's blank, but there is something on it. It may be damaged, or used \
             by another system. If you're sure it's empty, format it with Disk Management on \
             Windows or Disk Utility on a Mac",
        ));
    }
    let label = short_name(&j.label, j.fs);
    wipe(d, j.fs, &label)
}

#[cfg(windows)]
fn wipe(d: &Disk, fs: Fs, label: &str) -> Result<PathBuf, Failed> {
    let n: u32 = d.at.parse().map_err(before)?;
    let after = |e: anyhow::Error| Failed {
        why: format!("{e:#}"),
        touched: true,
    };
    // Both checked above: a number, and letters, digits, spaces, - and _.
    let kind = if fs == Fs::Ntfs { "NTFS" } else { "exFAT" };
    if d.raw {
        // Nothing to clear, but a disk can arrive switched off or write-protected.
        powershell(&format!(
            "Set-Disk -Number {n} -IsOffline $false; Set-Disk -Number {n} -IsReadOnly $false"
        ))
        .map_err(|e| before(format!("{e:#}")))?;
    } else {
        powershell(&format!(
            "Clear-Disk -Number {n} -RemoveData -RemoveOEM -Confirm:$false"
        ))
        .map_err(after)?;
    }
    let t = powershell(&format!(
        "if ((Get-Disk -Number {n}).PartitionStyle -eq 'RAW') {{ Initialize-Disk -Number {n} -PartitionStyle GPT }}
         $p = New-Partition -DiskNumber {n} -UseMaximumSize
         $null = $p | Format-Volume -FileSystem {kind} -NewFileSystemLabel '{label}' -Confirm:$false -Force
         $p | Add-PartitionAccessPath -AssignDriveLetter
         (Get-Partition -DiskNumber {n} -PartitionNumber $p.PartitionNumber).DriveLetter"
    ))
    .map_err(after)?;
    match t.trim().chars().last().filter(|c| c.is_ascii_alphabetic()) {
        Some(c) => Ok(PathBuf::from(format!("{c}:\\"))),
        None => Err(after(anyhow::anyhow!("Windows gave it no drive letter"))),
    }
}

#[cfg(target_os = "macos")]
fn wipe(d: &Disk, fs: Fs, label: &str) -> Result<PathBuf, Failed> {
    let kind = match fs {
        Fs::ExFat => "ExFAT",
        Fs::Apfs => "APFS",
        Fs::Hfs => "JHFS+",
        Fs::Ntfs => return Err(before("This computer can't make that format")),
    };
    let after = |e: anyhow::Error| Failed {
        why: format!("{e:#}"),
        touched: true,
    };
    diskutil(&["eraseDisk", kind, label, "GPT", &d.at]).map_err(after)?;
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        let m = all().ok().and_then(|v| {
            let d = v.into_iter().find(|x| x.at == d.at)?;
            d.parts.into_iter().find(|p| !p.reserved)?.mount
        });
        match m {
            Some(m) => return Ok(m),
            None if Instant::now() > until => {
                return Err(after(anyhow::anyhow!("macOS didn't open it")))
            }
            None => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn wipe(_: &Disk, _: Fs, _: &str) -> Result<PathBuf, Failed> {
    Err(before("This computer can't format disks"))
}

/// What the copy of DITTO with administrator rights does: reads the job, leaves an answer.
pub fn helper(job: &Path) -> Result<()> {
    let j: Job = serde_json::from_slice(&fs::read(job)?)?;
    let a = match erase_now(&j, false) {
        Ok(m) => Answer {
            mount: Some(m),
            error: String::new(),
            touched: true,
        },
        Err(e) => Answer {
            mount: None,
            error: e.why,
            touched: e.touched,
        },
    };
    disk::write_small(&job.with_extension("answer"), &serde_json::to_vec(&a)?)
}

/// Runs the same program again with administrator rights. Windows asks the person first.
fn erase(j: &Job) -> Result<PathBuf, Failed> {
    // Pretend disks, to look at the windows with: nothing is erased.
    #[cfg(debug_assertions)]
    if std::env::var_os("DITTO_TEST_DISKS").is_some() {
        let d = std::env::var_os("DITTO_TEST_DRIVES").ok_or_else(|| before("No test folder"))?;
        let m = PathBuf::from(d).join(&j.label);
        fs::create_dir_all(&m).map_err(before)?;
        std::thread::sleep(Duration::from_secs(2));
        return Ok(m);
    }
    let needs = cfg!(windows) || j.disk.raw;
    if !needs {
        return erase_now(j, false);
    }
    let exe = std::env::current_exe().map_err(before)?;
    erase_as_admin(&exe, &crate::util::data_dir().join("format"), j)
}

/// Starts `exe`, which is DITTO, with administrator rights, and waits for its answer.
pub fn erase_as_admin(exe: &Path, dir: &Path, j: &Job) -> Result<PathBuf, Failed> {
    let file = dir.join(format!("{}.json", disk::new_id()));
    let answer = file.with_extension("answer");
    let r = (|| -> Result<Answer> {
        disk::write_small(&file, &serde_json::to_vec(j)?)?;
        elevate(exe, "--format-disk", &file)?;
        serde_json::from_slice(&fs::read(&answer).context("The formatter left no answer")?)
            .context("The formatter left no answer")
    })();
    let _ = fs::remove_file(&file);
    let _ = fs::remove_file(&answer);
    match r {
        Ok(Answer { mount: Some(m), .. }) => Ok(m),
        Ok(a) => Err(Failed {
            why: a.error,
            touched: a.touched,
        }),
        Err(e) => {
            let why = format!("{e:#}");
            let no = why.contains("cancel") || why.contains("-128");
            Err(Failed {
                // Without an answer there's no telling how far it got, unless it never started.
                touched: !no,
                why: if no {
                    "Permission wasn't given".into()
                } else {
                    why
                },
            })
        }
    }
}

#[cfg(windows)]
pub(crate) fn elevate(exe: &Path, what: &str, job: &Path) -> Result<()> {
    let q = |p: &Path| p.display().to_string().replace('\'', "''");
    powershell(&format!(
        "Start-Process -FilePath '{}' -ArgumentList '{what}','\"{}\"' -Verb RunAs -Wait -WindowStyle Hidden",
        q(exe),
        q(job)
    ))
    .map(|_| ())
}

#[cfg(target_os = "macos")]
pub(crate) fn elevate(exe: &Path, what: &str, job: &Path) -> Result<()> {
    let q = |p: &Path| {
        p.display()
            .to_string()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    };
    let o = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(format!(
            "do shell script quoted form of \"{}\" & \" {what} \" & quoted form of \"{}\" with prompt \"DITTO wants to check that the new disk is blank, then format it.\" with administrator privileges",
            q(exe),
            q(job)
        ))
        .output()?;
    if !o.status.success() {
        bail!("{}", String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn elevate(_: &Path, _: &str, _: &Path) -> Result<()> {
    bail!("This computer can't do that")
}

// ----- from start to finish -------------------------------------------------------------------

/// Formats a disk and gives it its name and label. `extras_ok`: a person said the few files that
/// are on it can go. Returns the drive in the index and where it is now.
#[allow(clippy::too_many_arguments)]
pub fn format(
    catalog: &Path,
    d: &Disk,
    fs: Fs,
    name: &str,
    extras_ok: bool,
    mounted: &[(i64, Volume)],
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<(i64, Volume)> {
    format_with(
        catalog, d, fs, name, extras_ok, mounted, progress, cancel, &erase,
    )
}

/// The same with another way to erase, for tests.
#[allow(clippy::too_many_arguments)]
pub fn format_with(
    catalog: &Path,
    d: &Disk,
    fs: Fs,
    name: &str,
    extras_ok: bool,
    mounted: &[(i64, Volume)],
    progress: &Progress,
    cancel: &AtomicBool,
    erase: &dyn Fn(&Job) -> Result<PathBuf, Failed>,
) -> Result<(i64, Volume)> {
    let name = name.trim();
    if name.is_empty() {
        bail!("Give the drive a name first");
    }
    let found = look(catalog, d, mounted, progress, cancel)?;
    if let Some((p, why)) = found.locked.first() {
        bail!("Nothing was erased. {p}: {why}");
    }
    if !found.extras.is_empty() && !extras_ok {
        bail!("Nothing was erased. There are files on it without a backup");
    }
    let mut cat = Catalog::open(catalog)?;
    let taken = cat
        .drives()?
        .into_iter()
        .find(|x| x.name.eq_ignore_ascii_case(name))
        .filter(|x| !found.known.iter().any(|k| k.0 == x.id));
    if let Some(x) = taken {
        if x.is_scanned() || !x.label_id.is_empty() || !cat.listed_not_found(x.id)?.is_empty() {
            bail!(
                "Nothing was erased. Another drive is already called {}",
                x.name
            );
        }
    }
    // From here on, nothing on this disk may count as a copy, even if the power goes out.
    const GOING: &str = "This drive was being formatted";
    for (id, _) in &found.known {
        let mut v = cat.problems_of(*id, "check")?;
        v.push((String::new(), GOING.into()));
        cat.set_problems(*id, "check", &v)?;
    }
    *progress.now.lock().unwrap() = format!("Formatting {}", d.name);
    let job = Job {
        disk: d.clone(),
        fs,
        label: name.into(),
    };
    let mount = match erase(&job) {
        Ok(m) => m,
        Err(e) => {
            if !e.touched {
                for (id, _) in &found.known {
                    let v: Vec<_> = cat
                        .problems_of(*id, "check")?
                        .into_iter()
                        .filter(|p| p.1 != GOING)
                        .collect();
                    cat.set_problems(*id, "check", &v)?;
                }
            }
            return Err(e.into());
        }
    };
    for (id, old) in &found.known {
        // With a new name, the old drive is gone.
        if old.eq_ignore_ascii_case(name) {
            cat.emptied(*id)?;
        } else {
            cat.forget_drive(*id)?;
        }
        cat.log("Formatted", &format!("{old}, which was on {}", d.name))?;
    }
    *progress.now.lock().unwrap() = "Waiting for the new drive".into();
    let vol = wait_for(&mount)?;
    let id = cat.ensure_drive(name)?;
    cat.set_role(id, crate::catalog::Role::Backup)?;
    safety::label_disk(&mut cat, id, &vol, true)?;
    let vol = Volume {
        label_id: disk::read_label(&vol.mount)
            .map(|l| l.id)
            .unwrap_or_default(),
        ..vol
    };
    crate::backup::rescan(&mut cat, id, &vol)?;
    cat.log(
        "Formatted",
        &format!("{} ({}) as {}, {name}", d.name, size(d.size), fs.label()),
    )?;
    Ok((id, vol))
}

fn wait_for(mount: &Path) -> Result<Volume> {
    let until = Instant::now() + Duration::from_secs(40);
    loop {
        let v = volumes::Finder::default()
            .list()
            .into_iter()
            .find(|v| v.mount == mount && !v.disk.is_empty());
        if let Some(v) = v {
            return Ok(v);
        }
        if Instant::now() > until {
            bail!("It's formatted, but it didn't show up. Unplug it, plug it in again, and name it on the Backup page");
        }
        std::thread::sleep(Duration::from_millis(700));
    }
}

/// Makes a drive safe to unplug.
pub fn eject(vol: &Volume) -> Result<()> {
    if vol.system {
        bail!("This computer runs from it");
    }
    #[cfg(target_os = "macos")]
    {
        diskutil(&["eject", &vol.mount.to_string_lossy()]).map(|_| ())
    }
    #[cfg(windows)]
    {
        let m = vol.mount.to_string_lossy();
        let letter = m.chars().next().filter(|c| c.is_ascii_alphabetic());
        let letter = letter.context("Can't eject this")?;
        powershell(&format!(
            "$i = (New-Object -ComObject Shell.Application).Namespace(17).ParseName('{letter}:'); if (-not $i) {{ throw 'Not found' }}; $i.InvokeVerb('Eject'); for ($n=0; $n -lt 20 -and (Test-Path '{letter}:\\'); $n++) {{ Start-Sleep -Milliseconds 500 }}; if (Test-Path '{letter}:\\') {{ throw 'Something is still using this drive. Close it and try again' }}"
        ))
        .map(|_| ())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    bail!("This computer can't eject drives")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_encodings() {
        assert_eq!(short_name("Backup20 A", Fs::ExFat), "Backup20 A");
        assert_eq!(
            short_name("Backup'20; A (new one)", Fs::ExFat),
            "Backup20 A"
        );
        assert_eq!(short_name("'\"$(x)", Fs::Ntfs), "x");
        assert_eq!(short_name("\u{e9}", Fs::Ntfs), "Backup");
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
        let e = "#< CLIXML\r\n<Objs><S S=\"Error\">Access denied_x000D__x000A_</S><S S=\"Error\">At line 1</S></Objs>";
        assert_eq!(plain_error(e), "Access denied");
    }

    #[test]
    fn a_disk_has_to_be_the_one_that_was_looked_at() {
        let part = |m: Option<&str>, reserved| Part {
            size: 5,
            fs: "exFAT".into(),
            label: "X".into(),
            mount: m.map(PathBuf::from),
            reserved,
        };
        let seen = Disk {
            at: "2".into(),
            size: 9,
            parts: vec![part(Some("E:"), false)],
            ..Default::default()
        };
        let now = |f: &dyn Fn(&mut Disk)| {
            let mut d = seen.clone();
            f(&mut d);
            d.changed_since(&seen)
        };
        assert!(now(&|_| {}).is_none());
        // What only administrators see doesn't matter when it's small and reserved.
        assert!(now(&|d| d.parts.push(part(None, true))).is_none());
        assert!(now(&|d| d.parts.push(part(None, false)))
            .unwrap()
            .contains("another part"));
        assert!(now(&|d| d.parts.push(part(Some("F:"), false))).is_some());
        assert!(now(&|d| d.parts.clear()).is_some());
        assert!(now(&|d| d.parts[0].label = "Y".into()).is_some());
        assert!(now(&|d| d.size = 8).is_some());
        assert!(now(&|d| d.raw = true).is_some());
    }

    #[test]
    fn property_lists() {
        let v = plist(
            "<?xml version=\"1.0\"?><!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\"><plist version=\"1.0\"><dict>\
             <key>A</key><array><dict><key>Size</key><integer>12</integer></dict></array>\
             <key>B</key><true/><key>C</key><string>x &amp; y</string></dict></plist>",
        )
        .unwrap();
        assert_eq!(v["A"][0]["Size"], 12);
        assert_eq!(v["B"], true);
        assert_eq!(v["C"], "x & y");
    }
}
