"""python size_and_speed.py <file.pgn.zst>   -- size, conversion, exact recovery and search times."""

import hashlib
import os
import subprocess
import sys
import tempfile
import time

SEARCHES = [
    "white.rating >= 2800 and black.rating >= 2800",
    'moves "1. e4 c5 2. Nf3 d6 3. d4"',
    'position "r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w"',
    'material "KRP+kr"',
    "checkmate",
]


def timed(*command):
    start = time.perf_counter()
    done = subprocess.run(["chesstensors", *command], capture_output=True, text=True)
    if done.returncode == 1:
        sys.exit(done.stderr)
    return time.perf_counter() - start, done.stdout.strip()


def sha256(command):
    digest = hashlib.sha256()
    with subprocess.Popen(command, stdout=subprocess.PIPE) as process:
        while part := process.stdout.read(1 << 20):
            digest.update(part)
    return digest.hexdigest()


source = sys.argv[1]
with tempfile.TemporaryDirectory() as folder:
    print(f"{'source':10} {os.path.getsize(source) / 1e6:10.1f} MB")
    for name, options in (("normal", []), ("exact", ["--exact"])):
        file = os.path.join(folder, name + ".chesst")
        seconds, _ = timed("pack", *options, source, file)
        print(f"{name:10} {os.path.getsize(file) / 1e6:10.1f} MB, packed in {seconds:.1f} s")
    print(f"{'check':10} {timed('check', file)[0]:10.2f} s")
    for search in SEARCHES:
        timed("count", search, file)  # the first time may read the disk
        seconds, found = timed("count", search, file)
        print(f"{seconds:8.3f} s {int(found):12,} games  {search}")
    same = sha256(["zstd", "-dcq", source]) == sha256(["chesstensors", "unpack", file])
    print("exact mode gives back", "the same bytes" if same else "DIFFERENT BYTES")
    sys.exit(not same)
