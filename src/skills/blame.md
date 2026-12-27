---
name: ard-blame
description: Tells which commit last changed each line of a file, some lines or one function, with ard blame, without repeating the code. Use it instead of git blame or jj file annotate to find the commit that explains a piece of code.
---

# ard blame

```sh
ard blame src/a.rs:10-40            # some lines of a file
ard blame src/a.rs open_file        # one function or type
ard blame HEAD~1:src/a.rs           # as of an earlier commit
```

Lines in a row that are from the same commit take one line, without the code. A commit is
told once, and only its name is repeated after that. Lines that are not committed yet are
marked as such. In jj, the change is told before the commit, and repeated. In a repository of
git and jj, the commit is repeated.

To look behind a commit such as 1a2b3c4, blame the file before it:
`ard blame 1a2b3c4^:src/a.rs`. For everything that happened to a function, use
`ard log FILE NAME`.

A file of another repository, given by its path or as `@NAME`, is looked up in that one.

## Arguments and options

{{options}}
