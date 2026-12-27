---
name: ard-unbind
description: Takes the short name of a directory away that ard bind has given to it. Use it when a name such as @web is no longer needed.
---

# ard unbind

```sh
ard bind web ../web
ard unbind web                      # @web stands for nothing now
```

The directory itself stays as it is. If `ash` has the name, it is gone there, too. To give a
name to another directory, use `ard bind --force NAME DIR` instead.

## Arguments and options

{{options}}
