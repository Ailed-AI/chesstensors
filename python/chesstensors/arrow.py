"""Games as Arrow batches or a Parquet file, for DuckDB, Polars, pandas and others. Needs ``pyarrow``.

One row per game. Comments, variations and the original PGN are left out.
"""

from __future__ import annotations

import os
from typing import Iterator

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

from . import Block, File

__all__ = ["read", "to_parquet"]

RESULTS = pa.array(["1-0", "0-1", "1/2-1/2"])
SERIES = ("clock", "eval")
LEFT_OUT = {"moves", "notes", "source", "pgn.layout", *SERIES}


def _schema(file: File) -> pa.Schema:
    """The same for every block, although blocks only store the fields they use."""
    numeric = {name for block in file for name, limits in block.fields.items() if limits is not None}

    def kind(name: str) -> pa.DataType:
        if name == "start_time":
            return pa.timestamp("s", "UTC")
        return pa.int64() if name in numeric and name not in ("date", "result") else pa.string()

    columns = [(name, kind(name)) for name in sorted(file.fields - LEFT_OUT)]
    columns.append(("moves", pa.string()))
    columns += [(name, pa.list_(pa.int32())) for name in SERIES if name in file.fields]
    return pa.schema(columns)


def _date(packed: int) -> str:
    year, month, day = packed >> 9, packed >> 5 & 15, packed & 31
    return f"{year:04}" + (f"-{month:02}" if month else "") + (f"-{day:02}" if day else "")


def _integers(values: np.ndarray, kind: pa.DataType) -> pa.Array:
    unknown = np.isnan(values)
    return pa.array(np.where(unknown, 0, values).astype(np.int64), mask=unknown).cast(kind)


def _column(block: Block, name: str, kind: pa.DataType) -> pa.Array:
    if name == "moves":
        return pa.array(block._native.uci(), kind)
    if name not in block.fields:
        return pa.nulls(block.games, kind)
    if name in SERIES:
        values = getattr(block, name)()
        games = np.bincount(block.game_of[~np.isnan(values)], minlength=block.games)
        return pa.ListArray.from_arrays(pa.array(block.offsets, pa.int32()), _integers(values, kind.value_type), mask=pa.array(games == 0))
    if block.fields[name] is None:
        texts = block.texts(name)
        return pa.array(texts.values, kind).take(pa.array(texts.codes, mask=texts.codes < 0))
    values = block.numbers(name)
    if name == "date":
        return pa.array([None if np.isnan(v) else _date(int(v)) for v in values], kind)
    if name == "result":
        return RESULTS.take(_integers(values - 1, pa.int64()))
    return _integers(values, kind)


def read(file: File | str | os.PathLike, search: str | None = None) -> pa.RecordBatchReader:
    """A stream with one batch per block, that DuckDB and Polars can query directly. It can be read once.

    ``search`` keeps the games that match, see :meth:`chesstensors.Block.find`.
    """
    file = file if isinstance(file, File) else File(file)
    schema = _schema(file)

    def batches() -> Iterator[pa.RecordBatch]:
        for block in file:
            found = None if search is None else block.find(search)
            if found is not None and len(found) == 0:
                continue
            batch = pa.record_batch([_column(block, f.name, f.type) for f in schema], schema=schema)
            yield batch if found is None else batch.take(pa.array(found))

    return pa.RecordBatchReader.from_batches(schema, batches())


def to_parquet(file: File | str | os.PathLike, target: str | os.PathLike, search: str | None = None) -> int:
    """Write the games, or those that match ``search``, and return how many there are."""
    stream, total = read(file, search), 0
    with pq.ParquetWriter(target, stream.schema, compression="zstd") as out:
        while group := [batch for _, batch in zip(range(32), stream)]:
            table = pa.Table.from_batches(group)
            out.write_table(table)
            total += len(table)
    return total
