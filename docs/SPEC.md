# chesstensors file format, version 0 (draft)

This document is dedicated to the public domain under
[CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/). Anyone may implement it.

Version 0 may change without notice. Items marked *planned* are not implemented.

## 1. Conventions

- Fixed-size integers are little-endian.
- `varint`: 7 bits per byte, lowest first; the high bit means "more follows".
- `signed`: a varint holding `(v << 1) ^ (v >> 63)`.
- `string`: a varint length, then UTF-8 bytes.
- `frame`: one zstd frame with a content checksum. No frame may exceed 1 GiB decompressed.
- Squares are numbered 0 (a1), 1 (b1) ... 63 (h8).

## 2. Layout

```
"CHESSTNS" | block ... | directory | footer
```

**Footer**, 48 bytes: `games: u64`, `plies: u64`, `directory offset: u64`, `directory compressed size: u32`,
`directory raw size: u32`, `version: u32` (0), `flags: u32` (0), `"CHESSTNS"`. A reader must refuse an
unknown version or flag.

**Directory**, one frame: `varint` number of blocks, then for each block a `varint` with the file offset of
its first section, followed by the block's header.

**Block**: `"CBLK"`, `header compressed size: u32`, `header raw size: u32`, the header as a frame, then its
sections in order, each one frame. Blocks do not depend on each other. Writers put 4096 games in a block.

**Header**: `varint` games, `varint` plies, `varint` number of sections, then for each section:

| | |
|---|---|
| `string` | name |
| `u8` | encoding, section 4 |
| `u8` | flags: 1 = critical, 2 = has a range |
| 2 × `signed` | smallest and largest value, if it has a range |
| `varint` | raw size |
| `varint` | compressed size |

A reader skips sections whose encoding it does not know, unless they are critical: then it must refuse the file.

Because blocks carry their own header, a file without directory or footer can be recovered by walking its
blocks. To append, a writer overwrites the directory and footer with new blocks and writes them again.

## 3. Fields

A field is a named section with one optional value per game. **Absent means unknown.** There is no `?`, `-` or
0 to stand for it, and an absent value never satisfies a filter.

Registered fields:

| Name | Type | Meaning |
|---|---|---|
| `event`, `site`, `round` | text | |
| `board` | integer | |
| `date` | date | Local date of the game |
| `start_time` | instant | Seconds since 1970-01-01 UTC |
| `white.name`, `black.name` | text | |
| `white.title`, `black.title` | text | |
| `white.rating`, `black.rating` | integer | |
| `white.team`, `black.team` | text | |
| `white.fide_id`, `black.fide_id` | integer | |
| `result` | result | 1 White won, 2 Black won, 3 draw |
| `eco`, `opening` | text | |
| `time.base`, `time.increment` | integer | Seconds |
| `time_control` | text | Only when base and increment are not enough |
| `termination`, `annotator` | text | |
| `variant` | text | |
| `start_position` | text | FEN; absent for the standard position |

- **date** is `year * 512 + month * 32 + day`, with 0 for an unknown month or day. It sorts correctly.
- If a game has a registered fact, it must use the registered field and type.
- Private fields start with a reversed domain and have at least three lowercase parts, like
  `org.lichess.white.rating_diff`. Names under `white.` and `black.` are reserved for the registry.
- PGN tags without a registered field become `pgn.<Tag>`, as text.
- A name appears once per game, and a field never mixes numbers and text within a block.

`plies`, `moves`, `clock`, `eval`, `notes` and `source` are structural and cannot be used as fields.

*Planned:* rating system, richer time controls, termination as an enumeration, draw offers, arrows and
highlighted squares, a hash per game for finding duplicates.

## 4. Encodings

`planes(n)`: `u8` width, then `width` runs of `n` bytes: every value's lowest byte, then every second byte...

**1. Integers.** `signed` lowest value `lo`, then `planes(games)`. A stored 0 is absent; `k` means `lo + k - 1`.
Values stay strictly between -2^62 and 2^62.

**2. Texts.** `u8` direct, `varint` count, that many `varint` lengths, then the bytes of all strings.
If `direct` is 1 there is one string per game. Otherwise `planes(games)` follows: 0 is absent, `k` is string `k - 1`.

**3. Series.** Used by `clock` and `eval`: one optional number per ply. One byte per game says whether it has the
series. Then `varint` unit, and for each such game White's plies (0, 2, 4...) followed by Black's. "White" means the
side that moves first. A value is `varint` 0 if absent, or `1 + zigzag(v / unit - previous)`, where `previous` starts
at 0 for each side and is the last present value divided by the unit.

