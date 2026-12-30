"""PyTorch support: a dataset that decodes blocks in threads, and a function to unpack boards on the device."""

from __future__ import annotations

import os
from collections import deque
from concurrent.futures import ThreadPoolExecutor
from typing import Callable, Iterator, Mapping, Sequence

import numpy as np
import torch
from torch.utils.data import IterableDataset, get_worker_info

from . import Block, File, Positions, Vocabulary

__all__ = ["PositionDataset", "unpack"]


def unpack(bits: torch.Tensor, size: int | None = None) -> torch.Tensor:
    """Expand packed bytes into zeros and ones, on whatever device they are.

    Boards ``(..., 8)`` become ``(..., 8, 8)``, rank by file. With ``size``, the last two dimensions are joined and cut:
    a packed legal-move mask becomes ``(n, size)``.
    """
    x = bits.unsqueeze(-1) >> torch.arange(8, device=bits.device, dtype=torch.uint8) & 1
    return x if size is None else x.flatten(-2)[..., :size]


class PositionDataset(IterableDataset):
    """Batches of positions from one or more files.

    ``select(block)`` returns the plies of a block to use, in increasing order.
    ``collate(block, plies, positions)`` returns a dict of arrays with one row per ply.
    Each batch is that dict, as tensors.

    With ``shuffle``, blocks are visited in random order and positions are mixed among ``window`` blocks (4096 games
    each). Call ``set_epoch`` before each epoch to change the order.

    Blocks are decoded in threads, so a ``DataLoader`` is not needed. If you use one, pass ``batch_size=None``;
    its workers share the blocks. For distributed training give each process its ``shard=(rank, world_size)``:
    shards can differ in number of batches.
    """

    def __init__(
        self,
        paths: str | os.PathLike | Sequence[str | os.PathLike],
        select: Callable[[Block], np.ndarray],
        collate: Callable[[Block, np.ndarray, Positions], Mapping[str, np.ndarray]],
        batch_size: int,
        *,
        vocabulary: Vocabulary | None = None,
        shuffle: bool = True,
        window: int = 16,
        seed: int = 0,
        threads: int | None = None,
        drop_last: bool = False,
        shard: tuple[int, int] = (0, 1),
    ):
        if batch_size < 1 or window < 1 or not 0 <= shard[0] < shard[1]:
            raise ValueError("batch_size and window must be positive, and shard must be (rank, world_size)")
        self.paths = [paths] if isinstance(paths, (str, os.PathLike)) else list(paths)
        self.select = select
        self.collate = collate
        self.batch_size = batch_size
        self.vocabulary = vocabulary
        self.shuffle = shuffle
        self.window = window
        self.seed = seed
        self.threads = threads or min(8, os.cpu_count() or 1)
        self.drop_last = drop_last
        self.shard = shard
        self.epoch = 0

    def set_epoch(self, epoch: int) -> None:
        self.epoch = epoch

    def _load(self, block: Block) -> Mapping[str, np.ndarray] | None:
        plies = np.asarray(self.select(block))
        if len(plies) == 0:
            return None
        rows = self.collate(block, plies, block.positions(plies, self.vocabulary))
        if any(len(v) != len(plies) for v in rows.values()):
            raise ValueError("collate must return one row per ply")
        return rows

    def _windows(self, blocks: list[tuple[File, int]]) -> Iterator[list[Mapping[str, np.ndarray]]]:
        """Decodes ahead: while one window is being used the next is on its way."""
        pool = ThreadPoolExecutor(self.threads)
        try:
            waiting: deque = deque()
            rest = iter(blocks)
            while True:
                while len(waiting) < 2 * self.window and (b := next(rest, None)):
                    waiting.append(pool.submit(lambda f, i: self._load(f[i]), *b))
                if not waiting:
                    return
                ready = [waiting.popleft().result() for _ in range(min(self.window, len(waiting)))]
                yield [r for r in ready if r is not None]
        finally:
            pool.shutdown(cancel_futures=True)

    def __iter__(self) -> Iterator[dict[str, torch.Tensor]]:
        rng = np.random.default_rng((self.seed, self.epoch))
        blocks = [(f, i) for f in map(File, self.paths) for i in range(len(f))]
        if self.shuffle:
            rng.shuffle(blocks)
        # Every process draws the same order and takes its share.
        rank, world = self.shard
        if worker := get_worker_info():
            rank, world = rank * worker.num_workers + worker.id, world * worker.num_workers
        blocks = blocks[rank::world]

        left: dict[str, np.ndarray] | None = None
        for window in self._windows(blocks):
            if not window:
                continue
            parts = window if left is None else [left, *window]
            rows = {k: np.concatenate([p[k] for p in parts]) for k in window[0]}
            n = len(next(iter(rows.values())))
            order = rng.permutation(n) if self.shuffle else np.arange(n)
            whole = n - n % self.batch_size
            for at in range(0, whole, self.batch_size):
                yield self._batch(rows, order[at : at + self.batch_size])
            left = {k: v[order[whole:]] for k, v in rows.items()} if whole < n else None
        if left is not None and not self.drop_last:
            yield self._batch(left, slice(None))

    @staticmethod
    def _batch(rows: Mapping[str, np.ndarray], take) -> dict[str, torch.Tensor]:
        return {k: torch.from_numpy(v[take]) for k, v in rows.items()}
