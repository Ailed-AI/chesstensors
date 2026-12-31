"""Chess games as arrays.

Numbers are floats where NaN means "unknown", so a comparison with an unknown value is false.
"""

from __future__ import annotations

import os
import warnings
from functools import cached_property
from typing import Callable, Iterator, NamedTuple, Sequence

import numpy as np

from . import _native

__all__ = ["Block", "File", "MATE", "PackReport", "Positions", "Texts", "Vocabulary", "pack"]

#: Mate in n for White is ``MATE - n``; for Black, ``n - MATE``.
MATE = 1_000_000


class PackReport(NamedTuple):
    games: int
    unreadable: int
    #: The first reasons, with their line in the PGN.
    errors: list[str]


def pack(source: str | os.PathLike, target: str | os.PathLike, *, exact: bool = False) -> PackReport:
    """Convert a ``.pgn`` or ``.pgn.zst`` file. Warns if some games cannot be read."""
    report = PackReport(*_native.pack(source, target, exact))
    if report.unreadable:
        fate = "kept only as text" if exact else "left out"
        warnings.warn(f"{report.unreadable} games could not be read and were {fate}; first: {report.errors[0]}", stacklevel=2)
    return report


class Vocabulary:
    """The moves a model can predict, as UCI strings seen from the side to move ("e1g1" castles for both)."""

    def __init__(self, moves: Sequence[str]):
        self.moves = tuple(moves)
        codes = [self._code(m) for m in self.moves]
        self._native = _native.Moveset(codes)
        self._index = np.full(1 << 15, -1, np.int64)
        self._index[codes] = np.arange(len(codes))

    @staticmethod
    def _code(uci: str) -> int:
        if len(uci) not in (4, 5) or uci[0] not in "abcdefgh" or uci[2] not in "abcdefgh" or uci[1] not in "12345678" or uci[3] not in "12345678" or uci[4:] not in ("", "n", "b", "r", "q"):
            raise ValueError(f"not a UCI move: {uci!r}")
        square = lambda s: ord(s[0]) - 97 + 8 * (int(s[1]) - 1)  # noqa: E731
        return square(uci) | square(uci[2:]) << 6 | " nbrq".index(uci[4:] or " ") << 12

    def __len__(self) -> int:
        return len(self.moves)

    def __reduce__(self):
        return Vocabulary, (self.moves,)

    def index(self, moves: np.ndarray) -> np.ndarray:
        """Position in the vocabulary of ``Positions.moves``, or -1."""
        return self._index[np.asarray(moves) & 0x7FFF]


class Texts:
    """One optional string per game. Repeated strings are stored once."""

    def __init__(self, codes: np.ndarray, values: list[str]):
        #: Index into ``values`` for each game, or -1 if unknown.
        self.codes = codes
        self.values = values

    def __len__(self) -> int:
        return len(self.codes)

    def __getitem__(self, game: int) -> str | None:
        code = self.codes[game]
        return None if code < 0 else self.values[code]

    def where(self, test: Callable[[str], bool]) -> np.ndarray:
        """Mask of the games whose text passes ``test``, which runs once per stored string."""
        # The extra last entry is what code -1 picks: unknown never passes.
        return np.array([bool(test(v)) for v in self.values] + [False])[self.codes]


class Positions(NamedTuple):
    """Positions before a move, seen from the side to move: for Black the board is flipped, so pawns always go up.

    Boards are packed: one byte per rank from the first, the a-file in the lowest bit.
    ``chesstensors.torch.unpack`` expands them.
    """

    #: (n, 12, 8) own pawns, knights, bishops, rooks, queens, king; then the opponent's.
    pieces: np.ndarray
    #: (n,) bits: own king side, own queen side, opponent's king side, opponent's queen side.
    castling: np.ndarray
    #: (n, 8) board with the square of a legal en passant capture, if any.
    en_passant: np.ndarray
    #: (n,) the move played: ``from | to << 6 | promotion << 12``, bit 15 set if it castles. See ``Vocabulary.index``.
    moves: np.ndarray
    #: (n,) piece moved, 0 pawn to 5 king; -1 for a null move.
    moved: np.ndarray
    #: (n,) piece captured, or -1.
    captured: np.ndarray
    #: (n,) whether the move gives check.
    check: np.ndarray
    #: (n, bytes) packed mask over the vocabulary, padded; or None.
    legal: np.ndarray | None


