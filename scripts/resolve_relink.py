"""Imports a copy of a Resolve project and points it at a reorganized project folder.

Works only on the copy it imports. It refuses to run while a project with anything in it is open,
because opening the copy would close that project.
"""
import json
import os
import sys


def say(**k):
    print(json.dumps(k), flush=True)


def clips_in(folder):
    for c in folder.GetClipList() or []:
        yield c
    for sub in folder.GetSubFolderList() or []:
        yield from clips_in(sub)


def new_path(path, job):
    """Where a clip is now, or None when it isn't part of the reorganized project."""
    parts = path.replace("\\", "/").split("/")
    low = [p.lower() for p in parts]
    name = job["project"].lower()
    if name not in low:
        return None
    # The last match: a drive folder can share the project's name.
    at = len(low) - 1 - low[::-1].index(name)
    rel = "/".join(parts[at + 1:])
    best = None
    for old, new in job["moves"]:
        o = old.lower()
        if rel.lower() == o or rel.lower().startswith(o + "/"):
            if best is None or len(o) > len(best[0]):
                best = (o, new + rel[len(o):])
    rel = best[1] if best else rel
    return os.path.join(job["root"], *rel.split("/"))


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
    open_now = pm.GetCurrentProject()
    if open_now:
        root = open_now.GetMediaPool().GetRootFolder()
        if open_now.GetTimelineCount() or any(True for _ in clips_in(root)):
            say(error="busy", project=open_now.GetName())
            return
    names = set(pm.GetProjectListInCurrentFolder() or [])
    base = os.path.splitext(os.path.basename(job["drp"]))[0] + "_reorganized"
    name, n = base, 2
    while name in names:
        name, n = "%s_%d" % (base, n), n + 1
    say(now="Importing a copy")
    if not pm.ImportProject(job["drp"], name):
        say(error="import")
        return
    project = pm.LoadProject(name)
    if not project:
        say(error="import")
        return
    pool = project.GetMediaPool()
    groups, total = {}, 0
    for c in clips_in(pool.GetRootFolder()):
        path = c.GetClipProperty("File Path")
        if not path:
            continue
        total += 1
        to = new_path(path, job)
        if to:
            groups.setdefault(os.path.dirname(to), []).append(c)
    for i, (folder, clips) in enumerate(sorted(groups.items())):
        say(now="Relinking %d of %d folders" % (i + 1, len(groups)))
        pool.RelinkClips(clips, folder)
    offline, elsewhere = [], []
    root = os.path.normcase(os.path.normpath(job["root"]))
    for c in clips_in(pool.GetRootFolder()):
        path = c.GetClipProperty("File Path")
        if not path:
            continue
        if c.GetClipProperty("Online Status") != "Online":
            offline.append(path)
        elif not os.path.normcase(os.path.normpath(path)).startswith(root):
            elsewhere.append(path)
    pm.SaveProject()
    say(project=name, clips=total, offline=offline, elsewhere=elsewhere)


if __name__ == "__main__":
    with open(sys.argv[1], encoding="utf-8") as f:
        main(json.load(f))
