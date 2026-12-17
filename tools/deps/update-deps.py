#!/usr/bin/env python3
"""Writes DEPENDENCIES.md: every library the runtime is built from, for
tracking vulnerabilities (RustSec advisories name crates and versions).

    python3 tools/deps/update-deps.py           # rewrite DEPENDENCIES.md
    python3 tools/deps/update-deps.py --check   # fail if it is out of date

Run it after any change to a Cargo.toml or Cargo.lock, and commit the
result with the change. Needs cargo (it reads `cargo metadata` and
`cargo tree`, with --locked; it may download crates' manifests).

The file names no local paths: crates of this workspace are shown by name.
ParitasOS imports `cargo_section` from here for its own crates.
"""
import json
import os
import re
import subprocess
import sys
from collections import defaultdict

# What Paritas ships on: the OS image is x86_64 Debian.
SHIPPED_TARGET = "x86_64-unknown-linux-gnu"


def cargo(args, cwd):
    return subprocess.run(
        ["cargo", *args], cwd=cwd, check=True, capture_output=True, encoding="utf-8"
    ).stdout


def platform_of(target):
    """A cfg() target, in words."""
    if not target:
        return "all"
    t = target.replace(" ", "")
    for pattern, words in [
        (r'cfg\(target_os="linux"\)', "Linux"),
        (r"cfg\(unix\)", "Unix"),
        (r"cfg\(windows\)", "Windows"),
        (r'cfg\(not\(target_os="linux"\)\)', "not Linux"),
    ]:
        if re.fullmatch(pattern, t):
            return words
    return target


def cargo_section(root, title_level="##"):
    """The Markdown for the workspace at `root`: a table of every package
    it is built from, then the tree as shipped."""
    meta = json.loads(
        cargo(["metadata", "--format-version", "1", "--locked"], root)
    )
    packages = {p["id"]: p for p in meta["packages"]}
    members = set(meta["workspace_members"])
    # Who depends on each package, how, and on which platforms.
    users = defaultdict(set)
    kinds = defaultdict(set)
    platforms = defaultdict(set)
    for node in meta["resolve"]["nodes"]:
        parent = packages[node["id"]]["name"]
        for dep in node["deps"]:
            for dk in dep["dep_kinds"]:
                kind = dk["kind"] or "normal"
                users[dep["pkg"]].add(parent)
                kinds[dep["pkg"]].add(kind)
                platforms[dep["pkg"]].add(platform_of(dk["target"]))
    # What ends up in the program: reached from the workspace through
    # normal dependencies on Linux; what runs while building it: reached
    # through a build-dependency. Dev-dependencies (tests) and other
    # platforms' are in neither.
    edges = defaultdict(list)
    for node in meta["resolve"]["nodes"]:
        for dep in node["deps"]:
            for dk in dep["dep_kinds"]:
                if dk["kind"] == "dev":
                    continue
                if platform_of(dk["target"]) in ("Windows", "not Linux"):
                    continue
                edges[node["id"]].append((dep["pkg"], dk["kind"] == "build"))

    def reach(start, through_build):
        seen = set()
        todo = list(start)
        while todo:
            pid = todo.pop()
            for dep, build in edges[pid]:
                if build and not through_build:
                    continue
                if dep not in seen:
                    seen.add(dep)
                    todo.append(dep)
        return seen

    in_program = reach(members, False)
    at_build = reach(members, True) - in_program

    def shipped(pid):
        if pid in in_program:
            return "yes"
        return "build" if pid in at_build else "no"

    rows = []
    for pid, p in packages.items():
        if pid in members:
            continue
        source = p["source"] or ""
        if source.startswith("registry+"):
            where = "crates.io" if "crates.io" in source else "registry"
        elif source.startswith("git+"):
            where = "git " + source[4:].split("#")[0]
        else:
            where = "path"
        rows.append(
            (
                p["name"],
                p["version"],
                where,
                p.get("license") or "?",
                ", ".join(sorted(users[pid])),
                ", ".join(sorted(kinds[pid])),
                ", ".join(sorted(platforms[pid])),
                shipped(pid),
            )
        )
    rows.sort(key=lambda r: (r[0], r[1]))
    names = ", ".join(sorted(packages[m]["name"] for m in members))
    out = [
        f"{title_level} Rust crates ({names})",
        "",
        f"{len(rows)} packages from `Cargo.lock`. *Shipped*: *yes* if it is built",
        f"into the program that ships ({SHIPPED_TARGET}); *build* if it only",
        "runs while building it (build scripts, code generators); *no* if it",
        "is for tests or other platforms only.",
        "",
        "| Crate | Version | Source | License | Used by | Kind | Platforms | Shipped |",
        "|---|---|---|---|---|---|---|---|",
    ]
    for r in rows:
        out.append("| " + " | ".join(c.replace("|", "\\|") for c in r) + " |")
    tree = cargo(
        [
            "tree",
            "--workspace",
            "--locked",
            "-e",
            "normal,build",
            "--target",
            SHIPPED_TARGET,
            "--charset",
            "ascii",
            "--format",
            "{p}",
        ],
        root,
    )
    # Crates of the workspace print their folder: never a local path here.
    tree = re.sub(r" \((?:[A-Za-z]:)?[\\/][^)]*\)", "", tree)
    out += [
        "",
        f"{title_level}# Tree as shipped ({SHIPPED_TARGET})",
        "",
        "`(*)` marks a crate whose own dependencies are shown above already.",
        "",
        "```text",
        tree.rstrip("\n"),
        "```",
    ]
    return "\n".join(out) + "\n"


HEADER = """# Dependencies

Every library the Paritas runtime (`paritas`: the array, the server, the
command line and the web interface) is built from, for tracking
vulnerabilities: check the crates and versions below against advisories
([RustSec](https://rustsec.org/), or `cargo audit` in this folder).

**Generated** by `tools/deps/update-deps.py`: do not edit by hand. Run it
after any change to a `Cargo.toml` or `Cargo.lock` and commit the result
with the change; `--check` fails when this file is out of date. The web
interface (`crates/paritas-web/assets`) uses no JavaScript or CSS
libraries. The programs the server runs (Samba, NFS, mergerfs, smartctl,
mount tools) come with the OS: see ParitasOS's `DEPENDENCIES.md`.

"""


def generate(root):
    return HEADER + cargo_section(root)


def main():
    root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    path = os.path.join(root, "DEPENDENCIES.md")
    text = generate(root)
    if "--check" in sys.argv[1:]:
        try:
            with open(path, encoding="utf-8") as f:
                old = f.read().replace("\r\n", "\n")
        except FileNotFoundError:
            old = ""
        if old != text:
            print("DEPENDENCIES.md is out of date: run tools/deps/update-deps.py", file=sys.stderr)
            sys.exit(1)
        print("DEPENDENCIES.md is up to date")
        return
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)
    print(f"wrote {path}")


if __name__ == "__main__":
    main()
