import io
import pathlib
import pickle

import chess
import chess.pgn
import numpy as np
import pytest

import chesstensors as ct

SCHOLAR = "1. e4 { [%clk 0:01:00] } 1... e5 { [%clk 0:00:59] } 2. Bc4 Nc6 3. Qh5 Nf6 4. Qxf7# 1-0"
GAMES = f"""[Event "Rated Rapid game"]
[White "A"]
[WhiteElo "1500"]
[Result "1-0"]

{SCHOLAR}

[Event "Rated Blitz game"]
[White "B"]
[Result "*"]

1. e4 a6 2. e5 d5 3. exd6 Nf6 4. Nf3 g6 5. Be2 Bg7 6. O-O O-O 7. dxc7 b5 8. cxb8=N *

[Variant "Chess960"]
[FEN "1r2k1r1/pppppppp/8/8/8/8/PPPPPPPP/1R2K1R1 w KQkq - 0 1"]
[SetUp "1"]

1. O-O O-O-O 2. Kh1 Kb8 *

[White "D"]
[FEN "4k3/8/8/8/8/8/Kp5Q/3Q3Q b - - 0 30"]
[SetUp "1"]

30... b1=Q+ 31. Kxb1 -- 32. Qhh5+ *

"""


@pytest.fixture
def file(tmp_path):
    (tmp_path / "g.pgn").write_text(GAMES * 3)
    assert ct.pack(tmp_path / "g.pgn", tmp_path / "g.chesst") == (12, 0, [])
    return ct.File(tmp_path / "g.chesst")


def vocabulary():
    squares = [(f, r) for f in range(8) for r in range(8)]
    name = lambda s: "abcdefgh"[s[0]] + str(s[1] + 1)  # noqa: E731
    moves = [name(a) + name(b) for a in squares for b in squares if a != b]
    moves += [name((f, 6)) + name((g, 7)) + p for f in range(8) for g in range(8) if abs(f - g) < 2 for p in "nbrq"]
    return ct.Vocabulary(moves)


def boards(packed):
    """Squares of a packed board, computed without the library."""
    return chess.SquareSet(int.from_bytes(packed.tobytes(), "little"))


def test_positions_match_python_chess(file):
    block, words = file[0], vocabulary()
    p = block.positions(np.arange(block.plies), words)
    row = 0
    for number in range(file.games):
        game = chess.pgn.read_game(io.StringIO(file.pgn(number)))
        board = game.board()
        for move in game.mainline_moves():
            seen = board if board.turn else board.mirror()
            flip = lambda s: s if board.turn else chess.square_mirror(s)  # noqa: E731,B023
            for i in range(12):
                assert boards(p.pieces[row, i]) == seen.pieces(i % 6 + 1, i < 6)
            rights = [seen.has_kingside_castling_rights(True), seen.has_queenside_castling_rights(True)]
            rights += [seen.has_kingside_castling_rights(False), seen.has_queenside_castling_rights(False)]
            assert [bool(p.castling[row] >> i & 1) for i in range(4)] == rights
            assert list(boards(p.en_passant[row])) == ([seen.ep_square] if seen.has_legal_en_passant() else [])

            def uci(m):
                to = m.to_square
                if board.is_castling(m):  # noqa: B023
                    to = chess.square(6 if board.is_kingside_castling(m) else 2, chess.square_rank(to))  # noqa: B023
                return chess.Move(flip(m.from_square), flip(to), m.promotion).uci()  # noqa: B023

            legal = {words.moves[i] for i in np.flatnonzero(np.unpackbits(p.legal[row], bitorder="little"))}
            assert legal == {uci(m) for m in board.legal_moves}
            captured = board.piece_type_at(move.to_square) if not board.is_castling(move) else None
            if move:
                assert words.moves[words.index(p.moves[row])] == uci(move)
                assert p.moved[row] == board.piece_type_at(move.from_square) - 1
                assert p.captured[row] == (0 if board.is_en_passant(move) else (captured or 0) - 1)
                assert bool(p.moves[row] >> 15) == board.is_castling(move)
                assert p.check[row] == board.gives_check(move)
            else:
                assert (p.moves[row], p.moved[row], p.captured[row]) == (0, -1, -1)
            board.push(move)
            row += 1
    assert row == file.plies
    some = np.array([3, 9, 30])
    assert (block.positions(some).pieces == p.pieces[some]).all() and block.positions(some).legal is None


