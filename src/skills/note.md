---
name: ard-note
description: Remembers what you concluded from code with ard note, for a function, a section or some lines, and tells later whether that text has changed. Use it when you have understood something that would take a second read, and before you read code again after your context was cut short or when you take over from another session.
---

# ard note

```sh
ard note add src/a.rs open_file "retries only here, 3 times at most"
ard note add src/a.rs:40-80 "holds the lock all the way"
ard note add README.md Installing "needs no configuration"
ard note list                       # notes of this session, and whether they are outdated
ard note list src/a.rs              # only those about a file or a directory
ard note show n1                    # what has changed since then
ard note add --replace n1 "5 times at most"   # the same place, as it is now
ard note rm n2
```

Several at once, one JSON object in each line. If one is wrong, none is written:

```bash
ard note add - <<'NOTES'
{"path": "src/a.rs", "symbol": "open_file", "text": "returns an error if the file is missing"}
{"path": "src/a.rs", "start": 40, "end": 80, "text": "the only place that takes the lock"}
NOTES
```

## What the states mean

- `same`: the text is as it was, and at the same lines.
- `moved`: the text is as it was, at other lines, which are given.
- `changed`: the text is not as it was, so the note is outdated. This is also said if the
  same text is in several places and nothing tells which one was meant.
- `missing`: the file or the symbol is gone.

**`same` and `moved` only say that this text has not changed.** They do not say that the
conclusion still holds: a function that the code calls may have changed. If it depends on
more than the text, make a note about that place, too, or look again.

- Changes that were never committed count as well: notes compare the text itself.
- A note takes up to 300 characters. Write what is not plain from the code: limits, reasons,
  what must not be done.
- A second note about the same place is added to the first. Only `--replace` takes one away.
- `list` prints notes that still fit first, then the outdated ones, each with the command
  that shows the changes. `next:` prints more.
- Outdated: `show` it, then `add --replace` it with what is true now, or `rm` it.

## Sessions and worktrees

- Notes belong to your session, which is that of `ash`: `--session`, else the variable
  ASH_SESSION, else the session of Claude Code, else the repository, else the directory. The
  list says which it was: `(option)`, `(env)`, `(claude)`, `(repo)` or `(cwd)`.
- To take over from others: `ard note list --session A --session B`. `show` takes any number.
- `ard note list --root ../other` checks the notes in another worktree of the repository.
- Notes are kept on this machine for 30 days, where only you can read them, and `ash end`
  leaves them alone. Nothing is written to the repository or sent anywhere. Files for
  secrets, such as `.env`, are refused.

## Arguments and options

{{options}}
