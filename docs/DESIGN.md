# Design notes

Why chesstensors exists, what was tried, and what the numbers do and do not show. Measurements were made on
2026-12-30 on an Apple M4 Max with 16 threads, mostly with a throwaway prototype of this format.

## Goals

1. A computer can count, split, filter and read games without scanning a file.
2. Facts have a defined name and type, instead of ad hoc tags and commands hidden in comments.
3. Training a model does not require parsing text.
4. Everything converts from and to PGN, which remains the format for people.
5. The format is free to implement and the library is free to build products on.

## What is wrong with PGN

- **Boundaries are guessed.** A comment may contain a line that looks like a tag.
- **SAN needs a move generator.** `Nf3` does not say where the knight comes from.
- **Data hides in text.** Clocks, evaluations and draw offers live in comments.
- **Nobody follows one PGN.** The standard defines a loose import form and a strict export form. 8.4% of the
  games in Lichess 2013-01 contain over-specified moves such as `Rd1d2`; old Chess960 dumps contain illegal castling.
- **There is no version, checksum or registry**, and no one to arbitrate changes.

PGN can be read in parallel: with a good parser, reading the moves of 93 MB drops from 714 ms on one thread to
59 ms on 16. The point is not that PGN cannot be fast, but that every reader has to solve the same problems again.

## Earlier attempts

| | |
|---|---|
| PGC (PGN standard, section 20) | Official binary form, "under development" since the 1990s |
| BCGN (2020) | Own container without comments or variations |
| JGN (2021) | JSON lines; the author ran out of time |
| OCGDB (2021) | SQLite database; still beta |
| Aix (2026) | Parquet with a DuckDB extension. The strongest: over 7 billion games published |

Aix proves the value of columns. Its Lichess schema has no comments, variations or original tag order.

## Why not Parquet

Parquet was the first proposal and the baseline to beat.

| | Lichess 2013-01 | Lichess 2026-11 sample |
|---|---|---|
| PGN | 92.8 MB | 130.0 MB |
| PGN, `zstd -19` | 17.6 MB | 18.0 MB |
| Parquet, 16-bit moves | 16.6 MB | 11.0 MB |
| Prototype of this format | 12.6 MB | 7.6 MB |

All of them could reproduce the original bytes. **The saving comes from the encodings, not the container**: Parquet
with the same encodings would end up close (an estimate, by adding up columns). What an own container buys is a
chess schema that is enforced, recovery, and a small dependency tree. What it costs is that DuckDB, Polars and
PyArrow cannot open it, so the Python package exports Arrow and Parquet. That lives in Python because the Rust
crates for Parquet would multiply the dependencies of a small library.

## Moves in one byte

Storing a move as its index in the list of legal moves takes 6.6 bits after compression, but every reader then
needs an identical move generator. Fixed codes per piece take 6.7 bits and need none. Plain 16-bit moves take 10.6.
Coding "piece and destination" in a byte is an old idea, used in related ways by SCID and BCGN.

## Search

- `player.x` tests White or Black, separately in each test: two tests may be true for different players.
- An unknown fact makes a test neither true nor false, so `not` does not find the game either. `2018.??.??` is not
  before May 2018. `has` asks whether the fact is known.
- An unknown field name is an error, not an empty result.
- `--unique` compares the start and the moves, not the names, which differ between sources. Short games that repeat
  are therefore removed too.
- Variations and comments are not searched.
- `material ... for n` asks for a balance that lasts. In Lichess 2013-01, 242 of the 846 games that reach rook and
  pawns against rook leave it within two half-moves.
- `--eco` names the last position of the game's first 40 half-moves that is in the table, by any order of moves. It
  runs on the result: to search by the codes it adds, write a file first. It only fills gaps.
- `--format json` writes one object per line with the fields under their own names. `uci` and `fen` write the main line
  only. Castling is written `e1g1`, or as king takes rook (`e1h1`) in Chess960.

## Position search needs no index, so far

Scanning 121,332 games for a position took 7.6 ms. An on-disk position index built for another project took 40% of
the PGN's size, more than these files. An index can live in a separate file if someone needs it.

## A bridge for training: Maia-2

