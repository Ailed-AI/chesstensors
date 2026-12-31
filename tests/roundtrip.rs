use chesstensors::{Error, Game, Item, Reader, Value, Writer, export, pgn};
use std::fs;

fn raw(text: &str) -> Vec<Vec<u8>> {
    pgn::RawGames::new(text.as_bytes()).map(|g| g.unwrap().bytes).collect()
}
fn one(text: &str) -> Game {
    pgn::parse(text.as_bytes(), false).unwrap()
}
fn path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("chesstensors-{}-{name}", std::process::id()))
}
fn sorted(mut g: Game) -> Game {
    g.fields.sort_by(|a, b| a.0.cmp(&b.0));
    g
}
fn stored(name: &str, games: &[Game]) -> Vec<Game> {
    let p = path(name);
    let mut w = Writer::new(fs::File::create(&p).unwrap()).unwrap();
    games.iter().for_each(|g| w.push(g.clone()).unwrap());
    w.finish().unwrap();
    let r = Reader::open(&p).unwrap();
    assert_eq!(r.games(), games.len() as u64);
    let all = (0..r.blocks().len()).flat_map(|i| r.block(i).games().unwrap()).collect();
    fs::remove_file(p).unwrap();
    all
}

const ANNOTATED: &str = r#"[Event "A \"quoted\" \\ name"]
[White "Ñandú"]
[UTCDate "2024.02.29"]
[UTCTime "23:59:59"]
[TimeControl "180+2"]
[WhiteElo "1500"]
[BlackElo "?"]
[Mystery "kept"]

