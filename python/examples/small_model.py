"""Train a small network to predict human moves, then play against it.

    pip install chesstensors torch chess huggingface_hub
    hf download Ailed-AI/lichess-chesstensors data/lichess_standard_rated_2018-05.chesst --repo-type dataset --local-dir .
    python small_model.py train data/lichess_standard_rated_2018-05.chesst model.pt --minutes 10
    python small_model.py uci model.pt      # an engine: add this command to a chess program

Any other file made with chesstensors.pack works too.
It learns from moves and ratings only, with no search: expect human-like moves, not strong ones.
"""

import argparse
import math
import time

import numpy as np
import torch
from torch import nn

from chesstensors import File, Vocabulary
from chesstensors.torch import PositionDataset, unpack

BATCH = 2048
SAMPLE = 1 / 8  # of the positions of each game: neighbours are nearly the same
TEST = 0.01  # of the file, its last games, never used to train


def all_moves():
    """Every queen or knight move on an empty board, and promotions, seen from the side to move."""
    name = lambda x, y: "abcdefgh"[x] + str(y + 1)  # noqa: E731
    moves = []
    for a in range(64):
        for b in range(64):
            (y, x), (v, u) = divmod(a, 8), divmod(b, 8)
            dx, dy = abs(x - u), abs(y - v)
            if a != b and (dx == 0 or dy == 0 or dx == dy or dx + dy == 3):
                moves.append(name(x, y) + name(u, v))
                if y == 6 and v == 7 and dx < 2:
                    moves += [moves[-1] + p for p in "nbrq"]
    return moves


MOVES = Vocabulary(all_moves())


class Net(nn.Module):
    def __init__(self, width=64, depth=6):
        super().__init__()
        conv = lambda: nn.Sequential(nn.Conv2d(width, width, 3, padding=1, bias=False), nn.BatchNorm2d(width))  # noqa: E731
        self.first = nn.Conv2d(19, width, 3, padding=1)
        self.blocks = nn.ModuleList(nn.Sequential(conv(), nn.ReLU(), conv()) for _ in range(depth))
        self.last = nn.Sequential(nn.Conv2d(width, 16, 1), nn.ReLU(), nn.Flatten(), nn.Linear(16 * 64, len(MOVES)))

    def forward(self, batch):
        n = len(batch["pieces"])
        # 12 boards of pieces, 4 castling rights, en passant, and the ratings of the player to move and the opponent.
        castling = unpack(batch["castling"])[:, :4, None, None].expand(n, 4, 8, 8)
        elo = ((batch["elo"] - 1500) / 500)[:, :, None, None].expand(n, 2, 8, 8)
        x = torch.cat([unpack(batch["pieces"]), castling, unpack(batch["en_passant"])[:, None], elo], 1).float()
        x = self.first(x).relu()
        for block in self.blocks:
            x = (x + block(x)).relu()
        return self.last(x).masked_fill(~unpack(batch["legal"], len(MOVES)).bool(), -1e4)


def dataset(path, test, seed=0):
    first_test = math.floor(len(File(path)) * (1 - TEST))

    def select(block):
        if (block.index >= first_test) != test:
            return []
        games = block.find("event ~ 'Rated' and time.base >= 180 and white.rating > 0 and black.rating > 0")
        # Moves made in a hurry are left out; older games have no clock and stay.
        good = np.isin(block.game_of, games) & (block.ply_of >= 10) & ~(block.clock() <= 30_000)
        rng = np.random.default_rng((seed, block.index))
        return np.flatnonzero(good & (rng.random(block.plies) < SAMPLE))

    def collate(block, plies, p):
        game, black = block.game_of[plies], block.ply_of[plies] % 2
        elo = np.stack([block.numbers("white.rating"), block.numbers("black.rating")]).astype(np.float32)
        return {
            "pieces": p.pieces,
            "castling": p.castling,
            "en_passant": p.en_passant,
            "legal": p.legal,
            "elo": np.stack([elo[black, game], elo[1 - black, game]], 1),
            "move": MOVES.index(p.moves),
        }

    return PositionDataset(path, select, collate, BATCH, vocabulary=MOVES, shuffle=not test, seed=seed)


def to(batch, device):
    return {k: v.to(device) for k, v in batch.items()}


@torch.no_grad()
def test(net, path, device, limit=200_000):
    net.eval()
    right, elos = [], []
    for batch in dataset(path, test=True):
        right.append((net(to(batch, device)).argmax(1).cpu() == batch["move"]).numpy())
        elos.append(batch["elo"][:, 0].numpy())
        if len(right) * BATCH >= limit:
            break
    right, elos = np.concatenate(right), np.concatenate(elos)
    print(f"predicts {right.mean():.1%} of {len(right):,} human moves in games it has not seen")
    for low, high in ((0, 1200), (1200, 1600), (1600, 2000), (2000, 4000)):
        group = (elos >= low) & (elos < high)
        if group.any():
            print(f"  rated {low}-{high - 1}: {right[group].mean():.1%} of {group.sum():,}")