class Block:
    """Up to 4096 games. Each property and method reads only what it needs."""

    def __init__(self, file: File, index: int):
        self.file = file
        self.index = index
        self._native = file._native.block(index)
        self.games: int = self._native.games()
        self.plies: int = self._native.plies()
        #: Number in the file of the block's first game.
        self.first_game: int = self._native.first_game()

    def __len__(self) -> int:
        return self.games

    @cached_property
    def fields(self) -> dict[str, tuple[int, int] | None]:
        """Sections in the block, with the range of the integer ones. Costs nothing to read."""
        return dict(self._native.sections())

    def _known(self, name: str) -> None:
        # A typo must not look like a column of unknown values.
        if name not in self.fields and not _native.is_registered(name) and name not in self.file.fields:
            raise KeyError(f"no field {name!r} in {self.file.path}")

    def numbers(self, name: str) -> np.ndarray:
        """An integer field, as floats with NaN for unknown."""
        self._known(name)
        v = self._native.numbers(name)
        return np.full(self.games, np.nan) if v is None else v

    def texts(self, name: str) -> Texts:
        self._known(name)
        v = self._native.texts(name)
        return Texts(np.full(self.games, -1, np.int32), []) if v is None else Texts(*v)

    def find(self, search: str) -> np.ndarray:
        """Games that match a search such as ``"white.rating >= 2000 and has eval"``, counted from the start of the
        block. ``chesstensors help find`` describes the language."""
        return self._native.find(search)

    @cached_property
    def offsets(self) -> np.ndarray:
        """Game ``i`` owns plies ``offsets[i]:offsets[i + 1]`` of the block."""
        return self._native.offsets()

    @cached_property
    def game_of(self) -> np.ndarray:
        """For each ply of the block, its game (counted from the start of the block)."""
        return np.repeat(np.arange(self.games), np.diff(self.offsets))

    @cached_property
    def ply_of(self) -> np.ndarray:
        """For each ply of the block, its number within the game, from 0."""
        return np.arange(self.plies) - np.repeat(self.offsets[:-1], np.diff(self.offsets))

    def moves(self) -> np.ndarray:
        """Every move of the block as stored: ``from | to << 6 | promotion << 12 | castling << 15``, not flipped."""
        return self._native.moves()

    def clock(self) -> np.ndarray:
        """Milliseconds left after each ply."""
        return self._native.clock()

    def eval(self) -> np.ndarray:
        """Centipawns for White after each ply. See ``MATE``."""
        return self._native.eval()

    def positions(self, plies: np.ndarray, vocabulary: Vocabulary | None = None) -> Positions:
        """The positions before the given plies of the block, which must increase."""
        plies = np.asarray(plies)
        if plies.dtype == bool:
            raise TypeError("expected ply numbers, not a mask; use np.flatnonzero(mask)")
        d = self._native.positions(plies.astype(np.int64, casting="safe", copy=False), vocabulary and vocabulary._native)
        n = len(plies)
        d["pieces"] = d["pieces"].reshape(n, 12, 8)
        d["en_passant"] = d["en_passant"].reshape(n, 8)
        d["legal"] = d["legal"].reshape(n, (len(vocabulary) + 63) // 64 * 8) if vocabulary else None
        return Positions(**d)


class File:
    """An open ``.chesst`` file: a sequence of blocks."""

    def __init__(self, path: str | os.PathLike):
        self.path = os.fspath(path)
        self._native = _native.File(self.path)
        self.games: int = self._native.games()
        self.plies: int = self._native.plies()

    def __len__(self) -> int:
        return self._native.blocks()

    def __getitem__(self, index: int) -> Block:
        return Block(self, range(len(self))[index])

    def __iter__(self) -> Iterator[Block]:
        return (self[i] for i in range(len(self)))

    def __reduce__(self):
        return File, (self.path,)

    @cached_property
    def fields(self) -> frozenset[str]:
        """Names of all sections in the file."""
        return frozenset(name for block in self for name in block.fields)

    def pgn(self, game: int) -> str:
        """One game as PGN. Decodes its whole block."""
        text = self._native.pgn(game) if game >= 0 else None
        if text is None:
            raise IndexError("game out of range")
        return bytes(text).decode("utf-8", "replace")
