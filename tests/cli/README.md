# Checks of the Python client and of the online subcommands

| File | What it checks |
|---|---|
| `test_ref_integration.py` | starts `fprime-gk` and `Ref`, runs the `Ref` integration tests of F Prime (the files of `TestDeploymentsProject/Ref/test/int`, unchanged) through the `fprime_test_api` fixture of `fprime_groundkit` |
| `test_pytest_plugins.py` | pytest runs with the plugins of `fprime_groundkit` and of the Python GDS both installed, and which one gives the names both know |
| `test_online.py` | the subcommands of `plugins/online` and `file-uplink` against `Ref`: what they print, where, and the exit code |
| `test_options.py` | `fprime-gk check` and `fprime-gk run` refuse the same plugin option values |
| `test_visible.py` | no text output carries a control character of the data |
| `test_unread_output.py` | Ctrl-C ends `events` and `repl` while their standard output is not read |
| `test_log.py` | `fprime-gk run` keeps its link when its standard error cannot be written, and answers and stops when it is not read; a log directory that cannot be made is named |

`python/tests/unit` (`fprime_groundkit` against a fake GDS, without flight software) is run by `scripts/check.sh fast`.

## Ref integration tests

| Tests | Result |
| --- | --- |
| `ref_integration_test.py` (11 tests: streaming, commands, event filter, signal generation, sequences, system resources, file uplink, parameter database) | pass |
| `test_dp_catalog_priority_range.py` (2 tests) | pass |
| `test_rust.py` (14 tests) | skipped by the file itself: `fprime-wasm` is not installed |
| `test_fpy.py::test_fpy_sequence` | deselected: `fprime-fpyc` needs `llvmlite` |

Other suites run by hand, and what the client supports: `docs/python-client.md`.

A test that fails is run once more, alone, only when `ref.log` has events printed during that test whose
flight times are in no received packet (`Ref` drops events of a burst now and then, with the Python GDS
too); the test prints how many and the first one. Any other failure stands.
