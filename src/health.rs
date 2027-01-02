//! Is a drive itself in good shape? This only ever reads. Repairing is left to the system's own
//! tools, after everything worth keeping has been copied off.

use crate::disk;
use crate::volumes::Volume;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Kinds of problems in the index: what the system says when a drive is plugged in, and what a
/// full check found.
pub const STATUS: &str = "status";
pub const HEALTH: &str = "health";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Smart {
    /// The case or the drive doesn't pass it on.
    #[default]
    Unknown,
    Fine,
    Failing,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Health {
    pub smart: Smart,
    /// What's wrong, in words.
    pub trouble: Vec<String>,
    /// Hours used, temperature and the like.
    pub facts: Vec<(String, String)>,
    /// Is the list of files on it in order? None: it wasn't or couldn't be checked.
    pub files: Option<bool>,
    /// What the system's own check said.
    pub details: String,
}

pub const FAILING: &str =
    "The drive reports that it's failing. Copy everything off it now, and don't use it again";
pub const MESSY: &str =
    "The list of files on it is damaged. Copy what's only on this drive first, then repair it";
pub const WORN: &str =
    "The drive has parts it can't read or write any more. Make sure everything on it has another \
     copy, and replace it";
/// With any of these, a drive's copies don't count as safe ones.
pub const SERIOUS: [&str; 3] = [FAILING, MESSY, WORN];
pub const UNCLEAN: &str =
    "It wasn't ejected last time, or it was in use when the computer stopped. Check its health";

impl Health {
    pub fn good(&self) -> bool {
        self.trouble.is_empty() && self.files != Some(false)
    }
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    fn say(&mut self, t: &str) {
        if !self.trouble.iter().any(|x| x == t) {
            self.trouble.push(t.into());
        }
    }
}

#[cfg(any(windows, test))]
fn letter(mount: &Path) -> Option<char> {
    let m = mount.to_string_lossy().into_owned();
    let mut c = m.chars();
    let l = c.next().filter(|c| c.is_ascii_alphabetic())?;
    (c.next() == Some(':') && c.as_str().len() <= 1).then_some(l)
}

/// What the system knows already, for each of these places. Takes a second or two, and needs no
/// permission.
#[cfg(windows)]
pub fn quick(mounts: &[PathBuf]) -> Result<Vec<(PathBuf, Health)>> {
    let letters: Vec<char> = mounts.iter().filter_map(|m| letter(m)).collect();
    if letters.is_empty() {
        return Ok(vec![]);
    }
    let list = letters
        .iter()
        .map(|l| format!("'{l}'"))
        .collect::<Vec<_>>()
        .join(",");
    let t = crate::format::powershell(&format!(
        r#"
        $link = @(Get-CimInstance Win32_LogicalDiskToPartition -ErrorAction SilentlyContinue)
        $phys = @(Get-PhysicalDisk -ErrorAction SilentlyContinue)
        $out = @({list} | ForEach-Object {{
            $l = $_
            $v = Get-Volume -DriveLetter $l -ErrorAction SilentlyContinue
            $a = @($link | Where-Object {{ $_.Dependent.DeviceID -eq "${{l}}:" }} | ForEach-Object {{ $_.Antecedent.DeviceID }})[0]
            $n = if ("$a" -match '#(\d+)') {{ $Matches[1] }} else {{ '' }}
            $p = @($phys | Where-Object {{ "$($_.DeviceId)" -eq $n }})[0]
            $null = & fsutil.exe dirty query "${{l}}:" 2>&1
            $w = @(Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='${{l}}:'" -ErrorAction SilentlyContinue)[0]
            [pscustomobject]@{{ letter="$l"; volume="$($v.HealthStatus)"; state="$($v.OperationalStatus)";
                disk="$($p.HealthStatus)"; why="$($p.OperationalStatus)"; dirty=[bool]$w.VolumeDirty;
                bus="$($p.BusType)" }}
        }})
        ConvertTo-Json -InputObject $out -Depth 4 -Compress
        "#
    ))?;
    let v: serde_json::Value = serde_json::from_str(t.trim_start_matches('\u{feff}').trim())
        .context("Can't read the drive's status")?;
    Ok(v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| {
            let text = |k: &str| x[k].as_str().unwrap_or_default();
            let m = mounts
                .iter()
                .find(|m| letter(m).is_some_and(|l| text("letter") == l.to_string()))?;
            Some((
                m.clone(),
                from_windows(
                    text("volume"),
                    text("state"),
                    text("disk"),
                    text("why"),
                    x["dirty"].as_bool() == Some(true),
                ),
            ))
        })
        .collect())
}

/// Windows' words for a volume and for the disk under it.
#[cfg(any(windows, test))]
fn from_windows(volume: &str, state: &str, disk: &str, why: &str, dirty: bool) -> Health {
    let mut h = Health::default();
    let predicted = why.contains("Predictive Failure");
    match disk {
        "Healthy" | "" | "Unknown" if !predicted => {}
        "Warning" if !predicted => h.say(
            "Windows has a warning about this drive. Check its health, and make sure everything \
             on it has another copy",
        ),
        _ => {
            h.smart = Smart::Failing;
            h.say(FAILING);
        }
    }
    let needs = ["Needed", "Spot Fix", "Full Repair", "Scan"]
        .iter()
        .any(|w| state.contains(w));
    if needs || (!["Healthy", "", "Unknown"].contains(&volume)) {
        h.files = Some(false);
        h.say(MESSY);
    } else if dirty {
        h.say(UNCLEAN);
    }
    h
}

#[cfg(target_os = "macos")]
pub fn quick(mounts: &[PathBuf]) -> Result<Vec<(PathBuf, Health)>> {
    let mut out = Vec::new();
    for m in mounts {
        let Ok(v) = crate::format::info(&m.to_string_lossy()) else {
            continue;
        };
        // A volume says nothing about the disk itself, so that one is asked as well.
        let whole = v["ParentWholeDisk"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let d = crate::format::info(&whole).unwrap_or_default();
        out.push((
            m.clone(),
            from_mac(
                d["SMARTStatus"]
                    .as_str()
                    .or(v["SMARTStatus"].as_str())
                    .unwrap_or_default(),
            ),
        ));
    }
    Ok(out)
}

#[cfg(any(target_os = "macos", test))]
fn from_mac(smart: &str) -> Health {
    let mut h = Health::default();
    match smart {
        "Verified" => h.smart = Smart::Fine,
        "" | "Not Supported" => {}
        _ => {
            h.smart = Smart::Failing;
            h.say(FAILING);
        }
    }
    h
}

/// Only for working on DITTO itself: made-up answers, to look at the windows with.
#[cfg(not(any(windows, target_os = "macos")))]
pub fn quick(mounts: &[PathBuf]) -> Result<Vec<(PathBuf, Health)>> {
    let Some(f) = std::env::var_os("DITTO_TEST_HEALTH") else {
        return Ok(vec![]);
    };
    let v: std::collections::HashMap<PathBuf, Health> = serde_json::from_slice(&std::fs::read(f)?)?;
    Ok(v.into_iter().filter(|(m, _)| mounts.contains(m)).collect())
}

// ----- room -----------------------------------------------------------------------------------

/// Room on a drive that no file in the index accounts for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hidden {
    pub size: u64,
    /// Of that, in its trash.
    pub trash: u64,
}

/// A file takes up whole blocks, of up to 1 MB each, so a little more than its size.
const BLOCK: u64 = 1 << 20;

/// Is a lot of a drive taken by something that isn't a file DITTO can see? That's its trash, or
/// room that was lost when a copy was cut off.
pub fn hidden(vol: &Volume, free: u64, files: u64, size: u64) -> Option<Hidden> {
    if vol.total == 0 || vol.system || vol.id.starts_with("folder:") {
        return None;
    }
    let used = vol.total.saturating_sub(free);
    let normal = size + files * BLOCK + vol.total / 500;
    let more = used.checked_sub(normal)?;
    if more < 1_000_000_000 {
        return None;
    }
    Some(Hidden {
        size: used - size,
        trash: trash(&vol.mount),
    })
}

/// How much is in the trash, as far as it can be read.
fn trash(mount: &Path) -> u64 {
    ["$RECYCLE.BIN", ".Trashes"]
        .iter()
        .flat_map(|t| walkdir::WalkDir::new(mount.join(t)))
        .filter_map(|e| e.ok()?.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

impl Hidden {
    pub fn why(&self) -> String {
        use crate::util::size;
        let bin = if cfg!(target_os = "macos") {
            "trash"
        } else {
            "recycle bin"
        };
        let all = size(self.size);
        if self.trash > self.size / 2 {
            format!(
                "{all} on it is taken by things that aren't in the list. {} of that is in its \
                 {bin}. Empty that, and compare again",
                size(self.trash)
            )
        } else {
            format!(
                "{all} on it is taken, but not by any file DITTO can see. Its {bin} has {}. The \
                 rest was probably lost when a copy was cut off. Check its health: a repair gives \
                 that room back",
                size(self.trash)
            )
        }
    }
}

// ----- the full check -------------------------------------------------------------------------

/// Checks the list of files with the system's own tool, in the mode that changes nothing, and
/// reads what the drive keeps about itself. Windows asks for permission first.
pub fn check(vol: &Volume) -> Result<Health> {
    if vol.id.starts_with("folder:") {
        bail!("This is a folder and not a drive");
    }
    #[cfg(windows)]
    {
        let exe = std::env::current_exe()?;
        let dir = crate::util::data_dir().join("health");
        as_admin(&exe, &dir, &vol.mount)
    }
    #[cfg(not(windows))]
    check_now(&vol.mount)
}

#[derive(Serialize, Deserialize)]
struct Job {
    mount: PathBuf,
    #[serde(default)]
    repair: bool,
}

/// Lets the system repair the list of files, and checks it again. This changes the drive: a
/// damaged file can end up shorter or gone. Only ever started by a person.
pub fn repair(vol: &Volume) -> Result<Health> {
    if vol.id.starts_with("folder:") || vol.system {
        bail!("Only a drive can be repaired here");
    }
    #[cfg(windows)]
    {
        let exe = std::env::current_exe()?;
        let dir = crate::util::data_dir().join("health");
        ask_admin(&exe, &dir, &vol.mount, true)
    }
    #[cfg(not(windows))]
    repair_now(&vol.mount)
}

/// Starts `exe`, which is DITTO, with administrator rights, and waits for its answer.
pub fn as_admin(exe: &Path, dir: &Path, mount: &Path) -> Result<Health> {
    ask_admin(exe, dir, mount, false)
}

pub fn ask_admin(exe: &Path, dir: &Path, mount: &Path, repair: bool) -> Result<Health> {
    let job = dir.join(format!("{}.json", disk::new_id()));
    let answer = job.with_extension("answer");
    let r = (|| -> Result<Health> {
        disk::write_small(
            &job,
            &serde_json::to_vec(&Job {
                mount: mount.into(),
                repair,
            })?,
        )?;
        crate::format::elevate(exe, "--drive-health", &job).map_err(|e| {
            if format!("{e:#}").contains("cancel") {
                anyhow::anyhow!("Permission wasn't given, so nothing was done")
            } else {
                e
            }
        })?;
        let r: std::result::Result<Health, String> =
            serde_json::from_slice(&std::fs::read(&answer).context("The check left no answer")?)?;
        r.map_err(|e| anyhow::anyhow!(e))
    })();
    let _ = std::fs::remove_file(&job);
    let _ = std::fs::remove_file(&answer);
    r
}

/// What the copy of DITTO with administrator rights does.
pub fn helper(job: &Path) -> Result<()> {
    let j: Job = serde_json::from_slice(&std::fs::read(job)?)?;
    let r = if j.repair {
        repair_now(&j.mount)
    } else {
        check_now(&j.mount)
    }
    .map_err(|e| format!("{e:#}"));
    disk::write_small(&job.with_extension("answer"), &serde_json::to_vec(&r)?)
}

/// The check itself, with the rights this process has.
pub fn check_now(mount: &Path) -> Result<Health> {
    let mut h = quick(&[mount.to_path_buf()])?
        .pop()
        .map(|x| x.1)
        .context("The drive isn't there any more")?;
    look_inside(mount, &mut h)?;
    Ok(h)
}

#[cfg(windows)]
fn look_inside(mount: &Path, h: &mut Health) -> Result<()> {
    use std::os::windows::process::CommandExt;
    let l = letter(mount).context("This drive has no letter")?;
    let t = crate::format::powershell(&format!(
        r#"
        $a = @(Get-CimInstance Win32_LogicalDiskToPartition | Where-Object {{ $_.Dependent.DeviceID -eq '{l}:' }} | ForEach-Object {{ $_.Antecedent.DeviceID }})[0]
        $n = if ("$a" -match '#(\d+)') {{ $Matches[1] }} else {{ '' }}
        $p = @(Get-PhysicalDisk | Where-Object {{ "$($_.DeviceId)" -eq $n }})[0]
        $c = if ($p) {{ $p | Get-StorageReliabilityCounter -ErrorAction SilentlyContinue }} else {{ $null }}
        ConvertTo-Json -Compress -InputObject ([pscustomobject]@{{ hours=$c.PowerOnHours; heat=$c.Temperature; wear=$c.Wear;
            read=$c.ReadErrorsUncorrected; write=$c.WriteErrorsUncorrected; starts=$c.StartStopCycleCount;
            kind="$($p.MediaType)"; spin=$p.SpindleSpeed }})
        "#
    ))
    .unwrap_or_default();
    let v: serde_json::Value = serde_json::from_str(t.trim()).unwrap_or_default();
    counters(&v, h);
    // Without any switch, chkdsk only looks.
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let o = std::process::Command::new(format!(r"{root}\System32\chkdsk.exe"))
        .arg(format!("{l}:"))
        .stdin(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .output()
        .context("Can't start Windows' own check")?;
    h.details = tidy(&String::from_utf8_lossy(&o.stdout));
    match o.status.code() {
        Some(0) => h.files = Some(true),
        // 2: it would clean up, but that takes a repair. Nothing is lost.
        Some(2) => h.files = Some(true),
        _ => {
            h.files = Some(false);
            h.say(MESSY);
        }
    }
    Ok(())
}

/// The repair itself, with the rights this process has.
pub fn repair_now(mount: &Path) -> Result<Health> {
    let said = mend(mount)?;
    let mut h = check_now(mount)?;
    h.details = format!("The repair:\n{said}\n\nThe check after it:\n{}", h.details);
    Ok(h)
}

#[cfg(windows)]
fn mend(mount: &Path) -> Result<String> {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let l = letter(mount).context("This drive has no letter")?;
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    // /x closes the drive first, so nothing is writing to it meanwhile.
    let mut c = Command::new(format!(r"{root}\System32\chkdsk.exe"))
        .arg(format!("{l}:"))
        .args(["/f", "/x"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn()
        .context("Can't start Windows' repair")?;
    // It may ask whether to keep what it finds as files. Yes: nothing is thrown away.
    if let Some(mut i) = c.stdin.take() {
        let _ = i.write_all(b"Y\r\n");
    }
    let o = c.wait_with_output()?;
    let t = tidy(&String::from_utf8_lossy(&o.stdout));
    // 0: nothing to do. 1: repaired. 2: cleaned up.
    match o.status.code() {
        Some(0..=2) => Ok(t),
        _ => bail!("Windows couldn't repair it. It said:\n{t}"),
    }
}

#[cfg(target_os = "macos")]
fn mend(mount: &Path) -> Result<String> {
    let info = crate::format::info(&mount.to_string_lossy())?;
    let at = info["DeviceIdentifier"]
        .as_str()
        .context("The drive isn't there any more")?;
    let o = std::process::Command::new("/usr/sbin/diskutil")
        .args(["repairVolume", at])
        .output()
        .context("Can't start macOS' repair")?;
    open_again(at);
    let t = tidy(&format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    ));
    if !o.status.success() {
        bail!("macOS couldn't repair it. It said:\n{t}");
    }
    Ok(t)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn mend(_: &Path) -> Result<String> {
    bail!("This computer can't do that")
}

/// Pieces that a repair found and that belong to no file any more. Windows keeps them in
/// `FOUND.000` and so on.
pub fn is_piece(path: &str) -> bool {
    let top = path.split('/').next().unwrap_or_default();
    top.is_ascii()
        && top.len() == 9
        && top[..6].eq_ignore_ascii_case("FOUND.")
        && top[6..].bytes().all(|b| b.is_ascii_digit())
}

/// What a drive counts about itself. Nothing is nothing: many cases pass none of it on.
#[cfg(any(windows, test))]
fn counters(v: &serde_json::Value, h: &mut Health) {
    use crate::util::count;
    let n = |k: &str| v[k].as_u64();
    let any = ["hours", "read", "write", "starts"]
        .iter()
        .any(|k| n(k).is_some_and(|x| x > 0));
    if any && h.smart == Smart::Unknown {
        h.smart = Smart::Fine;
    }
    if let Some(x) = n("hours").filter(|x| *x > 0) {
        h.facts
            .push(("Used for".into(), format!("{} hours", count(x))));
    }
    if let Some(x) = n("heat").filter(|x| *x > 0 && *x < 120) {
        h.facts.push(("Temperature".into(), format!("{x} °C")));
        if x >= 60 && v["kind"] != "SSD" {
            h.say("The drive is very hot. Let it cool down, and give it more air");
        }
    }
    if let Some(x) = n("starts").filter(|x| *x > 0) {
        h.facts
            .push(("Started".into(), format!("{} times", count(x))));
    }
    if let Some(x) = n("wear").filter(|x| *x > 0 && *x <= 100) {
        h.facts.push(("Worn".into(), format!("{x}%")));
        if x >= 90 {
            h.say("The drive is nearly worn out. Replace it soon");
        }
    }
    for (k, what) in [("read", "read"), ("write", "write")] {
        if let Some(x) = n(k) {
            h.facts
                .push((format!("Parts it couldn't {what}"), count(x)));
            if x > 0 {
                h.say(WORN);
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn look_inside(mount: &Path, h: &mut Health) -> Result<()> {
    let info = crate::format::info(&mount.to_string_lossy())?;
    let at = info["DeviceIdentifier"]
        .as_str()
        .context("The drive isn't there any more")?;
    // This only looks. It closes the drive for a moment and opens it again.
    let o = std::process::Command::new("/usr/sbin/diskutil")
        .args(["verifyVolume", at])
        .output()
        .context("Can't start macOS' own check")?;
    let t = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    h.details = tidy(&t);
    if o.status.success() {
        h.files = Some(true);
    } else if t.contains("-69673")
        || t.contains("unable to unmount")
        || t.contains("Unable to unmount")
    {
        bail!("Something is using this drive. Close it and try again");
    } else {
        h.files = Some(false);
        h.say(MESSY);
    }
    // A damaged one may not open by itself any more.
    open_again(at);
    Ok(())
}

/// Opens a drive after macOS closed it, and waits until it's there. That can take a moment.
#[cfg(target_os = "macos")]
fn open_again(at: &str) {
    for _ in 0..20 {
        let _ = std::process::Command::new("/usr/sbin/diskutil")
            .args(["mount", at])
            .output();
        let there = crate::format::info(at).is_ok_and(|i| {
            i["MountPoint"]
                .as_str()
                .is_some_and(|m| !m.is_empty() && Path::new(m).is_dir())
        });
        if there {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn look_inside(_: &Path, h: &mut Health) -> Result<()> {
    h.files = None;
    Ok(())
}

/// The last lines that say something, without the counting up.
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn tidy(t: &str) -> String {
    let v: Vec<&str> = t
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.contains("percent complete") && !l.contains('%'))
        .collect();
    // What's wrong comes first, and there can be thousands of lines of it.
    if v.len() > 100 {
        let (a, b) = (&v[..75], &v[v.len() - 20..]);
        return format!("{}\n…\n{}", a.join("\n"), b.join("\n"));
    }
    v.join("\n")
}

/// The lines in which the system names what's wrong, without what it always says.
pub fn findings(details: &str) -> Vec<String> {
    const USUAL: [&str; 26] = [
        "the repair:",
        "the check after it:",
        "the type of the file system",
        "insufficient storage available",
        "other shadow copy data",
        "volume serial number",
        "volume label is",
        "volume dismounted",
        "windows is verifying",
        "file and folder verification is complete",
        "windows has scanned",
        "windows has made corrections",
        "windows has checked",
        "windows has found errors",
        "windows found errors",
        "because disk checking was run without",
        "you must run disk checking",
        "no further action",
        "total disk space",
        "in bad sectors",
        "in use by the system",
        "available on disk",
        "in each allocation unit",
        "total allocation units",
        "allocation units available",
        "the volume is in use by another process",
    ];
    let usual = |l: &str| {
        let l = l.to_lowercase();
        USUAL.iter().any(|u| l.contains(u))
            || l.starts_with("might report errors")
            || (l.contains(" kb in ") && (l.contains(" files") || l.contains(" indexes")))
    };
    let mut out: Vec<String> = Vec::new();
    for l in details.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if !usual(l) && !out.iter().any(|o| o == l) {
            out.push(l.into());
        }
    }
    out
}

/// Keeps what the system said about a drive, newest first, so it can be looked up later.
pub fn keep_text(dir: &Path, name: &str, when: &str, h: &Health) -> Result<PathBuf> {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " _-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    std::fs::create_dir_all(dir)?;
    let p = dir.join(format!("{safe}.txt"));
    let old = std::fs::read_to_string(&p).unwrap_or_default();
    let mut t = format!("===== {name}, {when} =====\n");
    for x in &h.trouble {
        t += &format!("DITTO: {x}\n");
    }
    t += &format!("{}\n\n{old}", h.details);
    let end = t.char_indices().nth(100_000).map_or(t.len(), |c| c.0);
    std::fs::write(&p, &t[..end])?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_windows_says() {
        let w = from_windows;
        assert!(w("Healthy", "OK", "Healthy", "OK", false).good());
        // A case that says nothing isn't a healthy drive, but it isn't a problem either.
        let h = w("", "", "", "", false);
        assert!(h.good() && h.smart == Smart::Unknown);
        assert_eq!(w("Healthy", "OK", "Healthy", "OK", true).trouble, [UNCLEAN]);
        assert_eq!(
            w("Warning", "Full Repair Needed", "Healthy", "OK", true).trouble,
            [MESSY]
        );
        assert_eq!(
            w("Healthy", "Scan Needed", "Healthy", "OK", false).files,
            Some(false)
        );
        for (d, y) in [
            ("Unhealthy", "OK"),
            ("Warning", "Predictive Failure"),
            ("Healthy", "Predictive Failure"),
        ] {
            let h = w("Healthy", "OK", d, y, false);
            assert_eq!(
                (h.smart, &h.trouble[..]),
                (Smart::Failing, &[FAILING.into()][..])
            );
        }
        assert!(!w("Healthy", "OK", "Warning", "Starting", false).good());
        assert_eq!(from_mac("Verified").smart, Smart::Fine);
        assert_eq!(from_mac("Not Supported").smart, Smart::Unknown);
        assert_eq!(from_mac("Failing").smart, Smart::Failing);
    }

    #[test]
    fn what_a_drive_counts() {
        let go = |v| {
            let mut h = Health::default();
            counters(&v, &mut h);
            h
        };
        let h = go(json!({"hours": null, "heat": 0, "wear": 0, "read": null, "write": null}));
        assert!(h.good() && h.facts.is_empty() && h.smart == Smart::Unknown);
        let h = go(json!({"hours": 12000, "heat": 35, "read": 0, "write": 0, "kind": "HDD"}));
        assert!(h.good() && h.smart == Smart::Fine);
        assert_eq!(h.facts[0].1, "12,000 hours");
        assert!(!go(json!({"hours": 1, "read": 3})).good());
        assert!(!go(json!({"heat": 66, "kind": "HDD"})).good());
        assert!(!go(json!({"wear": 95})).good());
    }

    #[test]
    fn room_that_nothing_accounts_for() {
        let d = tempfile::tempdir().unwrap();
        let v = Volume {
            total: 3_000_600_000_000,
            id: "disk".into(),
            ..crate::volumes::folder(d.path())
        };
        // Many small files take more room than their size, and that's normal.
        assert_eq!(hidden(&v, 7_500_000_000, 172_459, 2_890_900_000_000), None);
        assert_eq!(hidden(&v, 68_100_000_000, 3_604, 2_929_000_000_000), None);
        let h = hidden(&v, 429_800_000_000, 3_582, 2_438_100_000_000).unwrap();
        assert_eq!(h.size / 1_000_000_000, 132);
        assert!(h.why().contains("cut off"), "{}", h.why());
        let bin = d.path().join("$RECYCLE.BIN/S-1");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("a"), [0; 99]).unwrap();
        assert_eq!(trash(d.path()), 99);
        let h = Hidden {
            size: 100,
            trash: 99,
        };
        assert!(h.why().contains("Empty that"));
        // A folder isn't a drive, so its size says nothing.
        assert_eq!(hidden(&crate::volumes::folder(d.path()), 0, 0, 0), None);
    }

    #[test]
    fn only_what_is_wrong_is_named() {
        let t = "The type of the file system is exFAT.\nVolume Serial Number is E4BD-9CAE\n\
                 Windows is verifying files and folders...\n\
                 Corruption was found while examining files in directory \\A (12).\n\
                 Corruption was found while examining files in directory \\A (12).\n\
                 File and folder verification is complete.\n904960 KB total disk space.\n\
                 24480 KB in 4 files.\n96 KB in 3 indexes.\n";
        assert_eq!(
            findings(t),
            ["Corruption was found while examining files in directory \\A (12)."]
        );
        let d = tempfile::tempdir().unwrap();
        let h = Health {
            details: t.into(),
            ..Default::default()
        };
        keep_text(d.path(), "Backup/1 A", "one", &h).unwrap();
        let p = keep_text(d.path(), "Backup/1 A", "two", &h).unwrap();
        let s = std::fs::read_to_string(&p).unwrap();
        assert!(s.find("two").unwrap() < s.find("one").unwrap());
        assert!(p.ends_with("Backup_1 A.txt"));
    }

    #[test]
    fn pieces_of_a_repair() {
        for p in ["FOUND.000", "FOUND.000/FILE0000.CHK", "found.012/a"] {
            assert!(is_piece(p), "{p}");
        }
        for p in [
            "FOUND.00",
            "FOUND.mov",
            "a/FOUND.000",
            "Founder00",
            "FOUNDé00",
        ] {
            assert!(!is_piece(p), "{p}");
        }
    }

    #[test]
    fn letters() {
        let l = |p: &str| letter(Path::new(p));
        assert_eq!(l("E:\\"), Some('E'));
        assert_eq!(l("E:"), Some('E'));
        for p in ["E:\\folder", "/Volumes/X", "", "';x"] {
            assert_eq!(l(p), None, "{p}");
        }
        assert_eq!(
            tidy("a\r\n10 percent completed.\r20 percent completed..\r\nb\n"),
            "a\nb"
        );
    }
}