- `clock` is milliseconds left after the move.
- `eval` is centipawns for White after the move. Mate in *n* is `1000000 - n` for White, `n - 1000000` for Black.

**4. Moves.** The main lines of all games, back to back. The `plies` field, required, gives their lengths. Section 5.

**5. Notes.** Comments, glyphs and variations. Section 6.

**6. Blobs.** `source`: for each game a `varint`, 0 if absent or the length plus 1; then all the bytes.

## 5. Moves

In memory a move is 16 bits: `from:6 | to:6 | promotion:3 | castling:1`, from the lowest bit. Promotion is 0 none,
1 knight, 2 bishop, 3 rook, 4 queen. When castling, `to` is the square of the castling rook, so Chess960 needs
no special case. The value 0 is the null move.

On disk most moves take one byte. Each piece has an identity that lasts the whole game:

| Identity | Piece | Codes |
|---|---|---|
| 0-7 | pawns | `16 * id + x` |
| 8-9 | knights | `128 + 8 * (id - 8) + x` |
| 10-11 | bishops | `144 + 16 * (id - 10) + x` |
| 12-13 | rooks | `176 + 16 * (id - 12) + x` |
| 14 | queen | `208 + x` |
| 15 | king | `240 + x` |

Identities are given out at the start, for each side and piece type, in order of square. Black's squares are
flipped first (`square ^ 56`), and all of Black's moves are coded on flipped squares. Pieces beyond the table, such
as a second queen, have no identity.

Meaning of `x`:

- **Pawn:** 0 one step, 1 two steps, 2 captures towards the a-file, 3 captures towards the h-file.
  `4 + 4 * d + p` promotes, with `d` 0 forward, 1 towards a, 2 towards h, and `p` 0-3 for knight, bishop, rook, queen.
- **Knight:** (file, rank) steps (1,2) (2,1) (2,-1) (1,-2) (-1,-2) (-2,-1) (-2,1) (-1,2).
- **Bishop:** 0-7 moves to that file along the diagonal where file and rank grow together; 8-15 moves to file
  `x - 8` along the other.
- **Rook:** 0-7 moves to that file; 8-15 moves to rank `x - 8`.
- **Queen:** 0-15 like a rook; 16-31 like a bishop with `x - 16`.
- **King:** 0-7 steps (0,1) (1,1) (1,0) (1,-1) (0,-1) (-1,-1) (-1,0) (-1,1); 8 castles with identity 13 towards the
  h-file; 9 castles with identity 12 towards the a-file.

Code 250 is a null move. Code 251 is followed by the 16-bit move, for pieces without identity and for castling with
any other rook. A promoted pawn loses its identity. Codes 252-255 are invalid.

After castling the king stands on the g- or c-file and the rook on the f- or d-file, in both kinds of code.
A decoder only tracks 32 squares. Captured pieces may keep a stale square: they never move again.

## 6. Notes

One byte per game says whether it has notes. Then three `varint` sizes, for *operations*, *lines* and *lengths*,
and those three streams followed by *text*. For each game with notes, operations run until 0:

| Op | Followed by | Meaning |
|---|---|---|
| 0 | | end of this game |
| 1 | | comment: the next `varint` of *lengths* is its size in *text* |
| 2 | `u8` | numeric annotation glyph |
| 3 | | open a variation that replaces the last move |
| 4 | | close it and return to where it was opened |
| 5 | `varint` n | advance n moves of the main line |
| 6 | `varint` n | the next n moves of *lines*, inside a variation |

Moves in *lines* use the codes of section 5, continuing from the position where the variation starts. Opening a
variation restores identities to the state before the last move. Variations can be nested.

Main-line moves never appear here, so readers that ignore annotations lose nothing by skipping the section.

## 7. PGN

- Tags become fields as in section 3. `?` and other placeholders become absent.
- `[%clk]` and `[%eval]` in main-line comments become `clock` and `eval`. The rest of the comment stays.
- If the result in the movetext contradicts the tag, or is missing, `pgn.terminator` keeps what was there.
- **Exact mode** adds `pgn.layout` (tag names in order, joined by commas; if the game does not end in two newlines,
  the number of newlines plus one is appended as newlines; a leading comma means that Black's move number is not
  repeated after a comment, as in `1. e4 { good } e5`). When a game would still not export identically,
  `source` keeps its bytes. If it cannot be read at all, `pgn.error` says why.

## 8. Validity

A file is valid if it follows all of the above, every checksum matches, and every move is legal, variations
included. `chesstensors check` verifies it.

*Planned:* a record type for teaching diagrams, whose positions may be impossible.
