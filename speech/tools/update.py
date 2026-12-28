import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import tempfile
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VENDOR = ROOT / "vendor" / "tinyasr"
SOURCE = "https://github.com/dkaraush/tinyasr.git"
MODELS = "TelegramMessenger/TinyASR"
KEPT = ("Cargo.toml", "LICENSE", "src")
SUPPORT = {"silero_vad.onnx.gz", "tinylid.bin.gz"}
PREFERRED = {"en": "en-ru-uk"}


def git(*args, cwd=None):
    return subprocess.run(
        ["git", *args], cwd=cwd, check=True, capture_output=True, text=True
    ).stdout.strip()


def get(url):
    with urllib.request.urlopen(url, timeout=60) as response:
        return json.load(response)


def latest_ref():
    versions = []
    for line in git("ls-remote", "--tags", "--refs", SOURCE).splitlines():
        match = re.fullmatch(r".*refs/tags/(v?(\d+)\.(\d+)\.(\d+))", line)
        if match:
            versions.append((tuple(map(int, match.groups()[1:])), match[1]))
    return max(versions)[1] if versions else "HEAD"


def digest(folder):
    result = hashlib.sha256()
    for path in sorted(p for p in folder.rglob("*") if p.is_file()):
        result.update(path.relative_to(folder).as_posix().encode() + b"\0")
        result.update(path.read_bytes().replace(b"\r\n", b"\n") + b"\0")
    return result.hexdigest()


def fetch_source(ref, target):
    git("init", "-q", str(target))
    git("remote", "add", "origin", SOURCE, cwd=target)
    git("config", "core.autocrlf", "false", cwd=target)
    git("sparse-checkout", "set", "--no-cone", "/Cargo.toml", "/LICENSE", "/src/", cwd=target)
    git("fetch", "-q", "--depth", "1", "--filter=blob:none", "origin", ref, cwd=target)
    git("checkout", "-q", "FETCH_HEAD", cwd=target)
    commit = git("rev-parse", "HEAD", cwd=target)
    clean = target / "kept"
    clean.mkdir()
    for name in KEPT:
        shutil.move(target / name, clean / name)
    return commit, clean


def manifest():
    revision = get(f"https://huggingface.co/api/models/{MODELS}")["sha"]
    files = {}
    for entry in get(f"https://huggingface.co/api/models/{MODELS}/tree/{revision}/models"):
        name = entry["path"].removeprefix("models/")
        if name.endswith(".tzf.gz") or name in SUPPORT:
            files[name] = {"bytes": entry["size"], "sha256": entry["lfs"]["oid"]}
    if not SUPPORT <= files.keys():
        raise SystemExit("The model repository no longer has the support files")
    packs = sorted(name.removesuffix(".tzf.gz") for name in files if name.endswith(".tzf.gz"))
    languages = {}
    for pack in sorted(packs, key=lambda p: (p.count("-"), p)):
        for code in pack.split("-"):
            languages.setdefault(code, pack)
    for code, pack in PREFERRED.items():
        if pack in packs:
            languages[code] = pack
    return {
        "repository": MODELS,
        "revision": revision,
        "languages": dict(sorted(languages.items())),
        "files": dict(sorted(files.items())),
    }


def output(**values):
    for name, value in values.items():
        print(f"{name}={value}")
    if target := os.environ.get("GITHUB_OUTPUT"):
        with open(target, "a", encoding="utf-8") as file:
            file.writelines(f"{name}={value}\n" for name, value in values.items())


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8", newline="\n")


def update():
    models_path, upstream_path = ROOT / "models.json", ROOT / "upstream.json"
    first = not upstream_path.exists()
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as temp:
        ref = latest_ref()
        commit, clean = fetch_source(ref, Path(temp) / "source")
        source_changed = not VENDOR.exists() or digest(clean) != digest(VENDOR)
        if source_changed:
            shutil.rmtree(VENDOR, ignore_errors=True)
            shutil.copytree(clean, VENDOR)
    models = manifest()
    previous = None if first else json.loads(models_path.read_text(encoding="utf-8"))
    models_changed = first or any(
        previous[key] != models[key] for key in ("languages", "files")
    )
    if not (source_changed or models_changed):
        output(changed="false")
        return
    if models_changed:
        write_json(models_path, models)
    write_json(upstream_path, {"repository": SOURCE, "ref": ref, "commit": commit})
    subprocess.run(["cargo", "update", "--workspace"], cwd=ROOT, check=True)
    content = digest(VENDOR) + json.dumps([models["languages"], models["files"]])
    output(
        changed="true",
        key=hashlib.sha256(content.encode()).hexdigest()[:12],
        commit=commit,
        source=str(source_changed).lower(),
        models=str(models_changed).lower(),
    )


def fetch(packs):
    models = json.loads((ROOT / "models.json").read_text(encoding="utf-8"))
    folder = ROOT / "models"
    folder.mkdir(exist_ok=True)
    for name in sorted(SUPPORT | {f"{pack}.tzf.gz" for pack in packs}):
        expected = models["files"][name]["sha256"]
        path = folder / name
        if path.exists() and hashlib.sha256(path.read_bytes()).hexdigest() == expected:
            continue
        url = f"https://huggingface.co/{MODELS}/resolve/{models['revision']}/models/{name}"
        with urllib.request.urlopen(url, timeout=120) as response:
            data = response.read()
        if hashlib.sha256(data).hexdigest() != expected:
            raise SystemExit(f"{name}: checksum mismatch")
        path.write_bytes(data)
        print(f"{name}: verified")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("update")
    commands.add_parser("fetch").add_argument("packs", nargs="+")
    arguments = parser.parse_args()
    if arguments.command == "update":
        update()
    else:
        fetch(arguments.packs)