def test_columns(file):
    block = file[0]
    rating = block.numbers("white.rating")
    assert rating[0] == 1500 and np.isnan(rating[1]) and not (rating[1] < 1e9)
    assert block.fields["white.rating"] == (1500, 1500)
    assert np.isnan(block.numbers("black.rating")).all() and len(block.texts("eco")) == 12
    assert list(block.texts("event").where(lambda s: "Rapid" in s)[:4]) == [True, False, False, False]
    assert block.texts("white.name")[2] is None and not block.texts("white.name").where(lambda s: True)[2]
    clock = block.clock()
    assert len(clock) == block.plies and list(clock[:2]) == [60_000, 59_000] and np.isnan(clock[2:7]).all()
    assert list(block.game_of[6:9]) == [0, 1, 1] and list(block.ply_of[6:9]) == [6, 0, 1]
    assert len(block.moves()) == file.plies and SCHOLAR.replace(" { [%clk 0:01:00] }", "")[:5] in file.pgn(0)
    assert pickle.loads(pickle.dumps(file)).games == 12


def test_mistakes_are_errors(file, tmp_path):
    block = file[0]
    for name in ("white.elo", "Event"):
        with pytest.raises(KeyError):
            block.numbers(name)
    with pytest.raises(ValueError):
        block.numbers("event")
    for plies in ([3, 2], [2, 2], [-1], [block.plies]):
        with pytest.raises(ValueError):
            block.positions(np.array(plies))
    with pytest.raises(TypeError):
        block.positions(np.ones(block.plies, bool))
    for moves in (["e2e4", "e2e4"], ["e2e9"], ["e7e8k"]):
        with pytest.raises(ValueError):
            ct.Vocabulary(moves)
    with pytest.raises(IndexError):
        file[1]
    with pytest.raises(IndexError):
        file.pgn(12)
    with pytest.raises(OSError):
        ct.File(tmp_path / "missing.chesst")
    with pytest.raises(ValueError):
        ct.File(tmp_path / "g.pgn")
    (tmp_path / "bad.pgn").write_text("1. e4 Ke7 *\n\n1. d4 *\n")
    with pytest.warns(UserWarning, match="left out"):
        assert ct.pack(tmp_path / "bad.pgn", tmp_path / "b.chesst")[:2] == (1, 1)


def select(block):
    return np.arange(block.plies)


def collate(block, plies, positions):
    return {"id": (block.first_game + block.game_of[plies]) * 1000 + block.ply_of[plies], "pieces": positions.pieces}


def test_dataset_yields_every_position_once(tmp_path):
    torch = pytest.importorskip("torch")
    from chesstensors.torch import PositionDataset, unpack

    (tmp_path / "g.pgn").write_text("1. e4 e5 2. Nf3 *\n\n1. d4 *\n\n" * 10_000)
    ct.pack(tmp_path / "g.pgn", tmp_path / "g.chesst")
    path = tmp_path / "g.chesst"
    everything = sorted(g * 1000 + p for g in range(20_000) for p in range(1 if g % 2 else 3))

    def ids(**options):
        return [b["id"] for b in PositionDataset(path, select, collate, 1000, window=2, **options)]

    plain, mixed = ids(shuffle=False), ids()
    assert torch.cat(plain).tolist() == everything
    assert sorted(torch.cat(mixed).tolist()) == everything and torch.cat(mixed).tolist() != everything
    assert [len(b) for b in mixed] == [1000] * 40
    assert torch.equal(torch.cat(mixed), torch.cat(ids(threads=1)))
    assert not torch.equal(torch.cat(mixed), torch.cat(ids(seed=1)))
    assert sorted(torch.cat(ids(shard=(0, 3)) + ids(shard=(1, 3)) + ids(shard=(2, 3))).tolist()) == everything

    dataset = PositionDataset(path, select, collate, 1000)
    for start in {"fork", "spawn"} & set(torch.multiprocessing.get_all_start_methods()):
        loader = torch.utils.data.DataLoader(dataset, batch_size=None, num_workers=2, multiprocessing_context=start)
        assert sorted(torch.cat([b["id"] for b in loader]).tolist()) == everything

    first = next(iter(PositionDataset(path, select, collate, 1, shuffle=False)))
    assert unpack(first["pieces"])[0, 0].tolist() == [[1] * 8 if r == 1 else [0] * 8 for r in range(8)]
    assert unpack(first["pieces"])[0, 3, 0].tolist() == [1, 0, 0, 0, 0, 0, 0, 1]


