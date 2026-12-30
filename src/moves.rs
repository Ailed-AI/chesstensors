//! Moves, and the one-byte code that stores them.
//!
//! Every piece keeps an identity (0-15) for the whole game and every identity owns a fixed range of
//! codes. Decoding only has to remember where 32 pieces are: no legal moves, checks or pins.

use crate::{Error, Result, wire::Cur};
use cozy_chess::{Board, Color, Piece};

/// `from:6 | to:6 | promotion:3 | castling:1`. Castling is "king takes own rook", so Chess960 is not special.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Move(pub u16);

impl Move {
    /// A null move ("--" in PGN). `a1a1` cannot happen, so zero is free.
    pub const NULL: Move = Move(0);
    pub fn new(from: u8, to: u8, promotion: u8, castling: bool) -> Move {
        Move(from as u16 | (to as u16) << 6 | (promotion as u16) << 12 | (castling as u16) << 15)
    }
    pub fn from(self) -> u8 {
        (self.0 & 63) as u8
    }
    /// Destination square, or the square of the rook when castling.
    pub fn to(self) -> u8 {
        (self.0 >> 6 & 63) as u8
    }
    /// 0 none, 1 knight, 2 bishop, 3 rook, 4 queen.
    pub fn promotion(self) -> u8 {
        (self.0 >> 12 & 7) as u8
    }
    pub fn is_castling(self) -> bool {
        self.0 >> 15 == 1
    }
}

const CASTLE_SHORT: u8 = 248;
const CASTLE_LONG: u8 = 249;
const NULL: u8 = 250;
const RAW: u8 = 251;
const NONE: u8 = 255;
const KNIGHT: [(i8, i8); 8] = [(1, 2), (2, 1), (2, -1), (1, -2), (-1, -2), (-2, -1), (-2, 1), (-1, 2)];
const KING: [(i8, i8); 8] = [(0, 1), (1, 1), (1, 0), (1, -1), (0, -1), (-1, -1), (-1, 0), (-1, 1)];
/// Home squares in the standard position, seen from the piece's own side.
const HOME: [u8; 16] = [8, 9, 10, 11, 12, 13, 14, 15, 1, 6, 2, 5, 0, 7, 3, 4];
const ROOK_LONG: usize = 12;
const ROOK_SHORT: usize = 13;
const KING_ID: usize = 15;

/// Square of each identity. Black's squares are flipped, so both sides share the same codes.
fn homes(b: &Board) -> [[u8; 16]; 2] {
    let mut h = [[NONE; 16]; 2];
    for (side, color) in [Color::White, Color::Black].into_iter().enumerate() {
        for (piece, first, max) in [
            (Piece::Pawn, 0, 8),
            (Piece::Knight, 8, 2),
            (Piece::Bishop, 10, 2),
            (Piece::Rook, 12, 2),
            (Piece::Queen, 14, 1),
            (Piece::King, 15, 1),
        ] {
            let mut v: Vec<u8> = b.colored_pieces(color, piece).into_iter().map(|s| s as u8 ^ flip(side)).collect();
            v.sort();
            for (i, s) in v.into_iter().take(max).enumerate() {
                h[side][first + i] = s;
            }
        }
    }
    h
}
fn flip(side: usize) -> u8 {
    56 * side as u8
}
/// Where king and rook land, on the king's rank.
fn castled(rank: u8, short: bool) -> (u8, u8) {
    if short { (rank + 6, rank + 5) } else { (rank + 2, rank + 3) }
}

fn code(id: usize, from: u8, to: u8, promotion: u8) -> Option<u8> {
    let (ff, fr, tf, tr) = ((from & 7) as i8, (from >> 3) as i8, (to & 7) as i8, (to >> 3) as i8);
    let (df, dr) = (tf - ff, tr - fr);
    let jump = |j: &[(i8, i8); 8]| j.iter().position(|d| *d == (df, dr)).map(|x| x as u8);
    let line = || {
        if df == 0 {
            Some(8 + tr as u8)
        } else if dr == 0 {
            Some(tf as u8)
        } else {
            None
        }
    };
    let diagonal = || {
        if df == dr {
            Some(tf as u8)
        } else if df == -dr {
            Some(8 + tf as u8)
        } else {
            None
        }
    };
    Some(match id {
        0..8 => {
            let way = match df {
                0 => 0,
                -1 => 1,
                1 => 2,
                _ => return None,
            };
            let step = match (promotion, dr, way) {
                (1..=4, 1, _) => 4 + way * 4 + promotion - 1,
                (0, 2, 0) => 1,
                (0, 1, 0) => 0,
                (0, 1, _) => way + 1,
                _ => return None,
            };
            id as u8 * 16 + step
        }
        8..10 => 128 + (id as u8 - 8) * 8 + jump(&KNIGHT)?,
        10..12 => 144 + (id as u8 - 10) * 16 + diagonal()?,
        12..14 => 176 + (id as u8 - 12) * 16 + line()?,
        14 => 208 + line().or_else(|| diagonal().map(|x| x + 16))?,
        _ => 240 + jump(&KING)?,
    })
}

