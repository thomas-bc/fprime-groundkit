# F Prime GroundKit

Ground software to command, monitor and test [F Prime](https://github.com/nasa/fprime) flight software from an agent, a browser, a terminal or test scripts.

`fprime-gk` is one program, written in Rust, that
holds the link to the flight software, stores everything it receives, and serves a web page, an HTTP API and
the command-line tools. It does the work of `fprime-gds` for the same flight software and is written from
scratch: one process, a database of records, and plugins compiled into the binary.

![The Events tab of fprime-gk connected to Ref](docs/img/page.png)

## Install

Each [release](https://github.com/thomas-bc/fprime-groundkit/releases) has one wheel per platform:
Linux (x86_64, aarch64) and macOS (Apple silicon, Intel). It holds `fprime-gk`, the Python client and the pytest fixture, and needs Python 3.12 or
newer. Until the page of the releases lists a version, the address below answers 404: `pip install .` in a
checkout builds the same package (it needs what [Build](#build) needs). Once it lists one, give pip the address
of the wheel of your platform:

```
pip install https://github.com/thomas-bc/fprime-groundkit/releases/download/v0.1.0/fprime_groundkit-0.1.0-py3-none-manylinux2014_x86_64.manylinux_2_17_x86_64.whl
```

The [user guide](docs/user-guide.md#installing) has the four addresses and the lines of a `requirements.txt` with
hashes. The package is not on PyPI: `pip install fprime-groundkit` does not find it.

## Build

To change the code, or while the releases page is empty, build from source. You need Rust 1.89 or newer
([rustup.rs](https://rustup.rs)) and a C compiler.

```
git clone https://github.com/thomas-bc/fprime-groundkit.git
cd fprime-groundkit
cargo build --locked --release
```

The program is `target/release/fprime-gk`.

## Quick start with Ref

Build the `Ref` deployment of F Prime, if you have not, in an fprime checkout with its virtual environment
active:

```
cd fprime/TestDeploymentsProject/Ref
fprime-util generate
fprime-util build
```

Then, from the `fprime-groundkit` directory:

```
target/release/fprime-gk run --deployment ../fprime/TestDeploymentsProject/build-artifacts/Linux/Ref --open
```

This starts the GDS, starts `Ref`, and opens `http://127.0.0.1:5000` in the browser. The header shows
`Link connected` within a second or two.

To send a command: on the Commanding tab choose `CdhCore.cmdDisp.CMD_NO_OP`, press `Send Command`, and see
its events on the Events tab. Or from another terminal:

```
target/release/fprime-gk command-send CdhCore.cmdDisp.CMD_NO_OP --wait
target/release/fprime-gk events --history --no-follow
```

`--wait` ends when the flight software has said the command completed: without it the second line can run
before `Ref` has sent the events of the command, and not list them.

Ctrl-C stops the GDS and `Ref`. What was received is in `logs/<start time>/`.

For flight software you start yourself, give the dictionary alone; the GDS listens for it on
`127.0.0.1:50000`:

```
target/release/fprime-gk run --dictionary <path to the JSON dictionary>
```

## Documentation

| | |
|---|---|
| [User guide](docs/user-guide.md) | Options, the tabs, the subcommands, storage and replay, logs |
| [fprime-gk tui](docs/tui.md) | The terminal screen |
| [Dashboard](docs/dashboard.md) | The definition file of the Dashboard tab |
| [API](docs/api.md) | The HTTP and WebSocket API, the record JSON |
| [Python client](docs/python-client.md) | Scripting and integration tests (`fprime_test_api`) |
| [Comparison with fprime-gds](docs/comparison.md) | Feature by feature: what is the same, what is added, what is missing |
| [Coming from fprime-gds](docs/migrating-from-fprime-gds.md) | Option names, what differs, what was dropped |
| [Writing plugins](docs/plugins.md) | A project binary with its own decoders, tabs, framing, adapters |
| [Architecture](docs/architecture.md) | How the parts fit, what is a plugin and what is not |
| [Requirements](docs/requirements.md) | What the GDS shall do, with identifiers the tests name |
| [Known limitations](docs/known-limitations.md) | What is not built |
| [Maintaining](docs/maintaining.md) | Handing a bug to a coding agent, reviewing its pull request, the settings of the repository |
| [Agent skill](.agents/skills/fprime-groundkit/SKILL.md) | For AI agents: operating a GDS without the page. `fprime-gk skill` prints it, to install it where an agent reads its skills |
| [AGENTS.md](AGENTS.md) | For AI agents: changing the code |
| [Contributing](CONTRIBUTING.md), [Changelog](CHANGELOG.md), [Third-party files](THIRD_PARTY.md) | |

Licensed under Apache-2.0 ([LICENSE.txt](LICENSE.txt)).
