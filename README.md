# ard

Agent Read: a command-line tool that lets AI agents read code within a fixed
character budget.

**Status: in development.** `ard read` works. The other commands of the 1.0
interface report that they are not implemented and exit with code 2.

## Reading

```console
$ ard src/budget.rs -s 40 --max-chars 150
src/budget.rs | lines 40-42 of 315 | 273 remaining | utf-8 | truncated
  40 | /// Characters the truncation marker can take, with room to spare.
  41 | const MARKER_ROOM: usize = 64;
  42 | 
next: ard read src/budget.rs -s 43 --max-chars 150
```

`ard <file>` is short for `ard read <file>`. A command name always wins, so a
file called `search` is read with `ard ./search`.

| Option | Meaning |
| :-- | :-- |
| `-s START` | First line, 1 by default |
| `-e END` | Last line, included |
| `-n LIMIT` | Number of lines, instead of `-e` |
| `--col N` | Only line `START`, from column `N` on, without the line limit |
| `--json` | One JSON object, with the next command as an argument array |

- Output stops at a line boundary when the budget is spent. `next:` is the
  command that continues it. Limits given as options are repeated in it.
- A line over the line limit is cut and marked in place, and reading goes on.
  `rest of line N:` is the command for the first such line if `next:` is not.
  In JSON, a cut line has a `truncated_chars` above 0.
- UTF-8, and UTF-16 with a byte order mark, are recognized. Any other text is
  decoded with a guessed encoding, marked `(guessed)`.
- Invalid bytes in text that is otherwise UTF-8 are shown as U+FFFD, and the
  header gives their number. In JSON it is `replacements`.
- A file with a NUL byte in its first 4 KB is refused as binary.
- Files are streamed, so memory use does not depend on their size.

## Exit codes

| Code | Meaning |
| :-- | :-- |
| 0 | Success, including output cut short by the budget |
| 1 | Nothing found |
| 2 | Error: bad usage, unreadable or binary file, unsupported language |
| 3 | Ambiguous: several symbols match |

## Limits

A command-line option wins over its environment variable, which wins over the
default. Values must be whole numbers of at least 1.

| Option | Variable | Default |
| :-- | :-- | :-- |
| `--max-chars` | `ARD_MAX_CHARS` | 12000 |
| `--max-line-len` | `ARD_MAX_LINE_LEN` | 300 |
| | `ARD_MAX_MATCHES` | 20 |

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo test --release --locked --test performance -- --ignored --nocapture
```
