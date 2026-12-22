# ard

Agent Read: a command-line tool that lets AI agents read code within a fixed
character budget.

**Status: in development.** The foundation is in place (options, environment
variables, output budget, JSON envelope, exit codes). No command is implemented
yet; each one reports that and exits with code 2.

`ard <file>` is short for `ard read <file>`. A command name always wins, so a
file called `search` is read with `ard ./search`.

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
```
