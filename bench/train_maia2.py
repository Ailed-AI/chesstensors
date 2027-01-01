"""python train_maia2.py <clone of CSSLab/maia2> <file.pgn> ours|theirs small|maia2   -- one training pass, on CUDA.

Both sides train on the same positions. The time of the pass is extrapolated if it takes more than 20 seconds.
"""

import multiprocessing
import os
import sys
import tempfile
import time
from types import SimpleNamespace

import torch
import yaml
from torch import nn

REPO, PGN, SIDE, SIZE = sys.argv[1:5]
sys.path[:0] = [REPO, os.path.join(os.path.dirname(os.path.abspath(__file__)), "../python/examples")]
from maia2 import main as M  # noqa: E402
from maia2 import utils as U  # noqa: E402

BATCH, LIMIT = 1024, 20
with open(os.path.join(REPO, "maia2/configs/maia2-training-rapid.yaml")) as file:
    CFG = SimpleNamespace(**{**yaml.safe_load(file), "verbose": 0})
MOVES = U.get_all_possible_moves()


class Small(nn.Module):
    """About the size of Maia-1: 6 residual blocks of 64 channels, with the outputs of Maia-2."""

    def __init__(self, width=64):
        super().__init__()
        conv = lambda: nn.Sequential(nn.Conv2d(width, width, 3, padding=1, bias=False), nn.BatchNorm2d(width))  # noqa: E731
        self.first = nn.Conv2d(18, width, 3, padding=1)
        self.blocks = nn.ModuleList(nn.Sequential(conv(), nn.ReLU(), conv()) for _ in range(6))
        self.squeeze = nn.Conv2d(width, 8, 1)
        self.elo = nn.Embedding(11, 32)
        self.last = nn.Linear(8 * 64 + 64, 1880 + 2021 + 1)

    def forward(self, boards, elo_self, elo_oppo):
        x = self.first(boards).relu()
        for block in self.blocks:
            x = (x + block(x)).relu()
        x = self.last(torch.cat([self.squeeze(x).flatten(1), self.elo(elo_self), self.elo(elo_oppo)], 1))
        return x[:, :1880], x[:, 1880:-1], x[:, -1]


def games(chunk):
    return M.process_per_chunk((*chunk, PGN, U.create_elo_dict(), CFG))[0]


def main():
    cpus = len(os.sched_getaffinity(0))
    torch.manual_seed(0)
    model = (Small() if SIZE == "small" else M.MAIA2Model(len(MOVES), U.create_elo_dict(), CFG)).cuda().train()
    optimizer = torch.optim.AdamW(model.parameters(), lr=1e-4, weight_decay=1e-5)
    policy, side, value = nn.CrossEntropyLoss(), nn.BCEWithLogitsLoss(), nn.MSELoss()

    def step(batch):
        boards, moves, elo_self, elo_oppo, side_info, result = batch
        a, b, c = model(boards, elo_self, elo_oppo)
        loss = policy(a, moves) + side(b, side_info) + value(c, result.float())
        optimizer.zero_grad()
        loss.backward()
        optimizer.step()

    with tempfile.TemporaryDirectory() as folder:
        if SIDE == "ours":
            import chesstensors
            from maia2_data import maia2_dataset, to_maia2

            file = os.path.join(folder, "games.chesst")
            start = time.perf_counter()
            chesstensors.pack(PGN, file)
            print(f"converting the PGN, once: {time.perf_counter() - start:.1f} s")
            start = time.perf_counter()
            data = maia2_dataset([file], MOVES, BATCH, threads=cpus)
            total = data.positions
            batches = (to_maia2(b, "cuda") for b in data)
        else:
            start = time.perf_counter()
            with multiprocessing.get_context("spawn").Pool(cpus) as pool:
                rows = [row for part in pool.map(games, U.get_chunks(PGN, 20000), chunksize=1) for row in part]
            total = len(rows)
            data = M.MAIA2Dataset(rows, {m: i for i, m in enumerate(MOVES)}, CFG)
            loader = torch.utils.data.DataLoader(data, batch_size=BATCH, shuffle=True, num_workers=cpus)
            batches = ([v.cuda() for v in b] for b in loader)
        prepare = time.perf_counter() - start

        seen, start = 0, time.perf_counter()
        for batch in batches:
            step(batch)
            seen += len(batch[1])
            if seen % (10 * BATCH) == 0:
                torch.cuda.synchronize()
            if time.perf_counter() - start > LIMIT:
                break
        torch.cuda.synchronize()
        speed = seen / (time.perf_counter() - start)
    size = sum(p.numel() for p in model.parameters()) / 1e6
    print(f"{SIDE}, {size:.1f}M parameters, {cpus} CPU threads, {torch.cuda.get_device_name()}")
    print(f"prepare {total:,} positions: {prepare:.1f} s")
    print(f"train: {speed:,.0f} positions/s over {seen:,}; the whole pass takes {total / speed:.1f} s")


if __name__ == "__main__":
    main()
