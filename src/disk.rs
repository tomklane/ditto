//! The disk itself: which physical drive a volume is on, the label file DITTO leaves on it, and
//! reads that come from the disk instead of the computer's memory.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// DITTO's own folder at the top of a backup drive: the label and checksum lists.
pub const OWN_DIR: &str = "_ditto";
/// Files waiting to be erased. Never indexed, so nothing in it can count as a backup.
pub const HOLD_DIR: &str = "_ditto_ready_to_delete";
/// Copies are written under this ending until they pass their check.
pub const PART: &str = ".ditto-part";

// ----- labels ---------------------------------------------------------------------------------

/// A small file that says which disk this is. Docks often hide a disk's serial number, and a
/// cloned disk looks the same as its original.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Label {
    pub id: String,
    pub name: String,
}

pub fn new_id() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("the system has no random numbers");
    hex(&b)
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

pub fn label_path(mount: &Path) -> PathBuf {
    mount.join(OWN_DIR).join("label.json")
}

pub fn read_label(mount: &Path) -> Option<Label> {
    let l: Label = serde_json::from_slice(&fs::read(label_path(mount)).ok()?).ok()?;
    (l.id.len() == 32).then_some(l)
}

pub fn write_label(mount: &Path, label: &Label) -> Result<()> {
    write_small(
        &label_path(mount),
        serde_json::to_string_pretty(label)?.as_bytes(),
    )?;
    if read_label(mount).as_ref() != Some(label) {
        bail!("The label didn't save on {}", mount.display());
    }
    Ok(())
}

/// Writes one of DITTO's own small files whole, or not at all.
pub fn write_small(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().context("No folder")?;
    fs::create_dir_all(dir).with_context(|| format!("Can't create {}", dir.display()))?;
    let tmp = path.with_extension("tmp");
    let mut f = File::create(&tmp).with_context(|| format!("Can't write {}", path.display()))?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)?;
    Ok(())
}

// ----- reading from the disk itself -----------------------------------------------------------

/// Big enough for any disk's sector size.
const ALIGN: usize = 4096;

/// A buffer that starts on a sector boundary, as reads that skip the cache require.
pub struct Buf {
    data: Vec<u8>,
    at: usize,
    len: usize,
}

impl Buf {
    pub fn new(len: usize) -> Buf {
        let len = len.next_multiple_of(ALIGN);
        let data = vec![0u8; len + ALIGN];
        let at = data.as_ptr().align_offset(ALIGN);
        Buf { data, at, len }
    }
}

impl std::ops::Deref for Buf {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.data[self.at..self.at + self.len]
    }
}

impl std::ops::DerefMut for Buf {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.data[self.at..self.at + self.len]
    }
}

/// Opens a file so that reads come from the disk, not from a copy the computer still has in
/// memory. Without this, a check right after a write could pass on data that never reached the
/// disk. Reads must use a whole [`Buf`].
#[cfg(windows)]
pub fn open_uncached(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_NO_BUFFERING, FILE_FLAG_SEQUENTIAL_SCAN,
    };
    OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_NO_BUFFERING | FILE_FLAG_SEQUENTIAL_SCAN)
        .open(path)
}

#[cfg(target_os = "macos")]
pub fn open_uncached(path: &Path) -> std::io::Result<File> {
    use std::os::fd::AsRawFd;
    let f = File::open(path)?;
    let len = f.metadata()?.len() as usize;
    // SAFETY: plain calls on an open file; the mapping is only used to drop cached pages.
    unsafe {
        if len > 0 {
            let p = libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                f.as_raw_fd(),
                0,
            );
            if p != libc::MAP_FAILED {
                libc::msync(p, len, libc::MS_INVALIDATE);
                libc::munmap(p, len);
            }
        }
        libc::fcntl(f.as_raw_fd(), libc::F_NOCACHE, 1);
    }
    Ok(f)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn open_uncached(path: &Path) -> std::io::Result<File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    if let Ok(f) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECT)
        .open(path)
    {
        return Ok(f);
    }
    // Some file systems have no direct reads; ask for the cached pages to be dropped instead.
    let f = File::open(path)?;
    // SAFETY: a plain call on an open file.
    unsafe { libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
    Ok(f)
}

