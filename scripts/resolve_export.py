"""Exports every project in the current Resolve library as a .drp file.

Reads projects only. It never opens, changes or deletes one, and leaves the Project Manager on the
folder it was showing.
"""
import json
import os
import sys


def say(**k):
    print(json.dumps(k), flush=True)


def safe(name):
    out = "".join("_" if c in '<>:"/\\|?*' or ord(c) < 32 else c for c in name).rstrip(" .")
    return out or "_"


def where(pm):
    """The folder the Project Manager is showing, from the top."""
    path = []
    while True:
        name = pm.GetCurrentFolder()
        if not pm.GotoParentFolder():
            return path
        path.insert(0, name)


def main(job):
    try:
        import DaVinciResolveScript as dvr

        resolve = dvr.scriptapp("Resolve")
    except ImportError:
        resolve = None
    if not resolve:
        say(error="closed")
        return
    pm = resolve.GetProjectManager()
    library = (pm.GetCurrentProjectLibrary() or {}).get("ProjectLibraryName") or "Projects"
    root = os.path.join(job["to"], safe(library))
    index_file = os.path.join(job["index"], safe(library) + ".json")
    try:
        with open(index_file, encoding="utf-8") as f:
            index = json.load(f)
    except (OSError, ValueError):
        index = {}
    came_from = where(pm)
    done, same, failed = 0, 0, []

    def walk(path):
        nonlocal done, same
        folder = os.path.join(root, *[safe(p) for p in path])
        used = set()
        for name in pm.GetProjectListInCurrentFolder() or []:
            key = "/".join(path + [name])
            say(now=key)
            # Two names that only differ in a symbol must not share a file.
            file, n = safe(name), 2
            while file.lower() in used:
                file, n = "%s_%d" % (safe(name), n), n + 1
            used.add(file.lower())
            target = os.path.join(folder, file + ".drp")
            changed = pm.GetProjectLastModifiedTime(name)
            if changed and index.get(key) == [changed, file] and os.path.exists(target):
                same += 1
                continue
            os.makedirs(folder, exist_ok=True)
            fresh = os.path.join(folder, file + ".new.drp")
            if os.path.exists(fresh):
                os.remove(fresh)
            if pm.ExportProject(name, fresh, True) and os.path.exists(fresh):
                os.replace(fresh, target)
                index[key] = [changed, file]
                done += 1
            else:
                failed.append(key)
        for sub in pm.GetFolderListInCurrentFolder() or []:
            if pm.OpenFolder(sub):
                walk(path + [sub])
                pm.GotoParentFolder()
            else:
                failed.append("/".join(path + [sub]))

    try:
        pm.GotoRootFolder()
        walk([])
    finally:
        pm.GotoRootFolder()
        for p in came_from:
            pm.OpenFolder(p)
        if os.path.isdir(root):
            os.makedirs(job["index"], exist_ok=True)
            with open(index_file, "w", encoding="utf-8") as f:
                json.dump(index, f, indent=1)
    say(library=library, folder=root, exported=done, unchanged=same, failed=failed)


if __name__ == "__main__":
    with open(sys.argv[1], encoding="utf-8") as f:
        main(json.load(f))
