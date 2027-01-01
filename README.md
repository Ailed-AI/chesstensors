# chesstensors

[![DOI](https://img.shields.io/badge/DOI-10.5281%2Fzenodo.25855786-blue)](https://doi.org/10.5281/zenodo.25855786)

An open binary format, Rust library and Python package for large collections of chess games: searchable without
scanning text, readable as arrays, and convertible to and from PGN.

[Dataset](https://huggingface.co/datasets/Ailed-AI/lichess-chesstensors) ·
[Format specification](docs/SPEC.md) · [Design and measurements](docs/DESIGN.md) · [Python](python/README.md) ·
[How to cite](#citation)

> Early work. The file format may still change; do not use it as your only copy.

## Summary

Chess is a common setting for research on human decisions, skill and machine learning, and billions of games are
public. Nearly all are distributed as PGN, a text format designed in the 1990s for people to read. Before a study
can use them, a program has to find where each game starts, interpret its tags and replay its moves.

chesstensors does that work once. It stores games in independent, checksummed blocks with one typed column per field
and one byte per move. A month of Lichess with 21.4 million games takes 2.79 GB instead of 6.46 GB, can be searched in
seconds on one computer, and can be turned back into the original file byte for byte. Positions reach NumPy or PyTorch
as arrays, without parsing PGN again.

## Statement of need

**The problem.** PGN does not mark reliably where a game ends, writes moves that cannot be understood without the rules
of chess (`Nf3` does not say which knight), and keeps clocks and evaluations inside comments. Each
program has to solve this again, and small differences in how it does so can change which games a study includes.

**What this offers.** The same games and the same selection for everyone: a documented format, a search language that
can be quoted in a paper, and explicit rules for missing data. A game never matches a test about something it does not
say.

**Who it is for:**

- **Researchers in behaviour and cognition**, who study skill, mistakes or time pressure in real decisions.
- **Machine learning researchers**, who need millions of positions without the data pipeline holding back the work.
- **Teachers and students**, who want a large, real and understandable dataset.
- **Developers of chess tools**, commercial or not, and players with large collections.

**Who does not need it:** for a few thousand games, PGN and [python-chess](https://github.com/niklasf/python-chess) are
simpler.

## Installation and use

`cargo install chesstensors` installs the command, `cargo add chesstensors` adds the library to a Rust project, and
`pip install chesstensors` installs the Python package.

No games at hand? [Two months of Lichess](https://huggingface.co/datasets/Ailed-AI/lichess-chesstensors) are ready to
download in this format: 121,332 games in 12.5 MB, or 21 million in 2.8 GB.

```console
$ chesstensors pack lichess_db_standard_rated_2013-01.pgn.zst games.chesst
$ chesstensors info games.chesst
$ chesstensors check games.chesst
$ chesstensors unpack games.chesst games.pgn
```

Search by fields, opening, position, material or ending, and save the result as PGN or as another file:

```console
$ chesstensors count 'player.rating >= 2500 and time.base = 180' games.chesst
$ chesstensors find 'moves "1. e4 c5 2. Nf3" and not result = 1/2-1/2' games.chesst sicilian.pgn
$ chesstensors find --unique 'material "KRP+kr" or stalemate' games.chesst endings.chesst
$ chesstensors help find
```

Options of `find` prepare the result for other uses:

```console
$ chesstensors find --unique --not-in old.chesst "" new.chesst added.chesst    # only games you did not have
$ chesstensors find --eco "" games.chesst named.chesst                         # add ECO codes and opening names
$ chesstensors find --format json 'has eval' games.chesst evals.jsonl          # also uci and fen
$ chesstensors find --split 100000 "" games.chesst part.chesst                 # part-0001.chesst, part-0002.chesst...
```

A game never matches a test about something it does not say: `not white.rating >= 2000` leaves out unrated players.

`pack --exact` guarantees that `unpack` returns the original file byte for byte.

```rust,no_run
fn main() -> chesstensors::Result<()> {
    let file = chesstensors::Reader::open("games.chesst")?;
    for i in 0..file.blocks().len() {
        let block = file.block(i);
        // Reads one section; the moves stay on disk.
        if let Some(ratings) = block.ints("white.rating")? {
            println!("{}", ratings.0.iter().flatten().filter(|r| **r >= 2000).count());
        }
    }
    Ok(())
}
```

For Python, with NumPy arrays, a PyTorch dataset and export to Arrow and Parquet, see [python/](python/README.md).

## Approach

- **Blocks.** Up to 4,096 games each, recorded in a directory at the end of the file. Work is divided between threads
  or machines by block, without guessing where games start.
- **Columns.** Every field has one name and one type, and is compressed on its own. A search reads only the fields it
  mentions.
- **Moves.** One byte each, naming the piece and its destination, so that no generator of legal moves is needed to
  read them.
- **Integrity.** Every block has checksums. `check` verifies every byte, field and move.
- **Exact mode.** Records how the original text was written, to reproduce it byte for byte.

The [design notes](docs/DESIGN.md) explain the alternatives that were measured, Parquet among them, and why they were
not chosen.

## Evaluation

### Size and speed

| | PGN | `zstd -19` | chesstensors | chesstensors `--exact` |
|---|---|---|---|---|
| Lichess 2013-01, 121,332 games | 92.8 MB | 17.6 MB | 9.8 MB | 12.5 MB |
| Lichess 2026-11 sample with clocks, 55,676 games | 130.0 MB | 18.0 MB | 7.3 MB | 7.6 MB |

Packing 172,683 games from a Lichess `.pgn.zst` takes 1.2 s and 570 MB of memory on an Apple M4 Max.

A full month, Lichess 2018-05 (21,442,600 games), goes from a 6.46 GB `.pgn.zst` to 2.79 GB with `--exact`. On the same
machine that takes 3.5 minutes and 1.1 GB of memory; `check`, which replays every move, takes 7.5 seconds.

Searching those 21 million games, with the file already in the system's cache:

| | Found | Time |
|---|---|---|
| `white.rating >= 2800 and black.rating >= 2800` | 269 | 0.02 s |
| `moves "1. e4 c5 2. Nf3 d6 3. d4"` | 235,499 | 1.1 s |
| `position` after 1. e4 e5 2. Nf3 Nc6, by any move order | 1,878,672 | 1.8 s |
| `material "KRP+kr"` | 138,135 | 2.5 s |
| `checkmate` | 5,647,633 | 4.8 s |

### Correctness

| Compared with | Sample | Result |
|---|---|---|
| The original PGN, in exact mode | 21,442,600 games | Same SHA-256 |
| python-chess: games found by 11 searches | 25,000 games, and 6,000 of Chess960 | Same games |
| python-chess: every move and position | 20,000 games, and 6,000 of Chess960 | Identical |
| pgn-extract 26-09: games found | 121,332 games | Same games |
| Training data of [Maia-2](https://github.com/CSSLab/maia2) | 109,101 positions | Identical, except 122 affected by [a reported bug](https://github.com/CSSLab/maia2/issues/23) |

### Use in machine learning

On an RTX 3060 with 16 CPU threads, one pass over 315,950 positions, including their preparation, compared with Maia-2's
own pipeline:

| | Maia-2's pipeline | chesstensors |
|---|---|---|
| Small model, 2.7M parameters | 57-62 s | 13 s |
| Maia-2's model, 23.3M parameters | 165-168 s | 117-121 s |

In long runs, where data is prepared while the model trains, the expected gain is about 3.4 times for the small model and
only 5% for the large one, because there the GPU is the limit.

[small_model.py](python/examples/small_model.py) trains a 2.4M-parameter network in ten minutes on the same GPU. It
predicts 46.2% of 200,704 human moves, in games it has not seen.

### Limitations

- Times come from one to three runs on a few computers. They show orders of magnitude, not small differences.
- All large tests use Lichess. Other sources may have irregularities that have not been seen yet.
- Training shuffles positions among groups of blocks, not the whole file. In three pairs of runs this cost about 0.1
  points of accuracy (38.26% against 38.37%).
- There is a single implementation. Nobody has written another reader from the specification.

### Reproducing these results

The data is [published](https://huggingface.co/datasets/Ailed-AI/lichess-chesstensors) with its checksums.
[maia2_check.py](python/examples/maia2_check.py) repeats the comparison with Maia-2's data, and
[small_model.py](python/examples/small_model.py) the training. `cargo test` and `pytest python/tests` run the tests, as
GitHub does on Linux, macOS and Windows for every change. The scripts behind the tables, and how to run them, are in
[bench/](bench/README.md); the [design notes](docs/DESIGN.md) give the conditions of each measurement.

## Related work

- [pgn-extract](https://github.com/kentdjb/pgn-extract) is the reference for filtering PGN. Its features guided the
  search of this tool, and it still has some that this one lacks. Its code was not used.
- [Aix](https://thomasd.be/2026/02/01/aix-storing-querying-chess-games.html) stores games in Parquet with a DuckDB
  extension, and has published billions of them. It is probably the better choice to work mainly in SQL. chesstensors also keeps
  comments, variations and the original text, and adds access to positions for training.
- SCID and BCGN also use compact binary moves. The [design notes](docs/DESIGN.md#earlier-attempts) cover other formats.

## Status

Works: PGN and `.pgn.zst` input, search, comments, nested variations, clocks, evaluations, Chess960, custom
positions, appending, recovery of interrupted files, Python package with PyTorch support.

Not yet: diagrams with impossible positions (such as boards without
kings), other variants. See [the design notes](docs/DESIGN.md) and [the format](docs/SPEC.md).

## Citation

If you use chesstensors in your work, please cite it. GitHub offers this under "Cite this repository", from
[CITATION.cff](CITATION.cff).

```bibtex
@software{resendez2026chesstensors,
  author  = {Resendez Prado, Diego Armando},
  title   = {chesstensors: an open binary format and library for large collections of chess games},
  year    = {2026},
  version = {0.1.2},
  publisher = {Zenodo},
  doi     = {10.5281/zenodo.25855786},
  url     = {https://github.com/Ailed-AI/chesstensors}
}
```

This DOI stands for all versions and leads to the latest; [Zenodo](https://doi.org/10.5281/zenodo.25855786) lists one for
each. State the version you used, and for the published games also the file and its SHA-256. Please credit the
[Lichess database](https://database.lichess.org/) too: the games are theirs.

Questions, corrections and contributions are welcome in the
[issues](https://github.com/Ailed-AI/chesstensors/issues).

## License

The library is available under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your
option. The [format specification](docs/SPEC.md) is dedicated to the public domain under CC0 1.0.
Opening names come from [Lichess](https://github.com/lichess-org/chess-openings), also CC0.