/// Creates a new file for a copy. Fails if the name is taken: nothing is ever written over.
pub fn create_new(path: &Path) -> std::io::Result<File> {
    let f = OpenOptions::new().write(true).create_new(true).open(path)?;
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: a plain call on an open file.
        unsafe { libc::fcntl(f.as_raw_fd(), libc::F_NOCACHE, 1) };
    }
    Ok(f)
}

/// What's in a folder. Some drivers, such as those that let Windows read a Mac drive, answer "there
/// are no more files" for an empty folder, which isn't an error.
pub fn list(dir: &Path) -> std::io::Result<Vec<std::io::Result<fs::DirEntry>>> {
    match fs::read_dir(dir) {
        Ok(r) => {
            let mut v = Vec::new();
            for e in r {
                let bad = e.is_err();
                if !matches!(&e, Err(e) if no_more(e)) {
                    v.push(e);
                }
                // A drive that vanished repeats the same error for ever.
                if bad {
                    break;
                }
            }
            Ok(v)
        }
        Err(e) if no_more(&e) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Windows' ERROR_NO_MORE_FILES.
fn no_more(e: &std::io::Error) -> bool {
    cfg!(windows) && e.raw_os_error() == Some(18)
}

/// Files at least this big are written past the computer's memory.
const BIG: u64 = 32 << 20;

/// A copy that's being written. Windows takes data faster than a drive can write it, and keeps
/// the rest in memory, up to many gigabytes. Stopping then has to wait for all of that to reach
/// the drive, and so does everything else. So big files go straight to the drive instead. On a
/// Mac every file opened by [`create_new`] does.
pub struct Out {
    file: File,
    at: u64,
    #[cfg(windows)]
    straight: Option<(File, Buf)>,
}

impl Out {
    /// `size`: how big it's going to be, as far as is known.
    pub fn create(path: &Path, size: u64) -> std::io::Result<Out> {
        let file = create_new(path)?;
        #[cfg(not(windows))]
        let _ = size >= BIG;
        #[cfg(windows)]
        let straight = {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_NO_BUFFERING;
            let f = (size >= BIG).then(|| {
                OpenOptions::new()
                    .write(true)
                    .custom_flags(FILE_FLAG_NO_BUFFERING)
                    .open(path)
            });
            // Without it the copy is just as good, only slower to stop.
            f.and_then(|f| f.ok()).map(|f| (f, Buf::new(4 << 20)))
        };
        Ok(Out {
            file,
            at: 0,
            #[cfg(windows)]
            straight,
        })
    }

    #[cfg(not(windows))]
    pub fn write(&mut self, d: &[u8]) -> std::io::Result<()> {
        use std::io::Write;
        self.file.write_all(d)?;
        self.at += d.len() as u64;
        Ok(())
    }

    #[cfg(windows)]
    pub fn write(&mut self, mut d: &[u8]) -> std::io::Result<()> {
        use std::os::windows::fs::FileExt;
        // Only whole sectors can go straight to the drive. What's left at the end can't.
        while self.at % ALIGN as u64 == 0 && d.len() >= ALIGN {
            let Some((f, buf)) = &mut self.straight else {
                break;
            };
            let n = d.len().min(buf.len()) / ALIGN * ALIGN;
            buf[..n].copy_from_slice(&d[..n]);
            let done = f.seek_write(&buf[..n], self.at)?;
            self.at += done as u64;
            d = &d[done..];
            if done == 0 {
                return Err(std::io::ErrorKind::WriteZero.into());
            }
        }
        while !d.is_empty() {
            let done = self.file.seek_write(d, self.at)?;
            self.at += done as u64;
            d = &d[done..];
            if done == 0 {
                return Err(std::io::ErrorKind::WriteZero.into());
            }
        }
        Ok(())
    }

    /// Everything is on the drive after this.
    pub fn finish(self, modified: impl FnOnce(&File) -> Result<()>) -> Result<()> {
        #[cfg(windows)]
        drop(self.straight);
        modified(&self.file)?;
        self.file.sync_all()?;
        Ok(())
    }
}

/// Moves a file or folder without ever replacing something that's already there.
pub fn move_new(from: &Path, to: &Path) -> Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        // Changing only the capitals of a name finds itself on most disks.
        let same = from.parent() == to.parent()
            && from.file_name().map(|n| n.to_string_lossy().to_lowercase())
                == to.file_name().map(|n| n.to_string_lossy().to_lowercase());
        if !same {
            bail!("Something is already at {}", to.display());
        }
    }
    move_exclusive(from, to)
        .with_context(|| format!("Can't move {} to {}", from.display(), to.display()))
}

