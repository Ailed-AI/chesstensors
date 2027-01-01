"""python against_python_chess.py <file.pgn> [games]   -- ask the same questions to both and compare the answers.

The expected answers are computed here with python-chess only.
"""

import io
import json
import os
import re
import subprocess
import sys
import tempfile
from multiprocessing import Pool

import chess
import chess.pgn

OPEN_GAME = "r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w"
FORK = "????a???/?????N??/????????/????????/????????/????????/????????/???????? b"
SEARCHES = [
    "player.rating >= 2000",
    "not white.rating >= 1800",
    "eco >= B90 and eco <= B99",
    "event ~ BLITZ and plies < 30",
    'moves "1. e4 c5 2. Nf3"',
    f'position "{OPEN_GAME}"',
    f'position "{FORK}"',
    'material "KRP+kr"',
    'material "QQ+R*N*B*P*k"',
    "checkmate",
    "stalemate",
]


def number(text):
    return int(text) if text and text.isdigit() else None


def expected(text):
    """Searches that this game matches, its moves and its positions."""
    game = chess.pgn.read_game(io.StringIO(text))
    board, tags, found = game.board(), game.headers, set()
    moves = list(game.mainline_moves())
    white, black = number(tags.get("WhiteElo")), number(tags.get("BlackElo"))
    if (white or 0) >= 2000 or (black or 0) >= 2000:
        found.add(SEARCHES[0])
    if white is not None and white < 1800:
        found.add(SEARCHES[1])
    if "B90" <= tags.get("ECO", "") <= "B99":
        found.add(SEARCHES[2])
    if "blitz" in tags.get("Event", "").lower() and len(moves) < 30:
        found.add(SEARCHES[3])
    if "FEN" not in tags and [m.uci() for m in moves[:3]] == ["e2e4", "c7c5", "g1f3"]:
        found.add(SEARCHES[4])

    def look():
        if board.fen().startswith(OPEN_GAME):
            found.add(SEARCHES[5])
        if not board.turn and board.piece_at(chess.F7) == chess.Piece.from_symbol("N") and board.color_at(chess.E8) is False:
            found.add(SEARCHES[6])
        pieces = "".join(sorted(p.symbol() for p in board.piece_map().values()))
        if re.fullmatch("KP+Rkr", pieces):
            found.add(SEARCHES[7])
        if re.fullmatch("B*KN*P*QQ+R*k", pieces):
            found.add(SEARCHES[8])

    fen = board.shredder_fen if board.chess960 else board.fen
    look()
    written, positions = [], [fen()]
    for move in moves:
        written.append(board.uci(move))
        board.push(move)
        positions.append(fen())
        look()
    if not any(board.legal_moves):
        found.add("checkmate" if board.is_check() else "stalemate")
    return found, written, positions


def run(*command):
    done = subprocess.run(["chesstensors", *command], capture_output=True, encoding="utf-8")
    if done.returncode == 1:
        sys.exit(done.stderr)
    return done.stdout


def main():
    source, limit = sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 20_000
    wrong = 0
    with tempfile.TemporaryDirectory() as folder:
        everything, part, numbered = (os.path.join(folder, n) for n in ("all.chesst", "part.pgn", "part.chesst"))
        run("pack", source, everything)
        # Each game gets a number, so that both answers can be matched.
        games = re.findall(r"(?:\[.*\n)+\n(?:.+\n)*\n", run("unpack", everything))[:limit]
        games = [f'[Annotator "n{i}"]\n' + re.sub(r"\[Annotator .*\n", "", g) for i, g in enumerate(games)]
        with open(part, "w", encoding="utf-8", newline="\n") as out:
            out.write("".join(games))
        run("pack", part, numbered)
        if int(run("count", "", numbered)) != len(games):
            sys.exit("some games were not read")
        with Pool() as pool:
            answers = pool.map(expected, games, chunksize=100)

        for search in SEARCHES:
            want = {i for i, a in enumerate(answers) if search in a[0]}
            got = {int(n) for n in re.findall(r'^\[Annotator "n(\d+)"\]', run("find", search, numbered), re.M)}
            wrong += want != got
            print("same     " if want == got else "DIFFERENT", f"{len(got):7,}", search)

        rows = [json.loads(line) for line in run("find", "--format", "json", "", numbered).splitlines()]
        fens = run("find", "--format", "fen", "", numbered).split("\n\n")
        for name, same in (
            ("moves", [r["moves"] for r in rows] == [a[1] for a in answers]),
            ("positions", [f.splitlines() for f in fens if f.strip()] == [a[2] for a in answers]),
        ):
            wrong += not same
            print("same     " if same else "DIFFERENT", f"{len(games):7,}", "games, all their", name)
    sys.exit(wrong > 0)


if __name__ == "__main__":
    main()
