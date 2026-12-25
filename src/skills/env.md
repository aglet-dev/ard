---
name: ard-env
description: Prints the shell commands that make sed, cat, head, tail and grep answer like ard in every bash -c, with ard env. Use it when you start an agent that runs each of its commands with bash -c and does not let you choose another command line.
---

# ard env

Before you start the agent, in the same shell:

```sh
ard shims ~/.ard/shims              # once, and after an update
eval "$(ard env ~/.ard/shims)"
```

This sets `BASH_ENV`, so other shells than bash are not covered. No file is changed, and it
ends with the shell. If the agent also reads the output of its own `bash -c` calls, use
`ard exec` instead: the two cannot be told apart.

## Arguments and options

{{options}}
