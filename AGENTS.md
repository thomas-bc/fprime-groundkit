# F Prime GroundKit: guide for AI agents

`fprime-gk` commands, monitors and tests F Prime flight software: one process that holds the link, stores every
record, and serves an HTTP/WebSocket API, a web page and the command-line tools. This file is a router; the
details are in the documents it links.

## Operating a GDS

[.agents/skills/fprime-groundkit/SKILL.md](.agents/skills/fprime-groundkit/SKILL.md) is the one text on using
`fprime-gk` from a terminal, Python or HTTP: starting and stopping, commands, events and channels with `--json`,
waiting for an outcome, what a run leaves on disk, common errors. Read it before operating a GDS. It is an
[Agent Skill](https://agentskills.io/specification) that the binary embeds and `fprime-gk skill` prints, for a
user who has the binary and not this repository: it links nothing by a path of this repository. A change to
what an agent does with the tool goes there, not here; `crates/groundkit/tests/cli.rs` fails when it names a
subcommand or an option the command line does not have.

## Changing the code

| Path | Holds |
|---|---|
| `crates/groundkit-core` | Records, pipeline, link, uplink, the plugin traits; no feature |
| `crates/groundkit-shell` | HTTP server, core routes, page shell |
| `crates/groundkit` | The binary: builder, command line, launcher |
| `plugins/*` | One crate per feature; depends on the crates, never on another plugin, except in its tests (a check enforces it) |
| `python/` | `fprime_groundkit` |
| `tests/*` | pytest checks against a running `fprime-gk` |
| `examples/custom-gds` | A project binary with its own plugins |

- Build: `cargo build --locked --release` (Rust 1.89+). The page has no build step.
- Check: `scripts/check.sh fast` while working, `scripts/check.sh fast ref` before pushing, `compare` when
  bytes on the link or tool output change. [tests/README.md](tests/README.md) says what each needs.
- A new feature is a plugin, not a change of the core: [docs/plugins.md](docs/plugins.md).
- A behavior change updates its requirement and status in [docs/requirements.md](docs/requirements.md) and the
  document that describes it; `scripts/check.sh fast` checks documents against code.
- Tests use no fixed sleep and no fixed port (the checks refuse them). `unsafe` is forbidden.
- Intended differences from the Python GDS go in
  [docs/migrating-from-fprime-gds.md](docs/migrating-from-fprime-gds.md).
- Layout, checks and dependency rules in full: [CONTRIBUTING.md](CONTRIBUTING.md),
  [docs/architecture.md](docs/architecture.md). What is missing: [docs/known-limitations.md](docs/known-limitations.md).
