// Hide the console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod theme;

use anyhow::Result;
use ditto::catalog::Catalog;
use ditto::jobs::{self, Outcome};
use ditto::{update, util, volumes};
use std::path::PathBuf;

const USAGE: &str = "\
DITTO: Drive Index, Transfer, Tracking and Organizer

Run it with no arguments to open the app. Command line:

  ditto --index <folder or drive> --name <name>     index a drive
  ditto --fingerprint <folder or drive> --name <name>
  ditto --search <words>
  ditto --drives
  ditto --mcp                                       let Claude ask about the archive
  ditto --version
";

fn main() {
    let args: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with("-psn_"))
        .collect();
    if args.is_empty() {
        let options = eframe::NativeOptions {
            viewport: eframe::egui::ViewportBuilder::default()
                .with_title("DITTO")
                .with_icon(
                    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-256.png"))
                        .unwrap_or_default(),
                )
                .with_inner_size([1320.0, 820.0])
                .with_min_inner_size([960.0, 560.0]),
            ..Default::default()
        };
        if let Err(e) = eframe::run_native(
            "DITTO",
            options,
            Box::new(|cc| Ok(Box::new(app::App::new(cc)?))),
        ) {
            rfd::MessageDialog::new()
                .set_title("DITTO couldn't start")
                .set_description(e.to_string())
                .show();
            std::process::exit(1);
        }
        return;
    }
    if let Err(e) = cli(&args) {
        eprintln!("{e:#}");
        std::process::exit(1);
    }
}

/// Signs a release with the key in DITTO_SIGNING_KEY. Used when a version is built.
fn sign(zip: &std::path::Path) -> Result<()> {
    use anyhow::Context;
    use sha2::Digest;
    let key = std::env::var("DITTO_SIGNING_KEY").context("DITTO_SIGNING_KEY isn't set")?;
    let trusted = ditto::signing::TRUSTED.trim();
    if !trusted.is_empty() && ditto::signing::public_of(&key)? != trusted {
        anyhow::bail!("This isn't the key that DITTO trusts");
    }
    let sum = ditto::disk::hex(&sha2::Sha256::digest(std::fs::read(zip)?));
    let name = zip
        .file_name()
        .context("No file name")?
        .to_string_lossy()
        .into_owned();
    let sig = ditto::signing::sign(&key, update::CURRENT_VERSION, &name, &sum)?;
    std::fs::write(zip.with_file_name(format!("{name}.sig")), sig)?;
    Ok(())
}

fn cli(args: &[String]) -> Result<()> {
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let path = Catalog::default_path();
    if args.iter().any(|a| a == "--mcp") {
        // How Claude's desktop app talks to DITTO.
        let _ = Catalog::open(&path)?;
        return ditto::mcp::serve(&path, std::io::stdin().lock(), std::io::stdout().lock());
    }
    if let Some(job) = value("--format-disk") {
        // Started again by DITTO itself, with administrator rights.
        return ditto::format::helper(&PathBuf::from(job));
    }
    if let Some(job) = value("--drive-health") {
        return ditto::health::helper(&PathBuf::from(job));
    }
    // What DITTO sees of the disks, for a file, because a window has nowhere to print it.
    if let Some(to) = value("--disks") {
        let all = ditto::format::all()?;
        return Ok(std::fs::write(to, serde_json::to_vec_pretty(&all)?)?);
    }
    if let Some(zip) = value("--sign") {
        return sign(&PathBuf::from(zip));
    }
    if args.iter().any(|a| a == "--version") {
        println!("ditto {}", update::CURRENT_VERSION);
    } else if args.iter().any(|a| a == "--drives") {
        for d in Catalog::open(&path)?.drives()? {
            println!(
                "{}\t{} files\t{} bytes\t{:.0}% fingerprinted\t{} problems",
                d.name,
                d.files,
                d.size,
                d.fingerprinted() * 100.0,
                d.problems
            );
        }
    } else if let Some(words) = value("--search") {
        let (found, listed) = Catalog::open(&path)?.search(&words, 200)?;
        for f in found {
            println!(
                "{}\t{}\t{}",
                f.drive_name,
                ditto::scan::join(&f.folder, &f.entry.name),
                util::size(f.entry.size)
            );
        }
        for (_, drive, name) in listed {
            println!("{drive}\t{name}\t(from your list, not scanned)");
        }
    } else if let Some(root) = value("--index").or_else(|| value("--fingerprint")) {
        let root = PathBuf::from(root).canonicalize()?;
        let vol = volumes::Finder::default()
            .list()
            .into_iter()
            .find(|v| v.mount == root)
            .unwrap_or_else(|| volumes::folder(&root));
        let name = value("--name").unwrap_or_else(|| vol.label.clone());
        let drive = Catalog::open(&path)?.ensure_drive(&name)?;
        let (p, t, c) = Default::default();
        let r = if args.iter().any(|a| a == "--index") {
            jobs::run_scan(&path, drive, &vol, &p, &c)?
        } else {
            jobs::run_fingerprint(&path, drive, &vol, &p, &t, &c)?
        };
        match r {
            Outcome::Scanned {
                files,
                size,
                changes,
                problems,
                ..
            } => println!(
                "{name}: {files} files, {size} bytes, {} added, {} missing, {} changed, {problems} problems",
                changes.added, changes.removed, changes.changed
            ),
            Outcome::Fingerprinted { files, problems } => {
                println!("{name}: {files} files fingerprinted, {problems} problems")
            }
            o => println!("{o:?}"),
        }
    } else {
        print!("{USAGE}");
    }
    Ok(())
}