#[cfg(windows)]
fn move_exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
    let wide = |p: &Path| -> std::io::Result<Vec<u16>> {
        // The \\?\ form has no 260-character limit.
        let p = std::path::absolute(p)?;
        let s: Vec<u16> = p.as_os_str().encode_wide().collect();
        let t = p.to_string_lossy();
        let pre = if t.starts_with(r"\\?\") {
            ""
        } else if t.starts_with(r"\\") {
            r"\\?\UNC"
        } else {
            r"\\?\"
        };
        let s = if pre.ends_with("UNC") {
            &s[1..]
        } else {
            &s[..]
        };
        Ok(pre
            .encode_utf16()
            .chain(s.iter().copied())
            .chain([0])
            .collect())
    };
    let (a, b) = (wide(from)?, wide(to)?);
    // Without MOVEFILE_REPLACE_EXISTING or MOVEFILE_COPY_ALLOWED this can only rename.
    // SAFETY: both strings end in NUL and outlive the call.
    if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn move_exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let a = CString::new(from.as_os_str().as_bytes())?;
    let b = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both strings end in NUL and outlive the call.
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) } == 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    // exFAT and some others don't support the exclusive form; the check above has to do.
    match e.raw_os_error() {
        Some(libc::ENOTSUP) | Some(libc::EINVAL) => fs::rename(from, to),
        // Only the capitals change.
        Some(libc::EEXIST) if from.parent() == to.parent() => fs::rename(from, to),
        _ => Err(e),
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn move_exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)
}

// ----- physical drives ------------------------------------------------------------------------

/// An ID for the physical drive a volume is on, or empty when it can't be told (a network share,
/// for example). Two partitions on one drive give the same ID.
#[cfg(windows)]
pub fn physical(mount: &Path) -> String {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Ioctl::*;
    use windows_sys::Win32::System::IO::DeviceIoControl;

    const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;

    fn open(name: &str) -> Option<File> {
        use std::os::windows::fs::OpenOptionsExt;
        OpenOptions::new()
            .access_mode(0)
            .share_mode(7)
            .open(name)
            .ok()
    }
    fn ask(f: &File, code: u32, out: &mut [u64]) -> bool {
        let mut n = 0u32;
        // SAFETY: `out` is writable for the length given and aligned for every reply used here.
        unsafe {
            DeviceIoControl(
                f.as_raw_handle() as _,
                code,
                std::ptr::null(),
                0,
                out.as_mut_ptr().cast(),
                std::mem::size_of_val(out) as u32,
                &mut n,
                std::ptr::null_mut(),
            ) != 0
        }
    }
    let m = mount.to_string_lossy();
    let letter = m.trim_start_matches(r"\\?\");
    if letter.len() < 2 || letter.as_bytes()[1] != b':' {
        return String::new();
    }
    let Some(v) = open(&format!(r"\\.\{}", &letter[..2])) else {
        return String::new();
    };
    let mut out = vec![0u64; 512];
    if !ask(&v, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &mut out) {
        return String::new();
    }
    // SAFETY: the call filled in the header and that many extents, checked against the buffer.
    let numbers: Vec<u32> = unsafe {
        let e = &*(out.as_ptr().cast::<VOLUME_DISK_EXTENTS>());
        let n = (e.NumberOfDiskExtents as usize).min(32);
        std::slice::from_raw_parts(e.Extents.as_ptr(), n)
            .iter()
            .map(|x| x.DiskNumber)
            .collect()
    };
    let mut ids = Vec::new();
    for n in numbers {
        let Some(d) = open(&format!(r"\\.\PhysicalDrive{n}")) else {
            return String::new();
        };
        let mut out = vec![0u64; 4096];
        if !ask(&d, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, &mut out) {
            return String::new();
        }
        // SAFETY: the call filled in the header; which part of the union is set is in the style.
        let id = unsafe {
            let l = &*(out.as_ptr().cast::<DRIVE_LAYOUT_INFORMATION_EX>());
            if l.PartitionStyle == PARTITION_STYLE_GPT as u32 {
                let g = l.Anonymous.Gpt.DiskId;
                format!(
                    "{:08x}{:04x}{:04x}{}",
                    g.data1,
                    g.data2,
                    g.data3,
                    hex(&g.data4)
                )
            } else if l.PartitionStyle == PARTITION_STYLE_MBR as u32
                && l.Anonymous.Mbr.Signature != 0
            {
                format!("{:08x}", l.Anonymous.Mbr.Signature)
            } else {
                return String::new();
            }
        };
        ids.push(id);
    }
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        String::new()
    } else {
        format!("win:{}", ids.join("+"))
    }
}

