"""Lists which files the open Resolve project uses, and which are outside its project folder.

Reads only. It looks at the project that's open now and never opens another one.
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


def main(job):
    try:
        import DaVinciResolveScript as dvr

        resolve = dvr.scriptapp("Resolve")
    except ImportError:
        resolve = None
    if not resolve:
        say(error="closed")
        return
    project = resolve.GetProjectManager().GetCurrentProject()
    if not project or project.GetName() != job["project"]:
        say(error="other", project=job["project"])
        return
    root = os.path.normcase(os.path.normpath(job["root"]))
    seen, outside, offline = set(), [], []
    for c in clips_in(project.GetMediaPool().GetRootFolder()):
        path = c.GetClipProperty("File Path")
        if not path or path in seen:
            continue
        seen.add(path)
        at = os.path.normcase(os.path.normpath(path))
        if at != root and not at.startswith(root + os.sep):
            outside.append(path)
        if c.GetClipProperty("Online Status") != "Online":
            offline.append(path)
    say(clips=len(seen), outside=outside, offline=offline)


if __name__ == "__main__":
    with open(sys.argv[1], encoding="utf-8") as f:
        main(json.load(f))