#[derive(Clone)]
pub(crate) struct Encoder {
    /// Identity on each square.
    at: [u8; 64],
    side: usize,
}
impl Encoder {
    pub fn new(start: &Board) -> Encoder {
        let mut at = [NONE; 64];
        for (side, h) in homes(start).iter().enumerate() {
            for (id, s) in h.iter().enumerate().filter(|(_, s)| **s != NONE) {
                at[(s ^ flip(side)) as usize] = id as u8;
            }
        }
        Encoder { at, side: start.side_to_move() as usize }
    }
    pub fn put(&mut self, m: Move, o: &mut Vec<u8>) {
        let f = flip(self.side);
        self.side ^= 1;
        if m == Move::NULL {
            return o.push(NULL);
        }
        let (from, to) = (m.from(), m.to());
        let id = std::mem::replace(&mut self.at[from as usize], NONE);
        let short = if m.is_castling() {
            let short = to > from;
            let rook = std::mem::replace(&mut self.at[to as usize], NONE);
            let (k, r) = castled(from & 56, short);
            self.at[k as usize] = id;
            self.at[r as usize] = rook;
            let usual = if short { (ROOK_SHORT, CASTLE_SHORT) } else { (ROOK_LONG, CASTLE_LONG) };
            (rook as usize == usual.0 && id as usize == KING_ID).then_some(usual.1)
        } else {
            self.at[to as usize] = if m.promotion() > 0 { NONE } else { id };
            if id == NONE { None } else { code(id as usize, from ^ f, to ^ f, m.promotion()) }
        };
        match short {
            Some(c) => o.push(c),
            None => {
                o.push(RAW);
                o.extend(m.0.to_le_bytes());
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct Decoder {
    sq: [[u8; 16]; 2],
    side: usize,
}
impl Decoder {
    pub fn standard() -> Decoder {
        Decoder { sq: [HOME; 2], side: 0 }
    }
    pub fn new(start: &Board) -> Decoder {
        Decoder { sq: homes(start), side: start.side_to_move() as usize }
    }
    #[inline(always)]
    pub fn get(&mut self, c: &mut Cur) -> Result<Move> {
        let f = flip(self.side);
        let sq = &mut self.sq[self.side];
        self.side ^= 1;
        let code = c.u8()?;
        let (id, x) = match code {
            0..128 => (code >> 4, code & 15),
            128..144 => (8 + (code >> 3 & 1), code & 7),
            144..176 => (10 + ((code - 144) >> 4), code & 15),
            176..208 => (12 + ((code - 176) >> 4), code & 15),
            208..240 => (14, code - 208),
            240..250 => (15, code - 240),
            NULL => return Ok(Move::NULL),
            RAW => {
                let b = c.take(2)?;
                let m = Move(u16::from_le_bytes([b[0], b[1]]));
                if m.is_castling() {
                    let (from, to) = (m.from() ^ f, m.to() ^ f);
                    let (k, r) = castled(from & 56, to > from);
                    if let Some(rook) = (ROOK_LONG..=ROOK_SHORT).find(|&r| sq[r] == to) {
                        sq[rook] = r;
                    }
                    sq[KING_ID] = k;
                }
                return Ok(m);
            }
            _ => return Err(Error::Corrupt("unknown move code")),
        };
        let from = sq[id as usize];
        if from == NONE {
            return Err(Error::Corrupt("move of a missing piece"));
        }
        // Damaged input can point off the board; masking keeps every square in range.
        let hop = |d: (i8, i8)| (from as i8 + d.0 + 8 * d.1) as u8 & 63;
        let line = |x: u8| if x & 8 == 0 { (from & 56) | (x & 7) } else { ((x & 7) << 3) | (from & 7) };
        let diagonal = |x: u8| {
            let (file, rank, to) = ((from & 7) as i8, (from >> 3) as i8, (x & 7) as i8);
            let d = to - file;
            ((if x & 8 == 0 { rank + d } else { rank - d }) * 8 + to) as u8 & 63
        };
        let mut promotion = 0;
        let to = match id {
            0..8 => match x {
                0 => hop((0, 1)),
                1 => hop((0, 2)),
                2 => hop((-1, 1)),
                3 => hop((1, 1)),
                _ => {
                    promotion = (x - 4) % 4 + 1;
                    hop([(0, 1), (-1, 1), (1, 1)][((x - 4) / 4) as usize])
                }
            },
            8 | 9 => hop(KNIGHT[x as usize]),
            10 | 11 => diagonal(x),
            12 | 13 => line(x),
            14 if x < 16 => line(x),
            14 => diagonal(x),
            _ if x < 8 => hop(KING[x as usize]),
            _ => {
                let short = x == 8;
                let rook = if short { ROOK_SHORT } else { ROOK_LONG };
                let to = sq[rook];
                if to == NONE {
                    return Err(Error::Corrupt("castling without a rook"));
                }
                (sq[KING_ID], sq[rook]) = castled(from & 56, short);
                return Ok(Move::new(from ^ f, to ^ f, 0, true));
            }
        };
        sq[id as usize] = to;
        Ok(Move::new(from ^ f, to ^ f, promotion, false))
    }
}