{ before } 1. e4 { [%eval 0.17] [%clk 0:03:00] } 1... c5 $1 $14 { good [%clk 0:02:59.5] }
(1... e5 2. Nf3 (2. f4 exf4 { deep }) 2... Nc6) (1... e6) 2. Nf3?! { [%eval #-3] } 2... d6 1/2-1/2
"#;

#[test]
fn annotations_survive_storage_and_pgn() {
    let g = one(ANNOTATED);
    assert_eq!(g.text("event"), Some(r#"A "quoted" \ name"#));
    assert_eq!((g.int("start_time"), g.int("time.base"), g.int("result")), (Some(1709251199), Some(180), Some(3)));
    assert_eq!(g.get("black.rating"), None);
    assert_eq!(g.text("pgn.Mystery"), Some("kept"));
    assert_eq!(g.clock, [Some(180_000), Some(179_500), None, None]);
    assert_eq!(g.eval, [Some(17), None, Some(3 - chesstensors::MATE), None]);
    assert_eq!(g.notes.iter().filter(|n| matches!(n, Item::Open)).count(), 3);
    pgn::check_legal(&g).unwrap();
    assert_eq!(sorted(stored("notes", &[one("1. d4 *"), g.clone()]).remove(1)), sorted(g.clone()));
    assert_eq!(sorted(one(&pgn::to_pgn(&g).unwrap())), sorted(g));
}

#[test]
fn boundaries_are_not_guessed() {
    // A tag-like line inside a comment is text...
    assert_eq!(raw("[Event \"A\"]\n\n1. e4 {note\n\n[Event \"fake\"]\n\nmore} e5 *\n\n[Event \"B\"]\n\n1. d4 *\n").len(), 2);
    // ...but a comment that never closes must not swallow the next game.
    let g = raw("[Event \"A\"]\n\n1. e4 {oops *\n\n[Event \"B\"]\n\n1. d4 { x } *\n\n[Event \"C\"]\n\n1. c4 *\n");
    assert_eq!(g.len(), 3);
    assert!(pgn::parse(&g[0], false).is_err() && pgn::parse(&g[1], false).is_ok());
    // Games without tags, without blank lines, and with nothing but tags.
    assert_eq!(raw("1. e4 *\n1. d4 1-0\n\n1. c4 *").len(), 3);
    assert_eq!(raw("[White \"A\"]\n1. e4 *\n[White \"B\"]\n1. d4 *\n").len(), 2);
    assert_eq!(raw("[White \"A\"]\n\n[White \"B\"]\n\n*\n").len(), 2);
}

#[test]
fn exact_mode_returns_the_same_bytes() {
    let text = format!(
        "\u{FEFF}{ANNOTATED}\n[White \"X\"]\n\n1. e4 Ke7 *\n\n\n1. e4 e5 {{ [%eval 0.1] }} *\n\n[Round \"1\"]\n\n1.Nf3 Nf6 2.Rg1 0-1"
    );
    let games: Vec<Game> = raw(&text).into_iter().map(|b| pgn::parse(&b, true).unwrap_or_else(|e| pgn::unreadable(b, &e))).collect();
    assert_eq!(games.len(), 4);
    let back: Vec<u8> = stored("exact", &games).iter().flat_map(|g| pgn::export(g).unwrap()).collect();
    assert_eq!(String::from_utf8(back).unwrap(), text);
}

#[test]
fn whitespace_and_repeated_tags_do_not_need_a_copy() {
    for end in ["", "\n", "\n\n", "\n\n\n\n"] {
        let text = format!("[White \"A\"]\n[White \"A\"]\n\n1. e4 e5 *{end}");
        let g = pgn::parse(text.as_bytes(), true).unwrap();
        assert_eq!((g.source.is_none(), pgn::export(&g).unwrap()), (true, text.into_bytes()));
    }
    assert!(pgn::parse(b"[White \"A\"]\n[White \"B\"]\n\n*", false).is_err());
}

#[test]
fn both_ways_of_numbering_black_moves_need_no_copy() {
    for n in ["", "1... "] {
        let text = format!("[White \"A\"]\n\n1. e4 {{ [%clk 0:01:00] }} {n}e5 {{ good }} 2. Nf3 (2. d4 d5) 2... Nc6 *\n\n");
        let g = pgn::parse(text.as_bytes(), true).unwrap();
        assert_eq!((g.source.is_none(), pgn::export(&g).unwrap()), (true, text.into_bytes()));
    }
}

#[test]
fn unusual_positions() {
    // Chess960, both spellings of the castling rights, both castlings.
    for rights in ["KQkq", "GBgb"] {
        let g = one(&format!(
            "[Variant \"Chess960\"]\n[FEN \"1r2k1r1/pppppppp/8/8/8/8/PPPPPPPP/1R2K1R1 w {rights} - 0 1\"]\n[SetUp \"1\"]\n\n1. O-O O-O-O 2. Kh1 Kb8 *"
        ));
        assert!(g.moves[0].is_castling() && g.moves[1].is_castling());
        assert_eq!(stored(rights, std::slice::from_ref(&g))[0].moves, g.moves);
    }
    // Black to move, three queens, promotion, a move by the promoted piece, a null move.
    let g = one("[FEN \"4k3/8/8/8/8/8/Kp5Q/3Q3Q b - - 0 30\"]\n\n30... b1=Q+ 31. Kxb1 -- 32. Qhh5+ *");
    assert_eq!(stored("queens", std::slice::from_ref(&g))[0].moves, g.moves);
    assert!(pgn::to_pgn(&g).unwrap().contains("30... b1=Q+ 31. Kxb1 -- 32."));
    let g = one("[FEN \"4k3/1P6/8/8/8/8/8/4K3 w - - 0 1\"]\n\n1. b8=N Kf8 2. Nc6 Kg7 3. Nd4 *");
    assert_eq!(stored("knight", std::slice::from_ref(&g))[0].moves, g.moves);
}

#[test]
fn the_registry_is_enforced() {
    let game = |name: &'static str, v: Value| {
        let mut g = Game::default();
        g.set(name, v);
        g
    };
    let text = |s: &str| Value::Text(s.into());
    for bad in [
        game("white.elo", Value::Int(1500)),
        game("white.rating", text("1500")),
        game("result", Value::Int(9)),
        game("Mood", text("x")),
        game("moves", text("x")),
        game("date", Value::Int(1 << 40)),
    ] {
        assert!(matches!(bad.validate(), Err(Error::Invalid(_))), "{bad:?}");
    }
    game("org.lichess.white.rating_diff", Value::Int(-5)).validate().unwrap();
    let mut w = Writer::new(vec![]).unwrap();
    w.push(game("white.elo", Value::Int(1))).unwrap();
    assert!(w.finish().is_err());
}

#[test]
fn damage_is_detected_and_cut_files_recovered() {
    let p = path("damage");
    let games: Vec<Game> = (0..5000)
        .map(|i| {
            let mut g = one("1. e4 e5 2. Nf3 *");
            g.set("board", Value::Int(i));
            g
        })
        .collect();
    let mut w = Writer::new(fs::File::create(&p).unwrap()).unwrap();
    games.iter().for_each(|g| w.push(g.clone()).unwrap());
    w.finish().unwrap();
    let whole = fs::read(&p).unwrap();
    let r = Reader::open(&p).unwrap();
    assert_eq!((r.blocks().len(), r.blocks()[1].sections[0].range), (2, Some((4096, 4999))));
    assert_eq!(r.game(4500).unwrap().unwrap().int("board"), Some(4500));
    assert!(r.game(5000).unwrap().is_none());

    // Appending keeps the old blocks and adds the new.
    let mut w = Writer::append(&p).unwrap();
    w.push(one("1. d4 *")).unwrap();
    w.finish().unwrap();
    assert_eq!(Reader::open(&p).unwrap().game(5000).unwrap().unwrap().moves.len(), 1);

    // A file cut anywhere does not open, and never loses the blocks before the cut.
    for cut in (0..whole.len()).step_by(whole.len() / 97) {
        fs::write(&p, &whole[..cut]).unwrap();
        assert!(Reader::open(&p).is_err());
        if let Ok(r) = Reader::recover(&p) {
            (0..r.blocks().len()).for_each(|i| drop(r.block(i).games().unwrap()));
        }
    }
    fs::write(&p, &whole[..whole.len() - 1]).unwrap();
    assert_eq!(Reader::recover(&p).unwrap().games(), 5000);
    // Any flipped bit in a block is noticed when that block is read.
    for at in (8..whole.len()).step_by(13) {
        let mut b = whole.clone();
        b[at] ^= 4;
        fs::write(&p, &b).unwrap();
        if let Ok(r) = Reader::open(&p) {
            let same = (0..r.blocks().len())
                .map(|i| r.block(i).games())
                .collect::<Result<Vec<_>, _>>()
                .is_ok_and(|g| g.concat().into_iter().map(sorted).eq(games.iter().cloned().map(sorted)));
            let failed = (0..r.blocks().len()).any(|i| r.block(i).games().is_err());
            assert!(same || failed, "silent damage at byte {at}");
        }
    }
    fs::remove_file(p).unwrap();
}

#[test]
fn compressed_input_is_recognised() {
    let text = "1. e4 *\n\n1. d4 *\n\n";
    let plain = zstd::encode_all(text.as_bytes(), 1).unwrap();
    // pzstd puts a skippable frame before each frame.
    let mut pzstd = vec![0x50, 0x2A, 0x4D, 0x18, 4, 0, 0, 0, 9, 9, 9, 9];
    pzstd.extend(&plain);
    let p = path("compressed");
    for bytes in [text.as_bytes().to_vec(), plain, pzstd] {
        assert_eq!(pgn::pack(pgn::input(std::io::Cursor::new(bytes)).unwrap(), &p, false, |_, _| {}).unwrap(), (2, 0));
    }
    fs::remove_file(p).unwrap();
}

const SEARCHED: &str = r#"[White "Ann"]
[Black "Bob"]
[Result "1-0"]
[UTCDate "2018.05.31"]
[UTCTime "22:00:02"]
[WhiteElo "2100"]
[BlackElo "1500"]

1. e4 { [%eval 0.3] } 1... e5 2. Bc4 Nc6 3. Qh5 Nf6 4. Qxf7# 1-0

[White "bobby"]
[Black "Ann"]
[Date "2018.??.??"]

1. Nf3 d5 2. e4 dxe4 *

[White "Cy"]
[FEN "7k/8/8/8/4p3/8/3P2K1/R7 w - - 0 1"]
[SetUp "1"]

1. d4 exd3 2. Ra8+ Kh7 { x } *

[White "Di"]
[FEN "7k/5K2/8/6Q1/8/8/8/8 w - - 0 1"]
[SetUp "1"]

1. Qg6 1/2-1/2

[White "Ann"]
[Date "2018.04.30"]

1. e4 e5 2. Bc4 Nc6 3. Qh5 Nf6 4. Qxf7# *

"#;

#[test]
fn searches() {
    let p = path("search");
    pgn::pack(SEARCHED.as_bytes(), &p, false, |_, e| panic!("{e}")).unwrap();
    let r = Reader::open(&p).unwrap();
    let find = |q: &str| chesstensors::Query::parse(q).and_then(|q| q.find(&r.block(0)));
    for (query, games) in [
        ("white.name = Ann", &[0, 4][..]),
        ("player.name = Ann", &[0, 1, 4]),
        ("player.name ~ BOB", &[0, 1]),
        // The black players of games 2 to 4 are unknown.
        ("player.name != Ann", &[]),
        ("not player.name = Zoe", &[0, 1]),
        ("not not player.name=Ann and plies<5", &[1]),
        ("white.rating >= 2000", &[0]),
        ("not white.rating >= 2000", &[]),
        ("player.rating < 2000", &[0]),
        ("not player.rating < 2000", &[]),
        ("result = 1-0 or result = 1/2-1/2", &[0, 3]),
        ("not (has result or plies > 4)", &[1, 2]),
        ("date = 2018", &[1, 4]),
        ("date = 2018.04", &[4]),
        // Game 1 is from an unknown day of 2018.
        ("date < 2018-05-01", &[4]),
        ("date != 2018.04.30", &[]),
        ("start_time = 2018.05", &[0]),
        ("start_time = 2018-05-31T22:00", &[0]),
        ("start_time > 2018-05-31T22:00:02", &[]),
        ("has eval", &[0]),
        ("not has notes", &[0, 1, 3, 4]),
        ("moves '1. e4 e5'", &[0, 4]),
        ("not moves 'e4'", &[1, 2, 3]),
        // Reached with other moves.
        ("position 'rnbqkbnr/ppp1pppp/8/3p4/4P3/5N2/PPPP1PPP/RNBQKB1R b KQkq e3 0 2'", &[1]),
        ("position 'rnbqkbnr/ppp1pppp/8/3p4/4P3/5N2/PPPP1PPP/RNBQKB1R w'", &[]),
        ("position '????????/?????Q??/????????/????????/????????/????????/????????/????????'", &[0, 4]),
        ("position '????????/?????!??/????????/????????/????????/????????/8/????????'", &[3]),
        // En passant removes the pawn.
        ("material KRkp", &[2]),
        ("material KRP*kp", &[2]),
        ("material Q+", &[3]),
        ("material QK", &[3]),
        ("material q", &[]),
        ("player.material q", &[3]),
        ("not player.material q", &[0, 1, 2, 4]),
        ("material KRPkp for 1", &[2]),
        ("material KRPkp for 2", &[]),
        ("material KRkp for 2", &[2]),
        ("material KRkp for 3", &[]),
        ("checkmate", &[0, 4]),
        ("stalemate", &[3]),
        ("not checkmate and not stalemate", &[1, 2]),
        ("checkmate and (white.rating > 1 or date = 2018)", &[0, 4]),
    ] {
        assert_eq!(find(query).unwrap(), games, "{query}");
    }
    for wrong in [
        "",
        "white.elo > 3",
        "white.rating",
        "white.rating > x",
        "white.rating ~ 2",
        "result > 1-0",
        "(plies = 1",
        "plies = 1 plies = 2",
        "date = 2018.13",
        "date = 18",
        "moves 'e4 e4'",
        "position '8/8 w'",
        "material X",
        "white.name = 'a",
        "plies = 1 and",
        "!",
        "not",
    ] {
        assert!(matches!(find(wrong), Err(Error::Query(_))), "{wrong}: {:?}", find(wrong));
    }
    fs::remove_file(p).unwrap();
}

#[test]
fn other_formats() {
    let all: Vec<Game> = raw(SEARCHED).iter().map(|b| pgn::parse(b, false).unwrap()).collect();
    assert_eq!(export::to_uci(&all[1]).unwrap(), "position startpos moves g1f3 d7d5 e2e4 d5e4\n");
    assert_eq!(export::to_uci(&all[3]).unwrap(), "position fen 7k/5K2/8/6Q1/8/8/8/8 w - - 0 1 moves g5g6\n");
    assert_eq!(
        export::to_fen(&all[2]).unwrap().lines().nth(1),
        // The capture on d3 is possible, so the square is named.
        Some("7k/8/8/8/3Pp3/8/6K1/R7 b - d3 0 1")
    );
    let castling = |tags: &str| export::to_uci(&one(&format!("{tags}\n1. Nf3 Nf6 2. g3 g6 3. Bg2 Bg7 4. O-O O-O *"))).unwrap();
    assert!(castling("").ends_with("e1g1 e8g8\n"));
    assert!(castling("[Variant \"Chess960\"]\n").ends_with("e1h1 e8h8\n"));
    let g = one(
        "[White \"A \\\"q\\\" \\\\\"]\n[Date \"2018.05.??\"]\n[UTCDate \"2018.05.31\"]\n[UTCTime \"22:00:02\"]\n\n1. e4 { [%clk 0:01:00] } 1... e5 $1 (1... c5 { x }) 1-0",
    );
    assert_eq!(
        export::to_json(&sorted(g)).unwrap(),
        concat!(
            r#"{"date":"2018-05","result":"1-0","start_time":"2018-05-31T22:00:02Z","white.name":"A \"q\" \\","moves":["e2e4","e7e5"],"#,
            r#""clock":[60000,null],"notes":[{"advance":2},{"nag":1},"(",{"move":"c7c5"},{"comment":"x"},")"]}"#,
            "\n"
        )
    );
}

#[test]
fn openings_are_named_by_position() {
    let mut g = pgn::parse(b"[White \"A\"]\n\n1. Nf3 c5 2. e4 a5 *\n\n", true).unwrap();
    chesstensors::eco::fill(&mut g);
    assert_eq!((g.text("eco"), g.text("opening")), (Some("B27"), Some("Sicilian Defense")));
    assert!(pgn::to_pgn(&g).unwrap().contains("[ECO \"B27\"]"));
    // What the source says is not replaced.
    let mut g = one("[ECO \"A00\"]\n\n1. e4 *");
    chesstensors::eco::fill(&mut g);
    assert_eq!((g.text("eco"), g.text("opening")), (Some("A00"), None));
}

#[test]
fn windows_line_ends_change_nothing() {
    let text = format!("{ANNOTATED}\n[White \"X\"]\n\n1. e4 {{ two\nlines }} e5 ; rest\n2. Nf3 *\n\n");
    let games = |t: &str| raw(t).iter().map(|b| pgn::parse(b, false).unwrap()).collect::<Vec<_>>();
    assert_eq!(games(&text.replace('\n', "\r\n")), games(&text));
}
