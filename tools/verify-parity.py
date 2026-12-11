#!/usr/bin/env python3
"""Independent check of Paritas P and Q parity on sampled offsets.

P = XOR of data regions; Q = sum over slots of 2^slot * D_slot in GF(2^8),
polynomial 0x11D. Data regions shorter than the parity count as zeros.
Usage: verify-parity.py SAMPLES P_PART Q_PART DATA_PART...  (slot order)
"""
import os, random, sys

def gf_mul(a, b):
    p = 0
    while b:
        if b & 1:
            p ^= a
        a = ((a << 1) ^ 0x11D) if a & 0x80 else (a << 1)
        b >>= 1
    return p

MUL = [[gf_mul(c, x) for x in range(256)] for c in range(256)]

def size(path):
    with open(path, 'rb') as f:
        return f.seek(0, 2)

def read(path, off, n):
    with open(path, 'rb') as f:
        f.seek(off)
        b = f.read(n)
    return b + bytes(n - len(b))

samples, p_part, q_part, data = int(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4:]
total = size(p_part)
sizes = [size(d) for d in data]
coef = [1]
for _ in data[1:]:
    coef.append(gf_mul(coef[-1], 2))
rng = random.Random(1)
block = 4096
bad = 0
# Always include the start, the end, and every data disk's last block.
offsets = {0, total - block} | {s - block for s in sizes} | {s for s in sizes if s < total}
while len(offsets) < samples:
    offsets.add(rng.randrange(total // block) * block)
for off in sorted(offsets):
    p = bytearray(block)
    q = bytearray(block)
    for k, d in enumerate(data):
        if off >= sizes[k]:
            continue
        b = read(d, off, block)
        m = MUL[coef[k]]
        for i, x in enumerate(b):
            p[i] ^= x
            q[i] ^= m[x]
    if read(p_part, off, block) != bytes(p) or read(q_part, off, block) != bytes(q):
        bad += 1
        print(f"MISMATCH at offset {off}")
print(f"{len(offsets)} samples of {block} bytes over {total} bytes: {bad} mismatched")
sys.exit(1 if bad else 0)
