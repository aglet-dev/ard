---
name: ard-outline
description: Lists the files of a directory with what each defines, the functions and types of a source file, the sections of a Markdown file, or the keys of a JSON, YAML or TOML file, each with its lines, using ard outline. Use it instead of ls, find, tree or wc in a repository that you do not know, and before you read a long file.
---

# ard outline

```sh
ard outline                         # the current directory
ard outline src/net                 # one directory
ard outline --max-chars 2000        # fewer names; enough to see which files there are
ard outline src/a.rs                # the symbols of a source file
ard outline README.md               # the sections of a document
ard outline src/a.rs src/net        # several at once, within one budget
ard outline v1.0:src/a.rs           # what a file defined in a release
```

Then read what you need by its lines, `ard read FILE -s START -e END`, or by its name,
`ard symbol FILE NAME`.

## Directories

One line per file: its name, how many lines it has, and what it defines, as in
`reader.rs 120 | Reader{open, close}, parse, +3`. Members of a type are in braces, and
`+3` means that there are 3 more names. Constants are only named if there is nothing else.
The files of a directory follow a line with its path; those that `ard` cannot parse share
the line `others:`.

A large directory is shortened to fit: `src/net/ 40 files (38 rs)` stands for a directory
that is not listed. Outline that one to look into it. With a larger `--max-chars` more is
listed. Files that `.gitignore` or `.ignore` exclude and hidden files are left out.

## Source files

One line per symbol: first and last line, kind, qualified name and signature. Fields,
imports and local variables are not listed. Languages: Rust, Python, TypeScript, TSX,
JavaScript, JSX, Go, C, C++, Java, C#, Ruby, Kotlin, Swift and Shell, told by the file
extension, or else by the `#!` in the first line.

- Under a function of 100 lines or more, lines marked `block` show its larger parts, such
  as calls with a closure, conditions and loops. Read just the one you need.
- `next:` lists the remaining symbols. If only a signature was cut, the outline is
  complete: `full signature:` is there in case you need the rest of it.
- `partial: could not parse line 7` means that this line was not understood, and symbols
  can be missing or incomplete around it.

## Documents and data

- Markdown: each line gives the first and last line of a section and its heading. A section
  includes those below it.
- JSON, YAML and TOML: each line gives a key and the names of those below it, as in
  `4-7 scripts | 2 keys: build, test`. Values are left out. The items of a list are
  numbered from 0 and shown with their name, title or id. Large files are summed up;
  `ard symbol FILE KEY` finds what is not listed as well.

Any other file is refused. Read it with `ard read`.

## Arguments and options

{{options}}
