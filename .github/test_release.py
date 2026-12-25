"""在临时 Git 仓库演练发版，禁用远端协议，模拟 GitHub Release 和打包工具。"""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

spec = importlib.util.spec_from_file_location("release", Path(__file__).with_name("release.py"))
r = importlib.util.module_from_spec(spec)
spec.loader.exec_module(r)


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.base = Path(directory.name)
        self.root = self.base / "source"
        self.root.mkdir()
        for name in r.META + [".gitattributes"]:
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(r.ROOT / name, path)
        (self.root / "src").mkdir()
        (self.root / "src/lib.rs").write_bytes(b"// example\n")
        current = r.tomllib.loads((self.root / "plugin.toml").read_text("utf-8"))["version"]
        major, minor, point = current.split(".")
        self.version = f"{major}.{minor}.{int(point) + 1}"
        self.tag = "v" + self.version
        self.branch = f"apifox-sync-{self.tag}"
        self.repo = self.base / "plugin.git"
        self.upstream = self.base / "registry"
        self.fork = self.base / "fork.git"
        self.receipts = []
        self.fail_once = False

        real_git = r.git
        origin = "https://github.com/" + r.SOURCE
        urls = {f"https://github.com/{repo}.git": path.as_uri()
                for repo, path in ((r.UPSTREAM, self.upstream), (r.FORK, self.fork))}

        def local_git(*args, **kwargs):
            if args[:2] == ("remote", "get-url"):
                return origin
            env = dict(os.environ, GIT_ALLOW_PROTOCOL="file", GIT_CONFIG_GLOBAL=os.devnull,
                       GIT_CONFIG_NOSYSTEM="1")
            return real_git(*(urls.get(s, s) for s in args), env=env, **kwargs)

        for mock in [patch.object(r, "ROOT", self.root), patch.object(r, "github", return_value=self.gh),
                     patch.object(r, "git", local_git), patch.object(r, "package", self.pack)]:
            mock.start()
            self.addCleanup(mock.stop)

        for path in (self.root, self.upstream):
            r.git("init", "-q", "-b", "main", path)
        for name, text in [(r.PUBLISHER, 'owners = ["qkd90"]\n'),
                           (r.ENTRY, f'repository = "{origin}"\n\n[[versions]]\nversion = "{current}"\n')]:
            file = self.upstream / name
            file.parent.mkdir()
            file.write_text(text)
        for path, dest in ((self.root, self.repo), (self.upstream, self.fork)):
            r.git("add", ".", cwd=path)
            r.git(*r.IDENTITY, "commit", "-qm", "test", cwd=path)
            r.git("clone", "--bare", "-q", path, dest)
        r.git("remote", "add", "origin", self.repo)

    def pack(self, src, out, publisher):
        for name in ("Cargo.toml", "plugin.toml", "Cargo.lock"):
            self.assertIn(f'version = "{self.version}"', (src / name).read_text("utf-8"))
        self.assertIn(out.name, (src / "README.md").read_text("utf-8"))
        notes = r.tomllib.loads((src / "plugin.toml").read_text("utf-8"))["change-notes"]
        self.assertIn(notes, json.loads((src / "locales/zh-CN.json").read_text("utf-8")))
        out.write_bytes((src / "plugin.toml").read_bytes())
        digest = hashlib.sha256(out.read_bytes()).hexdigest()
        (out.parent / "SHA256SUMS").write_text(digest)
        return digest

    def gh(self, *args):
        if args[0] == "api":
            if "/releases/tags/" in args[1]:
                return json.dumps(self.receipts[0])
            return json.dumps(self.receipts)
        self.assertEqual(args[0], "release")
        if args[1] == "create":
            self.assertIn("--verify-tag", args)
            self.assertEqual(r.git("rev-parse", self.tag, cwd=self.repo), r.git("rev-parse", "HEAD"))
            self.receipts.append(dict(tag_name=self.tag, draft=True, prerelease=False,
                                      assets=[], html_url="https://example.org/release"))
        elif args[1] == "upload":
            for file in args[5:]:
                digest = "sha256:" + hashlib.sha256(file.read_bytes()).hexdigest()
                self.receipts[0]["assets"].append(dict(name=file.name, digest=digest))
                if self.fail_once:
                    self.fail_once = False
                    raise RuntimeError("interrupted")
        elif args[1] == "edit":
            self.receipts[0]["draft"] = False
        else:
            self.fail(args)

    def execute(self, dry=False):
        with tempfile.TemporaryDirectory(dir=self.base) as folder:
            r.release(self.version, dry, Path(folder))

    def test_preview_then_retry_without_changing_main_or_creating_pr(self):
        previous = r.git("rev-parse", "main", cwd=self.fork)
        (self.upstream / "README.md").write_bytes(b"upstream update\n")
        r.git("add", "README.md", cwd=self.upstream)
        r.git(*r.IDENTITY, "commit", "-qm", "upstream update", cwd=self.upstream)
        base = r.git("rev-parse", "main", cwd=self.upstream)
        (self.root / "src/lib.rs").write_bytes(b"// updated\n")
        self.execute(dry=True)
        self.assertEqual(self.receipts, [])
        self.assertEqual(r.git("tag", cwd=self.repo), "")
        self.fail_once = True
        with self.assertRaisesRegex(RuntimeError, "interrupted"):
            self.execute()
        self.assertTrue(self.receipts[0]["draft"])
        self.execute()
        self.execute()
        self.assertEqual(len(self.receipts), 1)
        self.assertEqual(len(self.receipts[0]["assets"]), 2)
        self.assertFalse(self.receipts[0]["draft"])
        self.assertEqual(r.git("show", f"{self.tag}:src/lib.rs", cwd=self.repo), "// updated")
        self.assertEqual(r.git("status", "--short", "--untracked-files=no"), "")
        self.assertEqual(previous, r.git("rev-parse", "main", cwd=self.fork))
        self.assertEqual(base, r.git("rev-parse", self.branch + "^", cwd=self.fork))
        self.assertEqual(r.git("diff", "--name-only", base, self.branch, cwd=self.fork), r.ENTRY)
        toml = r.tomllib.loads(r.git("show", f"{self.branch}:{r.ENTRY}", cwd=self.fork))
        self.assertEqual(len(toml["versions"]), 2)
        self.assertEqual(toml["versions"][-1]["version"], self.version)
        url = urlsplit((self.root / "dist" / self.tag / "PR.txt").read_text().strip())
        self.assertEqual(url.path, f"/{r.UPSTREAM}/compare/main...{r.OWNER}:{self.branch}")
        self.assertEqual(parse_qs(url.query)["expand"], ["1"])
        self.receipts[0]["assets"][0]["digest"] = "sha256:other"
        with self.assertRaisesRegex(RuntimeError, "不同附件"):
            self.execute()

    def test_source_changes_during_build_remain_local(self):
        original = (self.root / "plugin.toml").read_bytes()

        def edit_during_build(*args):
            (self.root / "src/lib.rs").write_bytes(b"// editing\n")
            return self.pack(*args)

        with patch.object(r, "package", edit_during_build), self.assertRaisesRegex(RuntimeError, "源码发生变化"):
            self.execute()
        self.assertEqual((self.root / "plugin.toml").read_bytes(), original)
        self.assertEqual((self.root / "src/lib.rs").read_bytes(), b"// editing\n")
        self.assertEqual(r.git("tag", cwd=self.repo), "")

    def test_existing_tag_stops_before_publication(self):
        r.git("tag", self.tag, cwd=self.repo)
        with self.assertRaisesRegex(RuntimeError, "不移动标签"):
            self.execute()
        self.assertFalse(self.receipts)

    def test_unrelated_staged_file_and_partial_changes_block_release(self):
        (self.root / "notes.tmp").write_text("local")
        r.git("add", "notes.tmp")
        with self.assertRaisesRegex(RuntimeError, "范围外"):
            self.execute()
        (self.root / "notes.tmp").write_text("edited")
        with self.assertRaisesRegex(RuntimeError, "暂存"):
            self.execute()
        self.assertEqual(r.git("tag", cwd=self.repo), "")

    def test_pending_first_listing_is_untouched(self):
        r.git("rm", "-q", r.ENTRY, cwd=self.upstream)
        r.git(*r.IDENTITY, "commit", "-qm", "pending", cwd=self.upstream)
        with self.assertRaisesRegex(RuntimeError, "首次市场登记"):
            self.execute()
        self.execute(dry=True)
        self.assertFalse(self.receipts)
        self.assertEqual(r.git("tag", cwd=self.repo), "")


if __name__ == "__main__":
    unittest.main()
