# Contributing

## Build

Rust 1.89 or newer (`rustup`), and a C compiler for the bundled SQLite.

```
cargo build --locked            # target/debug/fprime-gk
cargo build --locked --release  # target/release/fprime-gk
```

The page has no build step: the files under `crates/groundkit-shell/ui` and `plugins/*/ui` are embedded in the
binary as they are. After changing one, build again and reload the page.

## Layout

| Path | Holds |
|---|---|
| `crates/groundkit-dictionary` | The JSON dictionary, the types, the codec of values |
| `crates/groundkit-core` | Records, pipeline, link, uplink, status, configuration, the plugin traits, the test doubles, and what several plugins share |
| `crates/groundkit-shell` | The HTTP server, the core routes, the page shell and its shared table |
| `crates/groundkit-client` | The client of the HTTP API and of the stream that the command-line tools use |
| `crates/groundkit` | The binary: the builder, the command line, the launcher |
| `plugins/*` | One crate per feature; a plugin depends on the crates above, never on another plugin. Its tests alone may use another plugin (`[dev-dependencies]`), as those of `plugins/params` use `groundkit-sequences` to compile the sequence they write |
| `examples/custom-gds`, `examples/browser-gds` | Project binaries with their own plugins, built and run by the checks |
| `python/` | `fprime_groundkit`, the Python client and integration-test API; `pyproject.toml` at the root packs it with `fprime-gk` in one wheel |
| `tests/*` | pytest checks against a running `fprime-gk` |
| `fixtures/` | Reference inputs and outputs taken from the Python GDS |

[docs/architecture.md](docs/architecture.md) describes how the parts fit.

## Checks

`scripts/check.sh` is what the workflow runs. Its three levels are arguments; with none, all three run.

```
scripts/check.sh setup      # once: builds what the levels need, checks nothing
scripts/check.sh fast       # while working
scripts/check.sh fast ref   # before pushing
scripts/check.sh compare    # the comparison with the Python GDS
```

[tests/README.md](tests/README.md) says what each level runs and needs, and what a test is given. In short:
`fast` needs the Rust toolchain, Python 3.12 or newer, `cargo-deny` and `cargo-about`, and fetches the Chromium of Playwright
for the tests of the page that need no flight software; `ref` and
`compare` build the `Ref` deployment of F Prime, which they fetch into `target/fprime` unless
`FPRIME=<checkout>` names one that has its virtual environment in `fprime-venv`. `Ref` is built once per commit
of that checkout, and at every run while it holds changes that are not committed. `target/fprime` is replaced
when the branch moves: `scripts/fprime.sh` stops instead when it holds a change that is not committed or a
commit that is on no remote, so work goes in a checkout of your own. Without network it uses the
`target/fprime` a run before made, and says so. The script fails when a check
leaves a file in the tree or a process running. One `scripts/check.sh` runs in a tree at a time: a second one
stops at once with `another scripts/check.sh runs in this tree` and touches nothing (use a second worktree).

