---
name: gk-dev-reproduce
description: For work on the fprime-groundkit repository itself, not for users of fprime-gk. Recreate a reported bug - start fprime-gk with the Ref flight software headless on free ports in a scratch directory, with either framing, or replay a gk-run.db attached to an issue - then read what happened and turn it into a failing test. Use when fixing a bug of fprime-gk, when an issue gives a command line or run files, or when a change needs to be tried against running flight software.
---

# Reproduce a bug of fprime-gk, and keep it as a test

Run from the root of the repository. `scripts/check.sh setup` must have run once (it builds `fprime-gk`, both
`Ref` and the test tools; a second run takes seconds). After a change of Rust: `cargo build --locked --workspace`.

## 1. Start what the report used

```sh
rm -f target/dev/gds/gds.json                                 # the one of a start before
target/test-venv/bin/python scripts/dev-gds.py > target/dev-gds.out 2>&1 &
until [ -f target/dev/gds/gds.json ]; do sleep 0.2; done      # written once telemetry arrives
URL=$(sed -n 's/.*"url": "\(.*\)".*/\1/p' target/dev/gds/gds.json)
```

| The report says | Add |
|---|---|
| F Prime framing | `--framing fprime` (the default is `ccsds`, as stock `Ref`) |
| Options of `fprime-gk run` | after `--`, for instance `-- --no-page` |
| A second GDS at the same time | `--out target/dev/<name>` |
| A bad link | `--link ...`: the skill `gk-dev-link` |
| A `gk-run.db` is attached | `--replay <gk-run.db>`: serves a copy, without `Ref`; see below |

`gds.json` names everything: `url`, `run` (the run directory, with `gk-run.db` and `raw.log`), `gds_log` (what
the GDS printed), `ref_log` (what `Ref` printed; with `--deployment` the GDS writes that to `app.log`
instead), `ref_directory` (where `Ref` runs: relative paths of commands are there), `pid`.

Stop it, and what it started: `kill $(sed -n 's/.*"pid": \([0-9]*\).*/\1/p' target/dev/gds/gds.json)`.
Stop it before `scripts/check.sh`, which fails when a process is left.

A replay has no link, so nothing can be sent. It stands at the last record of the database: `--history` of
the command-line tools prints the last run. An earlier run is read by its number, or in the page with its run
selector (the skill `gk-dev-page`):

```sh
target/debug/fprime-gk events --url $URL --history --no-follow
curl -s $URL/api/v1/runs
curl -s "$URL/api/v1/records?run=1&kind=fprime.event&limit=100"
```

## 2. Do what the report did

Every client takes the address: `target/debug/fprime-gk <subcommand> --url $URL ...`, `curl $URL/api/v1/...`.
The skill `fprime-groundkit` (beside this one) is the text on operating the GDS. A command that should end
and may not: `timeout 10 target/debug/fprime-gk ...; echo $?` (124 means it did not end).

Stop when the wrong behaviour is seen once, and write down the shortest command that shows it.

## 3. Keep it as a test that fails

Put it at the lowest level that shows the bug (the table of `CONTRIBUTING.md`, section Tests):

- **Rust**, when a function, a decoder or a route is wrong: beside the code, or `tests/` of the crate.
  One test: `cargo test --locked -p <crate> <name of the test>`.
- **pytest**, when it needs the binary: `tests/<area>/test_*.py`. The fixtures are in `tests/conftest.py`;
  `gds.cli(...)` runs a subcommand against the GDS of the test and returns its exit code and output.
  A test with flight software takes `ref_bin` and starts both with `flight` of `tests/lib/gds.py`:

  ```python
  def test_what_shall_happen(groundkit_bin, ref_bin, dictionary, out):
      with flight(groundkit_bin, ref_bin, dictionary, out) as gds:
          after = gds.client.cursor()
          gds.send("CdhCore.cmdDisp.CMD_NO_OP")
          gds.wait_for_event("OpCodeCompleted", after)
  ```

  One test: `target/test-venv/bin/pytest -c tests/pytest.ini tests/<area>/test_<file>.py -k <words of its name>`.
  Its output is under `target/check/tests/<area>/test_<file>/` (`fprime-gk.log`, `ref.log`, `logs/`).

Run the test and see it fail for the reason of the report before changing the code. Wait for a condition
(`wait_for` of `tests/lib/process.py`), never for a duration; take ports from `free_port`.

## Other builds of Ref

`scripts/check.sh setup` builds `Ref` of what `scripts/fprime.rev` names (the branch `devel` of F Prime), once per framing, and once with CFDP:
`target/ref-ccsds`, `target/ref` and `target/ref-cfdp`. For another revision: `FPRIME=<checkout> scripts/check.sh setup`, where
the checkout has its Python environment in `fprime-venv` (`scripts/fprime.sh` makes one). For a deployment
that is not `Ref`, start it by hand: `target/debug/fprime-gk run --deployment <build-artifacts/Linux/Name>`.
