"""Cache only crates.io build outputs from the pinned Cargo layout on Linux."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tomllib


def cache_key():
    # The workflow contains the SQLite profile overrides. Cargo also records
    # absolute paths, so a different Cargo home can invalidate every crate.
    inputs = [
        str(Path.cwd()),
        str(Path(os.environ.get("CARGO_HOME", "~/.cargo")).expanduser().resolve()),
        *(os.environ.get(k) for k in (
            "ImageOS", "ImageVersion", "RUNNER_ARCH", "RUSTFLAGS", "CC", "CFLAGS",
        )),
        *(subprocess.check_output(cmd, text=True) for cmd in (
            ["rustc", "-vV"], ["cargo", "-V"], ["cc", "-dumpmachine"],
            ["cc", "--version"],
        )),
        *(Path(p).read_text() for p in (
            "Cargo.lock", "Cargo.toml", "registry/Cargo.toml", "rust-toolchain.toml",
            ".github/workflows/ci.yml", __file__,
        )),
    ]
    return "cli-deps-" + hashlib.sha256(json.dumps(inputs).encode()).hexdigest()


def dependencies():
    packages = tomllib.loads(Path("Cargo.lock").read_text())["package"]
    registry = "registry+https://github.com/rust-lang/crates.io-index"
    # A workspace/path package must never be reused, even on a name collision.
    local = {p["name"] for p in packages if p.get("source") != registry}
    return {p["name"] for p in packages if p.get("source") == registry} - local


def inventory(root, allowed):
    # Check the entire staged tree before exposing any part of it to Cargo.
    if root.is_symlink():
        raise ValueError("linked build directory")
    crates = list(root.iterdir())
    if not crates or any(p.name not in allowed or not p.is_dir() for p in crates):
        raise ValueError("unexpected dependency")
    files = {}
    for path in root.rglob("*"):
        if path.is_symlink() or not (path.is_dir() or path.is_file()):
            raise ValueError("unexpected file type")
        if path.is_file():
            with path.open("rb") as f:
                files[str(path.relative_to(root))] = [
                    path.stat().st_mode, hashlib.file_digest(f, "sha256").hexdigest()
                ]
    if not files:
        raise ValueError("empty dependency cache")
    return files


def stage(build, cache):
    allowed = dependencies()
    cache.mkdir()
    root = cache / "build"
    root.mkdir()
    for crate in build.iterdir():
        if crate.name in allowed and crate.is_dir() and not crate.is_symlink():
            shutil.copytree(crate, root / crate.name, symlinks=True)
    (cache / "files.json").write_text(json.dumps(inventory(root, allowed)))


def restore(build, cache):
    root = cache / "build"
    manifest = cache / "files.json"
    if cache.is_symlink() or manifest.is_symlink() or not manifest.is_file():
        raise ValueError("missing cache inventory")
    if inventory(root, dependencies()) != json.loads(manifest.read_text()):
        raise ValueError("invalid cache inventory")
    build.parent.mkdir(parents=True, exist_ok=True)
    root.rename(build)


if __name__ == "__main__":
    command = sys.argv[1]
    if command == "key":
        print("key=" + cache_key())
    else:
        action = {"stage": stage, "restore": restore}[command]
        action(Path("target/debug/build"), Path(os.environ["RUNNER_TEMP"]) / "art-cli-deps")
