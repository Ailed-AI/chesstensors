# chesstensors for Python

Chess games as NumPy arrays and PyTorch batches, without parsing PGN on every run.

> Early work. The file format may still change; keep your PGN files.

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

[examples/maia2_data.py](examples/maia2_data.py) reproduces the training batches of
[Maia-2](https://github.com/CSSLab/maia2), and [examples/maia2_check.py](examples/maia2_check.py) compares them with
its own code.

## Development

```console
$ maturin develop --release
$ pytest
```

License: MIT or Apache-2.0, at your option.
