#!/usr/bin/env python3
"""Writes and checks files whose contents follow from their names, for
stress tests on real hardware (crashes, power cuts, disks pulled out).

    workload.py write DIR [--seconds N] [--max-mib M] [--keep-gib G] [--seed S]
    workload.py verify DIR

`write` makes files named `w<seed>-<n>-<bytes>.bin`. Each is written under
a temporary name, flushed (fsync), renamed to its name and the folder
flushed. So after any crash, every file with its final name must read
back exactly; unfinished temporary files may be anything. It also deletes
old files at random, to keep space turning over, and stops at --seconds,
or when the folder holds --keep-gib.

`verify` regenerates each file's contents from its name and compares,
deletes leftover temporary files, and exits 1 if any file is wrong, 2 if
the folder is missing or holds no test files (not mounted, say).

Standard library only: the Paritas image has Python 3 but no fio.
"""
import argparse
import os
import random
import re
import sys
import time

NAME = re.compile(r"^w(\d+)-(\d+)-(\d+)\.bin$")
CHUNK = 4 << 20


def contents(seed, n, size):
    """The file's bytes, in chunks."""
    rng = random.Random(f"{seed}-{n}")
    left = size
    while left:
        step = min(CHUNK, left)
        yield rng.randbytes(step)
        left -= step


def fsync_dir(path):
    if os.name == "nt":  # Windows cannot open a folder to flush it
        return
    fd = os.open(path, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def held(folder):
    return sum(
        int(m.group(3)) for m in map(NAME.match, os.listdir(folder)) if m
    )


def write(args):
    os.makedirs(args.dir, exist_ok=True)
    rng = random.Random()
    start = time.monotonic()
    n = max(
        [int(m.group(2)) for m in map(NAME.match, os.listdir(args.dir)) if m and int(m.group(1)) == args.seed],
        default=-1,
    ) + 1
    written = files = 0
    keep = int(args.keep_gib * (1 << 30))
    while time.monotonic() - start < args.seconds:
        # Mostly small files, some large: 4 KiB up to --max-mib.
        size = int(min(args.max_mib << 20, 4096 * 2 ** rng.uniform(0, 14)))
        name = f"w{args.seed}-{n}-{size}.bin"
        tmp = os.path.join(args.dir, f".{name}.tmp")
        with open(tmp, "wb") as f:
            for chunk in contents(args.seed, n, size):
                f.write(chunk)
            f.flush()
            os.fsync(f.fileno())
        os.rename(tmp, os.path.join(args.dir, name))
        fsync_dir(args.dir)
        written += size
        files += 1
        n += 1
        if held(args.dir) > keep:
            names = [x for x in os.listdir(args.dir) if NAME.match(x)]
            for x in rng.sample(names, max(1, len(names) // 4)):
                os.unlink(os.path.join(args.dir, x))
            fsync_dir(args.dir)
        if files % 20 == 0:
            secs = time.monotonic() - start
            print(f"{files} files, {written / 2**20:.0f} MiB, {written / 2**20 / secs:.1f} MiB/s", flush=True)
    print(f"done: {files} files, {written / 2**20:.0f} MiB in {time.monotonic() - start:.0f}s", flush=True)


def verify(args):
    if not os.path.isdir(args.dir):
        print(f"{args.dir} is not a folder (not mounted?)", flush=True)
        return 2
    good = bad = tmp = 0
    total = 0
    for root, _, names in os.walk(args.dir):
        for x in sorted(names):
            path = os.path.join(root, x)
            if x.startswith(".") and x.endswith(".tmp"):
                os.unlink(path)
                tmp += 1
                continue
            m = NAME.match(x)
            if not m:
                continue
            seed, n, size = map(int, m.groups())
            ok = os.path.getsize(path) == size
            if ok:
                with open(path, "rb") as f:
                    for want in contents(seed, n, size):
                        if f.read(len(want)) != want:
                            ok = False
                            break
            if ok:
                good += 1
                total += size
            else:
                bad += 1
                print(f"BAD: {path}", flush=True)
    if good + bad == 0:
        print(f"no test files in {args.dir}", flush=True)
        return 2
    print(f"verified {good} files ({total / 2**20:.0f} MiB), {bad} bad, {tmp} unfinished removed")
    return 1 if bad else 0


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    w = sub.add_parser("write")
    w.add_argument("dir")
    w.add_argument("--seconds", type=float, default=float("inf"))
    w.add_argument("--max-mib", type=int, default=64)
    w.add_argument("--keep-gib", type=float, default=4)
    w.add_argument("--seed", type=int, default=1)
    v = sub.add_parser("verify")
    v.add_argument("dir")
    args = p.parse_args()
    if args.cmd == "write":
        write(args)
        return 0
    return verify(args)


if __name__ == "__main__":
    sys.exit(main())
