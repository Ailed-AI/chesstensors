"""The training batches of Maia-2 (https://github.com/CSSLab/maia2), read from .chesst files.

    dataset = maia2_dataset(["lichess_2023-11.chesst"], get_all_possible_moves(), batch_size=8192)
    for batch in dataset:
        boards, moves, elos_self, elos_oppo, side_info, result = to_maia2(batch, device)

The games and positions are those of its published configuration. Differences:

- Side information is right for rook and queen moves e1g1/e1c1 (https://github.com/CSSLab/maia2/issues/23).
- Maia-2 shuffles within a group of 20,000-game chunks; this mixes positions among `window` blocks of 4096 games.
"""

from collections import Counter

import numpy as np
import torch

from chesstensors import File, Vocabulary
from chesstensors.torch import PositionDataset, unpack

FIRST_PLY, LAST_PLY = 10, 300
CLOCK_MS = 30_000
CHUNK_GAMES = 20_000
GAMES_PER_ELO_PAIR = 20


def elo_bucket(elo):
    """0 below 1100, 10 from 2000, and one bucket per 100 points between."""
    return np.clip((elo - 1000) // 100, 0, 10)


def select_games(file, speed="Rapid"):
    """Plies to train on, by block. The quota depends on the order of games, so the whole file is needed."""
    plies, taken, chunk = {}, Counter(), 0
    for i, block in enumerate(file):
        good = block.texts("event").where(lambda s: "Rated" in s and speed in s)
        if not good.any():
            continue
        white, black = block.numbers("white.rating"), block.numbers("black.rating")
        good &= ~np.isnan(white) & ~np.isnan(black) & ~np.isnan(block.numbers("result"))
        good &= ~np.isnan(block.numbers("time.base")) | (block.texts("time_control").codes >= 0)
        for side in ("white", "black"):
            good &= ~block.texts(f"{side}.title").where(lambda s: s.strip().upper() == "BOT")

        # Every move needs a clock, and at least one position must qualify.
        clock, game, ply = block.clock(), block.game_of, block.ply_of
        use = (ply >= FIRST_PLY) & (ply <= LAST_PLY) & (clock > CLOCK_MS)
        good &= np.bincount(game[np.isnan(clock)], minlength=len(block)) == 0
        good &= np.bincount(game[use], minlength=len(block)) > 0

        for g in np.flatnonzero(good):
            if (block.first_game + g) // CHUNK_GAMES != chunk:
                taken, chunk = Counter(), (block.first_game + g) // CHUNK_GAMES
            pair = tuple(sorted((elo_bucket(white[g]), elo_bucket(black[g]))))
            taken[pair] += 1
            good[g] = taken[pair] <= GAMES_PER_ELO_PAIR
        plies[i] = np.flatnonzero(use & good[game])
    return plies


def maia2_dataset(paths, moves, batch_size, **options):
    vocabulary = Vocabulary(moves)
    chosen = {str(p): select_games(File(p)) for p in paths}

    def select(block):
        return chosen[block.file.path].get(block.index, np.empty(0, np.int64))

    def collate(block, plies, p):
        game, black = block.game_of[plies], block.ply_of[plies] % 2
        elo = elo_bucket(np.stack([block.numbers("white.rating"), block.numbers("black.rating")])).astype(np.int64)
        # result: 1 White won, 2 Black won, 3 draw -> 1, -1, 0 for the side to move.
        result = np.array([0, 1, -1, 0])[block.numbers("result")[game].astype(int)]
        return {
            "pieces": p.pieces,
            "castling": p.castling,
            "en_passant": p.en_passant,
            "legal": p.legal,
            "move": vocabulary.index(p.moves),
            "squares": p.moves.astype(np.int32),
            "moved": p.moved.astype(np.int64),
            "captured": p.captured.astype(np.int64),
            "check": p.check,
            "elo_self": elo[black, game],
            "elo_oppo": elo[1 - black, game],
            "result": np.where(black, -result, result),
        }

    dataset = PositionDataset([str(p) for p in paths], select, collate, batch_size, vocabulary=vocabulary, **options)
    dataset.positions = sum(len(v) for blocks in chosen.values() for v in blocks.values())
    return dataset


def to_maia2(batch, device="cpu"):
    """The tuple that Maia-2's DataLoader yields. Packed boards travel to the device and are expanded there."""
    b = {k: v.to(device) for k, v in batch.items()}
    n = len(b["move"])
    boards = torch.zeros(n, 18, 8, 8, device=device)
    boards[:, :12] = unpack(b["pieces"]).float()
    boards[:, 12] = 1
    boards[:, 13:17] = unpack(b["castling"])[:, :4, None, None].float()
    boards[:, 17] = unpack(b["en_passant"]).float()

    row = torch.arange(n, device=device)
    squares = b["squares"].long()
    origin, target, castles = squares & 63, squares >> 6 & 63, (squares >> 15).bool()
    pieces, side_from, side_to = (torch.zeros(n, size, device=device) for size in (13, 64, 64))
    pieces[row, b["moved"]] = 1
    pieces[castles, 3] = 1
    takes = b["captured"] >= 0
    pieces[row[takes], 6 + b["captured"][takes]] = 1
    pieces[:, 12] = b["check"].float()
    side_from[row, origin] = 1
    side_to[row, target] = 1
    # The rook's part of castling: h1-f1 or a1-d1.
    short, long = castles & (target == 6), castles & (target == 2)
    side_from[short, 7] = side_to[short, 5] = 1
    side_from[long, 0] = side_to[long, 3] = 1
    legal = unpack(b["legal"], 1880).float()
    side_info = torch.cat([pieces, side_from, side_to, legal], dim=1)
    return boards, b["move"], b["elo_self"], b["elo_oppo"], side_info, b["result"]
