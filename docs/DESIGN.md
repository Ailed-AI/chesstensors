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
PyArrow cannot open it, so an export to Parquet or Arrow is worth having.

## Moves in one byte

Storing a move as its index in the list of legal moves takes 6.6 bits after compression, but every reader then
needs an identical move generator. Fixed codes per piece take 6.7 bits and need none. Plain 16-bit moves take 10.6.
Coding "piece and destination" in a byte is an old idea, used in related ways by SCID and BCGN.

## Position search needs no index, so far

Scanning 121,332 games for a position took 7.6 ms. An on-disk position index built for another project took 40% of
the PGN's size, more than these files. An index can live in a separate file if someone needs it.

## A bridge for training: Maia-2

Maia-1 asks for `pgn-extract`. Maia-2 decompresses each month to disk, scans it line by line for results to
find game boundaries, parses it with python-chess and builds each tensor in Python.

The prototype produced the same training examples as Maia-2's own code: 109,101 positions from 55,676 games, using
the filters and quotas of its published configuration. Board planes, moves, ratings and results were identical.
The side information differed in 122 positions because of a bug in Maia-2.

| One core | |
|---|---|
| Maia-2: boundaries, PGN, tensors | 0.2 + 40.5 + 10.0 = 50.7 s |
| Prototype: filters, tensors | 0.07 s |

**Read this with care.** Most of the gain is Rust replacing Python. A fast Rust PGN parser alone would take about
0.4 s, so the format accounts for a factor of about 6. Converting the PGN, done once, is not included. No training
run was measured: the effect on total time depends on whether the GPU is waiting for data.

## Tested so far

Exact mode returned identical bytes, and packing the exported PGN again gave an identical file, for: Lichess 2013-01;
a sample of Lichess 2026-11; Lichess Chess960 2013-12; 1,209 chapters of public Lichess studies, with about 10,000
variations; and the test files of pgn-extract. In the prototype, moves matched python-chess in 1,500 of 1,500 games.

Not tested: a full month, big-endian machines, Windows. Nobody has written a second reader from the specification.

## Relation to pgn-extract

Its features are a reference for the tool. Its code is GPL-3 and is not used, copied or translated here.

## Next

1. Python package with a PyTorch dataset, using Maia-2 as the worked example.
2. Search: tags, position, material, opening line, duplicates, with AND, OR and NOT.
3. A full month of Lichess, and a real training run with both pipelines.
4. Diagrams, and export to Parquet or Arrow.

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
