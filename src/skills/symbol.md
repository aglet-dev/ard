---
name: ard-symbol
description: Prints functions, types and other symbols whole by their name, sections of Markdown by their heading, parts of JSON, YAML or TOML files by their key, and the function around a line, using ard symbol. Use it when you know the name of something and want its definition, or when an error names a file and a line, instead of a search followed by reading the file.
---

# ard symbol

```sh
ard symbol open_file                # in all source files below this directory
ard symbol src/net connect listen   # in one directory, for two names
ard symbol connect src/net          # the path can also come last
ard symbol src/a.rs open_file       # in one file
ard symbol src/a.rs Reader::close   # a member of a type; Reader.close works, too
ard symbol src/a.rs open_file -N    # only the code, without line numbers
ard symbol README.md Installing     # a section of a document
ard symbol ci.yml 'jobs.test.steps[1]'   # a part of a file with data
ard symbol HEAD~3:src/a.rs open_file     # as it was three commits ago
ard symbol src/a.rs:41 src/b.rs:9:5      # the functions around these lines
```

The first of several arguments is the path if there is such a file or directory, or else
the last one, unless a symbol has that name. If the path is a name all the same, put `.`
before the names.

## Names

- In code, NAME is a name such as `open`, or any end of a qualified one such as
  `Reader::open`. `::open` is only the outermost one.
- If several symbols have the name, they are listed and the exit code is 3. Take a longer
  name from the list, or add `--line N` with a line inside the one you want.
- If none has it, the parts of long functions that `ard outline` marks `block` are
  searched, such as `LazyColumn`. If that finds nothing either, the exit code is 1, and
  similar names are given.
- In a Markdown file, NAME is a heading, or how it starts: `2.3` for `2.3 Names`.
  `Setup::Linux` is the one below `Setup`. In a directory, it has to be the whole heading,
  and symbols in code come first.
- In a JSON, YAML or TOML file, NAME is a key or a path such as `jobs.test.steps[2]`, or
  its end. An item also goes by its name, title or id, as in
  `ard symbol Cargo.lock serde.version`. Directories are not searched for keys.

## Lines

`src/a.rs:40` stands for the function or type that holds line 40, or the section in Markdown.
A column after it, as compilers and tests print it, makes no difference. Give all places of an
error message at once, also several of one file as `src/a.rs:40,80`: what holds more than one
of them is printed once.

- Of a function of 100 lines or more, only the `block` around the line is printed, or else
  20 lines on each side of it.
- A line outside of all functions and types is reported with the command that shows what is
  near it, and the exit code is 1.

## Output

Each line of code follows its number and a tab. Doc comments and attributes directly above
a symbol belong to it.

- `next:` is the command for the lines that did not fit. Run it as it stands.
- `see also:` tells which other files declare the symbol or add to it, such as a header in
  C or an extension in Swift.

## Arguments and options

{{options}}