Maia-1 asks for `pgn-extract`. Maia-2 decompresses each month to disk, scans it line by line for results to
find game boundaries, parses it with python-chess and builds each tensor in Python.

`python/examples/maia2_data.py` produces the same batches as Maia-2's own code: 109,101 positions from 55,676 games,
using the filters and quotas of its published configuration. Every value is identical except the side information of
122 positions, where Maia-2 has [a bug](https://github.com/CSSLab/maia2/issues/23). `maia2_check.py` repeats the test.

| One CPU core | |
|---|---|
| Maia-2: PGN, tensors | 40.6 + 10.6 = 51.2 s |
| chesstensors: filters, positions, tensors | 0.4 s |
| Converting the PGN, once, on 16 threads | 0.5 s |

**Most of the gain is Rust replacing Python.** A Rust PGN parser alone would take about 0.4 s to read the games. What
the format adds is that this cost is paid once, not in every epoch and experiment.

**Faster loading only helps when the GPU is waiting.** One pass over the same 315,950 positions, from 172,683 games,
on a GTX 1660 with 6 logical CPUs of a Ryzen 7 5700G, batches of 1024:

| | Maia-2's pipeline | chesstensors |
|---|---|---|
| Prepare the positions | 113 s | 0.7 s |
| Train a small model (2.7M parameters, about Maia-1's size) | 36 s | 25 s |
| **Small model, total** | **148 s** | **25 s** |
| Train the Maia-2 model (23.3M parameters) | 200 s | 188 s |
| **Maia-2 model, total** | **314 s** | **188 s** |

- Training times are extrapolated from the speed over part of the positions, except for chesstensors with the small
  model, which completed the pass.
- The totals run one stage after the other. Maia-2 prepares the next chunk while it trains, so in a long run its total
  tends to the slower stage: at best 113 s for the small model and 200 s for its own. **For Maia-2's own model on this
  GPU the gain is therefore small**, about 6%; for the small one it is at least 4 times.
- The server was running other jobs on other cores. Each figure is one run.

The same pass on an RTX 3060 with a Ryzen 7 3700X (16 logical CPUs), otherwise almost idle:

| | Maia-2's pipeline | chesstensors |
|---|---|---|
| Prepare the positions | 42-48 s | 0.5 s |
| Train a small model | 13.8 s | 12.2 s |
| **Small model, total** | **57-62 s** | **13 s** |
| Train the Maia-2 model | 123 s | 117-120 s |
| **Maia-2 model, total** | **165-168 s** | **117-121 s** |

- The small model completed the pass; the times of the Maia-2 model are extrapolated from about 54,000 positions.
  Each case was run two or three times, the last with `bench/train_maia2.py`.
- With preparation and training overlapped, as in a long run, Maia-2's pipeline takes at best 43 s for the small model
  and 123 s for its own. The gain is then about 3.4 times and 5%.
- The GPU is the limit for the Maia-2 model: 2,700 positions per second. Its pipeline prepares about 7,400 per second
  on these 16 threads, so **it would start to hold back GPUs that train faster than that** with this much CPU.
  chesstensors delivers 1.5 million per second.
- Python 3.14, PyTorch 2.15 and python-chess 1.11.2. Maia-2 officially supports Python up to 3.12.

On an M4 Max the Maia-2 model trains at 3,700 positions per second and its GPU is also the limit. The faster the GPU,
the smaller the model or the fewer the CPU cores, the more the pipeline matters. A GPU fast enough to outrun Maia-2's
pipeline with its own model has not been tried.
These runs measure speed only.

### Does a model learn as well from it?

`PositionDataset` mixes positions among 16 blocks at a time, not over the whole file. The same model was trained three
times each way on the same 1,231,266 positions, for three epochs, and tested on 170,968 positions from later games. It
predicted 38.26% of the moves with this order and 38.37% with a full shuffle, on average. The full shuffle was ahead in
all three pairs, by 0.06 to 0.19 points: **a small cost, probably real**, that a larger `window` should reduce (not
tried).

`python/examples/small_model.py`, trained for ten minutes on an RTX 3060 with Lichess 2018-05, predicts 46.2% of 200,704
moves in games it has not seen. Choosing always its first move, it scored 38 wins and 2 draws in 40 games against random
moves, 11 wins, 22 draws and 27 losses against Stockfish at its lowest skill and depth 1, and 8, 6 and 46 against
Stockfish limited to 1320 Elo. It is one training run.

## Tested so far

Exact mode returned identical bytes, and packing the exported PGN again gave an identical file, for: Lichess 2013-01;
a sample of Lichess 2026-11; Lichess Chess960 2013-12; 1,209 chapters of public Lichess studies, with about 10,000
variations; and the test files of pgn-extract. In the prototype, moves matched python-chess in 1,500 of 1,500 games.
The positions given to Python are tested against python-chess, Chess960 and promotions included.

A full month, Lichess 2018-05 with 21,442,600 games, also came back from exact mode with the same SHA-256. It showed
that older Lichess files do not repeat Black's move number after a comment; exact mode now records that style instead
of keeping a copy of nearly every game, which had made the file 10.1 GB instead of 2.8 GB.

Searches found the same games as python-chess: 11 searches over 25,000 games of Lichess 2013-01 and 6,000 of Chess960,
with fields, opening, position, material, checkmate and stalemate. The moves and positions written as UCI, FEN and JSON
are those of python-chess in 26,000 games, 6,000 of them Chess960.

Openings were compared with the codes Lichess gave to 55,676 games of 2026-11: 99.5% are equal. In all the others,
python-chess with the same table gives our answer, so the difference is in Lichess's table or rules; which, is not
known. In 2013-01 only 91% are equal, because the table has changed since then.

The tests run on Linux, macOS and Windows for every change.

Not tested: big-endian machines. Nobody has written a second reader from the specification.

## Relation to pgn-extract

Its features are a reference for the tool. Its code is GPL-3 and is not used, copied or translated here.

Both were run on Lichess 2013-01 (121,332 games), writing the games found as PGN. pgn-extract 26-09 has one thread;
one run each:

| | Found | pgn-extract | chesstensors, 1 thread | 16 threads |
|---|---|---|---|---|
| Copy everything | 121,332 | 4.6 s | 1.3 s | 0.16 s |
| Opening | 5,252 | 3.0 s | 0.21 s | 0.04 s |
| White rated 2000 or more | 3,551 | 1.2 s | 0.14 s | 0.03 s |
| Position with wildcards | 6,393 | 3.5 s | 0.27 s | 0.05 s |
| Rook and pawns against rook | 846 | 4.4 s | 0.23 s | 0.04 s |
| Checkmate | 34,476 | 3.5 s | 0.75 s | 0.09 s |
| Without duplicates | 120,521 | 4.7 s | 1.3 s | 0.16 s |

- chesstensors first has to convert the PGN, once: 1.4 s on one thread, 0.3 s on 16, and 240 MB of memory.
  pgn-extract needs no conversion and 3 MB.
- Both found the same games. For material, pgn-extract asks by default for a balance that lasts 2 half-moves. Both
  agree with 0, 1, 2 and 10, for White and for either colour.
- Only pgn-extract has: material relative to the opponent, repetition and fifty-move searches, moves anywhere in the
  game, EPD output, removing comments or variations, and splitting by ECO code. They can be added if someone needs them.

## Next

1. Training on a GPU fast enough to outrun Maia-2's pipeline with its own model.
2. If this grows into a database: splitting by a field, such as month or ECO code, instead of by number of games.
3. Diagrams.

## Sources

[pgn-extract](https://github.com/kentdjb/pgn-extract) ·
[PGN standard](https://github.com/ornicar/pgn4web/blob/master/pgn-standard.txt) ·
[PGN supplement](https://github.com/ornicar/pgn4web/blob/master/pgn-standard-proposed-supplement.txt) ·
[Aix](https://thomasd.be/2026/02/01/aix-storing-querying-chess-games.html) ·
[BCGN](https://talkchess.com/viewtopic.php?t=73709) ·
[JGN](https://talkchess.com/viewtopic.php?t=78626) ·
[OCGDB](https://github.com/nguyenpham/ocgdb) ·
[Maia-1](https://github.com/CSSLab/maia-chess) ·
[Maia-2](https://github.com/CSSLab/maia2) ·
[Lichess database](https://database.lichess.org/)