def test_find(file):
    block = file[0]
    assert block.find("white.rating >= 1500 and checkmate").tolist() == [0, 4, 8]
    assert block.find("white.rating > 1500").dtype == np.int64
    with pytest.raises(ValueError, match="no field"):
        block.find("white.elo > 3")


def test_arrow(file, tmp_path):
    pq = pytest.importorskip("pyarrow.parquet")
    from chesstensors.arrow import read, to_parquet

    rows = read(file).read_all().to_pylist()
    assert len(rows) == 12
    assert rows[0]["white.rating"] == 1500 and rows[1]["white.rating"] is None
    assert rows[0]["result"] == "1-0" and rows[1]["result"] is None
    assert rows[0]["clock"] == [60_000, 59_000] + [None] * 5 and rows[1]["clock"] is None
    assert rows[2]["moves"] == "e1g1 e8b8 g1h1 c8b8"
    for i, row in enumerate(rows):
        game = chess.pgn.read_game(io.StringIO(file.pgn(i)))
        board = game.board()
        moves = []
        for move in game.mainline_moves():
            moves.append(board.uci(move))
            board.push(move)
        assert row["moves"].split() == moves and row["plies"] == len(moves)
    assert to_parquet(file, tmp_path / "g.parquet", search="checkmate") == 3
    assert pq.read_table(tmp_path / "g.parquet").to_pylist() == [rows[0], rows[4], rows[8]]

    (tmp_path / "d.pgn").write_text(
        '[Date "2018.05.??"]\n[UTCDate "2018.05.31"]\n[UTCTime "22:00:02"]\n\n1. e4 { [%eval -0.5] } *\n\n[White "A"]\n\n*\n\n'
    )
    ct.pack(tmp_path / "d.pgn", tmp_path / "d.chesst")
    first, second = read(tmp_path / "d.chesst").read_all().to_pylist()
    assert (first["date"], first["start_time"].isoformat(), first["eval"]) == ("2018-05", "2018-05-31T22:00:02+00:00", [-50])
    assert (second["date"], second["start_time"], second["eval"], second["moves"]) == (None, None, None, "")


def test_example_sees_the_same_board_when_it_plays(file, monkeypatch):
    pytest.importorskip("torch")
    monkeypatch.syspath_prepend(pathlib.Path(__file__).parents[1] / "examples")
    import small_model

    assert len(small_model.MOVES) == 1880
    p, row, net = file[0].positions(np.arange(file.plies), small_model.MOVES), 0, small_model.Net().eval()
    for number in range(2):
        game = chess.pgn.read_game(io.StringIO(file.pgn(number)))
        board = game.board()
        for move in game.mainline_moves():
            seen = small_model.encode(board, 1500, 1500)
            for name in ("pieces", "castling", "en_passant", "legal"):
                assert np.array_equal(seen[name][0], getattr(p, name)[row]), (name, board.fen())
            assert board.is_legal(small_model.choose(net, board, 1500))
            board.push(move)
            row += 1
