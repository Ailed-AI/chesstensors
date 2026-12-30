//! Model inputs: chosen positions of a block, seen from the side to move.

use crate::file::{Block, Moves};
use crate::{Error, Move, Result, pgn};
use cozy_chess::{Color, Piece};

/// The moves a model can predict, in its own order.
pub struct Vocabulary {
    index: Vec<u16>,
    len: usize,
}
impl Vocabulary {
    /// Codes are `from | to << 6 | promotion << 12`, seen from the side to move, castling as the king's own move.
    pub fn new(codes: &[u16]) -> Result<Vocabulary> {
        let mut index = vec![u16::MAX; 1 << 15];
        for (i, c) in codes.iter().enumerate() {
            let slot = index.get_mut(*c as usize).filter(|s| **s == u16::MAX);
            *slot.ok_or_else(|| Error::Invalid(format!("move {i} of the vocabulary is repeated or invalid")))? = i as u16;
        }
        Ok(Vocabulary { index, len: codes.len() })
    }
    /// Legal moves are bits, padded to whole 64-bit words.
    pub fn words(&self) -> usize {
        self.len.div_ceil(64)
    }
}

/// One entry per position. Squares are seen from the side to move: for Black the board is flipped vertically,
/// so pawns always move up. Boards are bitboards with a1 as the lowest bit.
#[derive(Default)]
pub struct Positions {
    /// Own pawns, knights, bishops, rooks, queen, king, then the opponent's.
    pub pieces: Vec<[u64; 12]>,
    /// Bits: own king side, own queen side, opponent's king side, opponent's queen side.
    pub castling: Vec<u8>,
    /// Square where a legal en passant capture lands, or empty.
    pub en_passant: Vec<u64>,
    /// The move played, coded as in [`Vocabulary`]; bit 15 marks castling. 0 is a null move.
    pub moves: Vec<u16>,
    /// Piece moved and piece captured: 0 pawn to 5 king, -1 none.
    pub moved: Vec<i8>,
    pub captured: Vec<i8>,
    /// Whether the move gives check.
    pub check: Vec<bool>,
    /// Bit `i` of a position is move `i` of the vocabulary. Empty without one.
    pub legal: Vec<u64>,
}

impl Block<'_> {
    /// Positions before each of `plies`, which index `moves.moves` and must increase.
    pub fn positions(&self, moves: &Moves, plies: &[usize], vocabulary: Option<&Vocabulary>) -> Result<Positions> {
        if plies.windows(2).any(|w| w[0] >= w[1]) || plies.last().is_some_and(|p| *p >= moves.moves.len()) {
            return Err(Error::Invalid("plies must increase and stay inside the block".into()));
        }
        let starts = self.texts("start_position")?;
        let mut o = Positions::default();
        let mut rest = plies;
        while let Some(&first) = rest.first() {
            let game = moves.offsets.partition_point(|&s| s <= first) - 1;
            let (mine, others) = rest.split_at(rest.partition_point(|&p| p < moves.offsets[game + 1]));
            rest = others;
            let mut b = starts.as_ref().and_then(|s| s.get(game)).map_or_else(|| Ok(Default::default()), pgn::parse_position)?;
            let mut at = moves.offsets[game];
            for &p in mine {
                for m in &moves.moves[at..p] {
                    b = pgn::play(&b, *m)?;
                }
                let m = moves.moves[p];
                let next = pgn::play(&b, m)?;
                o.push(&b, m, !next.checkers().is_empty(), vocabulary);
                (b, at) = (next, p + 1);
            }
        }
        Ok(o)
    }
}

impl Positions {
    fn push(&mut self, b: &cozy_chess::Board, m: Move, check: bool, vocabulary: Option<&Vocabulary>) {
        let me = b.side_to_move();
        let (black, flip) = (me == Color::Black, if me == Color::Black { 56 } else { 0 });
        let view = |x: u64| if black { x.swap_bytes() } else { x };
        // Castling is stored as king takes rook. Models use the king's own move.
        let code = |from: u16, to: u16, promotion: u16, castling: bool| {
            let to = if castling { (from & 56) + if to > from { 6 } else { 2 } } else { to };
            (from ^ flip) | (to ^ flip) << 6 | promotion << 12
        };
        let mut pieces = [0; 12];
        for (i, p) in pieces.iter_mut().enumerate() {
            *p = view(b.colored_pieces(if i < 6 { me } else { !me }, Piece::index(i % 6)).0);
        }
        self.pieces.push(pieces);
        let (own, other) = (b.castle_rights(me), b.castle_rights(!me));
        let rights = [own.short, own.long, other.short, other.long];
        self.castling.push(rights.iter().enumerate().map(|(i, r)| (r.is_some() as u8) << i).sum());

        let (mut en_passant, pawns) = (0, b.pieces(Piece::Pawn));
        let mut legal = vec![0u64; vocabulary.map_or(0, Vocabulary::words)];
        if vocabulary.is_some() || b.en_passant().is_some() {
            b.generate_moves(|set| {
                for x in set {
                    if pawns.has(x.from) && x.from.file() != x.to.file() && b.piece_on(x.to).is_none() {
                        en_passant = view(x.to.bitboard().0);
                    }
                    if let Some(v) = vocabulary {
                        let castling = b.color_on(x.to) == Some(me);
                        let i = v.index[code(x.from as u16, x.to as u16, x.promotion.map_or(0, |p| p as u16), castling) as usize] as usize;
                        if i < v.len {
                            legal[i / 64] |= 1 << (i % 64);
                        }
                    }
                }
                false
            });
        }
        self.en_passant.push(en_passant);
        self.legal.extend(legal);

        self.check.push(check);
        if m == Move::NULL {
            self.moves.push(0);
            self.moved.push(-1);
            self.captured.push(-1);
            return;
        }
        let piece = |s: u8| b.piece_on(cozy_chess::Square::index(s as usize)).map_or(-1, |p| p as i8);
        let (from, to, castling) = (m.from(), m.to(), m.is_castling());
        let moved = piece(from);
        self.moves.push(code(from.into(), to.into(), m.promotion().into(), castling) | (castling as u16) << 15);
        self.moved.push(moved);
        self.captured.push(match piece(to) {
            _ if castling => -1,
            // A pawn that changes file onto an empty square captures en passant.
            -1 if moved == 0 && (from ^ to) & 7 != 0 => 0,
            p => p,
        });
    }
}
