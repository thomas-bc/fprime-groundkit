# Checks

`scripts/check.sh` runs everything here, in three levels that can be run alone:

| Level | Needs | What runs | On every push |
|---|---|---|---|
| `scripts/check.sh fast` | the Rust toolchain, `cargo-deny`, `cargo-about`, Chromium of Playwright (fetched) ([CONTRIBUTING.md](../CONTRIBUTING.md#checks)), Python 3 | format, lints, `cargo deny`, `cargo test`, `python/tests/unit`, the tests here that use the binaries only (the page in Chromium among them), and that the Rust of `docs/plugins.md` is excerpts of compiled code | yes |
| `scripts/check.sh ref` | F Prime, fetched into `target/fprime` at the branch `scripts/fprime.rev` names | the tests here that run against the `Ref` deployment, the browser tests included | yes |
| `scripts/check.sh compare` | the same, with the Python GDS of that revision | `compare/` and `seq/`: what `fprime-gk` sends and decodes, compared with the Python GDS | no: nightly and on request |

The tests are pytest files (`test_*.py`). A test is in the level of what it asks for: one that takes the
fixture `ref_bin` or `fprime_venv` is a `ref` test, any other a `fast` test (`conftest.py`). One directory, one file or one
test alone, once `scripts/check.sh` has run:

```
target/test-venv/bin/pytest -c tests/pytest.ini tests/link
target/test-venv/bin/pytest -c tests/pytest.ini tests/browser/test_commanding.py -k history
```

`scripts/check.sh setup` builds what `fast` and `ref` need and checks nothing: run it once on a new machine.
`scripts/dev-gds.py` starts a GDS and `Ref` with this harness to work on a bug by hand, and
`scripts/page-shot.py` pictures its page; `dev/` tests both.

## What a test gets

- `groundkit_bin`, `ref_bin` (and `ref_fprime_bin`, `dictionary_fprime` for `Ref` with F Prime framing): what
  `scripts/check.sh` built. `dictionary` is the dictionary of that `Ref`. `dictionary_kept` is a dictionary
  of `Ref` kept in `fixtures/dictionary/`, for a test that runs no `Ref`: a test that asks for neither
  `ref_bin` nor `dictionary` runs in `fast`.
- `ref_cfdp_bin`, `dictionary_cfdp`: `Ref` with `Svc.Ccsds.CfdpManager` in place of `FileUplink` and
  `FileDownlink` (the `FileHandlingCfdp` subtopology over CCSDS framing, CFDP channel 0), which
  `scripts/build-ref.sh <fprime> target/ref-cfdp cfdp` builds; a test that asks for it is a `ref` test.
  `fixtures/cfdp/` holds PDUs captured from it.
- `out`: an empty directory of its own, `target/check/<test file>/<test>`. Everything a test writes goes
  there; `scripts/check.sh` fails when a file is left anywhere else, or a process is left running.
- `lib/`: the one harness. `lib.gds.Gds` starts `fprime-gk run` on free ports and holds the Python client of
  the product (`python/fprime_groundkit`) as `gds.client`; `lib.gds.flight` adds a `Ref`; `lib.process.wait_for`
  waits for a condition; `lib.wire` reads frames and packets from the bytes of a link, and has the proxies
  that keeps them and passes them through a link that is not a clean one (`Proxy`, `Faults`); `lib.terminal` and
  `lib.screen` run a program on a pseudo-terminal; `lib.fake_gds` is a stand-in for the GDS.

## Rules

- No fixed sleep: wait for the condition (`wait_for`, `expect` of Playwright). To show that something did
  not happen, do something after it that does happen and check that it is the only thing seen.
- Ports come from `lib.process.free_port`; nothing listens on a fixed port.
- Expected names and counts of `Ref` come from the dictionary in use, not from a literal. Bytes that go to
  the flight software are compared exactly.
- A route of a plugin is tested in the crate (`plugins/*/tests/`) on the test doubles of `groundkit_core::testing`.
  A test here is for what needs the binary, a browser, or flight software that answers.

## The F Prime revision

`scripts/fprime.rev` names what the checks build `Ref` from: `devel`, the development branch of
`nasa/fprime`, as it is when the checks run (a commit there instead pins one revision). So a change of F Prime
can fail `ref` with no change here. Two things keep that to changes that matter: the tests against `Ref` read
the dictionary built with it, not one kept here, and `tests/cli/test_ref_integration.py` asks that no
integration test of F Prime fails and that at least as many run as did when it was written, not for exact
counts. `FPRIME=<checkout>` runs the checks against another checkout (it must
have its `fprime-venv`).

## The comparison with the Python GDS

The files under `fixtures/` are frozen results of the Python tools: `cargo test` checks `fprime-gk` against them on
every push, without the Python GDS. The live comparison (`compare/`, `seq/`) starts the Python GDS of the
pinned revision and compares it with `fprime-gk` on the same `Ref`. It is kept as a nightly job and not as a gate
of every push: it takes as long as the two other levels together, it fails when the Python GDS changes, and
what it protects (the bytes sent to the flight software, the values decoded) is already held by the fixtures.
