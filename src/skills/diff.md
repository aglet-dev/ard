---
name: ard-diff
description: Shows what changed in a git or jj repository with ard diff, whole if it is short and otherwise as a list of the changed functions and types, from which one can be picked. Use it instead of git status, git diff or jj diff to review uncommitted work, a commit, a branch or the changes inside one function.
---

# ard diff

```sh
ard diff                            # everything since the last commit
ard diff src/a.rs                   # one file; a directory works, too
ard diff src/a.rs open_file         # inside one function or type
ard diff src/a.rs --stat            # every function that changed in the file
ard diff --staged                   # only what is staged
ard diff HEAD~1 HEAD                # what the last commit changed
ard diff v1.0..v1.1 src             # between two releases, in a directory
```

Without revisions, that is every change since the last commit: staged, not staged, and new
files that are not tracked yet. A change that fits the budget is printed whole. Of a larger
one, each file gets one line with the functions and types that changed: `+` marks new ones,
`-` those that are gone. Then ask for one file, or one function or type in it.

## Revisions

- In git, they come first, as in `git diff`: `A`, `A B`, `A..B` or `A...B`. They can be
  kept apart from the file with `--`, as in `ard diff -- docs`.
- In jj, use `-r`, `--from` and `--to`, as in `jj diff`.
- In a repository of both, either form works.
- In jj, `--ignore-working-copy` does not look at the files and takes the working copy as jj last
  recorded it. It also works where jj asks for `jj status` first.
- They are those of the repository that holds the file or directory. `ard diff ../web` shows
  all changes in another one, and `@NAME` works, too. Only for a submodule itself, the outer
  one answers; `ard -C DIR diff` goes inside.

## Output

`+` and `-` follow the number of an added or removed line. Removed lines have their number
in the old file, all others in the new one. `@@` starts a new place and names the function
it is in.

Nothing is changed in the repository. The output is no patch: to apply or save a change,
use `git diff` itself.

## Arguments and options

{{options}}
