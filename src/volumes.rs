//! What's plugged in right now, and how to recognise it later.

use crate::disk;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    pub mount: PathBuf,
    pub label: String,
    pub fs: String,
    pub total: u64,
    pub free: u64,
    /// The disk's own ID. A sector-by-sector clone has the same one as its original.
    pub id: String,
    /// The disk the computer runs from.
    pub system: bool,
    /// The ID in DITTO's label file, if the disk has one.
    pub label_id: String,
    /// The physical drive, so two partitions on one drive are never counted as two.
    pub disk: String,
}

/// Looks up mounted drives. Keeps slow ID lookups between calls while a drive stays mounted.
#[derive(Default)]
pub struct Finder {
    ids: HashMap<(PathBuf, u64, String), (String, String)>,
}

impl Finder {
    pub fn list(&mut self) -> Vec<Volume> {
        let disks = sysinfo::Disks::new_with_refreshed_list();
        let mut out: Vec<Volume> = Vec::new();
        let mut keep = HashMap::new();
        for d in disks.list() {
            let mount = d.mount_point().to_path_buf();
            let m = mount.to_string_lossy();
            if cfg!(target_os = "macos")
                && m != "/"
                && (!m.starts_with("/Volumes/") || m.starts_with("/Volumes/.timemachine"))
            {
                continue;
            }
            if cfg!(target_os = "linux")
                && !(m.starts_with("/media/") || m.starts_with("/run/media/"))
            {
                continue;
            }
            if d.total_space() == 0 || out.iter().any(|v| v.mount == mount) {
                continue;
            }
            let mut label = d.name().to_string_lossy().into_owned();
            if label.is_empty() || label.starts_with("/dev/") {
                label = mount
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| m.trim_end_matches(['\\', '/']).to_string());
            }
            let key = (mount.clone(), d.total_space(), label.clone());
            let (id, disk) = self.ids.get(&key).cloned().unwrap_or_else(|| {
                (
                    volume_id(&mount).unwrap_or_default(),
                    disk::physical(&mount),
                )
            });
            keep.insert(key, (id.clone(), disk.clone()));
            out.push(Volume {
                system: is_system(&mount),
                label_id: disk::read_label(&mount).map(|l| l.id).unwrap_or_default(),
                disk,
                mount,
                label,
                fs: d.file_system().to_string_lossy().into_owned(),
                total: d.total_space(),
                free: d.available_space(),
                id,
            });
        }
        // For looking at the window during development: folders that stand in for disks. Left out of
        // released versions, where a folder must never pass for a disk.
        #[cfg(debug_assertions)]
        if let Some(d) = std::env::var_os("DITTO_TEST_DRIVES") {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                let (mount, label) = (e.path(), e.file_name().to_string_lossy().into_owned());
                out.push(Volume {
                    label_id: disk::read_label(&mount).map(|l| l.id).unwrap_or_default(),
                    id: format!("test:{label}"),
                    disk: format!("test:{label}"),
                    fs: "exfat".into(),
                    total: 3_000_592_982_016,
                    free: 1_200_000_000_000,
                    label,
                    ..folder(&mount)
                });
            }
        }
        // Forget drives that were unplugged, so a different disk at the same path is looked up.
        self.ids = keep;
        out.sort_by(|a, b| (a.system, &a.mount).cmp(&(b.system, &b.mount)));
        out
    }
}

/// Free space right now.
pub fn free(mount: &Path) -> Option<u64> {
    sysinfo::Disks::new_with_refreshed_list()
        .list()
        .iter()
        .find(|d| d.mount_point() == mount)
        .map(|d| d.available_space())
}

fn is_system(mount: &Path) -> bool {
    if cfg!(windows) {
        let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        mount
            .to_string_lossy()
            .to_uppercase()
            .starts_with(&sys.to_uppercase())
    } else {
        mount == Path::new("/")
    }
}

#[cfg(windows)]
fn volume_id(mount: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;
    let mut root: Vec<u16> = mount.as_os_str().encode_wide().collect();
    if root.last() != Some(&(b'\\' as u16)) {
        root.push(b'\\' as u16);
    }
    root.push(0);
    let mut serial = 0u32;
    // SAFETY: `root` is NUL-terminated and outlives the call; unused outputs are null.
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            std::ptr::null_mut(),
            0,
            &mut serial,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    (ok != 0).then(|| format!("win:{serial:08X}"))
}

#[cfg(target_os = "macos")]
fn volume_id(mount: &Path) -> Option<String> {
    let out = std::process::Command::new("/usr/sbin/diskutil")
        .args(["info", "-plist"])
        .arg(mount)
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).into_owned();
    let at = s.find("<key>VolumeUUID</key>")?;
    let rest = &s[at..];
    let a = rest.find("<string>")? + 8;
    let b = rest.find("</string>")?;
    (a < b).then(|| format!("mac:{}", &rest[a..b]))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn volume_id(mount: &Path) -> Option<String> {
    Some(format!("path:{}", mount.display()))
}

/// A plain folder treated as a drive (a network share, or part of a disk).
pub fn folder(path: &Path) -> Volume {
    Volume {
        mount: path.to_path_buf(),
        label: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string()),
        fs: "folder".into(),
        total: 0,
        free: 0,
        id: format!("folder:{}", path.display()),
        system: false,
        label_id: String::new(),
        disk: String::new(),
    }
}
