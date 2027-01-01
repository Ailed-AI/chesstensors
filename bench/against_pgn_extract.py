"""python against_pgn_extract.py <path of pgn-extract> <file.pgn>   -- the same games found, and the time of each.

Games are matched by their Site tag, which is unique in Lichess files.
"""

import os
import re
import subprocess
import sys
import tempfile
import time
from collections import Counter

PIECES = "k1q0r1b0n0p"
WILD = "????????/?????N??/????????/????????/????????/????????/????????/????????"
# Name, options of pgn-extract, options and search of chesstensors.
TESTS = [
    ("Copy everything", [], [""]),
    ("Opening", ["-P", "-vopening.txt"], ['moves "1. e4 c5 2. Nf3"']),
    ("White rated 2000 or more", ["-trating.txt"], ["white.rating >= 2000"]),
    ("Position with wildcards", ["--fenpattern", "*/?????N??/*/*/*/*/*/*"], [f'position "{WILD}"']),
    ("Rook and pawns against rook", ["--materialy", f"0 {PIECES}+ {PIECES}0"], ['material "KRP+kr"']),
    ("The same, lasting 2 half-moves", ["--materialy", f"2 {PIECES}+ {PIECES}0"], ['material "KRP+kr" for 2']),
    ("The same, either colour", ["--materialz", f"2 {PIECES}+ {PIECES}0"], ['player.material "KRP+kr" for 2']),
    ("Checkmate", ["--checkmate"], ["checkmate"]),
    ("Without duplicates", ["-D"], ["--unique", ""]),
]


def timed(command, folder, **environment):
    start = time.perf_counter()
    done = subprocess.run(command, cwd=folder, capture_output=True, text=True, env={**os.environ, **environment})
    if done.returncode not in (0, 2):
        sys.exit(done.stderr)
    return time.perf_counter() - start


def sites(folder, name):
    with open(os.path.join(folder, name), encoding="utf-8", errors="replace") as file:
        return Counter(re.findall(r'^\[Site "([^"]*)"', file.read(), re.M))


program, source = map(os.path.abspath, sys.argv[1:3])
wrong = 0
with tempfile.TemporaryDirectory() as folder:
    for name, text in (("opening.txt", "1. e4 c5 2. Nf3\n"), ("rating.txt", 'WhiteElo >= "2000"\n')):
        with open(os.path.join(folder, name), "w") as out:
            out.write(text)
    one = timed(["chesstensors", "pack", source, "games.chesst"], folder, RAYON_NUM_THREADS="1")
    os.remove(os.path.join(folder, "games.chesst"))
    print(f"converting the PGN, once: {one:.2f} s on one thread, {timed(['chesstensors', 'pack', source, 'games.chesst'], folder):.2f} s on all")
    print(f"{'':32}{'found':>8}{'pgn-extract':>13}{'1 thread':>10}{'all':>8}")
    for name, theirs, (*options, search) in TESTS:
        a = timed([program, "-s", "--quiet", *theirs, "-oa.pgn", source], folder)
        command = ["chesstensors", "find", *options, search, "games.chesst", "b.pgn"]
        b, c = timed(command, folder, RAYON_NUM_THREADS="1"), timed(command, folder)
        x, y = sites(folder, "a.pgn"), sites(folder, "b.pgn")
        wrong += x != y
        print(f"{name:32}{y.total():8,}{a:11.2f} s{b:8.2f} s{c:6.2f} s", "" if x == y else f"DIFFERENT: pgn-extract found {x.total():,}")
sys.exit(wrong > 0)
