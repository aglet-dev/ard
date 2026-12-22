# ard

Agent Read: a command-line tool that lets AI agents read code within a fixed
character budget.

**Status: early release.** `ard read` and the shims work. `outline`, `symbol`,
`search`, `batch`, `pack` and `mcp` are planned: they report that they are not
implemented and exit with code 2.

## Installing

Download the package for your system from the
[releases](https://github.com/aglet-dev/ard/releases). It holds one program that
needs nothing else.

| System | Package |
| :-- | :-- |
| Linux, x86_64 | `x86_64-unknown-linux-musl.tar.gz`, for every distribution |
| macOS, Apple silicon | `aarch64-apple-darwin.tar.gz` |
| macOS, Intel | `x86_64-apple-darwin.tar.gz` |
| Windows, x86_64 | `x86_64-pc-windows-msvc.zip` |

There is also a `x86_64-unknown-linux-gnu` package. It needs glibc 2.39, as in
Ubuntu 24.04, and has no advantage otherwise.

On Linux and macOS:

```sh
version=0.1.0
target=x86_64-unknown-linux-musl   # or the one for your Mac
url=https://github.com/aglet-dev/ard/releases/download/v$version
curl -fLO "$url/ard-$version-$target.tar.gz"
curl -fLO "$url/SHA256SUMS"
# On macOS: shasum -a 256 instead of sha256sum
grep "$target.tar.gz" SHA256SUMS | sha256sum -c -
tar -xzf "ard-$version-$target.tar.gz"
mkdir -p ~/.local/bin
mv "ard-$version-$target/ard" ~/.local/bin/
```

On Windows, compare the output of `Get-FileHash ard-0.1.0-x86_64-pc-windows-msvc.zip`
with the line in `SHA256SUMS`, unpack the file and move `ard.exe` to a directory
on `PATH`.

`~/.local/bin` has to be on `PATH`; if `ard --version` is not found, add
`export PATH="$HOME/.local/bin:$PATH"` to the startup file of your shell. Then
create the [shims](#shims), if you want them:

```sh
ard shims ~/.ard/shims
```

**The programs are not signed or notarized.** macOS refuses to open one that a
browser downloaded, because it cannot check who made it. A file fetched with
`curl` as above is not marked that way and runs. If you used a browser, compare
the checksum first, then remove the mark with
`xattr -d com.apple.quarantine ~/.local/bin/ard`. Windows may show a SmartScreen
warning for the same reason.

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

## Shims

Agents reach for `cat`, `sed`, `head`, `tail` and `grep` by habit. The shims
answer these commands like `ard read` when the output goes straight to the
agent, and run the system command in every other case: in a pipeline, a
redirection, `$(...)`, or a program that captures output.

```console
$ ard shims ~/.ard/shims
$ ard exec -- bash -c 'cat bundle.min.js; cat bundle.min.js | wc -c'
bundle.min.js | lines 1-1 of 1 | 0 remaining | utf-8 | truncated
   1 | !function(e,t){... [truncated 99700 chars]
next: ard read /work/bundle.min.js -s 1 --col 301
100000
```

There are two ways to activate them. Neither changes a configuration file.

- **`ard exec -- <command>`**, where a program lets you choose how it runs the
  commands of the agent, as in `ard exec -- bash -c "$COMMAND"`. This works with
  every shell.
- **`eval "$(ard env ~/.ard/shims)"`** before starting an agent that runs every
  command with `bash -c`. It sets `BASH_ENV`, so other shells are not covered.
  If the agent also reads the output of its own `bash -c` calls, use `ard exec`:
  the two cannot be told apart.

These forms are answered. All others go to the system command, as do files that
are missing, empty or not regular.

| Command | Forms |
| :-- | :-- |
| `sed` | `sed -n 'Np' FILE`, `'A,Bp'`, `'A,$p'` |
| `cat` | `cat FILE`, `cat -n FILE` |
| `head` | `head FILE`, `head -n N FILE`, `head -N FILE` |
| `tail` | `tail FILE`, `tail -n N FILE`, `tail -N FILE`, `tail -n +N FILE` |
| `grep` | Any search of files or directories without `-q`, `-Z` or `-z`. The system's grep runs; only long lines and output beyond the budget are cut |

- A binary file is refused with exit code 2.
- `ARD_PASSTHROUGH=1` turns the shims off for a command.
- Commands called by an absolute path, or replaced by a shell function or alias,
  do not reach the shims. Login shells on macOS put the system's directories
  first, which has the same effect for `zsh -l` and `sh -l`, but not for bash.
- On Windows, the shims work in Git Bash and for programs that start `cat.exe`
  and the like. Run `ard shims` again after an update; `ard shims --check DIR`
  tells whether that is needed.

## Exit codes

| Code | Meaning |
| :-- | :-- |
| 0 | Success, including output cut short by the budget |
| 1 | Nothing found |
| 2 | Error: bad usage, unreadable or binary file, unsupported language |
| 3 | Ambiguous: several symbols match |

A shim returns the exit code of the system command when that ran. `ard exec`
returns that of its command, or 127 if there is none and 126 if it cannot run.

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
