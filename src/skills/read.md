---
name: ard-read
description: Prints lines of text files, pages of PDF files, cells of Jupyter notebooks and the errors in logs with ard read, within a character budget. Use it instead of cat, sed -n, head or tail to read one or several places in files, a file as it was in a commit, or long output of a build or test run.
---

# ard read

```sh
ard read src/a.rs                       # a whole file, up to the budget
ard read src/a.rs -s 40 -e 80           # lines 40 to 80, both included
ard read src/a.rs:10-40,80-95           # two ranges of a file
ard read src/a.rs:10-40 src/b.rs src/c.rs:200-   # a range, a file, from line 200 on
ard read src/a.rs src/b.rs -n 30        # the first 30 lines of each
ard read src/a.rs --tail 20             # the last 20 lines
ard read src/a.rs:10-40 -N              # only the code, without line numbers
ard read HEAD~3:src/a.rs:10-40          # as it was three commits ago
ard read manual.pdf:3-5                 # pages 3 to 5
ard read out.log --log                  # start, end and errors of a log
cargo test 2>&1 | ard                   # the same for output that is piped in
```

`ard FILE` is short for `ard read FILE`. As in head and
tail, `ard read FILE -20` prints 20 lines, and `ard read FILE -n +20` starts at line 20.

## Output

The first line tells where the lines are and how many the file has. Then each line of code
follows its number and a tab. `--` stands between ranges.

- All places share one budget. Output that does not fit ends with `next:`, the command for
  everything that was not reached. Run it as it stands.
- A line over the line limit is cut and marked in place. `rest of line N:` is the command
  for the first such line if `next:` is not.
- With `-N`, the code is printed as it is in the file. The first line still tells where it
  starts and ends, and a line such as `-- lines 80-95` starts the next range.
- What cannot be read is reported on standard error, and the exit code is 2. The rest is
  printed all the same.
- Files that are not UTF-8, or UTF-16 with a byte order mark, are decoded with a guessed
  encoding, which the first line names. Invalid bytes in UTF-8 text are replaced by U+FFFD
  and counted in the first line. Binary files are refused.
- `src/a.rs:40:7`, as compilers print it, is line 40. For all of the function around it, use
  `ard symbol src/a.rs:40:7`.
- PowerShell splits arguments at commas, so `'a.rs:10-40,80-95'` needs quotes there.

## Notebooks and PDF files

A notebook is shown as its cells with their text output, without images. Its line numbers
are those of the file, where each line is a JSON string, unless the first line says
otherwise. To edit one by its number, look at it with `--raw` first, which shows the file
as it is.

Of a PDF, the text is shown page by page, without line numbers. Pages take the place of
lines. Pages that are only images, such as scans, have no text to show, which is said in
their place. The order of columns and tables is judged by position and can be wrong.

## Earlier versions

`HEAD~3:src/a.rs` is the file as it was in that commit, and `:src/a.rs` as it is staged. In
jj, use `-r`, which holds for all files that are given: `ard read -r @- src/a.rs`.

## Logs and output of commands

With `--log`, and for `COMMAND 2>&1 | ard` or `ard -`, a text that does not fit the budget
is shown by its start, its end and the lines that look like errors, with what belongs to
them. Lines such as `[ard: lines 19-400 left out: 2 errors]` stand for the rest.

- Errors are told by the forms that common tools use, so one can be missed: that none was
  recognised does not prove success. Warnings are not looked for.
- Colours, overwritten progress messages and repeated lines are left out.
- The exit code of a pipe is that of `ard`, not of COMMAND, unless bash or zsh ran
  `set -o pipefail` before. What was left out of a pipe is gone. This keeps both:
  `COMMAND > out.log 2>&1; echo "exit code $?"; ard read out.log --log`
- Input is read to its end. For a command that does not end, use
  `timeout 60 COMMAND 2>&1 | ard`.

## Arguments and options

{{options}}
