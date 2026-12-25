---
name: ard-shims
description: Creates stand-ins for sed, cat, head, tail and grep with ard shims, which answer like ard where an agent would read their output. Use it when you set up how the commands of an agent are run, or after an update of ard.
---

# ard shims

```sh
ard shims ~/.ard/shims              # create them, or bring them up to date
ard shims --check ~/.ard/shims      # only check that they are complete and current
```

A stand-in prints like `ard read` where its output goes straight to the caller of
`ard exec`, and runs the system command everywhere else, such as in a pipe, a redirection
or `$(...)`. Nothing outside DIR is changed, and no file that `ard` did not create is
replaced. Run it again after an update.

The stand-ins do nothing until they are active: see `ard skills exec`, for programs that
let you choose how commands are run, and `ard skills env`, for agents that use `bash -c`.
`ARD_PASSTHROUGH=1` turns them off for one command.

## Arguments and options

{{options}}
