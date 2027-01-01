# chesstensors

Compact, typed, seekable storage for chess games, convertible to and from PGN.

> Early work. The file format may still change; do not use it as your only copy.

PGN is easy for people to read and slow for computers to use. To count, split or filter games you
must scan all the text, and to know what `Nf3` means you must replay the game. chesstensors stores the
same games so that a program can:

- **count** them by reading 48 bytes;
- **split** the work between threads or machines, because block positions are recorded, not guessed;
- **filter** by reading only the fields involved;
- **decode moves** without a move generator;
- **trust the data**: every field has one name and one type, and every block has checksums.

## Use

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

## Size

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

## Status

Works: PGN and `.pgn.zst` input, search, comments, nested variations, clocks, evaluations, Chess960, custom
positions, appending, recovery of interrupted files, Python package with PyTorch support.

Not yet: diagrams with impossible positions (such as boards without
kings), other variants. See [the design notes](docs/DESIGN.md) and [the format](docs/SPEC.md).

## License

The library is available under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your
option. The [format specification](docs/SPEC.md) is dedicated to the public domain under CC0 1.0.
Opening names come from [Lichess](https://github.com/lichess-org/chess-openings), also CC0.
