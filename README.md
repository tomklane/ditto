# DITTO

**D**rive **I**ndex, **T**ransfer, **T**racking and **O**rganizer.

DITTO keeps an index of your project archive drives, so you can see and search everything on them without plugging them in. It runs on Mac and Windows.

![The Drives screen](docs/drives.png)

**This version only reads drives.** It never changes, moves or deletes anything on them.

## Download

Get the latest version from [Releases](https://github.com/tomklane/ditto/releases/latest).

| Computer | File | First launch |
|---|---|---|
| Windows | `DITTO-Windows.zip` | Unzip it and open `DITTO.exe`. If Windows shows a warning, choose **More info**, then **Run anyway**. |
| Mac (Apple Silicon or Intel) | `DITTO-Mac.zip` | Unzip it and drag DITTO to Applications. When macOS blocks it, open **System Settings > Privacy & Security** and choose **Open Anyway**. |

The warnings appear because the app isn't signed with a paid Apple or Microsoft certificate. After that, DITTO updates itself.

## Using it

1. **Plug in a drive and press Index.** Name it the way it's labelled. If it's one of a pair, end the name with A or B, such as `Backup07 A` and `Backup07 B`.
2. **Browse or search** at any time, with the drive unplugged.
3. **Press Fingerprint** when you have time. DITTO reads every file in full and records a checksum. A full 3 TB disk takes about 5 to 6 hours. You can stop and carry on later.

### What the labels mean

| Label | Meaning |
|---|---|
| Not scanned | Known by name only, from an imported list |
| Not checked | Indexed, but not fingerprinted |
| 1 copy | Fingerprinted, with no identical copy on another drive |
| 2 copies | Fingerprinted and identical on two drives |
| Contents differ | The same folder name is on several drives, but the files inside aren't the same |

### Good to know

- **Clones look identical to a computer.** A sector-by-sector clone has the same ID as its original, so DITTO asks which disk you've plugged in. Check the label on the disk.
- **Image sequences** (DPX, EXR and similar) are shown as one item, such as `sh010.[1001-1096].exr`.
- **Duplicates** marked Likely have the same name and size. Confirmed means the contents match.
- **System files** such as `.DS_Store` and `Thumbs.db` are left out of the index.
- **Import a list** reads a CSV or Excel file with one column per drive and folder names underneath.

## Your index is private

The index is one file on your computer. Nothing is uploaded. The only thing DITTO connects to is GitHub, to check for updates, and you can turn that off in Settings.

| System | Where it is |
|---|---|
| Windows | `%APPDATA%\DITTO\catalog.db` |
| Mac | `~/Library/Application Support/DITTO/catalog.db` |

## Building it

Install [Rust](https://rustup.rs), then:

```
cargo run --release
cargo test
```

### Publishing a version

1. Change `version` in `Cargo.toml`.
2. Write the notes in `docs/releases/v<version>.md`. Put `[important]` in them to show the update as a banner.
3. Commit, then `git tag v<version>` and push the tag.

GitHub builds and tests the Mac and Windows apps, and publishes both together.

## License

[MIT](LICENSE). The app uses the IBM Plex Sans font, under the [SIL Open Font License](assets/IBMPlexSans-LICENSE.txt).