The workflow (`.github/workflows/check.yml`) runs `fast`, `ref` and a build with the oldest supported toolchain
on every pull request and every push to `main`. Each night, and on request, it runs `compare` and `deep`: the
property test of the framing layers with a hundred thousand cases instead of 256
(`PROPTEST_CASES=100000 cargo test --locked --release -p groundkit --test hostile`).
`.github/workflows/release.yml` builds the wheels of a release and runs them on Linux and macOS; on a pull request
it runs only when `Cargo.toml`, `pyproject.toml` or the workflow itself changes
([docs/maintaining.md](docs/maintaining.md#releases)).
What a reviewer checks on a pull request is in [docs/reviewing.md](docs/reviewing.md).

`cargo deny check` is part of `scripts/check.sh fast` and of nothing else: it reads the advisory database from
the network, which `cargo test` must not need. `fast` also writes the licence texts of the crates with
`cargo about` and fails when [THIRD_PARTY_RUST.txt](THIRD_PARTY_RUST.txt) is not that file
([THIRD_PARTY.md](THIRD_PARTY.md#compiled-into-the-binary)). Install the versions the workflow uses:

```
cargo install cargo-deny --locked --version 0.22.3
cargo install cargo-about --locked --version 0.9.3 --features cli
```

Every Cargo command of the checks uses `Cargo.lock` as committed (`--locked`); a change of a dependency is a
change of `Cargo.toml`, `Cargo.lock` and `THIRD_PARTY_RUST.txt` in one commit. The file names the crates and
not their versions (those are in `Cargo.lock`), so it changes only when a crate is added or removed or its
licence changes. An update that Dependabot proposes cannot regenerate it: when `fast` fails there on this file,
commit onto the pull request the `THIRD_PARTY_RUST.txt` of the `check-fast` artifact of the failed run, or run
`cargo about generate --locked about.hbs -o THIRD_PARTY_RUST.txt`.

`.github/dependabot.yml` proposes the updates of crates, of the toolchain (`rust-toolchain.toml`), of the Python
test tools and of the actions, once this branch is the default branch of the repository: GitHub reads that file
nowhere else, so until then nothing is proposed and these are compared by hand too. Nothing ever watches the
following; compare each with upstream at each release:

- the vendored JavaScript ([THIRD_PARTY.md](THIRD_PARTY.md));
- `cargo-deny` and `cargo-about`, whose versions are in `.github/workflows/check.yml` and above;
- `maturin` and `ziglang`, whose versions are in `.github/workflows/release.yml`;
- the `requirements.txt` of F Prime, which `scripts/fprime.sh` installs without hashes. F Prime itself is not
  pinned: the checks build `Ref` from the `devel` branch of `nasa/fprime` (`scripts/fprime.rev`).

`fast` also runs `scripts/check-manifests.py` (every dependency is declared in `[workspace.dependencies]`, a
plugin depends on no other plugin) and `scripts/check-docs.py`: each Rust block of
[docs/plugins.md](docs/plugins.md) is an excerpt of a `.rs` file a target of the workspace is built from, and
each JavaScript block an excerpt of the `.js` file its first line names, with `// ...` where lines are left
out. Change the example and the guide together.

One test file alone, once `scripts/check.sh fast` has run (a test against `Ref` needs `scripts/check.sh ref`
to have run):

```
target/test-venv/bin/pytest -c tests/pytest.ini tests/cli/test_options.py
```

## Tests

Every behaviour has a test, at the lowest level that shows it:

| What changed | Where the test goes |
|---|---|
| A function, a codec, a decoder, a route | A Rust test in the crate: `#[cfg(test)]` beside the code, or `tests/` of the crate for its public interface. `groundkit_core::testing::FakeGds` runs a core on a scripted link ([docs/plugins.md](docs/plugins.md#testing-a-plugin)) |
| A storage | `storage_conformance` of `groundkit_core::testing::conformance` |
| A subcommand, or anything that needs the binary or flight software | A `test_*.py` under `tests/<area>/`. `scripts/check.sh` finds it by its name; a test that takes the fixture `ref_bin` runs in the level `ref`, any other in `fast` |
| The page | `tests/browser/test_<tab>.py` (Playwright) |
| The Python client | `python/tests` |

Do not weaken a test to make it pass. A test that depends on timing waits for a condition, never for a
duration.

## What must stay true

The design rests on a few rules. Each has a check; a change that needs one of them relaxed is a change of
design, to discuss before it is written.

| Rule | Held by |
|---|---|
| The record is the one data model of plugins, storage, API, page and Python | [docs/architecture.md](docs/architecture.md#records) |
| A record is numbered, stored, then broadcast, in that order; a storage failure is a `gds.storage_gap` record, never a silent loss | `crates/groundkit-core/tests/core.rs`, `storage_failure.rs` |
| Plugins are composed at compile time, one line each in `crates/groundkit/src/lib.rs`; nothing is loaded at run time | `examples/custom-gds`, built and run by `scripts/check.sh fast` |
| A plugin depends on no other plugin | `scripts/check.sh fast` reads the crate graph |
| Two plugins that register the same name stop the start, with both names | `crates/groundkit-core/tests/registry.rs` |
| A panic of a decoder, a handler or a tab is contained and reported | `crates/groundkit-core/tests/core.rs`, `tests/browser/test_plugins.py` |
| Every storage passes the conformance suite | `crates/groundkit-core/src/testing/conformance.rs`, run by each storage crate |
| No `unsafe`, no clippy warning | `scripts/check.sh fast` |
| Text from flight, a file or the dictionary is shown as text: `groundkit_core::visible` on a terminal, text nodes in the page | `tests/cli/test_visible.py`, `tests/browser/test_commanding.py` |
| The page has no build step and loads nothing from another host | `tests/browser/test_shell.py` |
| The files of `fixtures/` are frozen results of the Python tools. A test that fails against one shows a fault of `fprime-gk`; a fixture changes only when the Python tool it came from changed | [fixtures/README.md](fixtures/README.md) |
| A check uses free ports, writes under `target/check` only and leaves no process | `scripts/check.sh`: its `TMPDIR` is under `target/check`, and its end looks at the tree and at the processes whose command line names `target/` of this checkout or the virtual environment of F Prime |

## Style

- `rustfmt` at 120 columns (`rustfmt.toml`); `clippy` with warnings as errors; the lints of the workspace
  `Cargo.toml` apply to every crate.
- No `unsafe`: the workspace forbids it. Data from outside the process (the link, a file, a request) never panics the GDS: it is refused with an error.
- Errors are sentences that name the thing and the reason: `no log named x`, not `not found`.
- Comments say what the code cannot: why, and what must stay true. No history in comments; git has it.
- A dependency is added only when it replaces code that would otherwise be written and maintained here, and it
  must pass `cargo deny check` (`deny.toml`: licences, advisories, sources).
- JavaScript: plain ES modules, Lit from `/ui/lit.js`, no build step, no inline script or style (the content
  security policy refuses them). Colours come from the variables of `crates/groundkit-shell/ui/shell.css`, so both
  themes work. Values are put in the page as text. A vendored library is kept once and listed in
  [THIRD_PARTY.md](THIRD_PARTY.md).
- Documentation: short factual sentences. Every command shown was run; every option named exists.

A change to a trait of `crates/groundkit-core/src/plugin.rs`, to the record JSON or to a route of `/api/v1` changes
what projects build on: say so in the change, and add a line to [CHANGELOG.md](CHANGELOG.md).

## Fixtures

`fixtures/` holds inputs and expected outputs produced by the Python GDS at a pinned commit; nothing in it is
written by hand. [fixtures/README.md](fixtures/README.md) gives the commands that regenerate it and what each
directory holds. Regenerating must give byte-identical files; a difference is a change of the reference and is
reviewed as such.
