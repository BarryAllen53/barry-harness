import json
import os
import re
import subprocess
import sys


def api(path, *args):
    repo = os.environ["GITHUB_REPOSITORY"]
    return json.loads(subprocess.check_output(
        ["gh", "api", f"repos/{repo}/{path}", *args], text=True, encoding="utf-8"
    ))


def eligible(pr, repo):
    return (
        pr["state"] == "open" and not pr["draft"]
        and pr["user"]["login"] == "dependabot[bot]"
        and pr["base"]["ref"] == "main"
        and (pr["head"]["repo"] or {}).get("full_name") == repo
        and pr["head"]["ref"].startswith("dependabot/")
        and pr["mergeable"] is True and pr["mergeable_state"] == "clean"
        and not any(label["name"].lower() in {"hold", "do not merge", "no-automerge"}
                    for label in pr["labels"])
    )


def allowed_file(file, actions=False):
    if file["status"] != "modified":
        return False
    if not actions:
        return bool(re.fullmatch(r"(?:(?:[^/]+/)*Cargo\.toml|Cargo\.lock)", file["filename"]))
    if not re.fullmatch(r"\.github/workflows/[^/]+\.ya?ml", file["filename"]):
        return False
    lines = file.get("patch", "").splitlines()
    old = [line[1:] for line in lines if line.startswith("-")]
    new = [line[1:] for line in lines if line.startswith("+")]
    pin = re.compile(r"( *(?:- +)?uses: +[\w.-]+/[\w./-]+@)[0-9a-f]{40}( *#.*)?")
    return (0 < len(old) == len(new) == file.get("additions") == file.get("deletions")
            and all(pin.fullmatch(a) and pin.fullmatch(b) and a.split("@")[0] == b.split("@")[0]
                    for a, b in zip(old, new)))


def green(checks):
    names = set()
    for check in checks:
        if check["app"]["id"] == 15368 and check["name"] in ("check", "dependency-review"):
            if check["conclusion"] != "success":
                return False
            names.add(check["name"])
        if check["status"] != "completed" or check["conclusion"] not in ("success", "neutral", "skipped"):
            return False
    return names == {"check", "dependency-review"}


def candidate(number, actions=False):
    pr = api(f"pulls/{number}")
    if not eligible(pr, os.environ["GITHUB_REPOSITORY"]):
        return None
    files = api(f"pulls/{number}/files?per_page=100")
    if not files or len(files) != pr["changed_files"] or not all(allowed_file(f, actions) for f in files):
        return None
    head = pr["head"]["sha"]
    base = api("commits/main")["sha"]
    if not all(re.fullmatch("[0-9a-f]{40}", s) for s in (head, base)):
        return None
    if actions and api(f"compare/{base}...{head}")["behind_by"]:
        return None
    checks = api(f"commits/{head}/check-runs?per_page=100")
    if checks["total_count"] != len(checks["check_runs"]) or not green(checks["check_runs"]):
        return None
    reviews = api(f"pulls/{number}/reviews?per_page=100")
    if len(reviews) >= 100 or any(r["state"] == "CHANGES_REQUESTED" for r in reviews):
        return None
    status = api(f"commits/{head}/status")
    if status["total_count"] and status["state"] != "success":
        return None
    return {"number": str(number), "head": head, "base": base}


def select():
    pulls = api("pulls?base=main&state=open&per_page=100&sort=updated&direction=desc")
    updates = [p for p in pulls if p["user"]["login"] == "dependabot[bot]"]
    offset = int(os.environ.get("GITHUB_RUN_NUMBER", 0)) % max(1, len(updates))
    for pr in updates[offset:] + updates[:offset]:
        chosen = candidate(pr["number"])
        if chosen:
            with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
                for key, value in chosen.items():
                    print(f"{key}={value}", file=out)
            print("Selected PR", chosen["number"])
            return
    print("No eligible dependency update")


def merge_verified(actions=False):
    number = int(os.environ["NUMBER"])
    current = candidate(number, actions)
    if not current or any(os.environ[key.upper()] != value for key, value in current.items()):
        sys.exit("The PR or main changed during validation")
    if api("commits/main")["sha"] != current["base"]:
        sys.exit("main advanced during validation")
    result = api(f"pulls/{number}/merge", "-X", "PUT", "-f", "merge_method=squash",
                 "-f", "sha=" + current["head"])
    if not result["merged"]:
        sys.exit("GitHub refused the merge")


def validate():
    changes = subprocess.check_output(["git", "diff", "--cached", "--raw", "-z"]).split(b"\0")
    if not 1 < len(changes) <= 401:
        sys.exit("Unexpected number of changes")
    for info, path in zip(changes[::2], changes[1::2]):
        if not (info.startswith(b":100644 100644 ") and info.endswith(b" M")
                and path.startswith((b"crates/", b"frontend/src/", b"src-tauri/src/", b"xtask/src/"))
                and path.endswith(b".rs") and not path.endswith(b"/build.rs")):
            sys.exit("Quality bot can only modify existing Rust source files")


def test():
    checks = [{"name": name, "app": {"id": 15368}, "status": "completed", "conclusion": "success"}
              for name in ["check", "dependency-review"]]
    assert green(checks) and not green(checks[:1])
    for conclusion in (None, "failure", "skipped", "cancelled"):
        assert not green([checks[0], dict(checks[1], conclusion=conclusion)])
    assert not green([*checks, dict(checks[0], name="CodeQL", conclusion="failure")])
    assert allowed_file({"status": "modified", "filename": "crates/bh-tools/Cargo.toml"})
    assert not allowed_file({"status": "modified", "filename": "src-tauri/src/main.rs"})
    workflow = dict(status="modified", filename=".github/workflows/ci.yml", additions=1, deletions=1,
                    patch="-  - uses: actions/checkout@" + "a"*40 + "\n+  - uses: actions/checkout@" + "b"*40)
    assert not allowed_file(workflow) and allowed_file(workflow, True)
    assert not allowed_file(dict(workflow, additions=2), True)
    assert not allowed_file(dict(workflow, patch=workflow["patch"].replace("actions/", "other/", 1)), True)
    pr = dict(state="open", draft=False, user={"login": "dependabot[bot]"}, base={"ref": "main"},
              head={"ref": "dependabot/cargo/update", "repo": {"full_name": "origin"}},
              mergeable=True, mergeable_state="clean", labels=[])
    assert eligible(pr, "origin") and not eligible(pr, "fork")
    assert not eligible(dict(pr, labels=[{"name": "hold"}]), "origin")
    assert not eligible(dict(pr, draft=True), "origin")


if __name__ == "__main__":
    {"select": select, "merge": merge_verified, "merge-actions": lambda: merge_verified(True),
     "validate": validate, "test": test}[sys.argv[1]]()
