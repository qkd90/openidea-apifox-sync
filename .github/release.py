"""Apifox Sync 发布工具。可从根目录的 release.cmd 或 release.ps1 运行。"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
from urllib.parse import urlencode
from zipfile import ZipFile

try:
    import tomllib
except ImportError:
    import tomli as tomllib

ROOT = Path(__file__).resolve().parents[1]
OWNER, PLUGIN = "qkd90", "qkd90.apifox-sync"
SOURCE = f"{OWNER}/openidea-apifox-sync"
UPSTREAM, FORK = "l0ng-ai/openidea-plugins", f"{OWNER}/openidea-plugins"
ENTRY = f"plugins/{PLUGIN}.toml"
PUBLISHER = f"publishers/{OWNER}.toml"
META = ["Cargo.toml", "Cargo.lock", "plugin.toml", "README.md", "locales/zh-CN.json"]
VERSION = re.compile(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)")
IDENTITY = ["-c", f"user.name={OWNER}", "-c", f"user.email={OWNER}@users.noreply.github.com"]


def run(*args, cwd=None, env=None, live=False, data=None):
    if env and not Path(args[0]).is_absolute():
        binary = shutil.which(args[0], path=env["PATH"])
        if not binary:
            raise RuntimeError(f"找不到命令 {args[0]}，请检查开发环境。")
        args = (binary, *args[1:])
    proc = subprocess.run(args, cwd=cwd or ROOT, env=env, input=data,
                          stdout=None if live else subprocess.PIPE)
    if proc.returncode:
        command = Path(args[0]).stem
        action = next((arg for arg in args[1:] if isinstance(arg, str)
                       and not arg.startswith("-") and "=" not in arg), "")
        raise RuntimeError(f"{command} {action} 执行失败，退出码 {proc.returncode}")
    return (proc.stdout or b"").decode("utf-8").rstrip("\r\n")


def git(*args, cwd=None, **kwargs):
    return run("git", "-c", f"safe.directory={ROOT.as_posix()}", "-c", "core.quotePath=false",
               "-c", "push.followTags=false", *args, cwd=cwd, **kwargs)


def github():
    # GitHub CLI 未登录时，凭据只传给 gh 子进程，不写入仓库、参数或构建环境。
    env = dict(os.environ, GH_HOST="github.com", GH_PROMPT_DISABLED="1", GH_NO_UPDATE_NOTIFIER="1")
    if subprocess.run(["gh", "auth", "status", "--hostname", "github.com", "--active"],
                      env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode:
        login = f"protocol=https\nhost=github.com\nusername={OWNER}\n\n".encode()
        cred = run("git", "credential", "fill", env=dict(env, GCM_INTERACTIVE="Never",
                   GIT_TERMINAL_PROMPT="0"), data=login)
        token = next((s[9:] for s in cred.splitlines() if s.startswith("password=")), "")
        if not token:
            raise RuntimeError("请先运行 gh auth login 登录 GitHub。")
        env["GH_TOKEN"] = token

    def gh(*args):
        return run("gh", *args, env=env)

    if gh("api", "user", "--jq", ".login") != OWNER:
        raise RuntimeError(f"当前 GitHub 账户不是 {OWNER}，已停止。")
    return gh


def build_env():
    env = os.environ.copy()
    for name in ("GH_TOKEN", "GITHUB_TOKEN", "CARGO_ENCODED_RUSTFLAGS", "RUSTFLAGS"):
        env.pop(name, None)
    dev = Path(env.get("OPENIDEA_DEV_HOME", Path(ROOT.anchor) / "OpenIDEADev"))
    if (dev / "cargo/bin/cargo.exe").is_file():
        env["CARGO_HOME"], env["RUSTUP_HOME"] = str(dev / "cargo"), str(dev / "rustup")
        env["PATH"] = str(dev / "cargo/bin") + os.pathsep + env["PATH"]
    tools = sorted((dev / "VS2022/VC/Tools/MSVC").glob("*/bin/Hostx64/x64/link.exe"))
    kits = dev / "WinSDK/Windows Kits/10"
    sdks = sorted((kits / "Lib").glob("*/um/x64/kernel32.lib"))
    if tools and sdks:
        vc, sdk = tools[-1].parents[3], sdks[-1].parents[2].name
        env["PATH"] = os.pathsep.join([str(tools[-1].parent), str(kits / "bin" / sdk / "x64"), env["PATH"]])
        env["LIB"] = os.pathsep.join(map(str, [vc / "lib/x64", kits / "Lib" / sdk / "um/x64",
                                               kits / "Lib" / sdk / "ucrt/x64"]))
        env["INCLUDE"] = os.pathsep.join(map(str, [vc / "include"] +
            [kits / "Include" / sdk / sub for sub in ("ucrt", "um", "shared")]))
    env.update(CARGO_PROFILE_DEV_DEBUG="0", CARGO_BUILD_JOBS="3", CARGO_TARGET_DIR=str(ROOT / "target"))
    return env


def package(src, out, publisher):
    env = build_env()
    key = Path(os.environ.get("OPENIDEA_SIGNING_KEY", Path.home() / ".openidea-publisher" / f"{OWNER}.key"))
    if not key.is_file() or key.resolve().is_relative_to(ROOT):
        raise RuntimeError("签名私钥缺失或位于项目目录内，请检查 OPENIDEA_SIGNING_KEY。")
    for command in (["fmt", "--check"], ["test", "--locked"],
                    ["clippy", "--locked", "--all-targets", "--", "-D", "warnings"]):
        run("cargo", *command, cwd=src, env=env, live=True)

    cli = os.environ.get("OPENIDEA_PLUGIN_CLI") or shutil.which("openidea-plugin", path=env["PATH"])
    if not cli:
        # 官方仓库的 CLI 与本插件使用同一份 Cargo.lock 固定的 SDK 源码。
        cache = ROOT / "target/openidea-cli"
        cli = cache / "debug" / ("openidea-plugin.exe" if os.name == "nt" else "openidea-plugin")
        if not cli.is_file():
            info = json.loads(run("cargo", "metadata", "--locked", "--format-version", "1", cwd=src, env=env))
            sdk = next(p for p in info["packages"] if p["name"] == "openidea-plugin")
            workspace = Path(sdk["manifest_path"]).parents[3]
            run("cargo", "build", "--locked", "--manifest-path", workspace / "Cargo.toml",
                "-p", "ide-host", "--bin", "openidea-plugin", "--config",
                'profile.dev.package."*".opt-level=0', "--config", "profile.dev.package.rayon-core.opt-level=1",
                env=dict(env, CARGO_TARGET_DIR=str(cache), CARGO_INCREMENTAL="0", RAYON_NUM_THREADS="2"), live=True)

    paths = [(env.get("CARGO_HOME", Path.home() / ".cargo"), "/cargo"),
             (env.get("RUSTUP_HOME", Path.home() / ".rustup"), "/rustup"), (src, "/plugin"), (ROOT, "/repo")]
    env["CARGO_TARGET_WASM32_WASIP2_RUSTFLAGS"] = " ".join(
        f"--remap-path-prefix={path}={alias}" for path, alias in paths)
    run("cargo", "build", "--locked", "--release", "--target", "wasm32-wasip2",
        "--config", "profile.release.build-override.opt-level=1", cwd=src, env=env, live=True)
    wasm = ROOT / "target/wasm32-wasip2/release/openidea_apifox_sync.wasm"
    (src / "dist").mkdir(exist_ok=True)
    shutil.copyfile(wasm, src / "dist/plugin.wasm")
    run(cli, "pack", src, "--publisher", OWNER, "--key", key, "--out", out, env=env, live=True)
    run(cli, "check", out, env=env, live=True)
    with ZipFile(out) as archive:
        sig = json.loads(archive.read("SIGNATURE.json"))
        if (sig["publisher"] != OWNER or sig["key"] not in publisher["keys"]
                or sig["key"] in publisher.get("revoked-keys", [])):
            raise RuntimeError("本地签名与登记的有效公钥不匹配。")
        for path in ("plugin.toml", "dist/plugin.wasm", "icon.svg", "locales/zh-CN.json", "LICENSE", "README.md"):
            if archive.read(path) != (src / path).read_bytes():
                raise RuntimeError(f"安装包中的 {path} 与待发布源码不一致。")
    digest = hashlib.sha256(out.read_bytes()).hexdigest()
    (out.parent / "SHA256SUMS").write_bytes(f"{digest}  {out.name}\n".encode())
    return digest


def snapshot(src=None):
    # 已跟踪的代码可直接发版。新文件由维护者用 git add 明确选择。
    if git("branch", "--show-current") != "main":
        raise RuntimeError("请在插件仓库的 main 分支执行。")
    staged = set(filter(None, git("diff", "--cached", "--no-renames", "--name-only", "-z").split("\0")))
    saved = set(filter(None, git("diff", "--no-renames", "--name-only", "-z").split("\0")))
    if staged & saved:
        raise RuntimeError("有文件同时包含暂存和未暂存内容，请先核对。")
    changed = staged | saved
    for name in changed:
        if name not in META + ["LICENSE", "icon.svg"] and not re.fullmatch(
                r"(?:src|tests|examples)/.+\.rs|locales/[^/]+\.json", name):
            raise RuntimeError(f"存在发布范围外的修改，请先单独处理 {name}")
    extra = git("ls-files", "--others", "--exclude-standard", "--", "src", "tests", "examples", "locales")
    if extra:
        raise RuntimeError(f"发现未跟踪的源码，请先确认需要提交的文件并 git add\n{extra}")
    hashes = {}
    for name in filter(None, git("ls-files", "-z", "--cached").split("\0")):
        path = ROOT / name
        if path.is_symlink() or not path.resolve().is_relative_to(ROOT):
            raise RuntimeError(f"拒绝复制仓库外文件或符号链接 {name}")
        if not path.is_file():
            continue
        content = path.read_bytes()
        hashes[name] = hashlib.sha256(content).digest()
        if src:
            (src / name).parent.mkdir(parents=True, exist_ok=True)
            (src / name).write_bytes(content)
    return git("rev-parse", "HEAD"), changed, hashes


def bump(src, old, version):
    before = tomllib.loads((src / "plugin.toml").read_text(encoding="utf-8"))["change-notes"]
    after = f"Apifox Sync v{version} (see GitHub Releases)."
    for name in META:
        path = src / name
        text = path.read_text(encoding="utf-8")
        if name in ("Cargo.toml", "plugin.toml", "Cargo.lock"):
            prefix = 'name = "openidea-apifox-sync"\n' if name == "Cargo.lock" else ""
            pattern = "(?m)^" + re.escape(prefix + f'version = "{old}"') + "$"
            text, n = re.subn(pattern, prefix + f'version = "{version}"', text)
            if n != 1:
                raise RuntimeError(f"{name} 版本信息与 plugin.toml 不一致。")
        if name == "plugin.toml":
            text = text.replace("change-notes = " + json.dumps(before, ensure_ascii=False),
                                "change-notes = " + json.dumps(after), 1)
            if tomllib.loads(text)["change-notes"] != after:
                raise RuntimeError("无法更新 plugin.toml 的版本说明。")
        if name == "locales/zh-CN.json":
            locale = json.loads(text)
            notes = f"Apifox Sync v{version}，更新详情见 GitHub Releases。"
            locale = {after if k == before else k: v for k, v in locale.items()}
            locale[after] = notes
            text = json.dumps(locale, ensure_ascii=False, indent=2) + "\n"
        if name == "README.md":
            text = text.replace(f"{PLUGIN}-{old}.oiplugin", f"{PLUGIN}-{version}.oiplugin")
        path.write_text(text, encoding="utf-8", newline="\n")


def publish_assets(gh, tag, files, commit):
    # 草稿支持接续上传。已有附件只验证，同名内容不同就停止。
    def find_release():
        releases = json.loads(gh("api", f"repos/{SOURCE}/releases?per_page=100"))
        return next((r for r in releases if r["tag_name"] == tag), None)

    release = find_release()
    if not release:
        gh("release", "create", tag, "--repo", SOURCE, "--verify-tag", "--target", commit,
           "--draft", "--title", f"Apifox Sync {tag}", "--generate-notes")
        release = find_release()
    if not release or release["prerelease"]:
        raise RuntimeError("没有找到对应的正式版本或发布草稿。")
    expected = {p.name: "sha256:" + hashlib.sha256(p.read_bytes()).hexdigest() for p in files}
    assets = {a["name"]: a["digest"] for a in release["assets"]}
    if any(expected.get(name) != digest for name, digest in assets.items()):
        raise RuntimeError("同版本已有不同附件，已停止，未覆盖附件。")
    pending = [p for p in files if p.name not in assets]
    if release["draft"] and pending:
        gh("release", "upload", tag, "--repo", SOURCE, *pending)
        release = find_release()
    if not release or {a["name"]: a["digest"] for a in release["assets"]} != expected:
        raise RuntimeError("GitHub 附件 SHA-256 校验失败，请检查 Release。")
    if release["draft"]:
        gh("release", "edit", tag, "--repo", SOURCE, "--draft=false")
    published = json.loads(gh("api", f"repos/{SOURCE}/releases/tags/{tag}"))
    if published["draft"] or {a["name"]: a["digest"] for a in published["assets"]} != expected:
        raise RuntimeError("无法确认 Release 发布结果，请检查后重试。")
    print("GitHub Release", published["html_url"])


def release(version, dry, tmp):
    tag, branch = f"v{version}", f"apifox-sync-v{version}"
    message = f"Release {PLUGIN} {tag}"
    origin = f"https://github.com/{SOURCE}"
    fork = f"https://github.com/{FORK}.git"
    upstream = f"https://github.com/{UPSTREAM}"
    src, registry = tmp / "source", tmp / "registry"
    for option in ([], ["--push"]):
        url = git("remote", "get-url", *option, "--all", "origin")
        if url.removesuffix(".git") not in (origin, f"git@github.com:{SOURCE}"):
            raise RuntimeError("origin 与插件源码仓库不匹配。")
    head, changes, hashes = snapshot(src)
    manifest = tomllib.loads((src / "plugin.toml").read_text(encoding="utf-8"))
    old = manifest["version"]
    if manifest["id"] != PLUGIN or not VERSION.fullmatch(old) or not VERSION.fullmatch(version):
        raise RuntimeError("插件 ID 或版本不符合要求，请用三段式版本号。")
    resume = old == version and git("log", "-1", "--format=%s") == message and not changes
    if not resume and tuple(map(int, version.split("."))) <= tuple(map(int, old.split("."))):
        raise RuntimeError(f"请输入大于 {old} 的新版本。")
    if not resume:
        bump(src, old, version)
    print(f"[1/5] {PLUGIN} {old} -> {tag}" + (" (预演)" if dry else ""))
    if changes:
        print("一并提交的源码变更", *sorted(changes))
    gh = github()
    refs = dict(line.split()[::-1] for line in git("ls-remote", "origin", "refs/heads/main",
                                                 f"refs/tags/{tag}").splitlines())
    tagged = refs.get(f"refs/tags/{tag}")
    if tagged and (not resume or tagged != head):
        raise RuntimeError(f"远端已有不同的 {tag}，不移动标签。")
    if git("tag", "--list", tag) and (not resume or git("rev-parse", tag) != head):
        raise RuntimeError(f"本地已存在 {tag}，请核对标签。")
    git("diff", "--check", "HEAD", live=True)
    git("merge-base", "--is-ancestor", refs["refs/heads/main"], head)
    # 从上游取得完整的 main 历史，便于直接向落后的 Fork 推送独立分支。
    git("clone", "-q", "--config", "core.autocrlf=false", "--single-branch", "--no-tags",
        "--branch", "main", upstream + ".git", registry)
    entry = registry / ENTRY
    if not entry.is_file():
        if not dry:
            raise RuntimeError("首次市场登记尚未合并。请等待合并，或用 -DryRun 在 Fork 上预演。")
        print("首次登记尚未合并，预演使用 Fork 中的待审登记文件。")
        git("fetch", "--quiet", "--no-tags", fork, "main", cwd=registry)
        git("checkout", "FETCH_HEAD", "--", ENTRY, PUBLISHER, cwd=registry)
    publisher = tomllib.loads((registry / PUBLISHER).read_text(encoding="utf-8"))
    original = entry.read_text(encoding="utf-8")
    info = tomllib.loads(original)
    if OWNER not in publisher["owners"] or info["repository"].rstrip("/") != origin:
        raise RuntimeError("发布者或登记仓库与预期不一致。")
    if any(item["version"] == version for item in info["versions"]):
        raise RuntimeError(f"{tag} 已在市场登记。")

    print("[2/5] 格式、测试、Clippy、Wasm、发布者签名与官方 CLI 检查", flush=True)
    artifact = tmp / f"{PLUGIN}-{version}.oiplugin"
    digest = package(src, artifact, publisher)
    url = f"{origin}/releases/download/{tag}/{artifact.name}"
    updated = original.rstrip("\n") + f'\n\n[[versions]]\nversion = "{version}"\npackage = "{url}"\nsha256 = "{digest}"\n'
    if tomllib.loads(updated)["versions"] != info["versions"] + [dict(version=version, package=url, sha256=digest)]:
        raise RuntimeError("市场登记文件解析失败。")
    entry.write_text(updated, encoding="utf-8", newline="\n")
    git("diff", "--check", "--", ENTRY, cwd=registry)
    print("SHA-256", digest)
    existing = git("ls-remote", fork, f"refs/heads/{branch}", cwd=registry)
    if existing:
        git("fetch", "--quiet", "--no-tags", fork, f"refs/heads/{branch}", cwd=registry)
        diff = git("diff", "--name-only", "HEAD...FETCH_HEAD", cwd=registry)
        if not resume or diff != ENTRY or git("show", f"FETCH_HEAD:{ENTRY}", cwd=registry) != updated.rstrip("\n"):
            raise RuntimeError(f"Fork 的 {branch} 已有其他内容，已停止。")
    if dry:
        print("预演通过。未修改源码、标签、Release 或 Fork，未提交 PR。")
        return

    print("[3/5] 提交源码，同时推送 main 与标签")
    if snapshot() != (head, changes, hashes):
        raise RuntimeError("测试期间源码发生变化，请重新运行。")
    if not resume:
        for name in META:
            shutil.copyfile(src / name, ROOT / name)
        unstaged = set(filter(None, git("diff", "--no-renames", "--name-only", "-z").split("\0")))
        if not unstaged.issubset(changes | set(META)):
            raise RuntimeError("工作区出现了新的修改，已停止提交。")
        git("add", "-u", "--", *sorted(unstaged))
        git("diff", "--cached", "--check", live=True)
        git(*IDENTITY, "commit", "-m", message)
        head = git("rev-parse", "HEAD")
    if not tagged:
        git("push", "--atomic", "origin", f"{head}:refs/heads/main", f"{head}:refs/tags/{tag}")
    git("fetch", "--quiet", "--no-tags", "origin", f"refs/tags/{tag}:refs/tags/{tag}")

    print("[4/5] 上传并核对 GitHub Release 附件")
    dist = ROOT / "dist" / tag
    dist.mkdir(parents=True, exist_ok=True)
    files = [dist / artifact.name, dist / "SHA256SUMS"]
    for dest in files:
        shutil.copyfile(tmp / dest.name, dest)
    publish_assets(gh, tag, files, head)

    print("[5/5] 准备市场更新分支")
    title = f"Update {PLUGIN} to {tag}"
    if not existing:
        git(*IDENTITY, "commit", "-m", title, "--", ENTRY, cwd=registry)
        git("push", fork, f"HEAD:refs/heads/{branch}", cwd=registry)
    body = (f"**Plugin** {PLUGIN} · {origin}\n\n**Release notes** {origin}/releases/tag/{tag}\n\n"
            "- [x] Built from the linked source and signed by the publisher.\n"
            "- [x] The package passed the OpenIDEA CLI check.")
    link = f"{upstream}/compare/main...{OWNER}:{branch}?" + urlencode(dict(expand=1, title=title, body=body))
    (dist / "PR.txt").write_text(link + "\n", encoding="utf-8")
    print("请打开下方链接检查差异并手动提交 PR，链接也已保存到", dist / "PR.txt")
    print(link)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("version")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    try:
        (ROOT / "target").mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="publish-", dir=ROOT / "target") as folder:
            release(args.version.removeprefix("v"), args.dry_run, Path(folder))
    except (RuntimeError, OSError, ValueError, KeyError) as error:
        sys.exit(f"发布已停止。{error}")
