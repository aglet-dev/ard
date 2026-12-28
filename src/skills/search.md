---
name: ard-search
description: Finds the lines of files that match a regular expression with ard search, optionally with the whole function around each match, or only the names of the files. Also searches output that is piped in. Use it instead of grep, rg or git grep to look for a text, a name or its uses in a repository, with a total and a limited output however many matches there are.
---

# ard search

```sh
ard search 'open|close' src            # lines with either word, below src
ard search 'fn \w+\(' src/a.rs src/net # in a file and a directory
ard search open_file -W                # the function or type around each match, whole
ard search open_file -C 2              # two lines on each side; -A after, -B before
ard search open -c                     # how many matching lines each file has
ard search open -l -g '*.{rs,toml}' -g '!src/net'   # names of some files only
ard search -F 'close(' src             # plain text instead of a pattern
ard search -rnE 'open|close' src --include='*.rs' -A3   # as written for grep
cargo test 2>&1 | ard search FAILED    # lines that a command prints
```

Where a name may be common, look at the files first with `-c` or `-l`, then narrow the
search with a path, `-g` or a longer pattern. For the definition of something whose name
you know, use `ard symbol NAME` instead.

## Pattern

PATTERN has the syntax of the Rust regex crate and is matched against one line at a time.
It differs from that of grep:

- `foo|bar` finds foo or bar; in grep that is `foo\|bar`.
- `foo\(` finds `foo(`; in grep that is `foo(`.
- `\d`, `\w` and `\b` also work, for all of Unicode.
- `(?=x)` and `\1` do not: there is no look-around and there are no backreferences.

Use `-F` to search for plain text, and `--` before a pattern that starts with `-`. In Git
Bash on Windows, write `[/]api` for `/api`, as it turns a leading `/` into a Windows path.

## Options of grep and ripgrep

Commands written for them mostly work as they are. Options for what is the case anyway, as
in `grep -rnHhsEP --color`, change nothing. For what `ard` does not have, such as
`rg --column` or `rg -U`, there is an error with the command that works. Some differ:

- `-m` counts over all files, not in each. `-c` counts matching lines, also with `-o`.
- `-L` lists files without a match. To follow links, as `rg -L` does, use `--follow`;
  `grep -R` does the same here, and `grep -r` does not follow them.
- A file has to pass both `-t` and `-g`; neither holds for a file given as PATH.

## Output

The first line gives the total, as in `matches 1-20 of 137 in 5 of 23 files`: if far more
is left than you want to read, search for something narrower or in a subdirectory. Then the
lines follow the path of their file, each with its number and a tab. A `:` after the number
marks a match, where lines of context are shown, too. `-o` shows no context.

- Results are in path order and always the same. Output that does not fit the limits ends
  with `next:`, the command that continues it. Run it as it stands.
- Files that `.gitignore` or `.ignore` exclude, hidden files, binary files and symbolic
  links are left out. A file that is given as PATH is always searched.
- The exit code is 1 if nothing matches. It is 2 if a file or directory could not be read, also
  if there are matches in others: those are printed, and the error goes to standard error.

`-l` and `-c` print one file per line instead: `src/a.rs`, or `src/a.rs:12` for 12 matching
lines. Files without a match are left out. All others are listed, up to the character
budget; here, `-m` and `--skip` count files. `-L` wins over `-c`, and `-c` over `-l`.

## Output of a command

`COMMAND | ard search PATTERN` searches what COMMAND prints, and `-` as PATH does so in any
case. The first line tells what was searched: `3 matches in stdin`, or `in 2 files`.

- A PATH wins over a pipe. So do `ard search -r`, `-g`, `-t` and all options about directories:
  with them, the current directory is searched.
- In a loop, a function, an `if` or a script that a pipe leads into, add `-` to search the pipe
  or `.` for the current directory. Without either, that is an error, as both could be meant.
- `| stdin not read` in the first line means that the current directory was searched although
  there is a pipe. If you meant it, add `-`.
- What was not shown is gone. The last line then tells how to save the output and go on.
- The exit code is that of `ard`: 1 if nothing matches, whether COMMAND failed or not. For
  the errors in a long output, `COMMAND 2>&1 | ard` needs no pattern.

## Some files only

`-g` limits which files in a directory are searched. Quote it, and repeat it for several
globs; the last one that matches a file decides:

- `-g '*.{ts,tsx}'`: by name, on every level
- `-g 'src/**/*.rs'`: by path, from the current directory or from PATH
- `-g src -g '!src/gen'`: a directory, without a part of it

It only narrows: for ignored or hidden files, add `--no-ignore` or `--hidden`.

## Whole functions

`-W` shows the function or type around each match, each one once. Of one with more than 100
lines, it shows the innermost block that is shorter, or else 3 lines on each side of the
match, below a line such as `@@ function run, lines 40-310`. Outside of functions and in
other files, Markdown included, it shows these 3 lines as well.

## Arguments and options

{{options}}
