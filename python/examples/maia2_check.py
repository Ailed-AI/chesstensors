"""Compare the batches of maia2_data.py with those of Maia-2's own code, value by value, and time both.

    python maia2_check.py <clone of CSSLab/maia2> <file.pgn>
"""

import os
import sys
import tempfile
import time
from multiprocessing import Pool
from types import SimpleNamespace

import numpy as np
import torch

REPO, PGN = sys.argv[1:3]
sys.path.insert(0, REPO)
import chess  # noqa: E402
from maia2 import main as M  # noqa: E402
from maia2 import utils as U  # noqa: E402

CFG = SimpleNamespace(
    game_type="rapid", first_n_moves=10, max_ply=300, clock_threshold=30, max_games_per_elo_range=20, side_info=True, verbose=0
)
MOVES = U.get_all_possible_moves()
INDEX = {m: i for i, m in enumerate(MOVES)}
NAMES = ["boards", "moves", "elos_self", "elos_oppo", "side_info", "result"]


def original_games(chunk):
    torch.set_num_threads(1)
    start = time.perf_counter()
    rows = M.process_per_chunk((*chunk, PGN, U.create_elo_dict(), CFG))[0]
    return rows, time.perf_counter() - start


def original_tensors(rows):
    torch.set_num_threads(1)
    dataset = M.MAIA2Dataset(rows, INDEX, CFG)
    start = time.perf_counter()
    batch = torch.utils.data.default_collate([dataset[i] for i in range(len(dataset))])
    return [v.numpy().astype(np.int16) for v in batch], time.perf_counter() - start


def main():
    import chesstensors
    from maia2_data import maia2_dataset, to_maia2

    with tempfile.TemporaryDirectory() as folder, Pool(max(1, os.cpu_count() // 2)) as pool:
        file = os.path.join(folder, "games.chesst")
        start = time.perf_counter()
        chesstensors.pack(PGN, file)
        packing = time.perf_counter() - start

        done = pool.map(original_games, U.get_chunks(PGN, 20000), chunksize=1)
        rows = [r for part, _ in done for r in part]
        parts = [rows[i : i + 1024] for i in range(0, len(rows), 1024)]

        torch.set_num_threads(1)
        at = bad = theirs = 0
        for threads in (1, 8):
            start = time.perf_counter()
            dataset = maia2_dataset([file], MOVES, 8192, threads=threads)
            count = sum(len(to_maia2(b)[1]) for b in dataset)
            print(f"chesstensors, {threads} thread(s): {count} positions in {time.perf_counter() - start:.2f} s")
        assert count == len(rows) == dataset.positions, (count, len(rows))

        ours = maia2_dataset([file], MOVES, 1024, shuffle=False)
        for batch, (reference, seconds) in zip(ours, pool.imap(original_tensors, parts), strict=True):
            theirs += seconds
            for name, a, b in zip(NAMES, to_maia2(batch), reference, strict=True):
                different = np.flatnonzero((a.numpy().astype(np.int16) != b).reshape(len(b), -1).any(1))
                for i in different:
                    fen, move = rows[at + i][:2]
                    # The only difference allowed: issue 23.
                    assert name == "side_info" and move in ("e1g1", "e1c1"), (name, fen, move)
                    assert chess.Board(fen).piece_type_at(chess.E1) != chess.KING, (fen, move)
                bad += len(different)
            at += len(reference[1])
    assert at == len(rows)
    print(f"Maia-2, one core: {sum(s for _, s in done):.1f} s reading PGN + {theirs:.1f} s building tensors")
    print(f"converting the PGN, once: {packing:.2f} s on all cores")
    print(f"identical, except side_info in {bad} rook or queen moves e1g1/e1c1 (Maia-2 issue 23)")


if __name__ == "__main__":
    main()
