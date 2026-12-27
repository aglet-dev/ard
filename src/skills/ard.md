---
name: ard
description: Reads, searches and outlines code, documents, logs and git or jj history with the ard command, whose output always fits a character budget. Use it instead of cat, sed, head, tail, grep, find, ls, wc and git diff, log or blame when you explore a repository, look for a definition or a text, read a long file, PDF or notebook, check what changed, go to a place that an error names, or read a long log.
---

# ard

`ard skills COMMAND` prints everything about one command, such as `ard skills search`.
Do that before you use one for more than what stands here.

## Which command to use

```sh
ard outline                       # which files there are and what each defines
ard outline src/a.rs              # what a file of code, Markdown or data holds
ard symbol open_file              # functions or types whole, wherever they are
ard symbol src/a.rs:41:7 src/b.rs:9   # those around the places that an error names
ard search 'open|close' src       # where something is; this finds either word
ard search open_file -W           # the same with the functions around it, whole
ard search open -l -g '*.rs'      # only the files it is in; -c counts
ard search -rn open src -A 3      # options of grep and ripgrep work, too
ard read src/a.rs -s 40 -e 80     # lines, also of files that are not source code
ard read src/a.rs:10-40,80-95 src/b.rs src/c.rs:200-   # several places at once
ard read manual.pdf:3-5           # pages of a PDF; Jupyter notebooks work, too
ard diff                          # what changed in a git or jj repository
ard log src/a.rs open_file        # commits that changed a file or a function
ard blame src/a.rs:10-40          # which commit each line is from
ard read out.log --log            # start, end and errors of a log
```

`read`, `outline`, `symbol` and `blame` also take a file as it was in a commit, written as
in git: `ard read HEAD~3:src/a.rs`. `ard FILE` is short for `ard read FILE`; a command name
wins over a file of that name, which is read with `ard ./NAME`.

To read another repository or worktree, `bind` it to a name once: `ard bind web ../web`.
Then `ard @web diff` works there, and so does `ard read @web/src/a.rs`. `unbind` takes the
name away. Whole paths work everywhere, too.

`shims`, `exec` and `env` are for whoever starts an agent: they let `cat`, `sed`, `head`,
`tail` and `grep` answer like `ard`.

## How to work with it

- In a directory that you do not know, start with `ard outline` instead of ls or find.
- If you know a name, `ard symbol` finds its definition without a search.
- One command for several places is shorter than several.
- Use `-W` for a name with few matches. If there may be many, search first without it.
- In a long source file, take the outline first, then only the symbols you need. Functions
  of 100 lines or more are listed with their larger parts, marked `block`.

## Reading the output

- A line of code is its number, a tab and the code. A mark after the number tells a match
  (`:`), an added (`+`) or a removed line (`-`). `-N` leaves the numbers out of `read`,
  `symbol` and `search`.
- Output that was cut short ends with `next:` and the command that prints more. If you need
  more, run that command as it stands instead of raising the limits.

Exit codes: 0 success, even if cut short; 1 nothing found; 2 error; 3 several symbols have
the name: take a longer name from the list, or add `--line N`.

## With the other two, if they are installed

- Read code and history with `ard`, change files with `aed`, build and test with `ash run`.
- Call `ard` and `aed` directly, not through `ash run`, and do not pipe a build or test into `ard`: `ash` keeps the exit code and the whole log.
- After a change, test in the same call: `aed apply FILE <<'AED' && ash again`.

Without `ash`, `cargo test 2>&1 | ard` shows the start, the end and the errors. The rest is
gone, and so is the exit code, unless `set -o pipefail` is on. This keeps both:
`cargo test > out.log 2>&1; echo "exit code $?"; ard read out.log --log`

## Options of every command

{{options}}
