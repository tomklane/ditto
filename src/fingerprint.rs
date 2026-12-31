//! Fingerprints: an XXH128 checksum of a file's whole contents.

use crate::disk::{self, Buf};
use crate::scan::{Seq, SEQUENCE};
use anyhow::{bail, Context, Result};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use xxhash_rust::xxh3::Xxh3;

pub type Hash = [u8; 16];

/// Reads one file from start to end, from the disk itself. Opens it read-only.
pub fn file(
    path: &Path,
    expected: Option<u64>,
    buf: &mut Buf,
    cancel: &AtomicBool,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<Hash> {
    let mut f = disk::open_uncached(path)?;
    let len = f.metadata()?.len();
    let mut h = Xxh3::new();
    let mut total = 0u64;
    // Uncached reads have to start on a sector boundary, so this stops at the known length
    // instead of asking for more after the last, partly filled block.
    while total < len {
        if cancel.load(Ordering::Relaxed) {
            bail!("Stopped");
        }
        let n = f.read(buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        total += n as u64;
        on_bytes(n as u64);
    }
    if total != len || f.metadata()?.len() != len || expected.is_some_and(|want| want != total) {
        bail!("Changed since the last scan. Scan the drive again.");
    }
    Ok(h.digest128().to_be_bytes())
}

/// Combines the frames of a sequence, in order of frame number.
#[derive(Default)]
pub struct Frames(Xxh3);

impl Frames {
    pub fn add(&mut self, n: u64, hash: &Hash) {
        self.0.update(&n.to_le_bytes());
        self.0.update(hash);
    }
    pub fn finish(&self) -> Hash {
        self.0.digest128().to_be_bytes()
    }
}

/// A file, or a whole frame sequence (the fingerprint covers every frame's number and contents).
pub struct Item<'a> {
    pub kind: u8,
    pub shown: &'a str,
    pub size: u64,
    pub files: u64,
    pub seq: Option<&'a Seq>,
}

pub fn item(
    folder: &Path,
    it: &Item,
    buf: &mut Buf,
    cancel: &AtomicBool,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<Hash> {
    if it.kind != SEQUENCE {
        return file(&folder.join(it.shown), Some(it.size), buf, cancel, on_bytes);
    }
    let seq = it.seq.context("Not a sequence")?;
    let mut h = Frames::default();
    let (mut frames, mut bytes) = (0u64, 0u64);
    for n in seq.first..=seq.last {
        let name = seq.frame_name(it.shown, n).context("Bad sequence name")?;
        let p = folder.join(name);
        let size = match std::fs::metadata(&p) {
            Ok(m) => m.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let one = file(&p, Some(size), buf, cancel, on_bytes)?;
        frames += 1;
        bytes += size;
        h.add(n, &one);
    }
    if frames != it.files || bytes != it.size {
        bail!("Frames changed since the last scan. Scan the drive again.");
    }
    Ok(h.finish())
}
