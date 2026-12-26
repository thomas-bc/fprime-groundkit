# User guide

`fprime-gk` is one program. `fprime-gk run` is the GDS: it holds the link to the flight software, stores what it
receives, and serves a web page and an HTTP API. The other subcommands are tools: some talk to a running GDS,
some work on files alone. `fprime-gk --help` and `fprime-gk <subcommand> --help` list every option.

Coming from the Python `fprime-gds`: [comparison.md](comparison.md) says what is the same, what differs and
what is missing; [migrating-from-fprime-gds.md](migrating-from-fprime-gds.md) maps each option and tool.

## Installing

### From a release

A [release](https://github.com/thomas-bc/fprime-groundkit/releases) has one wheel per platform, with `fprime-gk`, the
Python client and the pytest fixture. It needs Python 3.12 or newer, and glibc 2.17 or newer on Linux, macOS 11 or
newer on a Mac. Install the one of your platform by its address, in a virtual environment. The address answers
404 while the page of the releases does not list that version: install [from source](#from-source) then.

```sh
pip install https://github.com/thomas-bc/fprime-groundkit/releases/download/v0.1.0/fprime_groundkit-0.1.0-py3-none-manylinux2014_x86_64.manylinux_2_17_x86_64.whl
```

A `requirements.txt` that several platforms share takes one line for each; pip reads the line of the machine it runs
on. The hashes are in the file `SHA256SUMS` of the release:

```
fprime-groundkit @ https://github.com/thomas-bc/fprime-groundkit/releases/download/v0.1.0/fprime_groundkit-0.1.0-py3-none-manylinux2014_x86_64.manylinux_2_17_x86_64.whl ; sys_platform == "linux" and platform_machine == "x86_64" --hash=sha256:<hash>
fprime-groundkit @ https://github.com/thomas-bc/fprime-groundkit/releases/download/v0.1.0/fprime_groundkit-0.1.0-py3-none-manylinux2014_aarch64.manylinux_2_17_aarch64.whl ; sys_platform == "linux" and platform_machine == "aarch64" --hash=sha256:<hash>
fprime-groundkit @ https://github.com/thomas-bc/fprime-groundkit/releases/download/v0.1.0/fprime_groundkit-0.1.0-py3-none-macosx_11_0_arm64.whl ; sys_platform == "darwin" and platform_machine == "arm64" --hash=sha256:<hash>
fprime-groundkit @ https://github.com/thomas-bc/fprime-groundkit/releases/download/v0.1.0/fprime_groundkit-0.1.0-py3-none-macosx_11_0_x86_64.whl ; sys_platform == "darwin" and platform_machine == "x86_64" --hash=sha256:<hash>
```

With one `--hash` in the file, pip asks for a hash on every line of it. Without hashes, leave `--hash=...` out.

The package is not on PyPI: `pip install fprime-groundkit` finds nothing and `pip install -U` no newer version.
To upgrade, change the version in the address (it is there twice) and the hashes.

### From source

With Rust 1.89 or newer and a C compiler, in a checkout:

```sh
cargo build --locked --release          # gives target/release/fprime-gk
ln -s "$PWD/target/release/fprime-gk" ~/.local/bin/fprime-gk      # or copy it to any directory of PATH
```

`pip install .` builds the same package as a release: `fprime-gk` and the Python client. `pip install '.[test]'` adds
pytest.

The binary holds the page and every tool. It needs no Python and no other file at run time.

## Starting the GDS

```
fprime-gk run --deployment <directory> --open
```

starts the GDS, then the flight application, then the page in the browser. `<directory>` is the build artefact
directory of a deployment (`build-artifacts/<platform>/<name>`, holding `dict/` and `bin/`), or a directory
whose `build-artifacts` holds exactly one deployment. `<name>` is the name F Prime gives the build:
`HiNamespace_FirstDeployment` for a deployment in `HiNamespace/FirstDeployment`. The dictionary is the
`*Dictionary.json` of `dict/`, the application the one executable file of `bin/`.

In a directory of an F Prime project whose deployment was built, `fprime-gk run` alone does the same, as
`fprime-gds` does: the deployment is looked for under the `build-artifacts` of the nearest directory above,
and of several the one whose name is the path of the current directory in the project. A line names what was
found; when none or more than one fits, nothing starts and the error names the directories found and the
option to give. `settings.ini` is not read: a project that installs elsewhere than `build-artifacts` gives
`--deployment`.

| Option | Effect |
|---|---|
| `--deployment <directory>` | Dictionary and application of a deployment that was built; without it and without a dictionary, the deployment found from the current directory |
| `--dictionary <file>`, `-d` | This dictionary; with `--deployment`, instead of the one of the deployment |
| `--app <path>` | Start this application, with or without `--deployment`. A name without a `/` is looked for in `PATH`: `./Ref` for one of the current directory |
| `--no-app` | Use the dictionary of the deployment only; the application is started by hand. `bin/` is then not read, so it may hold several applications |
| `--open` | Open the page in the browser |
| `--bind <address>` | Address of the page and the API (default `127.0.0.1:5000`) |
| `--allow-host <names>` | Names the page and the API are reached by, besides `localhost` and the address of `--bind`, separated by commas |
| `--no-page` | Serve the API alone |
| `--comm <adapter>` | `tcp-server` (default), `tcp-client`, `udp`, `uart` |
| `--framing <profile>` | `ccsds` (default: Space Packets in TM and TC frames), `ccsds-space-packet`, `fprime` |
| `--storage <name>` | `sqlite` (default) or `memory` |
| `--logs <directory>` | Where the run directories go (default `logs`) |
| `--database <file>` | One database kept across runs, instead of one per run directory |
| `--replay <database>` | Serve the runs of a database, without a link |
| `--config <file>` | Configuration file (default `fprime-gk.toml` when present); given twice, the last one is read |

`fprime-gk check` takes the same options, except `--open` and `--replay`. It prints what would start (dictionary,
application and the directory it runs in, adapter, framing, storage, server address, plugins and their
options, record kinds, plugin routes, tabs, subcommands) and starts nothing. It refuses what `run` refuses
before it opens the link, in the words of `run`: an address of `--bind` that cannot be read, an application
that cannot be started, a `--database` or a `--logs` that cannot be opened or made. It makes and changes no
file and does not listen, so what only a start shows passes: a port that is held, a database that is damaged
or in use.

`-d` is the short form of `--dictionary` on every subcommand that takes a dictionary. A dictionary whose
types expand beyond what is accepted is refused ([known limitations](known-limitations.md#running)).

When an address cannot be listened on because another program holds its port, often a GDS that is still
running, the message says so and names the option that gives another address: `--bind` for the page and the
API, `--comm-tcp-address` or `--comm-udp-recv-port` for the link.

### The flight application

With `--deployment` or `--app` the application is started once the link listens, with
`-a <host> -p <port>` of `--comm-tcp-address` when the adapter is `tcp-server` (the application connects there)
or `tcp-client` (the application listens there), and with no argument otherwise.

- It runs in the directory `fprime-gk run` is started from, which `check` and the log at startup name: the
  files it writes are there, and a relative destination of a file uplink is relative to it. Start
  `fprime-gk run` from a directory kept for that.
- It runs in a process group of its own. What it started is ended with it, so `--app` may name a script that
  starts the flight software.
- What it prints is in `app.log` of the run directory. If it ends, the GDS says so in its log and keeps
  running: `application` of `GET /api/v1/status` has its exit code or signal, and the header of the page says
  `application ended` beside the link state.
- A GDS that only reads a database (`--replay`, `--read-only`, `read_only` in the file) has no link: it
  refuses `--app`, and `--deployment` without `--no-app`, and to switch the link.

Ctrl-C, SIGTERM, SIGHUP (the terminal is closed) or SIGQUIT stops the link, stores what was accepted, then
asks the application to end and kills it after 2 s. The whole stop has 5 s: when it is not finished by then
(a storage that is slow to write what is left, plugin code that blocks) the GDS exits all the same, kills the
application and logs how many records were not written. A GDS that a script started in the background
(`fprime-gk run ... &`) ignores SIGINT, as any such process does: stop it with SIGTERM (`kill <pid>`).

Without `--deployment` and `--app`, start the flight software by hand: with the defaults the GDS listens on
`127.0.0.1:50000`.

```
fprime-gk run --dictionary build-artifacts/Linux/Ref/dict/RefTopologyDictionary.json
build-artifacts/Linux/Ref/bin/Ref -a 127.0.0.1 -p 50000
```

### The link

| Adapter | Options | Default |
|---|---|---|
| `tcp-server`, `tcp-client` | `--comm-tcp-address` | `127.0.0.1:50000` |
| `udp` | `--comm-udp-address` (flight side), `--comm-udp-recv-address`, `--comm-udp-recv-port` | `127.0.0.1:50000`, `127.0.0.1`, `50001` |
| `uart` | `--comm-uart-device`, `--comm-uart-baud` | `/dev/ttyACM0`, `9600` |

The defaults take flight software on this machine only. For flight software on another machine, name the
address of an interface, or `0.0.0.0` for all of them: whoever reaches that port can send bytes the GDS decodes
and read the commands it sends. The GDS says so in its log and in the warnings of its status for every such address. The same holds for `--bind`: there is no sign-in, so whoever reaches the page
can command the flight software.

The three `udp` options are the two addresses of a flight software that uses `Drv.Udp`. `--comm-udp-address` is
where the GDS sends: the address the flight software receives on (`configureRecv`). `--comm-udp-recv-address`
and `--comm-udp-recv-port` are where the GDS listens: the address the flight software sends to
(`configureSend`). UDP has no connection: the link state is `connected` as soon as the GDS has its sockets,
whether or not a flight software runs, and a command sent then leaves the GDS and gets no answer. That data
arrives is read from `link.last_received` of `GET /api/v1/status` (`null` before the first bytes) and from
the channels and events themselves. A datagram lost on the way is lost: a file downlink that misses one is
reported as failed.

`--comm-uart-device` is opened as it is named: a pseudo-terminal works (`/dev/pts/3`, or the link made by
`socat pty,raw,echo=0,link=fsw pty,raw,echo=0,link=gds`). A device that is absent at start or goes away is
tried again every second like any link. A rate the system does not have is refused at start with the list
of those it has.

The framing profile must be the one of the flight software. The stock `Ref` uses CCSDS, the default. The
frame sizes and identifiers are options: `--framing-ccsds-scid`, `--framing-ccsds-vcid`,
`--framing-ccsds-frame-size`, `--framing-fprime-flight-frame-size`; the defaults of the first and the third
are read from the dictionary (`ComCfg.SpacecraftId`, `ComCfg.TmFrameFixedSize`). A CCSDS value that no frame
can have is refused at start: a spacecraft identifier above 1023, a virtual channel above 7, a TM frame above
65,535 bytes.

Flight software that frames as F Prime does (start word, length, packet, CRC-32) under another start word needs
no project binary: `--framing fprime --framing-fprime-start-word 0xDECAFBAD`, or in the configuration file

```toml
framing = "fprime"

[plugins.framing-fprime]
start-word = "0xDECAFBAD"
```

The word is four bytes, decimal or `0x` hexadecimal, and `0xDEADBEEF` unless given. It is the word sent and the
only one taken: a frame under another word is discarded as bytes without a start word. A frame that differs in
anything else (the length field, the checksum) is a framing layer of a project binary ([plugins.md](plugins.md)).

A link that drops is tried again every second. The GDS prints `link connected: <peer>` when the flight
software connects and `link disconnected` when that connection ends, and `stopped: the run is in <directory>`
as its last line after an ordinary stop. The header of the page and
`GET /api/v1/status` show its state and last error. The status also has the time data was last received
(`link.last_received`), and `fprime-gk files queue` prints it beside the link state; the page does not show it.

A link that connects and delivers no packet is most often framed otherwise than `--framing` says: after 1024
bytes discarded, or 8192 bytes received, on a connection that gave no packet a decoder decoded yet, the GDS
says so once, in its log and in the warnings of its status (in the second case the dictionary may be the
cause as well, and the warning names both). A packet no decoder could decode, on a connection that gave decoded
ones or after the warning above, is most often of another dictionary than the one given: the GDS says that once as well, in the same places.

### The configuration file

The options of the GDS can be set in a TOML file, `fprime-gk.toml` in the current directory or the one named
by `--config`: `dictionary`, `comm`, `framing`, `storage`, `logs`, `database`, `bind`, `read_only`, `no_page`,
`allowed_hosts` (the names of `--allow-host`, as a list) and, under `[plugins.<name>]`, the options of each
plugin. The options that say what one start does are of the command line only: `--deployment`, `--app`,
`--no-app`, `--replay`, `--open`. The command line wins over the file. A key that does not exist is refused by
name. Of an option given twice on the command line the last counts, `--config` included: one file is read.

A relative path in the file (`dictionary`, `logs`, `database`) is relative to the directory `fprime-gk` is
started in, as the same path on the command line is, not to the directory of the file.

```toml
dictionary = "build-artifacts/Linux/Ref/dict/RefTopologyDictionary.json"
comm = "tcp-server"
framing = "ccsds"
bind = "127.0.0.1:5000"
logs = "logs"
disabled_plugins = ["charts"]          # by the names `fprime-gk check` prints

[plugins.comm-tcp]                     # --comm-tcp-address
address = "127.0.0.1:50000"

[plugins.files]                        # --files-chunk-size
chunk-size = 512

[tab_order]                            # lowest first; the others keep their place
events = 5
```

`disabled_plugins`, `framing_layers` (an explicit list of framing layers, outermost first, instead of a
profile), `[tab_order]` and `max_body_bytes` exist in the file only. `max_body_bytes` is the largest body of
a request the API reads, 1048576 (1 MiB) by default; a larger one is answered 413, and with 0 every request
that has a body is. An upload of a file has its own limit. `framing_layers` is used instead of `framing` of the file;
`--framing` on the command line wins over both. A name of `[tab_order]` that is the tab of no plugin is
refused, with the names of the tabs. A subcommand of a plugin in `disabled_plugins` is refused, naming the
plugin.

## The page

One page, by default `http://127.0.0.1:5000`. Each tab is a plugin.

### Header

Two rows: the name of the page, `F´ GK`, with the state of the GDS, then the tabs. The tab shown is the
one filled with orange.

- **Run selector.** `Run N (live)` is what the GDS receives now. An older run of the database can be chosen:
  the page then shows the records and the dictionary of that run, read only. Nothing new arrives and nothing
  can be sent. Uplink, Downlink, Charts, Logs and Sequences work on the live GDS only; in a stored run each says
  so in place of its content. When the GDS is restarted, a page left open is loaded again on the new live run
  and says so, once, naming the run that is over; one that shows a stored run stays on it. What is pressed
  in the page before it learns of the restart is refused by the GDS and not sent.
- **GDS** and **Link** badges: whether the page reaches the GDS, and the state of the flight link (`connected`,
  `disconnected`, `disabled`) with its last error as a tooltip. The round light is green while records arrive.
  A GDS that runs but gives no answer within 3 s (frozen, or its machine overloaded) is shown `not answering`
  and the link `unknown`. The page gives each command of any tab 5 s: a GDS that had the request and could
  not write it to the link within that refuses it and does not send it later.
- **Counters** of the warning and fatal events received.
- **Status bar**, at the foot: the peer of the link, the storage state, the run the GDS writes, its last record
  (the last sequence number given, counted over all the runs of the database), the bytes and packets received,
  the decode problems, and the versions of the dictionary. It is about the GDS, also when a stored run is
  shown, and each of these reads `unknown` while the GDS does not answer.
- **Theme** switch, light or dark, remembered by the browser, and a button that opens the page in a new window.

### Tables

Every table is the same component:

- **Filter**: words separated by spaces must all be in the row, case ignored; `a -or- b` takes either.
- **Sort**: click a column title, or press Enter on it; again for the other direction, a third time for the
  order received. Ascending, a column has its empty cells, then its numbers by value (`-10`, `1.5`, `1e-7`,
  `0x1000a00`), then its other texts.
- **Pages** of 50, 200 or 1000 rows with `First`, `<`, `>`, `Last`.
- **Follow latest**: when set, the table stays on the newest rows. When cleared, the rows shown are held and
  the button counts what arrived since. A sorted table is held; setting `Follow latest` on it drops the sort,
  and the table returns to the order received.
- **Columns**: which columns are shown, remembered by the browser.
- **Export CSV**: the rows the filters keep, with the columns shown.

A `Clear` button empties the table of this browser; the records stay in the GDS. `Clear All` of the problems
of Advanced is remembered by the browser for that run: another GDS at the same address shows its own problems.

### Tabs

| Tab | What it does |
|---|---|
| Commanding | Choose a command from a list that a search box narrows; each argument has the input of its type (a select for an enumeration or a boolean, one input per member of an array or a structure) and a tooltip with its type. A value the type refuses is marked and nothing is sent. The history lists every command sent by any client, with its outcome; a row is sent again with `Resend`, whatever the form holds, or put back in the form with `Load`. The `Command String` shows the command of the form as one line and fills the form from a line typed there; a `"` or a `\` of a text is written with a `\` before it, and a line with more than the command takes is refused. |
| Events | The events received, coloured by severity, filtered by severity and component. |
| Channels | The latest sample of each channel, filtered by component. `Age` is how long ago it was received, by the clock of the GDS; a sample older than a minute is marked `stale`. `Show the last sample received`, ticked by default, shows every sample as it arrives; not ticked, a sample with an earlier flight time than the one shown is left out. An array or a structure opens into its members. A sample beyond a limit of the dictionary has the colour of the limit. `Edit View` keeps a list of channels to show, kept by the browser; `Load` reads their names from a file, one per line. |
| Uplink | Type the destination folder, add files, `Begin Uplink`. A file goes to the folder its row shows, the one typed when it was added. `Seconds between packets` holds the pause of the GDS (`--files-cooldown`, 0.05) and takes another, from 0 to 60, for the files uplinked from the page. The queue can be paused and resumed, a file canceled or removed; a file whose last packet is sent can no longer be canceled. A file is `finished` when the flight software confirms it ([the queue](#on-a-running-gds)). |
| Downlink | The files the flight software sent, with their progress; a finished file is downloaded from its row. A file that lost packets is failed and listed as `<name>.incomplete` ([Files](#logs-and-files-of-a-run)). |
| Sequences | An editor for command sequences with completion of command names and arguments; errors are listed with line and column as the text is written. In the editor Tab indents: `Esc` then `Tab` (or `Shift`+`Tab`) leaves it for the next (or the previous) control. `Uplink` builds the binary and uplinks it to `Uplink Directory`, a directory on board, `/seq` unless another is typed: the flight software must be able to write there, and a `Ref` run on a workstation is given a directory relative to where it runs, or the uplink fails with `FileOpenError`: `.` is the directory `Ref` runs in. The default is the one of the Python GDS page. `Run` sends the command that runs the sequence uplinked last; it is enabled once the uplink is accepted, before the file is on board: confirm the events of the uplink, listed under the editor, first. `Load` and `Save` read and write a file of the workstation. |
| Dictionaries | The commands, events, channels, parameters and other definitions of the dictionary of the run shown. |
| Charts | Channels plotted over time. With `History` (checked at first) a chart starts with the samples the GDS received during its data window, the newest 50,000 at most (the chart says so when there were more), then plots those that arrive; so does a chart of a loaded file, and a data window made wider is filled again. A chart shows the last 60 s: earlier samples, such as those of a channel that last changed ten minutes ago, are reached by zooming out or panning, and `Realtime (anchored)` shows every sample the chart holds. Without `History` a chart starts empty and plots the samples received from then on. Alt and the wheel zoom, Alt and a drag zoom on a selection, Shift and a drag pan; `Help` in the tab lists the keys and the time modes. `Save` and `Load` keep a set of charts in a file; a chart exports its samples as CSV and its picture as PNG. `Data Window` is the number of seconds of samples a chart keeps and starts with, 1 or more. In `Realtime`, when the flight time is not the time of day (a time base other than the workstation clock, or a time more than a minute from the clock of the GDS), the chart ends at its newest sample instead of the present and says so; a flight clock that steps back by more than the minute shown starts the chart again. `Earth Received Time` plots by the time of arrival. |
| Logs | The records as lines of text: one log per record kind, and `gk`, the records the GDS writes about itself (decode errors, discarded bytes, plugin faults, changes of the link state, and one line for each packet sent as given, `raw.sent`: every packet of a file uplink is one). The process log of `fprime-gk` is not here: it goes to the terminal. |
| Dashboard | A page of widgets laid out by a definition file: [dashboard.md](dashboard.md). |
| Advanced | Link and storage state with the link switch; the count of each record kind; the problems (discarded bytes, packets no decoder matches, decode errors, plugin faults, storage gaps) with the reason and the bytes; versions, plugins and runs. |
| Data Products | The data products found in the directory of `--data-products-dir`: the files named `*.fdp`, and `*.fdp.<n>`, the name a downlink takes when a file already has its own; a product opens decoded, and downloads as the file or as JSON. A product over `--data-products-max-bytes` (256 MiB) or with more records than `--data-products-max-records` (100,000) is listed with that error and is not decoded. |

## Subcommands

### On a running GDS

These reach the GDS at `--url` (default: the address of `--bind`). The GDS has 30 s to answer a request or to
open a stream of records. They follow no redirect: give `--url` the address of the GDS itself.

| Subcommand | Does |
|---|---|
| `fprime-gk events`, `fprime-gk channels` | Print events or channel samples as they arrive. `--history` starts with what is stored; `--no-follow` ends after it. `--timeout <seconds>` waits for one item and exits 1, with one line on standard error, when none came; `--timeout 0` does not wait and takes the item from what the GDS already holds, with `--history`. `--ids`, `--components` and `--search` filter (`--search` reads the text line, with `--json` too), `--json` prints records, `--list` prints the definitions, `--order received` prints in the order received (below). |
| `fprime-gk commands` | List the commands of the dictionary of the GDS; with `-d <dictionary>`, of that file, without a GDS. |
| `fprime-gk command-send <name> --arguments ...` | Send a command. A refusal (unknown name, wrong argument, link down) prints the reason on the error output, followed for a known command by its arguments and description, and exits 1. `--dry-run` prints the packet and sends nothing. `--deadline <seconds>` (10 at most, the default) is how long the GDS may take to write the command to the link: past it the command is refused and not sent later. `--wait [seconds]` waits for the outcome, see below. |
| `fprime-gk send-raw` | Send the bytes of `--hex-string` or `--bin-path` as one packet. Each group of `--hex-string` between spaces is a whole number of bytes (`"0x1 0x2"` is refused). `--bin-path` names a regular file of at most 256 MiB. |
| `fprime-gk file-uplink <file> <destination>` | Uplink a file and wait until the flight software confirms it: exit 0 for a file that is `finished`, 1 with the reason on the error output otherwise; without a destination it is a wrong usage, exit 2. `--file-uplink-cooldown <seconds>` is the pause between two packets of this file; `--files-cooldown` of the GDS (0.05) otherwise. |
| `fprime-gk files` | `upload`, `queue`, `pause`, `resume`, `cancel`, `list`, `download`: the uplink queue and the downlinked files. `files list --wait <name>` waits until the latest downlink of that name (the name of the file on the ground, or the destination the flight software gave) has ended and prints its line: exit 0 when it is `finished`, the file whole on the ground, 1 when it failed or when `--timeout <seconds>` (60) has passed. |
| `fprime-gk tui` | An interactive command line on a screen of three panes: [tui.md](tui.md). |

```
fprime-gk command-send CdhCore.cmdDisp.CMD_NO_OP --wait
fprime-gk command-send CdhCore.cmdDisp.CMD_NO_OP_STRING --arguments "hello"
fprime-gk events --history --no-follow
fprime-gk channels --timeout 10 --search CommandsDispatched
```

**Commands.** A command is named in full, as `fprime-gk commands` lists it (`Ref.cmdSeq.CS_RUN`); a name is
never completed. One that is not known is refused with the names that resemble it. An array or a structure is
one argument, written as JSON and quoted for the shell:
`--arguments '{"firstChoice":"ONE","secondChoice":"TWO"}'`, `--arguments '["ONE","TWO"]'`.

Without `--wait`, `command-send` ends when the command is written to the link. With `--wait [seconds]` (10
by default) it waits for the event by which the command dispatcher of the flight software says how that
command ended, prints it on one line (its record with `--json`) and exits 0 for `OpCodeCompleted`, 1 for
`OpCodeError`, for `InvalidCommand` (the flight software has no command of that opcode: the dictionary is
not its own) or when none came in time. When the command was sent and the wait fails after it, it also exits
1 and says `nothing was reported: <name> was sent, its outcome could not be followed: <why>`: the command
is on the link, do not send it again for that. The wait of the command that starts a downlink ends when the
flight software has taken the command, before the file is down: `files list --wait` waits for the file.

The flight software does not say which send an outcome belongs to: the event names the opcode only. So
`--wait` counts: the earlier sends of this command that no outcome answered yet take the next outcomes, in
order, and this send takes the one after. It is wrong when something the GDS does not record sends the same
command at the same time ([known limitations](known-limitations.md#commands-and-their-outcome)).

**Events and channels** are printed in the order of the flight times, as far as 1000 items reach.
`--order received` prints them in the order the GDS received them instead, the order of the page and of the
API; with `--timeout`, the one item is then the first received. The lines of `--json` are in the same order
as the text; `seq` of each gives the order of arrival.

**File uplink.** `fprime-gk file-uplink` waits as long as the uplink progresses, whatever the size of the
file, and prints `Uplinking '<name>': <n>%`; `--no-wait` queues the file and returns at once. The wait ends,
exit 1, when nothing progressed for 60 s and the pause between two packets; `--timeout <seconds>` is a limit
on the whole wait instead, progress or not. In both cases the message says that the file is still queued, or
still being sent: its uplink goes on, and `fprime-gk files queue` shows it.

A file of the queue starts when the flight software has answered for the one before, or 2 s after its last
packet without an answer (a deployment whose events are filtered, for one): such a file ends `sent`, not
`finished`. At most 100 files or 1 GiB wait in the queue; an upload beyond that is refused. When the link
drops, the file being sent fails and the queue is paused: it stays paused when the link is back, until
`fprime-gk files resume` or `Unpause` in the Uplink tab. When the GDS stops, the queue is not kept. What the
queue cannot tell is in [known limitations](known-limitations.md#uplink-queue).

### On files

| Subcommand | Does |
|---|---|
| `fprime-gk seqgen <sequence> [output]` | Build the binary of a command sequence. |
| `fprime-gk prm-write dat <json>`, `fprime-gk prm-write seq <json>` | Write parameter values as a parameter database file or as a sequence that sets them. |
| `fprime-gk prm-decode <dat>` | Decode a parameter database file (`--format json`, `text` or `csv`). |
| `fprime-gk dp decode`, `fprime-gk dp validate` | Decode a data product file to JSON; check its header and checksums. Without `--dictionary` both read the dictionary of the configuration file; `dp validate` guesses the size of the header when there is none, or with `--guess-size`. |
| `fprime-gk merge-dictionary <first> <second>` | Merge two dictionaries into one. |
| `fprime-gk export-logs --database <gk-run.db>` | Write `event.log`, `channel.log` and `command.log` of a stored run: [Text logs](#text-logs). |

Those that need the dictionary take `--dictionary` (`-d` for `prm-write`, `prm-decode` and `dp`, as in the
Python tools).

A sequence, built on the ground, uplinked and run by `Ref` (`CS_RUN` reads the file where the flight software
runs, so the destination is a path it can write):

```sh
cat > demo.seq <<'END'
; two commands, one second apart
R00:00:00 CdhCore.cmdDisp.CMD_NO_OP
R00:00:01 CdhCore.cmdDisp.CMD_NO_OP_STRING "from a sequence"
END
fprime-gk seqgen demo.seq --dictionary RefTopologyDictionary.json        # writes demo.bin
fprime-gk file-uplink demo.bin demo-fsw.bin
fprime-gk command-send Ref.cmdSeq.CS_RUN --arguments demo-fsw.bin BLOCK
```

Parameters, from values to a database file and back:

```sh
echo '{"Ref.wasmSeq": {"HOST_FUNCTION_TIMEOUT_SECS": 30.0}}' > prm.json
fprime-gk prm-write dat prm.json -d RefTopologyDictionary.json           # writes prm.dat
fprime-gk prm-write seq prm.json -d RefTopologyDictionary.json           # writes prm.seq, the commands that set them
fprime-gk prm-decode prm.dat -d RefTopologyDictionary.json -f text -o prm.txt
```

A sequence keeps a quoted text as it is written, with no escapes: `prm-write seq` refuses, with the name of
the parameter, a string that no quoted text gives (a line break, a `\` at its end, both `"` and `'`);
`prm-write dat` takes any string. `prm-decode` warns when a string of the file is not UTF-8: `prm-write` would
not write that value back unchanged.

A data product file, checked and decoded:

```sh
fprime-gk dp validate -b product.fdp -d RefTopologyDictionary.json
fprime-gk dp decode -b product.fdp -d RefTopologyDictionary.json -o product.json
fprime-gk dp decode -B files/downlink -d RefTopologyDictionary.json      # every *.fdp of a directory
```

Without `-d`, `dp decode` reads the dictionary of the configuration file. It refuses to write its JSON over
the product it reads: a product named `*.json` needs `-o`. `seqgen`, `prm-write` and `prm-decode` refuse
likewise an output that is the file they read (a sequence named `*.bin` needs its output named). `seqgen`
prints a refusal on the standard output and exits 1, as `fprime-seqgen` does; the other tools print theirs on
the error output.

`prm-decode prm.dat` writes `prm.json`, the name of the file `prm-write` reads: without `--output` it refuses
when that file exists, and replaces nothing. The size `seqgen` prints (`Sequence is 19 bytes`) is the one of
the records, as `fprime-seqgen` prints it: the file is 15 bytes longer, with its header and its checksum.

Two dictionaries into one (`--name`, `--prefix`, `--prefer-primary`, `--no-namespace` and `--namespace-all`
decide the names; `--help` lists them):

```sh
fprime-gk merge-dictionary First.json Second.json --output Merged.json
```

## A data product of Ref, end to end

`Ref` writes a data product to its own disk and sends it down as a file. The Data Products tab lists the
products of one directory, so that directory is made the one that receives downlinked files:

```sh
fprime-gk run --deployment <directory of Ref> --files-directory files --data-products-dir files/downlink
```

Then, from the Commanding tab or from another terminal:

```sh
fprime-gk command-send DataProducts.dpCat.BUILD_CATALOG
fprime-gk command-send Ref.dpDemo.Dp --arguments IMMEDIATE 10 PROC_TYPE_NONE
fprime-gk command-send DataProducts.dpCat.START_XMIT_CATALOG --arguments NO_WAIT False
```

1. `BUILD_CATALOG` has the catalog look at the products on board. Wait for the event
   `dpCat.CatalogBuildComplete`.
2. `Ref.dpDemo.Dp` writes one product with priority 10. Wait for the event `dpCat.DpFileAdded`, which names
   its file.
3. `START_XMIT_CATALOG` sends the products of the catalog down. The Downlink tab shows the transfer, and when
   it is finished the file is in `files/downlink/` and the product is in the Data Products tab, decoded.

## File transfer over CFDP

By default files are transferred with `Fw::FilePacket`, the protocol of `Svc.FileUplink` and
`Svc.FileDownlink`. A deployment built with `Svc.Ccsds.CfdpManager` in their place (the subtopology
`FileHandlingCfdp`) speaks CFDP (CCSDS 727.0-B-5) instead: choose `cfdp` for it, and only for it. The GDS does
not guess the protocol: when the dictionary has `cfdpManager` commands and no `fileDownlink` ones under
`fprime`, or the reverse under `cfdp`, it only warns once at start, in its log and in the warnings of its
status. The transfers are class 1 (unacknowledged); what is not supported is in
[known-limitations.md](known-limitations.md#cfdp).

### Configuration

```sh
fprime-gk run --deployment <directory> --files-protocol cfdp
```

```toml
[plugins.files]
protocol = "cfdp"
cfdp-ground-entity = 100
cfdp-flight-entity = 42
```

The options of the `files` plugin, `--files-<name>` on the command line and `<name>` under `[plugins.files]`:

| Option | Default | Meaning |
|---|---|---|
| `directory` | `files` in the directory of the run | Where uplinked and downlinked files are kept |
| `protocol` | `fprime` | `fprime` (`Fw::FilePacket`) or `cfdp` (CFDP class 1) |
| `chunk-size` | 256; 981 with `cfdp` | Bytes of file data per uplink packet. A size whose packet the framing does not carry is refused at start |
| `cooldown` | 0.05 | Seconds between two uplink packets, at most 60 |
| `timeout` | 20 | Seconds without progress after which a transfer fails, uplink or downlink |
| `max-upload-bytes` | 67108864 | Largest file accepted for uplink |
| `cfdp-ground-entity` | 100 | CFDP entity id of the ground: the source of an uplink, and the destination a downlink must name |
| `cfdp-flight-entity` | 42 | CFDP entity id of the flight software: the destination of an uplink |

The defaults of the two entity ids and of the chunk size with `cfdp` are those of `CfdpManager`
(`FileInDefaultDestEntityId`, `LocalEid`, `OutgoingFileChunkSize`).

### Uplink

The command, the Uplink tab and the routes are those of the other protocol:

```sh
fprime-gk file-uplink few.bin uplink-few.bin
```

The ground sends one Metadata PDU, the file data and one EOF PDU, then watches the events of `CfdpManager` for
5 s; the next file of the queue is sent meanwhile. `CfdpManager` receives at most five files at a time, so the
queue holds the next file back while five ended in the last 5 s.

Two things of the other protocol are refused: `Select Packets` (the `packets` of an upload) and the cancel
packet (`POST /files/uplink/cancel-packet`); the Uplink tab shows neither. An uplink is canceled in the queue;
the ground then sends an EOF PDU that says so.

### Downlink

There is no command-line tool or button that starts a downlink: the flight software is commanded to send the
file, and the Downlink tab and `fprime-gk files` show it as it arrives.

```sh
fprime-gk command-send FileHandlingCfdp.cfdpManager.SendFile --arguments 0 100 CLASS_1 KEEP 0 few.bin downlink/few.bin
```

The arguments are the CFDP channel, the destination entity (the ground: `cfdp-ground-entity`), the class, `KEEP`
or `DELETE` for the file on board, the priority, the source name and the destination name. The file is stored
under the destination name with `_` for each `/` (`downlink_few.bin` here; see
[Logs and files of a run](#logs-and-files-of-a-run)). `CLASS_1` must be asked for: a class 2 transfer is refused.
A PDU for another entity is reported as a problem (`fprime.file.problem`) and starts nothing.

The ground builds each file from the PDUs of one source entity and transaction, in whatever order they come and
with duplicates, and finishes it when the EOF PDU has come and size and checksum agree.
A PDU of a transfer that has ended is reported as a problem and starts nothing. A Metadata PDU is such a PDU
for 2 s after the end, and starts a new transfer after that: `CfdpManager` numbers its transactions from 1
again each time the flight software starts. The 64 transfers that ended last are remembered.

### States

| State | Uplink | Downlink |
|---|---|---|
| `queued` | Waiting in the queue | |
| `transferring` | PDUs are being sent | PDUs are being received |
| `finished` | `CfdpManager` reported `RxFileTransferCompleted` for the transaction | EOF received, size and checksum agree |
| `sent` | Every PDU is sent and no event about the transaction came within 5 s: nothing says the file arrived | |
| `failed` | `CfdpManager` reported `RxFileTransferFailed` or `RxTransactionLimitReached` for the transaction, or a fatal event; the link dropped; no PDU could be sent for `timeout` | No PDU for `timeout` while EOF or file data is missing; wrong size or checksum type; the Metadata and EOF PDUs give two sizes, in either order; class 2; the flight side ended the transfer with an error; the GDS stopped |
| `canceled` | Canceled in the queue while it was sent | The flight side canceled the transfer |
| `removed` | Taken out of the queue before it was sent | |

`fprime-gk file-uplink` exits 0 for `finished` only.

### When a PDU is lost

Class 1 has no retransmission: a transfer that lost a PDU is started again by the operator.

| Lost | Uplink | Downlink |
|---|---|---|
| File Data | `failed`: `CfdpManager` reports `RxCrcMismatch`, then `RxFileTransferFailed` | `failed` once no PDU came for `timeout`: `checksum is ..., the EOF PDU says ..., file data was lost` |
| EOF | `sent`; `CfdpManager` reports `RxInactivityTimeout` after its own timer (120 s) | `failed` once no PDU came for `timeout`: `no data for 20 s and no EOF PDU` |
| Metadata | `sent`: no file is written and no `RxFileTransferFailed` comes | `finished`: the name is not known, so the file is kept as `cfdp-<source entity>-<transaction>` and a problem says so |

The uplink column is what `Ref` did when the PDU was withheld; the partial file stays on board. A failed or
canceled downlink leaves no file on the ground.

`fprime-gk file-uplink` follows the state of its own transfer, so the events of other transfers do not end
it. After `finished` it prints `Flight software confirmed receipt: 'RxFileTransferCompleted' for '<name>'`;
after `sent`, `Error: no 'RxFileTransferCompleted' event received for '<name>'; uplink unconfirmed`, and
exits 1.

### On the wire

In both directions a PDU travels where an `Fw::FilePacket` would. The framing plugins do not look inside the
Space Packet; the `files` plugin puts the packet type before each PDU it sends and skips it on each it
receives. `fixtures/cfdp/` holds PDUs as `Ref` sent and received them.

| Layer | Content |
|---|---|
| Frame | TM frame down, TC frame up (profile `ccsds`) |
| Space Packet | APID 3, the one of file packets |
| Packet type | `FwPacketDescriptorType`, value `FW_PACKET_FILE` (3): 2 bytes unless the dictionary says otherwise |
| CFDP PDU | Metadata, File Data or EOF. The ground writes entity ids and transaction number in 4 bytes each, and starts its transaction numbers at the time of the start of the GDS; `Ref` writes them in the fewest bytes that hold them |

## Storage, runs and replay

Each start of `fprime-gk run` is a run. Records are stored as they are received, before anything is shown, each with
a sequence number.

- By default each run has its own database, `gk-run.db` in its run directory.
- `--database <file>` keeps one database across runs. The run selector of the page then offers the earlier
  runs, and `--storage-sqlite-keep-runs <n>` deletes, at start, the runs before the last `n`.
- `--storage memory` keeps the records in memory only (`--storage-memory-max-records`).
- `fprime-gk run --replay <database>` serves the runs of a database with no link and without writing to it, with
  the dictionary stored with its last run. The page and the API work as on a stored run: no run is labelled
  `(live)`, and Send Command and the tabs of the live GDS (Uplink among them) are not available.
  A command, a raw send, a file upload and the uplink queue are refused with 503 `read_only`:
  `this GDS replays a stored run (--replay or --read-only) and has no link`. `fprime-gk files list` and
  `files download` give the files of `files/downlink` beside the database, which are those the run downlinked
  when the database is the `gk-run.db` of a run directory; with `--database` or `--files-directory` in the run,
  give the replay the same `--files-directory`. A GDS can start on the database while it is replayed, and the
  replay then follows it, on Linux ([known-limitations.md](known-limitations.md#checks)).

About the database:

- Every commit is synchronised to the disk: what the status counts as stored survives a kill of the process
  and a power loss.
- The file is checked when it is opened, which takes time on a large one; `--replay`, `--read-only` and the
  start after a GDS that did not stop properly check more, and the log says
  `checking the database and its indexes`. A damaged file is refused by name and left as it is.
- A database of an earlier version of `fprime-gk` is copied to `<file>.bak`, then migrated; one of a later version
  is refused.
- The status reports the size of the database and the free space of its disk, and warns below
  `--storage-sqlite-min-free-mb`.
- A record waits for storage at most 2 s. After that storage is `failed` in the status and records are shown
  live, marked as not stored. When a commit succeeds again the state is `ok` and the gap is itself a record,
  listed under Problems in the Advanced tab; the gap records of the database cover every record that is not
  in it. The key `commit_timeout_ms` of the configuration file changes the 2 s (2000): 1 or more.
- A request that reads stored records waits 10 s at most for storage, then answers 503 `storage_failed`;
  the status, commanding and the streams of new records go on.

What a damaged database, a full or frozen disk and a killed GDS leave is in
[known-limitations.md](known-limitations.md#storage).

### Reading the database with SQL

`gk-run.db` is a SQLite file that any SQLite client reads, for a plot or an analysis of your own. Each record
is a row of the table `records`: `seq`, `run`, `ground_time` (microseconds since 1970, UTC), `kind`, `id`,
`flight_seconds`, `flight_microseconds`, and `body`, the body of the [record](api.md#records) as JSON text. This
plots one numeric channel of the last run against flight time, with `python3 plot.py <gk-run.db> <channel>`
(`float`, since an integer of 64 bits and a value that is not a number are stored as text):

```python
import sqlite3
import sys

import matplotlib.pyplot as plt

QUERY = """
SELECT flight_seconds + flight_microseconds / 1e6, json_extract(body, '$.value')
FROM records
WHERE kind = 'fprime.channel' AND run = (SELECT max(run) FROM runs) AND json_extract(body, '$.name') = ?
ORDER BY seq
"""
database = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
times, values = zip(*database.execute(QUERY, (sys.argv[2],)))
plt.plot(times, [float(value) for value in values])
plt.show()
```

- Open the file read-only (`mode=ro`), with its `gk-run.db-wal` beside it when there is one: a program that
  compacts the file or truncates its log during a run ends storage for that run
  ([known-limitations.md](known-limitations.md#storage)), and one that holds a write makes it lose records.
- On macOS no other process reads the database of a running GDS: read it once the GDS has stopped.
- The tables are those of this version and may change with another. The stable way to the same data is a
  GDS, `fprime-gk run --replay <gk-run.db>` for a run that has ended: `GET /api/v1/records`
  ([api.md](api.md#records)) and `fprime-gk channels --json --history --no-follow`.

## Logs and files of a run

With `--logs <directory>` (default `logs`) every run has its own directory, `<logs>/<start time>/`:

| File | Content |
|---|---|
| `gk-run.db` | The records, unless `--database` names another file |
| `raw.log` | The bytes received from and sent to the link, one line per read or write |
| `event.log`, `channel.log`, `command.log` | Once the GDS has stopped in order: one line per event, channel value and command sent (see below) |
| `app.log` | The output of the application started with `--app` or `--deployment` |
| `files/downlink/` | Downlinked files. The name is the path the flight software gives, without a leading `./` or `/` and with `_` for each `/` (`./DpCat/a.fdp` is `DpCat_a.fdp`); a name that would start with a dot takes a `_` before it |
| `files/uplink/` | Each file uploaded through the page or the API while it waits and is sent; removed when its uplink ends |

`--files-directory <directory>` keeps the files of every run in one place instead. The GDS writes its own
log to the terminal (standard error), not to a file.

### Text logs

`event.log`, `channel.log` and `command.log` have one line per record, in the columns of the files of the
same names of the Python GDS:

```
event.log     <time received, UTC>,<flight time>,<name>,<identifier>,<severity>,<text>
channel.log   <time received, UTC>,<flight time>,<name>,<identifier>,<value as displayed>
command.log   <time received, UTC>,,<name>,<opcode>,<arguments as JSON>

2026-12-22T19:52:26.744279Z,(2(0)-1797969145:830259),CdhCore.cmdDisp.NoOpStringReceived,16777224,ACTIVITY_HI,Received a NO-OP string=hello, you
2026-12-22T19:52:25.745207Z,(2(0)-1797969144:741671),FileHandling.prmDb.PrmFileLoadStatus,83898368,FAILED
2026-12-22T19:52:25.830209Z,,CdhCore.cmdDisp.CMD_NO_OP_STRING,16777217,{"arg1":"hello, you"}
```

A text is not quoted, so it may hold commas; a control character is written out (`\n`), so a record is one
line. `command.log` has the commands that were sent, not those refused.

- **A GDS that stops in order** (Ctrl-C, `SIGTERM`, the end of `--app`) writes the three files in the
  directory of its run, from the stored records, as its last act before it closes the database. Each is
  whole or absent, never cut short.
- **A GDS that is killed** (`kill -9`, out of memory, power loss) writes none. Neither does a stop that has
  no time left for them, after a very large run: the log then says
  `event.log, channel.log and command.log are not written`
  ([known limitations](known-limitations.md#storage)).
- **Afterwards**, `fprime-gk export-logs --database <gk-run.db>` writes them from what the database holds (keep
  `gk-run.db-wal` beside it after a kill), in the directory of the database or in `--output <directory>`, which
  it makes, for its last run or `--run <number>`. It starts no GDS; 1,000,000 records take about 9 s. In a
  database that holds several runs (`run --database` adds one), an export without `--run` replaces the files
  of the first run, beside the database, with those of the last, and says so on standard error:
  `run 2 was exported, the last of the 2 runs of the database: --run <number> exports another`.
- **During the run** they are not files: the Logs tab and `GET /api/v1/logs/<name>` make them from the
  stored records of the live run.
- A GDS started with `--replay` or `--read-only` writes none: nothing is written beside a database that is
  only read.

### Downlinked files

A downlink is written under `files/downlink/.partial/` until it ends, and takes its name in `files/downlink/`
only when it is finished: no packet is missing and the checksum agrees. What is left of one that does not finish:

| The downlink | Its file |
|---|---|
| Failed, and file packets were lost (a gap in their sequence indices that nothing filled), whatever ended it | Kept as `files/downlink/<name>.incomplete`, then `<name>.incomplete.1` and so on; `<name>` is cut to 240 bytes. The bytes that did not come are zeros, or missing at the end. The `reason` of the transfer names the file |
| Failed with no packet known to be lost (a wrong checksum, no data for `timeout`), in progress when the GDS stops, canceled by the flight software, or any over CFDP (its PDUs have no sequence index) | Removed |

## Scripting and integration tests

Everything the page does goes through the HTTP and WebSocket API ([api.md](api.md)). `fprime_groundkit` is that
API in Python, with the standard library alone ([python-client.md](python-client.md)); it talks to a GDS that
is already running. Integration tests take the fixture `fprime_test_api`, as with the Python GDS:

```python
def test_noop(fprime_test_api):
    fprime_test_api.send_and_assert_command("CdhCore.cmdDisp.CMD_NO_OP", max_delay=5)
    fprime_test_api.assert_event("CdhCore.cmdDisp.NoOpReceived", timeout=5)
```

```sh
pip install pytest          # the fixture comes with the package: see Installing
pytest --groundkit-url http://127.0.0.1:5000 --dictionary RefTopologyDictionary.json
```

Where the Python GDS is installed too, add `-p no:fprime_test_api`: without it the fixture is the one of the
Python GDS ([both in one environment](python-client.md#with-the-python-gds-in-the-same-environment)).

## An AI agent as operator

`fprime-gk skill` prints a `SKILL.md` file ([Agent Skills](https://agentskills.io/specification)) that tells an
AI agent how to operate a GDS with the subcommands and the API: nothing in it needs this repository. It is the
text of the version that prints it; it reads no configuration and needs no GDS. Redirect it to where the agent
reads its skills, and again after an update:

```sh
mkdir -p ~/.agents/skills/fprime-groundkit
fprime-gk skill > ~/.agents/skills/fprime-groundkit/SKILL.md
```

Several agents read `~/.agents/skills/` or `.agents/skills/` of a project; others have their own directory, such
as `~/.claude/skills/`. In a checkout of this repository the file is already at
`.agents/skills/fprime-groundkit/SKILL.md`.

## A project binary

A project that needs its own framing, adapter, decoder, tab or subcommand builds its own GDS: the stock
plugins, minus those it does not want, plus its own, in one `main` of a few lines. Nothing is loaded at run
time. The binary has the command line of `fprime-gk`, with the options and subcommands of its plugins, and
`<binary> check` prints what it is made of. [plugins.md](plugins.md) explains how each kind of plugin is
written, following [`examples/custom-gds`](../examples/custom-gds), a complete project. Without a build, a
stock plugin is left out with `disabled_plugins` and the tabs are ordered with `[tab_order]` of the
configuration file.
