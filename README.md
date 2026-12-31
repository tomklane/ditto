# DITTO

**D**rive **I**ndex, **T**ransfer, **T**racking and **O**rganizer.

DITTO keeps an index of your project archive drives, so you can see and search everything on them without plugging them in. It also copies projects to two drives at once, checks every copy, and only lets you delete what's safely backed up. It runs on Mac and Windows.

![The Drives screen](docs/drives.png)

**Try it on test files first.** DITTO is new, and backing up, deleting and reorganizing change files on your drives. Its rules are tested on Mac and Windows with every change, but not yet on many real drives.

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

### Backing up

![The Back up screen](docs/backup.png)

1. **Label each backup disk once.** DITTO writes a small file on it, so it always knows which disk is which.
2. **Choose a project and two drives.** Each original is read once and written to both.
3. **Every copy is read back from the disk itself** and compared with the original. Only then does it get its real name.

Nothing on a backup drive is written over. If a file there is different, the earlier one moves to `_older_versions`. If a drive fills up or is unplugged, the other one carries on, and the next backup picks up where it stopped.

**Sort** tidies a messy folder where it is, such as a download, before you back it up. Files are only moved on the same drive, never renamed or deleted, and **Undo** puts them back. It doesn't run on backup drives, whole drives or system folders.

**Sort the copy** puts a backup in the standard folders while it's copied. The original stays exactly as it is, so this works even when you only have one copy.

**Add Resolve projects** lists the projects in the library that's open in DaVinci Resolve Studio 21.1 or later, so you can choose which to back up. Each one is saved as a `.drp` file, with its stills and LUTs but without footage. It goes in `resolve_projects` on the backup drive, or in `05_resolve` inside the project's own folder if you choose one. In Resolve, set **Preferences > System > General > External scripting using** to **Local**.

### Deleting

Something can only be deleted when all of this is true for every file in it:

- Two checked copies exist on two different physical backup drives.
- Both disks have a DITTO label, and both copies were checked within the last year.
- At least one of those drives is plugged in, and the copy is there.

It happens in two steps, and you start both. **Move to Ready to delete** only moves things to a folder on the same drive, and you can put them back. **Erase** first reads every original and a backup copy of it from start to end. If one file is wrong, nothing is erased. DITTO never deletes or empties anything by itself.

DITTO can't stop files being deleted in Finder or File Explorer. It reports them as missing at the next scan.

### Reorganizing an older project

This changes the folders on a backup drive itself, and needs two checked copies first. If you have only one copy, use **Sort the copy** in a new backup instead.

Press **Reorganize** next to a project. DITTO suggests a standard folder for each part, you change what you like, and one drive is moved at a time. The second drive can't start until the first has been read again in full. File names never change, and **Undo** puts everything back.

### Asking Claude

In **Settings**, press **Add DITTO to Claude** to let the Claude desktop app search the index and explain why something is locked. It can suggest a list for a backup or a delete. It can't copy, move or delete anything.

### What the labels mean

| Label | Meaning |
|---|---|
| Not scanned | Known by name only, from an imported list |
| Not checked | Indexed, but not fingerprinted |
| Not backed up | Not on any backup drive |
| 1 copy | On one backup drive |
| 2 copies | The same files on two backup drives, even if the folders are arranged differently |
| Contents differ | The same folder name is on several drives, but the files inside aren't the same |

### Good to know

- **Clones look identical to a computer.** A sector-by-sector clone has the same ID as its original, so DITTO asks which disk you've plugged in. Check the label on the disk.
- **Image sequences** (DPX, EXR and similar) are shown as one item, such as `sh010.[1001-1096].exr`.
- **Duplicates** marked Likely have the same name and size. Confirmed means the contents match.
- **System files** such as `.DS_Store` and `Thumbs.db` are left out of the index.
- **Import a list** reads a CSV or Excel file with one column per drive and folder names underneath.

### What DITTO puts on a drive

Indexing writes nothing. A backup drive you've labelled has a folder called `_ditto`, with its label, a list of its contents, and a checksum list for each backup. You can check those lists without DITTO: `xxhsum -c` reads them. Things waiting to be erased are in `_ditto_ready_to_delete`.

## Your index is private

The index is one file on your computer. DITTO uploads nothing, and only connects to GitHub to check for updates. You can turn that off in Settings. If you add DITTO to Claude, the names Claude looks up are sent to Claude as part of your chat.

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

GitHub builds and tests the Mac and Windows apps, then attaches both to the release.

**Signed updates.** Make a key in DITTO's Settings. Save the private half as the repository secret `DITTO_SIGNING_KEY`, and put the public half in `packaging/update-key.txt`. From then on, every version is signed when it's built, and DITTO refuses any update that isn't.

## License

[MIT](LICENSE). The app uses the IBM Plex Sans font, under the [SIL Open Font License](assets/IBMPlexSans-LICENSE.txt).