#[cfg(target_os = "macos")]
pub fn physical(mount: &Path) -> String {
    let ask = |args: &[&str], p: &std::ffi::OsStr| -> String {
        std::process::Command::new("/usr/sbin/diskutil")
            .args(args)
            .arg(p)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    };
    let info = ask(&["info", "-plist"], mount.as_os_str());
    // An APFS volume lives in a container; the store is the real partition.
    let part = plist_strings(&info, "APFSPhysicalStore")
        .into_iter()
        .next()
        .or_else(|| plist_strings(&info, "ParentWholeDisk").into_iter().next());
    let Some(part) = part else {
        return String::new();
    };
    // "disk4s2" is on "disk4".
    let whole = match part.get(4..).and_then(|r| r.find('s')) {
        Some(i) if part.starts_with("disk") => part[..4 + i].to_string(),
        _ => part,
    };
    let list = ask(&["list", "-plist"], whole.as_ref());
    let mut ids = plist_strings(&list, "DiskUUID");
    if ids.is_empty() {
        ids = plist_strings(&list, "VolumeUUID");
    }
    if ids.is_empty() {
        return String::new();
    }
    ids.sort();
    ids.dedup();
    let h = xxhash_rust::xxh3::xxh3_128(ids.join(",").as_bytes());
    format!("mac:{h:032x}")
}

