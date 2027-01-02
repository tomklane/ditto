# DITTO

**D**rive **I**ndex, **T**ransfer, **T**racking and **O**rganizer.

DITTO keeps an index of your project archive drives, so you can see and search everything on them without plugging them in. It also copies projects to two drives at once, verifies every copy, and only deletes what's safely backed up. It runs on Mac and Windows.

![The Index](docs/index.png)

**Try it on test files first.** DITTO is new, and backing up, deleting and reorganizing change files on your drives. Its rules are tested on Mac and Windows with every change, but not yet on many real drives.

## Download

Get the latest version from [Releases](https://github.com/tomklane/ditto/releases/latest).

| Computer | File | First launch |
|---|---|---|
| Windows | `DITTO-Windows.zip` | Unzip it and open `DITTO.exe`. If Windows shows a warning, choose **More info**, then **Run anyway**. |
| Mac (Apple Silicon or Intel) | `DITTO-Mac.zip` | Unzip it and drag DITTO to Applications. When macOS blocks it, open **System Settings > Privacy & Security** and choose **Open Anyway**. |

The warnings appear because the app isn't signed with a paid Apple or Microsoft certificate. After that, DITTO updates itself.

## Using it

DITTO has four pages. You can drop files and folders on any of them, select several rows with Ctrl or Shift (Cmd on a Mac), and right-click for options.

### Backup

![The Backup page](docs/backup.png)

Plug in two drives and they appear as drive A and drive B. A drive that DITTO hasn't seen needs a name once, so it can always be told apart.

- **Name and format** gets a new drive ready. exFAT works on both Mac and Windows. Windows can also make NTFS, and a Mac can make APFS and Mac OS Extended (Journaled). DITTO only formats a drive when every file on it has two verified copies on other drives, or when it holds just a few files, such as the maker's setup files, and you agree to lose them. It refuses a drive it can't read, because a failing or Mac-formatted drive can look blank on Windows. Formatting also empties the drive's trash, and can't be undone.

- **Back up to both.** Each original is read once and written to both drives, and its hash is made on the way.
- **Verify now or later.** Now reads every copy back from the drive and compares it, which takes about as long as the copying. Later skips that, so you can get back to work. Press **Verify now** on the drive when it suits you; the originals aren't needed for it. Nothing counts as backed up until then.
- **Quick compare** tells you whether two archive drives hold the same files, by name, size and date, in seconds to minutes. It offers to copy what's missing. It can't see damage.
- **Full verify** reads every file on both drives and matches the hashes, which finds damage too. A 3 TB drive takes about 5 to 6 hours. You can stop and carry on later.
- **Check health…** (right-click a drive) shows what the drive reports about itself, such as parts it can't read, and checks its list of files with the system's own tool, in the mode that changes nothing. Many USB cases don't pass the drive's own report on, and DITTO says so. A drive in serious trouble doesn't count as a safe copy.
- **Fix it…** shows on a drive with errors, and walks you through them: whether the other drive of its set has everything, what to do next, and when to replace it. If its list of files is damaged, Windows or macOS can repair it from there. DITTO only offers that when nothing on the drive is at risk, or after you say to go on anyway. It compares every file's name, size and date with before, and checks the drive again. If a repair didn't help, it walks you through making a new second copy, and leaves the damaged drive as it is. Windows keeps pieces it finds in a folder called `FOUND.000`; they belong to none of your files, and DITTO leaves them out when it compares drives.
- **Eject** before you unplug. An exFAT drive can lose files if it's pulled out while something is open.
- **Sort the copy** puts a backup in the standard folders while it's copied. The original stays as it is.

Nothing on a backup drive is written over. If a file there is different, the earlier one moves to `_older_versions`. If a drive fills up or is unplugged, the other one carries on. A project that was backed up before in other folders gets only its new files.

**MHL.** Every backup leaves an [ASC MHL](https://github.com/ascmitc/mhl) in each project, made from the same hashes. If footage arrives with an MHL, in that format or the older one, **Check MHL** compares the files with it before you back them up.

### Index

Every project on every drive, in one list. Search finds files on drives that aren't plugged in.

| Status | Meaning |
|---|---|
| Working + archived | Two verified backups, and still on a working drive |
| Partly archived | Some of it has two verified backups |
| Archive only | Two verified backups, and nowhere else |
| 1 copy only | One verified backup |
| Waiting to be verified | Copied, but not read back yet |
| Not verified | There may be copies, but nobody has read them yet |
| Not backed up | No backup |
| Not scanned yet | Only known from an imported list |

Backup drives with the same number, such as `Backup7 A` and `BACKUP_07_2`, share a row in the list on the left. Click the set to see what's on its drives together, or the arrow to see each drive.

Click something to see every copy of it, when each was verified, and whether its drive is online. When you find an old drive, press **Index** next to it and the list shows what on it is backed up.

**Delete what's archived** clears a working drive. Only files with two verified copies on two different labelled backup drives go, and everything else stays, each with its reason. The backup drives don't have to be plugged in. A check older than a year doesn't count, and neither does a drive that has shown errors. DITTO makes sure each file's size and date haven't changed since the backup, or reads it again in full if you ask.

**Compare and delete** is for a folder that's on two backup drives but was never verified. With both plugged in, DITTO compares names, sizes and dates, copies what's missing, and compares again. If everything is there, you can delete the folder. This can't see a backup that's damaged on the inside.

Deleting can't be undone. DITTO never deletes anything by itself.

**Put it online…** makes a private web page where you can see and search the index from any phone or computer. It runs on your own free Cloudflare account. DITTO sets it up from a key you make there, which your computer keeps in Credential Manager or the keychain.

- People sign in with a code that Cloudflare emails them. Only addresses you list get in.
- It shows names, sizes, dates, drives, where drives are kept, and how each thing stands. Files, hashes, and your notes about drives never go online.
- Keep confidential projects off it by name, or right-click one in the list.
- The page can't change anything. It updates by itself when the index changes, if you leave that on.
- Cloudflare asks for a payment card when you turn on Zero Trust, which does the sign-in. The Free plan costs $0.
- **Take it offline** removes the page and everything on it.

### Reorganize

![The Reorganize page](docs/reorganize.png)

DITTO makes one plan for all your backup drives from the index, so nothing has to be plugged in to look it over. Index every drive first. Then work through them in any order; each drive shows its next step.

- **Folders** shows where everything would go. Projects get names such as `2017-02_client_project` at the top of the drive, so they sort by date, and their folders become the standard ones. Personal things go in `_personal`. Resolve archives (`.dra`) move whole, into their project. Click a folder to change its name, date, client or what it is, or leave a whole set alone.
- **Duplicates** compares every drive with every other one, working drives included, however deep a folder is and whatever it's called. Something only counts as a duplicate when two good backup copies stay without it. A working copy and its backup don't, and neither do the A and B drive of a set. Those are listed apart, together with copies you still need and what's on no backup drive yet. You choose what can go.
- **Drives** is where you carry it out. Tidying renames and moves folders on that drive, which takes minutes, and never changes a file's name or what's in it. Do the other drive of the set after it. **Put back** undoes it.

A duplicate can only be deleted when it was read in full and two backup drives each keep another copy that's exactly the same. DITTO reads just the files it needs for that. What's only on two working drives is never offered for deleting; back it up first. The two drives of a set have to hold the same files before DITTO moves anything on them.

On the Backup page, DITTO says so when a folder is on your backup drives already, and can copy only what isn't.

**Sort one folder** shows what a folder looks like now and what it will look like. Drag things to another folder, click a folder's name to change it, or add a folder. File names never change, and you can undo it.

- **One folder** on a working drive, such as a messy download, is sorted where it is. It doesn't need a backup first.
- **A project on your backup drives** needs two verified copies first. One drive is done and read again in full before the other one starts.

New files go in `00_downloads` until you sort them. Raw stringouts and turnovers go in `01_cam_orig/stringouts`.

### Resolve

Lists the projects in the library that's open in DaVinci Resolve Studio 21.1 or later. Link each one to its project folder. **Archive project** saves the `.drp` file with its stills and LUTs in `05_resolve`, then backs up the whole folder to both drives. **Check where its footage is** finds files the project uses from outside that folder.

In Resolve, set **Preferences > System > General > External scripting using** to **Local**.

### Asking Claude

In **Settings**, press **Add DITTO to Claude** to let the Claude desktop app search the index and explain why something is locked. It can suggest a list for a backup or a delete. It can't copy, move or delete anything.

### Good to know

- **Clones look identical to a computer.** A sector-by-sector clone has the same ID as its original, so DITTO asks which disk you've plugged in. Check the label on the disk.
- **Image sequences** (DPX, EXR and similar) are shown as one item, such as `sh010.[1001-1096].exr`.
- **Duplicates** marked Likely have the same name and size. Confirmed means the contents match.
- **System files** such as `.DS_Store` and `Thumbs.db` are left out of the index.
- **Import a list** reads a CSV or Excel file with one column per drive and folder names underneath.

### What DITTO puts on a drive

Indexing writes nothing. A backup drive you've labelled has a folder called `_ditto`, with its label, a list of its contents, and a checksum list for each backup. You can check those lists without DITTO: `xxhsum -c` reads them. Each project that was backed up also gets an `ascmhl` folder.

## Your index is private

The index is one file on your computer. DITTO uploads nothing unless you put the index online, and only connects to GitHub to check for updates. You can turn that off in Settings. If you add DITTO to Claude, the names Claude looks up are sent to Claude as part of your chat.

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
