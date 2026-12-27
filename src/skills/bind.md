---
name: ard-bind
description: Gives a directory a short name with ard bind, such as @web, that works in every path and before every command of ard. Use it when you read code in more than one repository or worktree, instead of repeating long paths or changing the directory.
---

# ard bind

```sh
ard bind web ../web                 # @web stands for ../web from now on
ard bind                            # which names there are
ard @web diff                       # do something there; paths count from there
ard @web log src/a.rs
ard read @web/src/a.rs:10-40 src/a.rs   # files of several repositories at once
ard read HEAD~1:@web/src/a.rs       # as of a commit of that repository
ard search open_file @web src
```

- `ard @web COMMAND` prints paths from that directory, which is shorter, and the commands
  behind `next:` begin with `ard @web`, too. With `@web` in a path, whole paths are printed.
- A name takes lowercase letters, digits, `-` and `_`. Binding the same directory again is
  fine. A name that stands for another one is refused, as somebody may use it; take another
  name, or add `--force`.
- Names belong to your session, so other agents do not see them: that of Claude Code or of
  the variable ASH_SESSION, else to all calls from this worktree. Agents that share a session
  share the names. They are forgotten after 30 days without use.
- `ard` cannot tell which session was given to `ash --session`. Set ASH_SESSION instead.
- If `ash` is installed, the names are the same in both, whichever of them has bound one.
- `ard search @web` looks for that text. If there is a file called `@web`, write `./@web`.

Without a name, `ard -C ../web diff` goes to a directory for one command, and a whole path in
`diff`, `log`, `blame` or `HEAD:FILE` leads to the repository that holds the file.

## Arguments and options

{{options}}
