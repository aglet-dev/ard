#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Pegelwerk: collect, clean and report readings of small river gauges.

The module is one self-contained program.  Text in this docstring such as

    def not_a_function(): pass
    class NotAClass: ...

is only text.
"""

from __future__ import annotations

import argparse
import asyncio
import contextlib
import enum
import functools
import json
import math
import re
import sys
from collections import defaultdict, deque
from collections.abc import AsyncIterator, Callable, Iterable, Iterator
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, ClassVar, Final, Protocol, overload

try:
    import tomllib
except ImportError:  # very old interpreters

    # Stand-in used where the TOML reader is missing.
    def load_toml(path: Path) -> dict[str, Any]:
        raise RuntimeError(f"cannot read {path}: no TOML support")

else:

    def load_toml(path: Path) -> dict[str, Any]:
        with path.open("rb") as handle:
            return tomllib.load(handle)


__version__ = "2.4.0"
__all__ = [
    "Gauge",
    "Reading",
    "Pipeline",
    "main",
]

# Water levels are kept in millimetres above the gauge datum.
MM_PER_M: Final = 1000
MM_PER_FT: Final[float] = 304.8  # international foot
MAX_GAP_SECONDS: int = 15 * 60

# This remark is about the whole block of patterns below; it is detached.

LINE_PATTERN = re.compile(
    r"""
    ^(?P<gauge>[A-Z]{2}\d{3})   # def of a gauge id, e.g. "RH104"
    \s*;\s*
    (?P<stamp>\d+)              # seconds since the epoch
    \s*;\s*
    (?P<level>-?\d+(?:\.\d+)?)  # level { in metres }
    \s*$
    """,
    re.VERBOSE,
)

# Names as the operators know them.
# The spelling with umlauts is intended.
STATION_NAMES: dict[str, str] = {
    "RH104": "Mühlgraben",
    "RH105": "Unterwässer Brücke",
    "SK201": "Čierny potok",
    # "SK202" was removed after the flood
    "JP310": "川口水位所",
}

low_mark, high_mark = 150, 4200
_ = sys.intern("unused")

type Level = float
# A callback that receives one cleaned reading.
type Sink[T] = Callable[
    [T],
    None,
]


class PegelError(Exception):
    """Base class of all errors raised here."""


class ParseError(PegelError): pass


# Raised when a gauge reports something no river can do.
#
# The offending reading is kept for the report.
class ImplausibleError(PegelError):
    def __init__(self, reading: Reading, reason: str) -> None:
        super().__init__(f"{reading.gauge}: {reason}")
        self.reading = reading
        self.reason = reason

    def __str__(self) -> str: return f"implausible ({self.reason})"


class Quality(enum.IntEnum):
    """How far a reading can be trusted."""

    GOOD = 0
    ESTIMATED = 1
    BAD = 2

    @classmethod
    def parse(cls, text: str) -> Quality:
        try:
            return cls[text.strip().upper()]
        except KeyError:
            raise ParseError(f"unknown quality {text!r}") from None

    @property
    def symbol(self) -> str:
        return "✓~✗"[self]


@dataclass(frozen=True, slots=True)
class Reading:
    """One measured water level."""

    gauge: str
    stamp: int
    level_mm: float
    quality: Quality = Quality.GOOD
    tags: tuple[str, ...] = ()

    # Conversions -------------------------------------------------

    @property
    def level_m(self) -> Level:
        return self.level_mm / MM_PER_M

    # Feet are only used in the export for the canal company.
    @property
    def level_ft(self) -> Level:
        return self.level_mm / MM_PER_FT

    @classmethod
    # The format is the one of the old loggers, "RH104; 1700000000; 1.25".
    def parse(cls, line: str) -> Reading:
        match = LINE_PATTERN.match(line)
        if match is None:
            raise ParseError(f"not a reading: {line!r}")
        return cls(
            gauge=match["gauge"],
            stamp=int(match["stamp"]),
            level_mm=float(match["level"]) * MM_PER_M,
        )

    def with_quality(self, quality: Quality, *tags: str) -> Reading:
        return Reading(
            self.gauge,
            self.stamp,
            self.level_mm,
            quality,
            (*self.tags, *tags),
        )


class Filter(Protocol):
    """Anything that can judge a stream of readings."""

    name: str

    def feed(self, reading: Reading) -> Reading | None: ...

    def reset(self) -> None: ...


class RangeFilter:
    """Marks readings outside of the range of the staff gauge."""

    name = "range"
    default_low: ClassVar[float] = low_mark

    def __init__(self, low: float = low_mark, high: float = high_mark) -> None:
        if low >= high:
            raise ValueError("low must be below high")
        self.low = low
        self.high = high

    def feed(self, reading: Reading) -> Reading | None:
        if self.low <= reading.level_mm <= self.high:
            return reading
        return reading.with_quality(Quality.BAD, "out-of-range")

    def reset(self) -> None:
        pass  # stateless


class SpikeFilter:
    """Replaces single spikes by the median of the last readings.

    A spike is a reading that is further away from the median than
    ``limit`` allows, and whose successor is close to the median again.
    """

    name = "spike"

    class Window:
        """The last few levels of one gauge."""

        def __init__(self, size: int) -> None:
            self.levels: deque[float] = deque(maxlen=size)

        def push(self, level: float) -> None:
            self.levels.append(level)

        @property
        def median(self) -> float:
            ordered = sorted(self.levels)
            middle = len(ordered) // 2
            if len(ordered) % 2:
                return ordered[middle]
            return (ordered[middle - 1] + ordered[middle]) / 2

        @property
        def full(self) -> bool:
            return len(self.levels) == self.levels.maxlen
            # a window that is not full gives no verdict

    def __init__(self, size: int = 5, limit: float = 250.0) -> None:
        self.size = size
        self.limit = limit
        self.windows: dict[str, SpikeFilter.Window] = {}

    def feed(self, reading: Reading) -> Reading | None:
        window = self.windows.get(reading.gauge)
        if window is None:
            window = self.Window(self.size)
            self.windows[reading.gauge] = window

        def within(level: float) -> bool:
            return abs(level - window.median) <= self.limit

        if not window.full or within(reading.level_mm):
            window.push(reading.level_mm)
            return reading

        estimate = window.median
        # The spike itself goes into the window too: when the level has really
        # jumped, the median follows after a few readings.
        window.push(reading.level_mm)
        return Reading(
            gauge=reading.gauge,
            stamp=reading.stamp,
            level_mm=estimate,
            quality=Quality.ESTIMATED,
            tags=(*reading.tags, "spike"),
        )

    def reset(self) -> None:
        self.windows.clear()


class Registry[K, V]:
    """A dictionary that refuses to overwrite its entries."""

    def __init__(self) -> None:
        self._items: dict[K, V] = {}

    @overload
    def get(self, key: K) -> V: ...

    @overload
    def get(self, key: K, default: V) -> V: ...

    def get(self, key: K, default: V | None = None) -> V:
        if key in self._items:
            return self._items[key]
        if default is None:
            raise KeyError(key)
        return default

    def add(
        self,
        key: K,
        value: V,
        *,
        replace: bool = False,
    ) -> V:
        if key in self._items and not replace:
            raise PegelError(f"{key!r} is already registered")
        self._items[key] = value
        return value

    def __iter__(self) -> Iterator[K]:
        return iter(self._items)

    def __len__(self) -> int:
        return len(self._items)


FILTERS: Registry[str, Callable[[], Filter]] = Registry()
FILTERS.add("range", RangeFilter)
FILTERS.add("spike", SpikeFilter)  # needs some history
clamp = lambda value, low, high: max(low, min(high, value))


def register(
    name: str,
    *,
    replace: bool = False,
) -> Callable[[Callable[[], Filter]], Callable[[], Filter]]:
    """Class decorator that puts a filter under ``name`` into the registry."""

    def wrap(factory: Callable[[], Filter]) -> Callable[[], Filter]:
        FILTERS.add(name, factory, replace=replace)
        return factory

    return wrap


# Drops readings that come twice.

@register("duplicate")
@functools.total_ordering
class DuplicateFilter:
    name = "duplicate"

    def __init__(self) -> None:
        self.seen: dict[str, int] = {}
        self.dropped = 0

    # Two filters are compared by the work they did;
    # that is only needed for the statistics.
    def __lt__(self, other: DuplicateFilter) -> bool:
        return self.dropped < other.dropped

    def __eq__(self, other: object) -> bool:
        return isinstance(other, DuplicateFilter) and self.dropped == other.dropped

    def feed(self, reading: Reading) -> Reading | None:
        if self.seen.get(reading.gauge) == reading.stamp:
            self.dropped += 1
            return None
        self.seen[reading.gauge] = reading.stamp
        return reading

    def reset(self) -> None:
        self.seen.clear(); self.dropped = 0


# The gauge collects what is known about one place at the river.
@dataclass
class Gauge:
    ident: str
    readings: list[Reading] = field(default_factory=list)
    _offset: float = 0.0

    @property
    def title(self) -> str:
        return STATION_NAMES.get(self.ident, self.ident)

    @property
    def offset(self) -> float:
        """Correction of the datum in millimetres."""
        return self._offset

    @offset.setter
    def offset(self, value: float) -> None:
        if not math.isfinite(value):
            raise ValueError("offset must be finite")
        self._offset = value

    @offset.deleter
    def offset(self) -> None:
        self._offset = 0.0

    def gaps(self, limit: int = MAX_GAP_SECONDS) -> Iterator[tuple[int, int]]:
        previous: int | None = None
        for reading in self.readings:
            if previous is not None and reading.stamp - previous > limit:
                yield previous, reading.stamp
            previous = reading.stamp

    def summary(self) -> dict[str, Any]:
        """Figures for the report; "class" is the flood class, 0 to 3."""
        usable = [r for r in self.readings if r.quality is not Quality.BAD]
        if not usable:
            return {"gauge": self.ident, "title": self.title, "count": 0}

        levels = [r.level_mm + self.offset for r in usable]
        mean = math.fsum(levels) / len(levels)
        spread = math.sqrt(math.fsum((x - mean) ** 2 for x in levels) / len(levels))

        def flood_class(level: float) -> int:
            # The limits are the same at all gauges.
            for index, limit in enumerate((2000, 3000, 3800)):
                if level < limit:
                    return index
            return 3

        class Trend:
            """Straight line through the first and the last reading."""

            def __init__(self, first: Reading, last: Reading) -> None:
                self.rise = last.level_mm - first.level_mm
                self.hours = max(last.stamp - first.stamp, 1) / 3600

            def per_hour(self) -> float:
                return self.rise / self.hours

        return {
            "gauge": self.ident,
            "title": self.title,
            "count": len(usable),
            "bad": len(self.readings) - len(usable),
            "min": min(levels),
            "max": max(levels),
            "mean": round(mean, 1),
            "spread": round(spread, 1),
            "class": flood_class(max(levels)),
            "trend": round(Trend(usable[0], usable[-1]).per_hour(), 2),
            "gaps": sum(1 for _ in self.gaps()),
        }


class Pipeline:
    """Runs readings through filters and hands them to the gauges."""

    def __init__(self, filters: Iterable[Filter]) -> None:
        self.filters = list(filters)
        self.gauges: dict[str, Gauge] = {}
        self.errors: list[PegelError] = []
        self.sinks: list[Sink[Reading]] = []

    @classmethod
    def from_names(cls, names: Iterable[str]) -> Pipeline:
        return cls(FILTERS.get(name)() for name in names)

    @contextlib.contextmanager
    def session(self) -> Iterator[Pipeline]:
        for item in self.filters:
            item.reset()
        try:
            yield self
        finally:
            for gauge in self.gauges.values():
                gauge.readings.sort(key=lambda r: r.stamp)

    def push(self, reading: Reading) -> bool:
        current: Reading | None = reading
        for item in self.filters:
            current = item.feed(current)
            if current is None:
                return False
        gauge = self.gauges.setdefault(current.gauge, Gauge(current.gauge))
        gauge.readings.append(current)
        for sink in self.sinks:
            sink(current)
        return True

    async def drain(self, source: AsyncIterator[str]) -> int:
        """Reads lines until the source ends, and returns how many were kept."""
        kept = 0
        async for line in source:
            if not line.strip() or line.startswith("#"):
                continue
            try:
                kept += self.push(Reading.parse(line))
            except PegelError as error:
                self.errors.append(error)
        return kept


# --------------------------------------------------------------------
# Sources
# --------------------------------------------------------------------


async def read_lines(path: Path, chunk: int = 200) -> AsyncIterator[str]:
    with path.open(encoding="utf-8") as handle:
        for number, line in enumerate(handle):
            if number % chunk == 0:
                await asyncio.sleep(0)
            yield line.rstrip("\n")


async def simulate(gauge: str, count: int, *, start: int = 1_700_000_000) -> AsyncIterator[str]:
    """A slow wave with a spike at every 17th reading."""

    def level(step: int) -> float:
        wave = 1.8 + 0.6 * math.sin(step / 12)
        return wave + (1.5 if step % 17 == 16 else 0.0)

    for step in range(count):
        yield f"{gauge}; {start + step * 300}; {level(step):.3f}"
        if step % 50 == 0:
            await asyncio.sleep(0)

# --------------------------------------------------------------------
# Reports
# --------------------------------------------------------------------
REPORTS: dict[str, Callable[[list[dict[str, Any]]], str]] = {}


def report(function: Callable[[list[dict[str, Any]]], str]) -> Callable[[list[dict[str, Any]]], str]:
    REPORTS[function.__name__.removesuffix("_report")] = function
    return function


@report
def json_report(rows: list[dict[str, Any]]) -> str:
    return json.dumps(rows, indent=2, ensure_ascii=False)


@report
def text_report(rows: list[dict[str, Any]]) -> str:
    columns = ("gauge", "title", "count", "min", "mean", "max", "class")
    widths = defaultdict(int, {name: len(name) for name in columns})
    for row in rows:
        for name in columns:
            widths[name] = max(widths[name], len(str(row.get(name, "–"))))

    def render(values: Iterable[Any]) -> str:
        cells = []
        for name, value in zip(columns, values, strict=True):
            text = str(value)
            if isinstance(value, (int, float)):
                cells.append(text.rjust(widths[name]))
            else:
                cells.append(text.ljust(widths[name]))
        return "  ".join(cells).rstrip()

    lines = [render(columns), render("-" * widths[name] for name in columns)]
    lines.extend(render(row.get(name, "–") for name in columns) for row in rows)
    return "\n".join(lines)


# The template has braces and keywords in it; nothing of that is code.
HTML_PAGE = """<!doctype html>
<style>
# def style():
td { padding: 0 1ex }
</style>
<script>
class Table { sort() { return "def x(): pass" } }
</script>
<table>
%s
</table>
"""


@report
def html_report(rows: list[dict[str, Any]]) -> str:
    cells = ("".join(f"<td>{value}</td>" for value in row.values()) for row in rows)
    return HTML_PAGE % "\n".join(f"<tr>{line}</tr>" for line in cells)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="pegelwerk", description="River gauge reports")
    parser.add_argument("files", nargs="*", type=Path, help="files with readings")
    parser.add_argument("--demo", type=int, default=0, metavar="N", help="simulate N readings")
    parser.add_argument("--config", type=Path, help="TOML file with offsets")
    parser.add_argument(
        "--filter",
        dest="filters",
        action="append",
        choices=sorted(FILTERS),
        help="filter to apply, may be given several times",
    )
    parser.add_argument("--report", choices=sorted(REPORTS), default="text")
    parser.add_argument("--version", action="version", version=__version__)
    return parser


async def run(options: argparse.Namespace) -> int:
    pipeline = Pipeline.from_names(options.filters or ["duplicate", "spike", "range"])
    offsets: dict[str, float] = {}
    if options.config:
        offsets = load_toml(options.config).get("offsets", {})

    with pipeline.session():
        for path in options.files:
            await pipeline.drain(read_lines(path))
        if options.demo:
            await pipeline.drain(simulate("RH104", options.demo))

    for ident, value in offsets.items():
        if ident in pipeline.gauges:
            pipeline.gauges[ident].offset = value

    rows = [gauge.summary() for _, gauge in sorted(pipeline.gauges.items())]
    print(REPORTS[options.report](rows))
    for error in pipeline.errors:
        print(f"pegelwerk: {error}", file=sys.stderr)
    return 1 if pipeline.errors else 0


exit_codes = {"ok": 0, "errors": 1}  # documented in the manual
def main(argv: list[str] | None = None) -> int:
    options = build_parser().parse_args(argv)
    if not options.files and not options.demo:
        print("nothing to do", file=sys.stderr)
        return exit_codes["errors"]
    return asyncio.run(run(options))


if __name__ == "__main__":
    sys.exit(main())
