# knui

A desktop app for running coding agents beside live web pages. See [BRIEF.md](BRIEF.md).

```sh
. scripts/env.sh && scripts/gently.sh cargo test --release
```

## The code

- `crates/knui-terminal`: a terminal without a window: what programs write in, the cells of the screen out.
