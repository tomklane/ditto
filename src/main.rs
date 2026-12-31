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

fn cli(args: &[String]) -> Result<()> {
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let path = Catalog::default_path();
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
            jobs::run_fingerprint(&path, drive, &root, &p, &t, &c)?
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
