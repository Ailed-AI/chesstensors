# Measurements

The scripts behind the tables of the [README](../README.md) and the [design notes](../docs/DESIGN.md). Those that
compare answers stop with an error if they differ.

```console
$ cargo install chesstensors
$ pip install chesstensors torch chess pyyaml
$ curl -O https://database.lichess.org/standard/lichess_db_standard_rated_2013-01.pgn.zst
$ zstd -d lichess_db_standard_rated_2013-01.pgn.zst
```

| Script | Measures |
|---|---|
| `size_and_speed.py <file.pgn.zst>` | Size, conversion, exact recovery and search times |
| `against_python_chess.py <file.pgn> [games]` | The same games found, the same moves and positions written |
| `against_pgn_extract.py <pgn-extract> <file.pgn>` | The same games found, and times with one thread and with all |
| `train_maia2.py <clone of CSSLab/maia2> <file.pgn> ours\|theirs small\|maia2` | One training pass with either pipeline (CUDA) |
| [`../python/examples/maia2_check.py`](../python/examples/maia2_check.py) | The same training data as Maia-2 |

- pgn-extract 26-09 comes from <https://github.com/kentdjb/pgn-extract>. It is GPL-3 and is only run, not included.
- Maia-2 needs its own [requirements](https://github.com/CSSLab/maia2), among them python-chess below 2.
- Maia-2's pipeline takes rated Rapid games with clocks, so use a month from 2018 or later for it. The published
  figures used the first 384 MiB, decompressed, of Lichess 2026-11.
- Close other programs, and run each one more than once: times change from run to run.