def train(path, output, minutes, device):
    net = Net().to(device)
    optimizer = torch.optim.AdamW(net.parameters(), weight_decay=1e-4)
    print(f"{sum(p.numel() for p in net.parameters()) / 1e6:.1f}M parameters on {device}")
    start = shown = time.monotonic()
    seen, recent, epoch, done = 0, [], 0, 0.0
    data = dataset(path, test=False)
    while done < 1:
        data.set_epoch(epoch)
        before = seen
        for batch in data:
            done = (time.monotonic() - start) / (60 * minutes)
            if done >= 1:
                break
            for group in optimizer.param_groups:
                group["lr"] = 2e-3 * min(1, seen / 500_000 + 0.01) * (1 + math.cos(math.pi * done)) / 2
            batch = to(batch, device)
            loss = nn.functional.cross_entropy(net(batch), batch["move"])
            optimizer.zero_grad()
            loss.backward()
            optimizer.step()
            seen += len(batch["move"])
            recent.append(loss.detach())
            if time.monotonic() - shown > 30:
                shown = time.monotonic()
                print(f"{shown - start:5.0f} s  {seen:12,} positions  loss {torch.stack(recent).mean():.3f}", flush=True)
                recent = []
        if done < 1 and seen == before:
            raise SystemExit("no rated games of 3 minutes or more in this file")
        epoch += 1
    torch.save(net.state_dict(), output)
    print(f"{seen:,} positions, {seen / (time.monotonic() - start):,.0f} per second, saved to {output}")
    test(net, path, device)


def encode(board, elo, opponent):
    """The same arrays as the dataset, for one python-chess board."""
    import chess

    b = board if board.turn else board.mirror()
    packed = lambda mask: list(mask.to_bytes(8, "little"))  # noqa: E731
    pieces = [packed(b.pieces_mask(kind, side)) for side in (True, False) for kind in chess.PIECE_TYPES]
    rights = [f(side) for side in (True, False) for f in (b.has_kingside_castling_rights, b.has_queenside_castling_rights)]
    legal = np.zeros((len(MOVES) + 63) // 64 * 64, np.uint8)
    legal[[MOVES.moves.index(m.uci()) for m in b.legal_moves]] = 1
    return {
        "pieces": torch.tensor([pieces], dtype=torch.uint8),
        "castling": torch.tensor([sum(r << i for i, r in enumerate(rights))], dtype=torch.uint8),
        "en_passant": torch.tensor([packed(1 << b.ep_square if b.has_legal_en_passant() else 0)], dtype=torch.uint8),
        "legal": torch.from_numpy(np.packbits(legal, bitorder="little"))[None],
        "elo": torch.tensor([[elo, opponent]], dtype=torch.float32),
    }


@torch.no_grad()
def choose(net, board, elo):
    """The move that players of this rating play most, according to the network."""
    import chess

    move = chess.Move.from_uci(MOVES.moves[net(encode(board, elo, elo)).argmax()])
    if not board.turn:
        move.from_square, move.to_square = chess.square_mirror(move.from_square), chess.square_mirror(move.to_square)
    return move


def uci(path):
    import chess

    net = Net()
    net.load_state_dict(torch.load(path, map_location="cpu", weights_only=True))
    net.eval()
    board, elo = chess.Board(), 1500
    while True:
        try:
            words = input().split()
        except EOFError:
            return
        match words:
            case ["uci"]:
                print("id name chesstensors small model\noption name UCI_Elo type spin default 1500 min 800 max 2400\nuciok", flush=True)
            case ["isready"]:
                print("readyok", flush=True)
            case ["setoption", "name", "UCI_Elo", "value", value]:
                elo = int(value)
            case ["position", kind, *rest]:
                at = rest.index("moves") if "moves" in rest else len(rest)
                board = chess.Board() if kind == "startpos" else chess.Board(" ".join(rest[:at]))
                for move in rest[at + 1 :]:
                    board.push_uci(move)
            case ["go", *_]:
                print("bestmove", choose(net, board, elo) if any(board.legal_moves) else "0000", flush=True)
            case ["quit"]:
                return


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    p = commands.add_parser("train")
    p.add_argument("games")
    p.add_argument("model")
    p.add_argument("--minutes", type=float, default=10)
    p.add_argument("--device", default="cuda" if torch.cuda.is_available() else "mps" if torch.backends.mps.is_available() else "cpu")
    commands.add_parser("uci").add_argument("model")
    a = parser.parse_args()
    train(a.games, a.model, a.minutes, a.device) if a.command == "train" else uci(a.model)


if __name__ == "__main__":
    main()
