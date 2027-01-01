# chesstensors for Python

Chess games as NumPy arrays and PyTorch batches, without parsing PGN on every run.

> Early work. The file format may still change; keep your PGN files.

```console
$ pip install chesstensors
```

```python
import chesstensors as ct

ct.pack("lichess_2013-01.pgn.zst", "games.chesst")  # once

file = ct.File("games.chesst")
print(file.games, file.plies)

for block in file:                                   # up to 4096 games
    strong = block.numbers("white.rating") >= 2000   # unknown ratings are NaN, so they never pass
    rapid = block.texts("event").where(lambda s: "Rapid" in s)
    rook_endings = block.find("material KRP+krp* and player.rating >= 2000")   # the same language as the command line
```

## Training

`PositionDataset` needs two functions: which positions to use, and which arrays you want from them.

```python
import numpy as np
from chesstensors.torch import PositionDataset, unpack

def select(block):
    """Positions from ply 10 with more than 30 seconds left, in games of strong players."""
    strong = block.numbers("white.rating") >= 2000
    return np.flatnonzero(strong[block.game_of] & (block.ply_of >= 10) & (block.clock() > 30_000))

def collate(block, plies, positions):
    return {"pieces": positions.pieces, "move": vocabulary.index(positions.moves)}

vocabulary = ct.Vocabulary(my_moves)                 # UCI strings, in your model's order
dataset = PositionDataset("games.chesst", select, collate, batch_size=8192, vocabulary=vocabulary)

for epoch in range(3):
    dataset.set_epoch(epoch)
    for batch in dataset:
        boards = unpack(batch["pieces"].to(device)).float()   # (8192, 12, 8, 8)
```

- Boards are seen from the side to move and travel packed: 96 bytes per position instead of 3 KB. `unpack` expands
  them on the GPU.
- Blocks are decoded in threads, ahead of the training loop. A `DataLoader` works (`batch_size=None`) but is not needed.
- For distributed training use `shard=(rank, world_size)`.

### From a Lichess month to a model that plays

[examples/small_model.py](https://github.com/Ailed-AI/chesstensors/blob/main/python/examples/small_model.py) is the
whole path in one file: it trains a small network to predict human moves, tests it on games it has not seen, and plays
as a UCI engine.

```console
$ pip install chesstensors torch chess huggingface_hub
$ hf download Ailed-AI/lichess-chesstensors data/lichess_standard_rated_2018-05.chesst --repo-type dataset --local-dir .
$ python small_model.py train data/lichess_standard_rated_2018-05.chesst model.pt --minutes 10
$ python small_model.py uci model.pt
```

The games come from [our dataset](https://huggingface.co/datasets/Ailed-AI/lichess-chesstensors), 2.8 GB. To try it with
12.5 MB, use `2013-01` instead of `2018-05`; the model will be worse.

With 2018-05, ten minutes on an RTX 3060 (2.4M parameters, 17 million positions) predict 46% of the moves of the
players in the test. It uses no search, so it is a weak opponent.

[examples/maia2_data.py](https://github.com/Ailed-AI/chesstensors/blob/main/python/examples/maia2_data.py) reproduces the training batches of
[Maia-2](https://github.com/CSSLab/maia2), and [examples/maia2_check.py](https://github.com/Ailed-AI/chesstensors/blob/main/python/examples/maia2_check.py) compares them with
its own code.

## DuckDB, Polars, pandas

`pip install chesstensors[arrow]` adds Arrow and Parquet, one row per game:

```python
import duckdb
from chesstensors.arrow import read, to_parquet

games = read("games.chesst")                                    # an Arrow stream, no file needed
duckdb.sql('SELECT eco, count(*) FROM games GROUP BY eco ORDER BY 2 DESC').show()

to_parquet("games.chesst", "strong.parquet", search="player.rating >= 2500 and has eval")
```

- Columns keep their names, so quote them in SQL: `"white.rating"`. Unknown is NULL.
- `date` is text such as `2018-05-31`, or `2018-05` if the day is unknown. `start_time` is a UTC timestamp.
- `moves` is text in UCI, `e2e4 e7e5 ...`. `clock` (milliseconds) and `eval` (centipawns, see `MATE`) are lists.
- **Comments, variations and the original text are left out.** Keep the `.chesst` file.
- The Parquet file is about twice as large: 18.8 MB instead of 9.8 for Lichess 2013-01.

## Development

```console
$ maturin develop --release
$ pytest
```

License: MIT or Apache-2.0, at your option.
