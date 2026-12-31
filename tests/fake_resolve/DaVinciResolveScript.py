"""A stand-in for Resolve that keeps its projects in a JSON file, for tests."""
import json
import os

FILE = os.environ["FAKE_RESOLVE"]


def load():
    with open(FILE, encoding="utf-8") as f:
        return json.load(f)


def save(d):
    with open(FILE, "w", encoding="utf-8") as f:
        json.dump(d, f)


class Clip:
    def __init__(self, c):
        self.c = c

    def GetClipProperty(self, k):
        if k == "File Path":
            return self.c["path"]
        return "Online" if os.path.exists(self.c["path"]) else "Offline"


class Bin:
    def __init__(self, b):
        self.b = b

    def GetClipList(self):
        return [Clip(c) for c in self.b.get("clips", [])]

    def GetSubFolderList(self):
        return [Bin(b) for b in self.b.get("bins", [])]


class Pool:
    def __init__(self, p):
        self.p = p

    def GetRootFolder(self):
        return Bin(self.p["root"])

    def RelinkClips(self, clips, folder):
        for c in clips:
            to = os.path.join(folder, c.c["path"].replace("\\", "/").split("/")[-1])
            if os.path.exists(to):
                c.c["path"] = to
        return True


class Project:
    def __init__(self, name, p):
        self.name, self.p = name, p

    def GetName(self):
        return self.name

    def GetMediaPool(self):
        return Pool(self.p)

    def GetTimelineCount(self):
        return self.p.get("timelines", 0)


class Manager:
    def __init__(self):
        self.d = load()
        self.path = list(self.d.get("showing", []))
        self.current = Project("open", self.d["open"])

    def here(self):
        f = self.d["library"]
        for p in self.path:
            f = f["folders"][p]
        return f

    def note(self):
        self.d["showing"] = self.path
        save(self.d)

    def GetCurrentProjectLibrary(self):
        return {"ProjectLibraryName": "Local: Database"}

    def GetCurrentFolder(self):
        return self.path[-1] if self.path else ""

    def GotoParentFolder(self):
        if not self.path:
            return False
        self.path.pop()
        self.note()
        return True

    def GotoRootFolder(self):
        self.path = []
        self.note()
        return True

    def OpenFolder(self, n):
        if n not in self.here().get("folders", {}):
            return False
        self.path.append(n)
        self.note()
        return True

    def GetProjectListInCurrentFolder(self):
        return list(self.here().get("projects", {}))

    def GetFolderListInCurrentFolder(self):
        return list(self.here().get("folders", {}))

    def GetProjectLastModifiedTime(self, n):
        return self.here()["projects"][n]["changed"]

    def ExportProject(self, n, path, withStillsAndLUTs=True):
        p = self.here()["projects"][n]
        if p.get("broken"):
            return False
        with open(path, "w", encoding="utf-8") as f:
            json.dump(p, f)
        return True

    def GetCurrentProject(self):
        return self.current

    def ImportProject(self, path, name):
        with open(path, encoding="utf-8") as f:
            self.here().setdefault("projects", {})[name] = json.load(f)
        return True

    def LoadProject(self, n):
        self.current = Project(n, self.here()["projects"][n])
        return self.current

    def SaveProject(self):
        self.note()
        return True


class Resolve:
    def GetProjectManager(self):
        return Manager()


def scriptapp(_):
    return None if load().get("closed") else Resolve()
