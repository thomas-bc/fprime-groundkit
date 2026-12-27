# Changelog

One line per change a user or a plugin author can see ([CONTRIBUTING.md](CONTRIBUTING.md#changelog)).
Versions follow `Cargo.toml`.

## 0.1.0

First version. What it contains, with the document that describes each part; what it does not do is in
[docs/known-limitations.md](docs/known-limitations.md).

### GDS

- `fprime-gk run`: one process that holds the flight link, stores every record and serves the HTTP API and the
  page; `fprime-gk check` prints what would start ([user guide](docs/user-guide.md#starting-the-gds)).
- Adapters `tcp-server`, `tcp-client`, `udp`, `uart`; framing profiles `ccsds`, `ccsds-space-packet`, `fprime`.
- Records stored in SQLite, one database per run or one across runs; `--replay` serves a database without a
  link ([storage](docs/user-guide.md#storage-runs-and-replay)).
- A run directory with `gk-run.db`, `raw.log`, `app.log`, the text logs and the transferred files
  ([logs and files](docs/user-guide.md#logs-and-files-of-a-run)).
- File uplink and downlink with `Fw::FilePacket` or CFDP class 1
  ([CFDP](docs/user-guide.md#file-transfer-over-cfdp)).

### Page

- Tabs Commanding, Events, Channels, Uplink, Downlink, Dictionaries, Charts, Logs, Sequences, Dashboard,
  Advanced and Data Products, with a selector of stored runs ([the page](docs/user-guide.md#the-page),
  [dashboard](docs/dashboard.md)).

### Tools

- On a running GDS: `events`, `channels`, `commands`, `command-send`, `send-raw`, `file-uplink`, `files`, `tui`
  ([subcommands](docs/user-guide.md#subcommands), [tui](docs/tui.md)).
- On files: `seqgen`, `prm-write`, `prm-decode`, `dp decode`, `dp validate`, `merge-dictionary`, `export-logs`.
- `fprime-gk skill` prints an Agent Skill on operating a GDS.

### Interfaces

- HTTP and WebSocket API version 1 under `/api/v1`, and the record JSON ([api](docs/api.md)).
- Python client `fprime_groundkit` with the integration-test API and the pytest fixtures `groundkit_api` and
  `fprime_test_api` ([python client](docs/python-client.md)).
- Plugins: Rust crates compiled into a project binary ([plugins](docs/plugins.md), with what is stable).
- Releases: one wheel per platform, Linux (x86_64, aarch64) and macOS (arm64, x86_64)
  ([installing](docs/user-guide.md#installing)).
