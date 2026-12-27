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
| `crates/groundkit-dictionary` | The JSON dictionary, the types, the codec of values |
| `crates/groundkit-core` | Records, pipeline, link, uplink, the plugin traits; no feature |
| `crates/groundkit-shell` | HTTP server, core routes, page shell |
| `crates/groundkit-client` | The client of the HTTP API and of the stream that the command-line tools use |
| `crates/groundkit` | The binary: builder, command line, launcher |
| `plugins/*` | One crate per feature; depends on the crates, never on another plugin, except in its tests (a check enforces it) |
| `python/` | `fprime_groundkit` |
| `tests/*` | pytest checks against a running `fprime-gk` |
| `examples/custom-gds` | A project binary with its own plugins |

- Build: `cargo build --locked --workspace` (the toolchain of `rust-toolchain.toml`). The page has no build
  step, but its files are compiled in: build again after changing one.
- A new feature is a plugin, not a change of the core: [docs/plugins.md](docs/plugins.md).
- A behavior change updates its requirement and status in [docs/requirements.md](docs/requirements.md) and the
  document that describes it; `scripts/check.sh fast` checks documents against code.
- Tests wait for a condition, never for a duration, and take free ports. `unsafe` is forbidden. Actions of
  `.github/workflows` are pinned by commit. A test is never weakened, skipped or removed to make a check pass.
- Intended differences from the Python GDS go in
  [docs/migrating-from-fprime-gds.md](docs/migrating-from-fprime-gds.md).
- Layout, checks and dependency rules in full: [CONTRIBUTING.md](CONTRIBUTING.md),
  [docs/architecture.md](docs/architecture.md). What is missing: [docs/known-limitations.md](docs/known-limitations.md).
- Reviewing a pull request: [docs/reviewing.md](docs/reviewing.md).

## Checks

`scripts/check.sh <level>` is what the workflow runs; it ends with `check: all passed (<levels>)`. Times are
of a machine with 4 cores, after `setup`:

| Level | Run it | Time |
|---|---|---|
| `setup` | Once, before anything else: builds `fprime-gk`, the test tools, Chromium and `Ref` (both framings, and with CFDP); checks nothing | 2 to 8 min the first time, seconds after |
| `fast` | For every change: format, clippy, licences, Rust tests, the tests that need no flight software, the documents against the code | 3 to 4 min |
| `ref` | When the change is seen with flight software or in the page (a plugin, the link, a tab, a subcommand that reads records) | 5 min |
| `compare` | When bytes on the link or the output of a tool the Python GDS also has change; it installs the Python GDS | Longest; the workflow runs it each night |

- While working, run one test, not a level: `cargo test --locked -p <crate> <name>`, or
  `target/test-venv/bin/pytest -c tests/pytest.ini tests/<area>/test_<file>.py -k <words>`. Run `fast`, and
  `ref` when it applies, once before the pull request.
- `fast` stops at `cargo deny is not installed` on a machine without `cargo-deny` and `cargo-about`: install
  them with the two `cargo install` lines of [CONTRIBUTING.md](CONTRIBUTING.md#checks) (3 to 4 min, once).
- A level ends with `files left in the repository tree` when anything is uncommitted or untracked at its
  end, the change being checked included: commit first, then run the level. Stop any GDS started by hand
  before it.
- The output of each pytest test is in `target/check/tests/<area>/test_<file>/`: `fprime-gk.log`, `ref.log`,
  the run directory, screenshots.

## Fixing a bug

1. Reproduce it: the skill [gk-dev-reproduce](.agents/skills/gk-dev-reproduce/SKILL.md) starts `fprime-gk`
   and `Ref` headless, or replays the `gk-run.db` of an issue. For a bad link:
   [gk-dev-link](.agents/skills/gk-dev-link/SKILL.md). For the page:
   [gk-dev-page](.agents/skills/gk-dev-page/SKILL.md).
2. Write the test that fails for the reason of the report, at the lowest level that shows it
   ([CONTRIBUTING.md](CONTRIBUTING.md#tests)), and see it fail.
3. Fix the cause. See that test pass, then the level of the table above.
4. When what a user sees changes: the requirement and its status in `docs/requirements.md`, the document
   that describes it, the `--help` text, and `.agents/skills/fprime-groundkit/SKILL.md` if it names the behaviour.
   A change a user or a plugin author can see adds a line to `CHANGELOG.md`
   ([CONTRIBUTING.md](CONTRIBUTING.md#changelog)).
5. Open one pull request for the one change, with `.github/pull_request_template.md` filled in: what was
   wrong, the test, the levels that passed. Not a draft once the checks pass.

The skills named `gk-dev-*` are for work on this repository and are not part of the binary;
`scripts/check.sh fast` fails if one were embedded, or if the skill for users linked a file of this repository.
What a maintainer does around this, and what needs a person: [docs/maintaining.md](docs/maintaining.md).