/// Values of every `<key>name</key><string>…</string>` in a property list.
#[cfg(any(target_os = "macos", test))]
fn plist_strings(s: &str, key: &str) -> Vec<String> {
    let tag = format!("<key>{key}</key>");
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find(&tag) {
        rest = &rest[i + tag.len()..];
        let t = rest.trim_start();
        if let Some(v) = t.strip_prefix("<string>") {
            if let Some(e) = v.find("</string>") {
                out.push(v[..e].to_string());
            }
        }
    }
    out
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn physical(_mount: &Path) -> String {
    String::new()
}

// ----- staying awake --------------------------------------------------------------------------

/// Keeps the computer from going to sleep while it exists.
pub struct Awake {
    #[cfg(target_os = "macos")]
    child: Option<std::process::Child>,
}

impl Awake {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Awake {
        #[cfg(windows)]
        // SAFETY: only sets a flag for this thread.
        unsafe {
            use windows_sys::Win32::System::Power::*;
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
        }
        Awake {
            #[cfg(target_os = "macos")]
            child: std::process::Command::new("/usr/bin/caffeinate")
                .args(["-i", "-m", "-w", &std::process::id().to_string()])
                .spawn()
                .ok(),
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        #[cfg(windows)]
        // SAFETY: clears the flag set above, on the same thread.
        unsafe {
            use windows_sys::Win32::System::Power::*;
            SetThreadExecutionState(ES_CONTINUOUS);
        }
        #[cfg(target_os = "macos")]
        if let Some(c) = &mut self.child {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn uncached_reads_match_what_was_written() {
        let t = tempfile::tempdir().unwrap();
        for len in [0usize, 1, 4095, 4096, 1_000_003] {
            let p = t.path().join(format!("f{len}"));
            let data: Vec<u8> = (0..len).map(|i| (i * 7 % 251) as u8).collect();
            let mut f = create_new(&p).unwrap();
            f.write_all(&data).unwrap();
            f.sync_all().unwrap();
            drop(f);
            let mut f = open_uncached(&p).unwrap();
            let mut buf = Buf::new(1 << 16);
            let mut got = Vec::new();
            loop {
                let n = f.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
                if n < buf.len() {
                    break;
                }
            }
            assert!(got == data, "{len} bytes");
        }
    }

    #[test]
    fn the_end_of_a_list_is_not_an_error() {
        let t = tempfile::tempdir().unwrap();
        assert!(list(t.path()).unwrap().is_empty());
        fs::write(t.path().join("a"), "a").unwrap();
        assert_eq!(list(t.path()).unwrap().len(), 1);
        assert!(list(&t.path().join("gone")).is_err());
        let e = |n| no_more(&std::io::Error::from_raw_os_error(n));
        assert_eq!(e(18), cfg!(windows));
        assert!(!e(5) && !e(21));
    }

    #[test]
    fn a_big_copy_is_the_same_whatever_its_size() {
        let t = tempfile::tempdir().unwrap();
        for (len, piece) in [
            (BIG as usize, 8 << 20),
            (BIG as usize + 1, 8 << 20),
            (BIG as usize + 12_345, 8 << 20),
            // Pieces that don't end where a sector does.
            (BIG as usize + 777, 1_000_001),
            (BIG as usize + 777, 4096 * 3 + 5),
            (5000, 4096),
            (0, 1),
        ] {
            let p = t.path().join(format!("f{len}-{piece}"));
            let data: Vec<u8> = (0..len).map(|i| (i * 7 % 251) as u8).collect();
            let mut o = Out::create(&p, len as u64).unwrap();
            for d in data.chunks(piece) {
                o.write(d).unwrap();
            }
            o.finish(|_| Ok(())).unwrap();
            assert!(fs::read(&p).unwrap() == data, "{len} bytes by {piece}");
            fs::remove_file(&p).unwrap();
        }
    }

    #[test]
    fn nothing_is_ever_written_over() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        fs::write(&a, b"a").unwrap();
        fs::write(&b, b"b").unwrap();
        assert!(create_new(&b).is_err());
        assert!(move_new(&a, &b).is_err());
        assert_eq!(fs::read(&b).unwrap(), b"b");
        assert_eq!(fs::read(&a).unwrap(), b"a");
        move_new(&a, &t.path().join("A")).unwrap();
        move_new(&t.path().join("A"), &t.path().join("c")).unwrap();
        assert_eq!(fs::read(t.path().join("c")).unwrap(), b"a");
    }

    #[test]
    fn labels_survive() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(read_label(t.path()), None);
        let l = Label {
            id: new_id(),
            name: "Backup19 A".into(),
        };
        write_label(t.path(), &l).unwrap();
        assert_eq!(read_label(t.path()), Some(l));
        assert_ne!(new_id(), new_id());
        assert_eq!(unhex(&hex(&[0, 9, 255])), Some(vec![0, 9, 255]));
    }

    #[test]
    fn property_lists() {
        let s = "<dict><key>A</key>\n <string>one</string><key>B</key><integer>1</integer><key>A</key><string>two</string></dict>";
        assert_eq!(plist_strings(s, "A"), ["one", "two"]);
        assert!(plist_strings(s, "B").is_empty());
    }

    /// The computer's own disk has to be recognised, or no backup would ever count.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn this_computers_disk_has_an_id() {
        let m = if cfg!(windows) { "C:\\" } else { "/" };
        let id = physical(Path::new(m));
        eprintln!("{m} is on {id}");
        assert!(id.len() > 8, "{id:?}");
        assert_eq!(id, physical(Path::new(m)));
    }
}
