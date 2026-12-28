# ard

Agent Read: a command-line tool that lets AI agents read code within a fixed
character budget.

**Status: early release.** `ard read`, `outline`, `symbol`, `search`, `diff`, `log`,
`blame`, `note`, `bind`, `skills` and the shims work. `batch` and `mcp` are planned: they report that
they are not implemented and exit with code 2.

## Installing

`ard` runs on macOS and Linux. Every change is tested on these systems, and each has
its package in the [releases](https://github.com/aglet-dev/ard/releases):

| System | `target` |
| :-- | :-- |
| macOS, Apple silicon | `aarch64-apple-darwin` |
| Linux, x86_64 | `x86_64-unknown-linux-musl` |
| Linux, arm64 | `aarch64-unknown-linux-musl` |

The programs for Linux run on every distribution.

```sh
version=0.12.0
target=aarch64-apple-darwin   # or the one for your Linux
url=https://github.com/aglet-dev/ard/releases/download/v$version
curl -fLO "$url/ard-$version-$target.tar.gz"
curl -fLO "$url/SHA256SUMS"
# On Linux: sha256sum instead of shasum -a 256
grep "$target.tar.gz" SHA256SUMS | shasum -a 256 -c -
tar -xzf "ard-$version-$target.tar.gz"
mkdir -p ~/.local/bin
mv "ard-$version-$target/ard" ~/.local/bin/ard
```

The package holds one program that needs nothing else. To update, do the same again.
`~/.local/bin/ard` is written out on purpose: with the [shims](#shims) active,
`command -v ard` names a link among them, and not the program.

To build it from source, you need a current Rust and a C compiler:

```sh
git clone --depth 1 --branch v0.12.0 https://github.com/aglet-dev/ard
cargo install --locked --path ard
```

`cargo install --git` cannot read this repository, as its commits have SHA-256 names.

**Windows and Intel Macs are not supported.** The code for them is still there and can be
built from source, but newer versions are not tested on them.
[Version 0.7.0](https://github.com/aglet-dev/ard/releases/tag/v0.7.0) is the last one with
packages for them. Its README shows how to install these.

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
`xattr -d com.apple.quarantine ~/.local/bin/ard`.

## Use by agents

`ard --help` is written for agents, not for people. It prints an [Agent
Skill](https://agentskills.io/specification), that is a whole `SKILL.md`: which command
to use when, how to go on after output that was cut short, and what the exit codes mean.
`ard skills COMMAND` prints one for each command, with all of its options. One line in the
instructions of the agent, such as `AGENTS.md`, is enough:

```text
Read and search code with `ard`. Run `ard --help` once to learn how.
```

It goes together with [`aed`](https://github.com/aglet-dev/aed), which changes files, and
[`ash`](https://github.com/aglet-dev/ash), which runs builds and tests. `ard --help` tells an
agent what each of them is for.

Or save the skill where the agent looks for skills, so that it is only read when it is
needed. For Claude Code, that is:

```sh
mkdir -p ~/.claude/skills/ard
ard --help > ~/.claude/skills/ard/SKILL.md
```

This one leads to the others, so they do not have to be saved. Save it again after an
update of `ard`.

| Command | Prints |
| :-- | :-- |
| `ard --help`, `ard skills`, `ard help` | The skill of `ard` as a whole |
| `ard skills search`, `ard search --help`, `ard help search` | All about one command |
| `ard skills search --json` | The same, in the field `text` of `data` |

## Reading

```console
$ ard src/budget.rs -s 40 --max-chars 150
src/budget.rs:40-42 of 323 | truncated
40	/// Characters the truncation marker can take, with room to spare.
41	const MARKER_ROOM: usize = 64;
42	
next: ard read src/budget.rs -s 43 --max-chars 150
outline: ard outline src/budget.rs
```

The first line says where the lines are, in the form that `ard read` takes, and
how many the file has. Anything else is only there if it is out of the ordinary,
such as `truncated` or an encoding. Each line of code follows its number and a tab.
These cost the least of the forms that keep the indentation apart from the number.

`ard <file>` is short for `ard read <file>`. A command name always wins, so a
file called `search` is read with `ard ./search`.

| Option | Meaning |
| :-- | :-- |
| `-s START` | First line, 1 by default |
| `-e END` | Last line, included |
| `-n LIMIT` | Number of lines, instead of `-e`; `-20` is short for `-n 20`, and `-n +20` starts at line 20 |
| `--tail N` | Only the last `N` lines of a file |
| `--col N` | Only line `START`, from column `N` on, without the line limit |
| `-N` | Only the code, without line numbers |
| `--raw` | The JSON of a [notebook](#notebooks-and-pdf-files), as it is in the file |
| `--json` | One JSON object, with the next command as an argument array |

- Output stops at a line boundary when the budget is spent. `next:` is the
  command that continues it. Limits given as options are repeated in it.
- A line over the line limit is cut and marked in place, and reading goes on.
  `rest of line N:` is the command for the first such line if `next:` is not.
  In JSON, a cut line has a `truncated_chars` above 0.
- UTF-8, and UTF-16 with a byte order mark, are recognized. Any other text is
  decoded with a guessed encoding, marked `(guessed)`.
- Invalid bytes in text that is otherwise UTF-8 are shown as U+FFFD, and the
  first line gives their number. In JSON it is `replacements`.
- A file with a NUL byte in its first 4 KB is refused as binary.
- Files are streamed, so memory use does not depend on their size. Notebooks and PDF
  files are the exception.

### Without line numbers

`-N` (`--no-line-number`) is for code that is only read, not edited or cited. It adds
almost nothing to the text of the file, and works for `ard symbol` and `ard search` as
well:

```console
$ ard src/budget.rs:40-41,49-50 -N
src/budget.rs:40-41 of 323
/// Characters the truncation marker can take, with room to spare.
const MARKER_ROOM: usize = 64;
-- lines 49-50
        return Cow::Borrowed(text);
    }
```

A line with `--` stands between the code and commands such as `next:`, which keep the
option. JSON always has the line numbers.

### Several places at once

A file can be followed by the lines to read, and there can be more than one:

```console
$ ard src/budget.rs:40-41,49-51 src/lib.rs:1-3
src/budget.rs | 2 ranges of 323 lines
40	/// Characters the truncation marker can take, with room to spare.
41	const MARKER_ROOM: usize = 64;
--
49	        return Cow::Borrowed(text);
50	    }
51	    let Some(kept) = max_chars.checked_sub(MARK.len()) else {
src/lib.rs:1-3 of 21
1	//! Core library of `ard`. The CLI is a thin layer over these modules.
2	
3	pub mod blocks;
```

| Form | Lines |
| :-- | :-- |
| `a.rs` | All |
| `a.rs:40` | One line, also as `a.rs:40:7`, the form with a column that compilers print |
| `a.rs:10-40` | From 10 to 40, both included |
| `a.rs:200-` | From 200 to the end |
| `a.rs:10-40,80-95` | Several ranges, with `--` between them |

- All places share one budget. When it is spent, `next:` is the command for
  everything that was not reached, in the same form.
- The lines of a file are printed in its order and each one once, also if ranges
  overlap.
- `-s`, `-e` and `-n` hold for every file, as in `ard read a.rs b.rs -n 30`.
- What cannot be read is reported on standard error, and the exit code is 2. The
  rest is printed all the same.
- With `--json` and more than one file, `data` has the list `files`. Each has the
  fields that `data` has for one file, or an `error`, or `"skipped": true` if the
  budget was spent before.
- An existing file whose name looks like `a.rs:40` is read whole.
- With `-N`, the first line gives the first range, and a line such as
  `-- lines 80-95` starts each one after it.
- PowerShell splits arguments at commas, so `'a.rs:10-40,80-95'` needs quotes there.

### Notebooks and PDF files

A Jupyter notebook is shown as its cells and their text output, not as JSON. Images
and other data are named with their size, and left out:

```console
$ ard read "04.01-Simple-Line-Plots.ipynb" -s 64 -e 104
04.01-Simple-Line-Plots.ipynb:64-104 of 629 | notebook, 37 cells; numbers are lines of the file; --raw shows its JSON
-- cell 5: code [2], continued
64	ax = plt.axes()
-- cell 6: markdown
71	In Matplotlib, the *figure* (an instance of the class `plt.Figure`) can be thought ...
...
-- cell 7: code [3]
100	fig = plt.figure()
101	ax = plt.axes()
102	
103	x = np.linspace(0, 10, 1000)
104	ax.plot(x, np.sin(x));
-- output: image/png, 16 KB, not shown (line 90 of the file)
```

- The numbers are lines of the file, the same as those of `ard search`. There, each
  line of a cell is a JSON string, so to edit one by its number, look at it with
  `--raw` first.
- Some programs write a notebook without line breaks. Then the numbers count the
  lines that are shown, and the first line says so.
- Of an output of more than 50 lines, the first 30 and the last 10 are shown, with
  the command for the rest. A progress bar is shown as it ended.
- `--raw` shows the JSON as it is in the file. `--col` always reads that.

Of a PDF, the text is shown page by page. Pages take the place of lines, so
`ard read a.pdf:3-5` reads pages 3 to 5:

```console
$ ard read multicolumn.pdf --max-chars 200
multicolumn.pdf:1 of 3 pages | text of a PDF | truncated
-- page 1
Two-Column Document with Lorem Ipsum
Your Name

January 3, 2024

Abstract
This is a sample document with two columns filled
with Lorem Ipsum text.
... [truncated 3335 chars]
next: ard read multicolumn.pdf -s 1 --col 148 --max-chars 200
after that: ard read multicolumn.pdf -s 2 --max-chars 200
```

- Columns are read one after the other, and tables row by row, with two spaces
  between the cells. This is judged by position and can be wrong, above all for
  tables with several lines in a cell, formulas and vertical text.
- Pages without text, such as those of a scan, are named with the reason. There is
  no text recognition for images.
- Characters whose meaning the PDF does not say are shown as U+FFFD and counted in
  the first line.
- A file that needs a password is refused. So is one that would take more than 10
  seconds, 1 GB of memory, or has more than 256 MB.
- In JSON, `format` is `notebook` or `pdf`. Lines with `"heading": true` say something
  about the ones after them. Each page of a PDF is one line, whose text has line breaks.

`ard search` looks at a notebook as JSON, and leaves PDF files out. The shims for
`cat` and the others show the JSON of a notebook, too.

## Output of commands and logs

Tests and builds can print far more than an agent should read, and `| tail` or
`| grep error` lose the error or what belongs to it. Run them with
[`ash`](https://github.com/aglet-dev/ash) if you have it, which also keeps the exit code
and the whole log. Without it, pipe the output to `ard` instead:

```console
$ make -k 2>&1 | ard
stdin: 84 of 911 lines | 2 error lines recognised, all shown | exit code is ard's, not the command's, unless pipefail is set
gcc -Wall -Wextra -c f0.c -o f0.o
...
[ard: lines 22-240 left out]
f20.c: In function 'g':
f20.c:4:21: error: 'undeclared_thing' undeclared (first use in this function)
    4 | int g(void){ return undeclared_thing; }
      |                     ^~~~~~~~~~~~~~~~
...
make: Target 'all' not remade because of errors.
to read the rest: COMMAND > FILE 2>&1; echo "exit code $?"; ard read FILE --log
```

Output that fits the budget is printed whole, below one line that says so. Of
longer output, `ard` shows the start, the end and the lines that look like errors,
with the lines that belong to them. That takes about half of the budget, or more if
there are many errors. `ard read FILE --log` does the same for a saved log. There,
lines have numbers, `:` marks the errors, and `next:` reads what was left out.

**The exit code.** The shell reports that of the last command of a pipe, which is
`ard`, so a failed test run looks like a success. The first line reminds of that.
Either let the shell pass the code on, in bash and zsh:

```sh
set -o pipefail
cargo test 2>&1 | ard
```

or save the output, which works in every shell and keeps what `ard` leaves out:

```sh
cargo test > out.log 2>&1; echo "exit code $?"; ard read out.log --log
```

**What is left out.** `ard` keeps no copy, so the rest of a pipe is gone. A line such
as `[ard: lines 19-400 left out: 2 errors, 5 possible]` stands wherever something is
missing. `errors` have a form that compilers, test runners, package managers, loggers
or CI services use for errors. `possible` ones only hold a word such as `failed`.

- **An error can be missed**, since there is no common form for them. That none was
  recognised never proves success, and the first line says so. A line can also be
  taken for an error without being one.
- If there are more errors than fit, those that say something new come first, taken
  from the start and the end of the log in turn. The count includes all of them.
- Warnings are not looked for.
- Colours and other escape sequences are removed. Of text that a carriage return
  overwrites, such as a progress bar, the last state is shown, and an error in any
  state. Equal lines in a row are shown once, with their number.
- The times that GitHub Actions puts before every line are left out.
- Of a line over 64 KB, only this much is searched for errors.
- Input is read to its end, so the command is never stopped by `ard`. For one that
  does not end, use `timeout 60 COMMAND 2>&1 | ard`. On Linux and macOS, `ard` still
  prints what it has read if it is told to stop itself, though not if it is killed.
- `ard` alone prints its help unless a pipe or a file is its standard input. `ard -`
  always reads standard input. If a program leaves a pipe open there and writes
  nothing, `ard` waits for it.
- With `--json`, `path` is `null` for a pipe, and `left_out` lists the missing lines.

## Outlines and symbols

`ard outline` lists what a source file defines, with first and last line:

```console
$ ard outline src/budget.rs --max-chars 400
src/budget.rs | 323 lines | symbols 1-5 of 30 | truncated
10-15	struct ClippedLine | pub struct ClippedLine<'a>
17-25	impl fmt::Display for ClippedLine | impl fmt::Display for ClippedLine<'_>
18-24	  method ClippedLine::fmt | fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
27-38	function clip_line | pub fn clip_line(line: &str, max_chars: usize) -> ClippedLine<'_>
40-41	const MARKER_ROOM | const MARKER_ROOM: usize = 64;
next: ard outline src/budget.rs --skip 5 --max-chars 400
```

### Directories

`ard outline` with a directory, or without a path, shows which files there are and
what each of them defines. It takes the place of `ls`, `find` and `wc -l` when an
agent does not know where to look:

```console
$ ard outline
. | 1204 files
others: Cargo.toml 119, README.md 100, logo.png
docs/ 310 files (280 md, 20 png)
src/:
main.rs 496 | run, search, files, special, print_stats, +3
reader.rs 160 | Reader{open, close}, parse
src/net/ 85 files (80 rs)
one directory: ard outline src/net
```

- A line holds the name of a file, how many lines it has, and what it defines, with
  the members of a type in braces. `+3` counts names that are left out: tests and
  the shorter functions first. Constants are only named in a file that has nothing
  else.
- The files follow a line with the path of their directory. Those that `ard` cannot
  parse share the line `others:`. Of more than six with the same extension, it gives
  only the number. A binary file has no number of lines.
- The overview always fits the budget. In a large tree, some directories only get
  a line that says how much is in them, and names are shortened to a few. Outline
  such a directory to look into it, or raise `--max-chars`. With a small one, such as
  `--max-chars 2000`, there are fewer names or none, which is enough to see the files.
- Files that `.gitignore` or `.ignore` exclude and hidden files are left out unless
  `--no-ignore` and `--hidden` ask for them. Symbolic links are listed with where they
  lead, but not followed.
- Only the files that are listed are read, so it takes about as long as a search,
  also for tens of thousands of files.

`ard outline a.rs b.rs src/net` outlines several files and directories within one
budget. `next:` then lists what is left.

### One symbol

`ard symbol` prints a function or type, whole, by its name:

```console
$ ard symbol src/budget.rs ClippedLine::fmt
src/budget.rs:18-24 | method ClippedLine::fmt
18	    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
19	        f.write_str(self.text)?;
20	        if self.truncated_chars > 0 {
21	            write!(f, "... [truncated {} chars]", self.truncated_chars)?;
22	        }
23	        Ok(())
24	    }
```

Without the file, it looks in all source files below the current directory, so there
is no need to search first. A directory can be given, too:

```console
$ ard symbol to_text
error: 'to_text' is the name of 13 symbols in '.'
src/diff/mod.rs:1193-1205	method Diff::to_text
src/diff/mod.rs:1219-1240	method NotFound::to_text
...
select one: ard symbol src/diff/mod.rs to_text --line 1193
$ ard symbol src Diff::to_text Overrides
```

- Several names print several symbols within one budget. `next:` then reads the lines
  that did not fit.
- The path can come first, or last as in grep: `ard symbol open src/net`. The first of
  several arguments is the path if there is a file or directory of that name, or else
  the last one. Put `.` before the names if it is a name all the same. A directory at
  the end that also is the name of a symbol, such as `net`, is taken for the name, and
  a note gives the command that looks in the directory.
- `see also:` below the code tells where other files declare the symbol or add to it,
  such as a header in C or an extension in Swift.
- Twenty symbols are listed at a time (`ARD_MAX_MATCHES`), and `next:` goes on.
- If a word is in the source files but is not the name of a symbol, the error says
  so and gives the search for it.
- In a directory, a part of a long function (see below) is not found by a method that
  is only called, as in `a.b()`, except in Kotlin, Swift, JavaScript, TypeScript, C#
  and Ruby.

Compilers and tests say where something went wrong by file and line. `ard symbol` takes
such places as they are, and prints the function or type around each:

```console
$ ard symbol src/budget.rs:21:13 src/lib.rs:3
src/budget.rs:18-24 | method ClippedLine::fmt
18	    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
...
src/lib.rs:3 | module blocks
3	pub mod blocks;
```

- What holds several of the lines is printed once. `src/a.rs:40,80` are two lines of one file.
- Of a function of 100 lines or more, it prints the part around the line that the outline
  marks `block` (see below), or else 20 lines on each side.
- With `--json`, more than one line gives a list, as more than one name does.

### Long functions

Under a function of 100 lines or more, the outline also lists its larger parts, so
that an agent can read the one it needs instead of all of it:

```console
$ ard outline NiaApp.kt
...
136-280	function NiaApp | internal fun NiaApp( appState: NiaAppState, ... )
163-279	  block | NiaNavigationSuiteScaffold
164-189	    block | navigationSuiteItems
192-278	    block | Scaffold
199-208	      block | snackbarHost
210-277	      block | Column
224-246	        block | if (appState.navigationState.isAtTopLevel)
248-273	        block | Box
```

- `block` marks what is not a symbol: a call, a closure, a condition or loop, a
  branch of one, or a JSX element. It is shown by the line it starts on. Read it
  with `ard read FILE -s 192 -e 278`, or with `ard symbol FILE Scaffold`, which
  looks for blocks if no symbol has the name.
- A part is listed from 10 lines on, or a fortieth of the function if that is
  more. It is taken apart itself from 50 lines on, or an eighth of the function. A
  constant or property of 100 lines is treated the same way if it has code in it.
- Blocks count as symbols in the first line and for `--skip`. In JSON their
  `kind` is `block`.

### Markdown

Of a Markdown file, the outline lists the headings, each with the first and last line
of its section, so that an agent can read one section of a long document:

```console
$ ard outline README.md
README.md | 528 lines | 13 sections
1-528	# ard
...
70-169	## Reading
111-127	### Without line numbers
129-169	### Several places at once
171-289	## Outlines and symbols
...
```

Read one with `ard read README.md:111-127`, or with
`ard symbol README.md 'Without line numbers'`.

### JSON, YAML and TOML

Of a file with data, the outline gives the keys, how many there are, and where:

```console
$ ard outline ci.yml
ci.yml | 21 lines | 8 parts
1-2	name, on
4-21	jobs | 2 keys
6-15	  build | 3 keys: runs-on, env, steps
10-15	    steps | 2 items
11	      [0] actions/checkout@v4 | 1 key: uses
12-15	      [1] Test all | 2 keys: name, run
17-21	  release | 2 keys: runs-on, steps
19-21	    steps | 1 item with name, run: Publish
```

`ard symbol` reads one part by its path or the end of it, so nobody has to count
lines or brackets:

```console
$ ard symbol ci.yml build.steps[1].run
ci.yml:13-15 | key jobs::build::steps[1]::run
13	        run: |
14	          cargo test
15	          cargo clippy
```

- Values are not shown in an outline, as they can be secrets. The exception is what
  an item of a list is called by: its `name`, `title`, `id`, `uses` or `kind`.
- An outline is much shorter than the file. In a large one, small parts are only named
  by what is around them, and a long list is one line: `package | 112 items with name,
  version, source, checksum, dependencies: adler2, aho-corasick, …`. `ard symbol` finds
  every key, listed or not.
- An item goes by its number from 0 or by what it is called: `package[3]`,
  `ard symbol Cargo.lock serde.version`, `ard symbol ci.yml 'Test all'`. A key with
  slashes goes by its end as well: `ard symbol package-lock.json lodash`.
- Paths can be written as in `jq` and JSONPath, too: `.jobs.build`, `$.jobs.build`,
  `.scripts["build:prod"]`. A whole path wins over the end of a longer one.
- If a line is longer than the line limit, as in minified JSON, only the part itself is
  printed, and the first line gives its columns.
- YAML files with several documents and JSON Lines are lists: `[1]::spec`.
- Comments in JSON, templates such as those of Helm in YAML, and files with errors are
  read as far as they can be.
- Keys are only looked for in a file that is named. In directories, `ard symbol` and
  `ard outline` leave them out, and `ard diff` treats these files as text.

### Details

- Languages: Rust, Python, TypeScript, TSX, JavaScript, JSX, Go, C, C++, Java, C#,
  Ruby, Kotlin, Swift and Shell (`.sh`, `.bash`, `.zsh`, `.ksh`), Markdown (`.md`,
  `.mdx` and `.mdc`, among others), JSON (also `.jsonc`, `.json5` and `.jsonl`), YAML
  and TOML, recognized by the file extension, and lock files such as `Cargo.lock` by
  their names. A script without an extension goes by its first line, `#!/bin/bash`, if
  it is given as a file. Any other file is an
  `unsupported_language` error, and can be read with `ard read`.
- A symbol starts with the decorators, attributes and doc comments directly
  above it. In Go, C, C++, Python, Ruby and Shell, that is any comment directly above.
- Fields, enum members, imports and local variables are not listed.
- In Shell, variables that are set outside of functions are listed by name only, and
  once. The grammar is that of Bash, so in Zsh scripts more lines can be reported as
  not parsed; functions are still found.
- In Kotlin and Swift, a property counts as a field if it only stores a value that
  fits on one line. Listed are those with a getter, a computed value or observers,
  with a closure or several lines as their value, and those that a protocol, an
  interface or an abstract class asks for. SwiftUI's `body` is listed, and
  `@State private var count = 0` is not.
- A Kotlin extension is qualified by the type it extends: `fun Hike.toEntity()` is
  `Hike::toEntity`. Members of an unnamed companion object are in `Companion`.
- Names are qualified with `::` in every language. `symbol` takes any end of a
  qualified name, with `::` or `.`: `fmt`, `ClippedLine::fmt` or
  `ClippedLine.fmt`. `::fmt` is only the outermost one.
- If several symbols have the name, they are listed and the exit code is 3.
  `--line N` picks the innermost one that holds line N. If none has it, the exit
  code is 1, and up to five similar names are given.
- A type wins over its constructors, `impl` blocks and Swift extensions, and a
  definition over its declarations, whose lines are given below it.
- A signature over the line limit is cut. That leaves the outline complete, so there
  is no `next:`. `full signature:` is the command that reads the lines of the first
  one, without the function, and the lines of others are given below it. In JSON,
  such a symbol has `signature_lines`.
- `partial: could not parse lines 28, 40-42` in the first line means that these lines
  were not understood, and symbols can be missing or incomplete around them. The cause
  is an error in the file or syntax that the grammar does not know, such as C hidden in
  macros.
  In JSON these are `partial`, `unparsed` and `more_unparsed`.
- In Markdown, a section lasts until the next heading of the same or a higher level, so
  it includes the sections below it. `text before them: 1-6` in the first line are
  lines above the first heading. Headings in lists and quotations and those written in
  HTML, as in `<h1>`, are not listed.
- A section is named by its heading without markup such as backticks and link targets.
  `ard symbol` also takes it with markup, in any case, or only its start: `2.3` for
  `2.3 Names`. `Setup::Linux` is the one below `Setup`. The title of the document, if
  there is one heading above all others, is left out of the names. With several
  sections of one name, take the lines from the outline, or `--line`.
- Files over 10 MB are refused.

Each language is a Cargo feature, all on by default: `cargo build
--no-default-features --features rust,python` makes a much smaller program.

## Searching

```console
$ ard search 'fn admit' src -C 1 -m 2
matches 1-2 of 4 in 1 of 2 files | truncated
src/budget.rs
109	    /// truncated.
110:	    pub fn admit<'a>(&mut self, prefix_chars: usize, line: &'a str) -> Option<ClippedLine<'a>> {
111	        self.admit_head(prefix_chars, line, 0)
--
115	    /// characters were kept and `dropped_chars` more were counted.
116:	    pub fn admit_head<'a>(
117	        &mut self,
next: ard search 'fn admit' src -C 1 -m 2 --skip 2
```

`:` follows the number of a matching line, and nothing that of a line of context.
`-W` brings the code along: the whole function or type that each match is in.

```console
$ ard search 'fn is_exhausted' src -W
1 match in 1 file
src/budget.rs
172	    /// Whether the budget is spent, so that no further line is admitted.
173:	    pub fn is_exhausted(&self) -> bool {
174	        self.exhausted
175	    }
```

Where a name is common, look at the files first. `-c` counts the matching lines of
each file, `-l` prints names only, and `-g` limits the search to some files:

```console
$ ard search elide_middle src -c
24 matches in 8 files
src/budget.rs:6
src/diff/lines.rs:2
src/diff/mod.rs:6
src/outline.rs:2
src/reader.rs:2
src/search/page.rs:2
src/search/tally.rs:2
src/symbol.rs:2
$ ard search elide_middle -l -g 'src/*.rs' -g '!budget.rs'
6 matches in 3 files
src/outline.rs
src/reader.rs
src/symbol.rs
```

| Option | Meaning |
| :-- | :-- |
| `-l` | Only the names of the files with a match |
| `-c` | Only these names, each with its number of matching lines |
| `-g GLOB` | Search only files that `GLOB` matches, or with `'!GLOB'` only the others |
| `-L` | Only the names of the files without a match |
| `-t TYPE`, `-T TYPE` | Search only files of this type, or none of it; types have the names that ripgrep uses, such as `rust`, `py` or `ts` |
| `-W` | The whole function or type around each match, as in `git grep -W` |
| `-C N`, `-A N`, `-B N` | Lines of context on each side of a match, after it, or before it |
| `-o` | Only what matches, each match on a line of its own |
| `-N` | No line numbers |
| `-v` | The lines that do not match |
| `-e PATTERN` | Another pattern to look for; then all other arguments are paths |
| `-i`, `-S` | Ignore case; with `-S`, only if the pattern has no uppercase letter |
| `-F` | The pattern is plain text |
| `-w`, `-x` | Match only whole words, or whole lines |
| `-q` | Print nothing; the exit code tells whether there is a match |
| `-m MAX` | Matching lines to print, over all files, 20 by default; with `-l` and `-c`, files to list |
| `--skip N` | Pass over the first `N` matching lines, or files with `-l` and `-c`, as `next:` does |
| `--no-ignore` | Search files that `.gitignore` and `.ignore` exclude, too |
| `--hidden` | Search hidden files, too; `.git` only together with `--no-ignore` |
| `--follow` | Follow symbolic links in directories |
| `--max-depth N` | Go down at most `N` levels of directories |

### Output of a command

`COMMAND | ard search PATTERN` searches what the command prints:

```console
$ make -k 2>&1 | ard search 'error:' -A 1
2 matches in stdin
13:	f10.c:4:21: error: 'undeclared_thing' undeclared (first use in this function)
14	    4 | int g(void){ return undeclared_thing; }
--
32:	f20.c:4:21: error: 'undeclared_thing' undeclared (first use in this function)
33	    4 | int g(void){ return undeclared_thing; }
```

The first line always tells what was searched: `in stdin`, or `in 2 files`. A pipe alone
does not say that someone meant it. Programs that run commands, agents among them, often
leave one open that nobody writes to, and in a `while read` loop it holds the rest of the
list. So without a `PATH`, `ard` looks at who made the pipe, and does not guess where both
could be meant:

| Standard input | Searched |
| :-- | :-- |
| A terminal, `/dev/null`, or none | The current directory |
| A pipe or file that a shell connected to `ard`, as in `make \| ard search x` | Standard input, to its end, however long the command takes |
| A pipe or socket that another program connected to `ard` | Standard input if something comes within a quarter of a second, or else the current directory |
| One that leads into a loop, a function, an `if`, `{ …; }` or a script around `ard` | Neither: that is an error with exit code 2, which gives the command for each |
| One that a program gave to the shell around `ard` | The current directory if the pipe is empty, or else an error as above |
| The script that a shell reads, as in `curl … \| bash`, or the input of another program that calls `ard` | The current directory; nothing is taken from it |

- `make | { ard search x; }` wants the output. A search in `ls | while read dir; do …; done`
  most likely wants a directory. Write `ard search x -` for the first and `ard search x .` for
  the second. `-` takes all that is left, so a loop ends after it. Some shells, such as dash, give
  the pipe to the last command of a group alone, which is then searched as in a plain pipe.
- If the current directory was searched although there was a pipe, the first line ends with
  `| stdin not read` or `| stdin was empty`. If something is waiting in the pipe, the last line
  gives the command that searches it. In JSON, this is `stdin` in `data`.
- `-` as `PATH` is always standard input, also together with other paths, and `.` is always
  the directory. A `PATH` wins over a pipe, as in grep.
- So do options that only make sense for directories: `-r` and `-R` as in grep, `-g`, `-t`,
  `-T`, `--include`, `--hidden`, `--no-ignore`, `--follow` and `--max-depth`.
- A pipe can be read only once, so there is no `next:`. If something was left out, the last line
  tells how to save the output and go on from there. In JSON, `next` is `null`.
- Input is read to its end, also after `-m` matches, for the total. Only `-q` stops at the
  first match, so that `tail -f app.log | ard search -q ready` ends. When `ard` is told to stop on
  Linux and macOS, it prints what it has found so far.
- The other options work as for a file. `-W` shows 3 lines on each side.
- Windows does not tell who else has a pipe. There, a pipe made by `cmd`, PowerShell or Git Bash is
  always searched, also inside of a loop.

### Options and details

- **Commands written for grep and ripgrep mostly work as they are**, such as
  `ard search -rnE 'foo|bar' src --include='*.py' --exclude-dir=node_modules -A3`.
  Options can be joined, as in `-rnA3`, and have their long names, too.
  - What is the case anyway changes nothing: `-r`, `-n`, `-H`, `-h`, `-I`, `-s`, `-E`,
    `-P`, `--color`, `--heading`, `--sort path`, `-j` and the like. Only behind a pipe does
    `-r` mean something, see above.
  - Others are taken as what `ard` has for them, which `next:` then shows:
    `--include` and `--exclude` as `-g`, `-u` as `--no-ignore`, `-R` as `--follow`, `-3`
    as `-C 3`, `-G` by translating the pattern, `--max-columns` as `--max-line-len`.
  - What `ard` does not have is refused with a reason and the command without it, such
    as `--column`, `-U`, `-a`, `-z`, `--replace`, `--count-matches` or `--files`. An
    option is never ignored if the output would mean something else.
  - Some differ. `-m` counts over all files, not in each. `-L` is that of grep; what it
    is in ripgrep is `--follow`. `-c` counts lines, also with `-o`. A file has to pass
    both `-g` and `-t`, where in ripgrep `-g` alone can let it in. `--include` and
    `--exclude` hold together, whichever comes first.
- `-o` leaves out matches of no length, and shows no context. `-A` and `-B` win over
  `-C`, in any order, as in grep.
- With `-v`, `-L` and `-q`, a pattern for grep such as `foo\|bar` that matches nothing
  here would go unnoticed. If it is found when read as grep does, that is an error with
  the translated command.
- The pattern has the [syntax of the Rust regex
  crate](https://docs.rs/regex/latest/regex/#syntax) and is matched against one
  line at a time. **It differs from that of grep:** `foo|bar` finds either word,
  and `foo\|bar` the text `foo|bar`. A pattern written for grep that finds nothing
  or is not valid gets the translated command as a hint, also if it mixes both, as
  `foo \{\|bar \{` does. If the pattern found nothing, the translation is tried
  first, and the hint says how many lines it finds. There are no backreferences and
  no look-around.
- Results are in path order and the same on every run. The first line gives the
  total of matching lines and of files with a match, whether they are shown or not:
  `matches 1-20 of 137 in 5 of 23 files`. With `--json` these are
  `total_matches`, `total_files` and `remaining_matches`. Files that could not be
  read do not keep the others from being searched. The total is then `at least` that
  number, the first of them is named on standard error, and the exit code is 2, as in grep
  and ripgrep, also if there are matches. In JSON, `ok` is `false` beside the `data`. With
  `-q`, one match is enough for 0.
- `-l` and `-c` list files in path order up to the character budget; the limit of 20
  is for matching lines only. They leave out files without a match, which `-L` lists,
  count lines and not every match in a line, and name the file even if there is only
  one. `-c` wins over `-l`. With `--json`, both give the count of each file.
- `-g` takes globs as ripgrep does: `'*.{ts,tsx}'` on every level, `'src/**/*.rs'` by
  path, `'!tests'` to leave something out. It can be repeated, and the last glob that
  matches a file decides. Quote it, or the shell may expand it. In three ways it
  differs from ripgrep: it never brings back ignored or hidden files, a glob with a `/`
  holds from the `PATH` that is searched as well as from the current directory, and
  `src` or `src/` stands for all files in that directory. If nothing is found, a hint
  says how much there is without `-g`. Files given as `PATH` are searched regardless.
- A match and its context are shown together or not at all. Only the first match
  of an output gives up context if the budget is too small for it.
- `-W` prints a function once, with all of its matches marked. If it has more than
  100 lines, only its innermost shorter block is shown, or else 3 lines on each side
  of the match. `@@ function run, lines 40-310` above them names the function. In
  Markdown, it is always these 3 lines, with the name of the section. Outside
  of functions, and in files that `ard outline` does not support, it is these 3 lines,
  or as many as `-C` says. A function is not split between two outputs, so
  there can be more matches than `-m` allows. This is for names with few matches:
  the budget ends the output of a common one after some functions.
- Several files and directories can be given, as in `ard search foo a.rs src`. They
  are searched in this order.
- Where a match is far into a long line, the part around it is shown.
- Files that are binary, hidden or excluded by ignore rules are left out, and
  symbolic links are not followed without `--follow`. A file given as `PATH` is always
  searched. Ignore rules hold outside of Git repositories as well.
- In Git Bash on Windows, a pattern that starts with `/` is turned into a Windows
  path before `ard` sees it. Write `[/]api` for `/api`, and `-g ./src` for `-g /src`.

## Changes

`ard diff` shows what changed in a git or jj repository. A change that fits the
budget is printed whole. Of a larger one, each file gets one line first, with the
functions and types that changed in it:

```console
$ ard diff v0.2.0 v0.3.0
v0.2.0 to v0.3.0 | files 1-23 of 23, +2287 -262 | overview
...
      +49 -0 | queries/kotlin.scm | new
      +7 -15 | src/encoding.rs | decode, -decode_while
      +11 -1 | src/language.rs | Language, Language::ALL, Language::of, Language::name, Language::definition
       +4 -3 | src/symbol.rs | without_secondary
...
one file: ard diff v0.2.0 v0.3.0 src/encoding.rs
one symbol: ard diff v0.2.0 v0.3.0 src/encoding.rs decode
```

`+` marks a symbol that is new, `-` one that is gone. From there, ask for one file,
or for one function or type in it:

```console
$ ard diff v0.2.0 v0.3.0 src/symbol.rs without_secondary
src/symbol.rs | function without_secondary | +4 -3 | v0.2.0 to v0.3.0
@@
228-	/// Leaves out what only goes along with another match: the impl blocks and the
229-	/// constructors of a type, and declarations of something that is defined.
228+	/// Leaves out what only goes along with another match: the impl blocks, the
229+	/// extensions and the constructors of a type, and declarations of something that is defined.
230	fn without_secondary<'a>(matches: &[&'a Symbol]) -> Vec<&'a Symbol> {
231+	    let is_addition = |symbol: &Symbol| matches!(symbol.kind, Kind::Impl | Kind::Extension);
232	    let is_secondary = |symbol: &Symbol| {
233	        let owner = symbol.name.rsplit_once("::");
234	        matches.iter().any(|other| {
234-	            (symbol.kind == Kind::Impl && other.kind != Kind::Impl)
235+	            (is_addition(symbol) && !is_addition(other))
236	                || (symbol.is_declaration && !other.is_declaration && other.name == symbol.name)
237	                || owner.is_some_and(|(owner, name)| {
238	                    other.name == owner && owner.rsplit("::").next() == Some(name)
```

`+` follows the number of an added line, `-` that of a removed one. The latter is the
number in the old file, all others are those in the new one. `@@` starts a new place and names the function it is in.

| Command | Shows |
| :-- | :-- |
| `ard diff` | Every change since the last commit |
| `ard diff FILE` | One file, or what is below a directory |
| `ard diff FILE NAME` | One function or type, named as for `ard symbol` |
| `ard diff FILE --stat` | Every function and type that changed in the file |
| `ard diff --stat` | An overview, even if the whole change would fit |
| `ard diff A`, `A B`, `A..B`, `A...B` | In git: other revisions, as in `git diff` |
| `ard diff --staged` | In git: only what is staged |
| `ard diff -r REVSET`, `--from A --to B` | In jj: other revisions, as in `jj diff` |

- **The plain command shows all uncommitted changes**: staged, not staged, and files
  that are not tracked yet and not ignored. That is what `jj diff` does, and more
  than `git diff`, which leaves out staged changes and new files. An overview gives
  its sums without the untracked files, because it does not read all of them.
- **`ard diff --ignore-working-copy`** does what it does in `jj diff`: the files are not
  looked at, the working copy is taken as jj last recorded it, and nothing at all is
  written. In a repository of both, it asks jj. It is an error in one of git alone, and with a
  single revision of git, which is compared with the files.
- **In a repository of both git and jj**, revisions of either can be given: `-r`,
  `--from` and `--to` go to jj, anything else to git. The plain command asks git, as
  both see the same change. It asks jj if the working copy is a merge or its parent
  has a conflict, which git cannot represent.
- **Nothing in the repository changes that you can see.** jj normally records the
  working copy in its operation log whenever it runs. `ard` tells it not to, which
  takes jj 0.41 or newer. jj still stores the snapshot itself as unused objects, until
  `jj util gc` removes them. After a commit made with git, jj wants to take that in
  first: `ard diff -r` then asks you to run `jj status` once, or to add
  `--ignore-working-copy`.
- A name that is both a revision and a file is not guessed: put `--` before the file,
  as in `ard diff -- docs`.
- Files come from git or jj, with their rules for renames, line endings, filters and
  binary files. Settings such as `diff.external` or `diff.noprefix` have no effect.
- A renamed file is found by either name. A new permission, a symbolic link, a
  submodule, a conflict and changed line breaks are named after the counts. A `␍`
  marks a carriage return where only some of the changed lines have one.
- Text that is not UTF-8 is decoded as `ard read` does.
- A changed line over the line limit is shown from shortly before the first
  difference. `--skip N --col N` reads it on.
- Symbols come from both versions of the file, so a deleted function is found, too.
  The parts of a long function are not listed, but found by name, as in `ard symbol`.
  Of Markdown files, the sections are named.
  `partial` means that a version has syntax errors, and that symbols may be missing.
- The output is no patch. To save or apply a change, use `git diff` itself. That is
  also why there is no shim for `git`.

## History

A file as it was in a commit is written as in git, `REVISION:FILE`. `read`, `outline`,
`symbol` and `blame` take it wherever they take a file, and print it the same way:

```console
$ ard symbol v0.2.0:src/budget.rs head_chars
v0.2.0:src/budget.rs:93-98 | method Budget::head_chars
93	    /// How much of a line `admit_head` needs to see. A reader keeps this many
94	    /// characters and only counts the others, so a huge line takes no memory.
95	    pub fn head_chars(&self) -> usize {
96	        self.max_line_len
97	            .min(self.max_chars.saturating_add(MARKER_ROOM))
98	    }
```

`ard log` lists the commits of a repository, of a file or directory, or of one function
or type:

```console
$ ard log v0.5.0 src/symbol.rs without_secondary
src/symbol.rs | in v0.5.0 | function without_secondary | 2 commits
e068a77 2026-12-22 Support Kotlin and Swift in outline and symbol
b9290f1 2026-12-22 Add the outline and symbol commands | added
```

`ard blame` tells which commit last changed each line. Lines in a row from the same
commit take one line, and a commit is told only once:

```console
$ ard blame v0.5.0:src/budget.rs admit
v0.5.0:src/budget.rs:100-112 of 323 | method Budget::admit
100-103	e45b808 2026-12-22 Add budget, config, JSON envelope and exit codes
104-109	f1bcc8f 2026-12-22 Keep a long first line within the budget
110	e45b808
111-112	e9f5b94 2026-12-22 Add the read command
```

| Command | Shows |
| :-- | :-- |
| `ard read HEAD~3:src/a.rs:10-40` | Lines of a file as it was three commits ago |
| `ard outline v1.0:src/a.rs` | What a file defined in a release |
| `ard read :src/a.rs` | What is staged |
| `ard log` | The last 20 commits; `-n 50` and `--skip 20` for others |
| `ard log A..B FILE` | Of a range, those that changed a file, or something in a directory |
| `ard log FILE NAME` | Those that changed the lines of a function or type |
| `ard log --full -n 1 A` | Author and whole message of one commit |
| `ard blame FILE:10-40`, `FILE NAME` | The commits of some lines, or of a function or type |

- **In jj, use `-r`**: `ard read -r @- FILE` and `ard log -r 'main..@'`. In a repository
  of both, `-r` asks jj and everything else asks git, as for `ard diff`. `log` tells
  the change and the commit. With `-r`, `@` stands for the change of the working copy:

  ```console
  $ ard log -r ::@
  ::@ | 3 commits
  @ 2026-12-26 (no description) | not recorded yet
  rstsksrn f0c52696ceca 2026-12-26 Open the file twice
  vxxtxlnm 9025e8c8057b 2026-12-26 Add the reader
  ```

  `not recorded yet` means that files have changed since jj last looked, so there is no
  commit yet that jj will know later. A change that stands for several commits is left
  out, and each line has only its commit.
- **In a repository of both, git names the commit and jj adds its change**, in `ard log`
  without `-r` and in `ard blame`:

  ```console
  $ ard log
  HEAD | 2 commits
  rstsksrn f0c5269 2026-12-26 Open the file twice
  vxxtxlnm 9025e8c 2026-12-26 Add the reader
  ```

  A commit that jj has not seen yet, such as one just made with git, has only its own name,
  as do all commits where jj is not installed. In JSON, this is `change`, and `name` is still
  the commit.
- **`ard log --ignore-working-copy`** does what it does in `jj log`: the files are not
  looked at, and the working copy is taken as jj last recorded it. Nothing at all is
  written then, not even an unused object. It also works after a commit made with git,
  where `ard log -r` otherwise asks you to run `jj status` first.
- **A file is followed through renames.** `renamed from` marks where its name changed:
  use the new name for that commit and those above it, and the old one below.
- In `REVISION:FILE`, the file can be given from the current directory or, as in git,
  from the root. If both exist, `ard` asks for `HEAD:./a.rs` or `HEAD:../a.rs`. A file
  on disk that has such a name itself wins. On Windows, a single letter before the
  colon is a drive.
- A file that did not exist is an error. `ard log FILE` also works for a deleted file,
  and shows in which commit it went.
- `added`, `deleted` and `renamed from` are about the file, also in the log of a
  function. Its lines are followed as `git log -L` does it, from where the function is
  in the last commit looked at. So changes that are not committed do not matter there,
  and `ard blame` marks them with `not committed yet`.
- Names of authors are only in `--full` and JSON. Their addresses are left out
  everywhere, also at the end of lines such as `Signed-off-by:`.
- In a shallow clone, the last commit that it has seems to have added everything. The
  output says so.
- **Nothing in the repository is changed**, and settings such as `blame.ignoreRevsFile`,
  `diff.external` or `log.showSignature` have no effect. What `ard diff` says about jj
  holds here as well.
- Files with a conflict that jj has recorded are printed with its markers, and cannot
  be blamed. In a partial clone, git fetches what is missing.

## Other repositories

An agent that works in one repository often has to read another one, or another
worktree. Three ways lead there, and none changes the directory for the next command:

```console
$ ard log ../web/src/a.rs                  # by a path
$ ard -C ../web diff                       # in another directory, as in git
$ ard bind web ../web                      # by a name
bound @web /home/me/code/web
$ ard @web diff                            # the same as with -C
$ ard read @web/src/a.rs:10-40 src/a.rs    # as part of a path
$ ard read HEAD~1:@web/src/a.rs
```

- **A path is enough.** `diff`, `log`, `blame` and `REVISION:FILE` ask the repository that
  holds the file or directory, whether the path is whole or relative, and whether the file
  still exists. Revisions are those of that repository. Several files of one command can be
  from several repositories.
- **`-C DIR` comes before the command.** All paths then start in DIR, those that are printed,
  too. The commands behind `next:` have the option as well, so they can be run as they stand.
  After `ard search`, `-C N` is still the number of lines around a match.
- **`ard bind NAME DIR`** gives a directory a name. `ard @NAME COMMAND` is short for
  `ard -C DIR COMMAND`, and `@NAME/src/a.rs` stands for the whole path, which is also what is
  printed. `ard bind` lists the names, and `ard unbind NAME` takes one away.
- **Names belong to a session**, so agents that work at the same time do not get in each
  other's way: `ASH_SESSION` if that is set, else the session of Claude Code, else the
  worktree in which `ard` is called, also with `-C`. In one session, a name that is taken is
  not given to another directory without `--force`. A session that was given to
  `ash --session` is not known to `ard`; use the variable for that.
- **[`ash`](https://github.com/aglet-dev/ash) has the same names.** If it is installed, it
  keeps them: what `ash bind` has bound works in `ard`, and the other way round. Without it,
  they are in a small file for each session, in the folder for temporary files, and are
  forgotten after 30 days without use.
- A name is only taken for one in the place of a path: `ard search @web` looks for that
  text. If there is a file called `@web`, too, `ard` asks for `./@web`.
- A worktree, a submodule or any other repository inside of this one is found by its files,
  too. Only the submodule itself, as in `ard log sub`, belongs to the outer repository, and
  so does a relative path in a revision, `HEAD:sub/a.rs`, as in git.
- In a hook, git sets variables such as `GIT_DIR`. They hold for the repository of the hook,
  and not for others that are named in one of these ways.

## Notes

An agent reads a function, understands it, and has to read it again after its context was
cut short, or another one does that takes over. `ard note` keeps the conclusion, and tells
later whether that code is still the same:

```console
$ ard note add src/a.rs open_file "retries only here, 3 times at most"
noted n1 | src/a.rs:3-10 function open_file
$ ard note add src/a.rs:40-80 "holds the lock all the way"
noted n2 | src/a.rs:40-80 lines in method Reader::close
$ ard note list
2 notes | 1 moved, 1 changed | session task-1 (env)
n2 src/a.rs:44-84 lines in method Reader::close | moved from 40-80 | holds the lock all the way
n1 src/a.rs:3-14 function open_file | changed, so outdated | retries only here, 3 times at most | ard note show n1
$ ard note add --replace n1 "5 times at most"
$ ard note rm n2
```

- **`same` and `moved` only say that this text has not changed**, not that the conclusion
  still holds: a function that the code calls may have changed.
- `changed` and `missing` make a note outdated. `ard note show n1` prints how the text
  differs from the one that the note was made about, also if neither was ever committed. Of
  a text of over 64 KB, only a fingerprint is kept, so that there is nothing to compare.
- **Nothing is guessed.** If the same text is in several places, and neither its function nor
  the rest of the file tells which one it was, the note counts as changed.
- A note is about a symbol, a section, a part of a data file, or lines, for which the symbol
  around them is given as well. It takes up to 300 characters; a longer one is an error.
- A second note about the same place is added to the first one. Only `--replace ID` puts one
  in the place of another, which keeps its number.
- `ard note add -` takes several from standard input, a JSON object in each line, as in
  `{"path": "src/a.rs", "symbol": "open_file", "text": "..."}`. Instead of `symbol`, there can
  be `start` and `end`. If one of them is wrong, none is written.
- **Notes belong to a session**, the same as in `ash`: `--session`, else `ASH_SESSION`, else
  the session of Claude Code, else the repository, else the current directory. `list` says
  which of these it was, in JSON as `session_source`: `option`, `env`, `claude`, `repo` or
  `cwd`. Several `--session` list the notes of several, and `show` takes any number.
- `ard note list --root DIR` checks the notes in another worktree of the repository, also if
  the one that they are from is gone.
- **They are files of yours alone** in `~/.local/state/ard/notes`, or below `XDG_STATE_HOME`
  or `ARD_STATE_DIR` if one is set, for 30 days after they were last written. Nothing goes to
  the repository or to the network. `list` and `show` change nothing, and run neither git nor
  jj. Files for secrets, such as `.env` or `id_rsa`, are refused, as a note keeps a copy of
  the text.

## Shims

Agents reach for `cat`, `sed`, `head`, `tail` and `grep` by habit. The shims
answer these commands like `ard read` when the output goes straight to the
agent, and run the system command in every other case: in a pipeline, a
redirection, `$(...)`, or a program that captures output.

```console
$ ard shims ~/.ard/shims
$ ard exec -- bash -c 'cat bundle.min.js; cat bundle.min.js | wc -c'
bundle.min.js:1 of 1 | truncated
1	!function(e,t){... [truncated 99700 chars]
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
| `-m` of `ard search` | `ARD_MAX_MATCHES` | 20 |

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo test --release --locked --test performance -- --ignored --nocapture --test-threads=1
```

Tests with repositories of jj need jj, and are left out with a message where it is
missing. The shims are also tested in zsh if it is there. CI has both on every system.
