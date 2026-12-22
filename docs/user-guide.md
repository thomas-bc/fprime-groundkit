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

The package is not on PyPI, which makes three things less convenient:

- `pip install fprime-groundkit` finds nothing, and `pip install -U` finds no newer version. To upgrade, change the
  version in the address (it is there twice) and the hashes.
- pip does not choose the wheel of the platform: the address does.
- A package that lists `fprime-groundkit` among its dependencies installs only where the lines above are given too.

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
whose `build-artifacts` holds exactly one deployment. `<name>` is the name F Prime gives the build, which for a
deployment in a namespace is not the name of its source directory: `HiNamespace_FirstDeployment` for
`HiNamespace/FirstDeployment`; for a directory that is no deployment, the error names the deployments beside
it. The dictionary is the `*Dictionary.json` of `dict/`, the
application the one executable file of `bin/`: others, as the `PrmDb.dat` an application run there saves, are left out.

In a directory of an F Prime project whose deployment was built, `fprime-gk run` alone does the same, as
`fprime-gds` does: with no `--deployment`, no `--dictionary` and no `dictionary` in the configuration, the
deployment is looked for from the current directory. It is the current directory when that is a build artefact
directory; otherwise the one deployment under the `build-artifacts` of the nearest directory above that has
one, and of several the one whose name is the path of the current directory in the project
(`HiNamespace_FirstDeployment` in `HiNamespace/FirstDeployment`), from that directory only. A line names
what was found. When none or more than one fits, nothing starts and the error names the directories found and
the option to give.
`settings.ini` is not read: a project that installs elsewhere than `build-artifacts` gives `--deployment`.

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

`fprime-gk check` takes the same options, except `--open` and `--replay`. It prints what would start (dictionary
and the size of the packet type field it gives, application and the directory it runs in, adapter, framing,
storage, server address, plugins and their options, record kinds, plugin routes, tabs, subcommands) and starts
nothing. It refuses an address of `--bind` that `run` cannot read, in the words of `run`; it does not listen,
so a port that is held passes. It refuses as well what `run` refuses before it opens the link, in the words
of `run`: an application that cannot be started, a `--database` that cannot be opened or made, a `--logs` that
cannot be made. It makes and changes no file to find out, so what only a start shows passes: a database that
is damaged or in use.

The `fprime-gds.yml` of a project is not read. When `run` or `check` finds one (in the directory it is started
from, in the source directory of the deployment given, or in the project directory) that sets the link
(client or server, adapter, address, framing, `no-app`), it prints one line with the options that do the
same, without those already given and those that are what `fprime-gk` does anyway (`--framing ccsds`,
`--comm tcp-server`, the address `127.0.0.1:50000`):

```text
notice: /home/me/led-blinker/LedBlinker/LedBlinkerDeployment/fprime-gds.yml is not read; the same with fprime-gk: --comm tcp-client
```

`-d` is the short form of `--dictionary` on every subcommand that takes a dictionary.

A dictionary is refused, with a message naming the file and the place, when its types are larger than what
is accepted. A type that contains other types counts each of them, down to the integers, at each use:

| Limit | Message |
|---|---|
| One type expands to at most 100,000 types | `expands to more than 100000 types` |
| All the types, command and event arguments and channels of the dictionary expand to at most 1,000,000 types together (the dictionary of `Ref`: 1,857); so do its data product records, counted apart | `the dictionary expands to more than 1000000 types in all` |

For instance `error: configuration: dictionary Big.json: telemetryChannels[9]: member m7: in A: member m992:
the dictionary expands to more than 1000000 types in all`. The limits are not options. They hold for every
subcommand that reads a dictionary, and for the dictionary stored in a database: `--replay` of a database
whose dictionary is beyond them does not start.

When an address cannot be listened on because another program holds its port, often a GDS that is still
running, the message says so and names the option that gives another address: `--bind` for the page and the
API, `--comm-tcp-address` or `--comm-udp-recv-port` for the link.

### The flight application

With `--deployment` or `--app` the application is started once the link listens, with
`-a <host> -p <port>` of `--comm-tcp-address` when the adapter is `tcp-server` (the application connects there)
or `tcp-client` (the application listens there), and with no argument otherwise.
It runs in the directory `fprime-gk run` is started from, which `check` and the log at startup name: the files
it writes are there, and a relative destination of a file uplink is relative to it. Start `fprime-gk run` from
a directory kept for that.
It runs in a process group of its own. What it started is ended with it, so `--app` may name a script that
starts the flight software. Ctrl-C in the terminal reaches the GDS alone, not the application: the GDS stops
it once the link is stopped, as for the other signals.
A GDS that only reads a database (`--replay`, `--read-only`, `read_only` in the file) has no link: it refuses
`--app`, and `--deployment` without `--no-app`.
What it prints is in `app.log` of the run directory. If it ends, the GDS says so in its log and keeps running:
`application` of `GET /api/v1/status` has its exit code or signal, and the header of the page says
`application ended` beside the link state.
Ctrl-C, SIGTERM, SIGHUP (the terminal is closed) or SIGQUIT stops the link, stores what was accepted, then asks the application to end and kills it after 2 s. The whole stop has 5 s: when it is not finished by then (a storage that is slow to write what is left, plugin code that blocks) the GDS exits all the same, kills the application and logs how many records were not written; it waits half a second more for that line when its log is not read.
A GDS that a script started in the background (`fprime-gk run ... &`) is started by the shell ignoring SIGINT,
as any such process is: `kill -INT <pid>` does not stop it. Stop it with SIGTERM (`kill <pid>`), which does
all of the above.

Without them, start the flight software by hand: with the defaults the GDS listens on `127.0.0.1:50000`.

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

The `udp` adapter takes each datagram from its socket as it arrives and holds up to 16 MiB of them for the
link: flight software that sends a file as one burst would otherwise fill the buffer of the socket, and the
datagrams that do not fit there are dropped. A datagram lost before it reaches this machine is still lost: a
file downlink that misses one is reported as failed.

The three `udp` options are the two addresses of a flight software that uses `Drv.Udp`. `--comm-udp-address` is
where the GDS sends: the address the flight software receives on (`configureRecv`). `--comm-udp-recv-address`
and `--comm-udp-recv-port` are where the GDS listens: the address the flight software sends to
(`configureSend`). A topology that takes the defaults of the GDS when started with `-a 127.0.0.1 -p 50000`:

```cpp
// Top/<Deployment>Topology.cpp, where a deployment made for TCP has comDriver.configure(hostname, port)
comDriver.configureRecv(state.hostname, state.port);                        // --comm-udp-address 127.0.0.1:50000
comDriver.configureSend(state.hostname, static_cast<U16>(state.port + 1));  // --comm-udp-recv-port 50001
```

with `instance comDriver: Drv.Udp` in `Top/instances.fpp`. `fprime-util new --deployment` of F Prime v4.4.2
offers TcpClient, TcpServer and UART: a UDP deployment is a TCP one with these lines changed.

UDP has no connection: with `--comm udp` the link state is `connected` as soon as the GDS has its sockets,
whether or not a flight software runs, and stays so when it stops. A command sent then leaves the GDS and
gets no answer. That data arrives is read from `link.last_received` of `GET /api/v1/status`, the time of the
last bytes taken from the link (`null` before the first), and from the channels and events themselves.

`--comm-uart-device` is opened as it is named, without a look at the list of serial ports of the system: a
pseudo-terminal works (`/dev/pts/3`, or the link `socat` makes with
`socat pty,raw,echo=0,link=fsw pty,raw,echo=0,link=gds`), where `fprime-gds` needs `--uart-skip-port-check`. A
device that is absent at start or goes away is tried again every second like any link. A pseudo-terminal has
no line speed, so a wrong `--comm-uart-baud` does not show on one; a rate the system does not have is refused
at start with the list of those it has.

The framing profile must be the one of the flight software. The stock `Ref` uses CCSDS, the default. The
frame sizes and identifiers are options: `--framing-ccsds-scid`, `--framing-ccsds-vcid`,
`--framing-ccsds-frame-size`, `--framing-fprime-flight-frame-size`. A CCSDS value that no frame can have is
refused at start, from the option, or from the dictionary (`ComCfg.SpacecraftId`, `ComCfg.TmFrameFixedSize`)
when the profile is `ccsds`: a spacecraft identifier above 1023, a virtual channel above 7 (the TM frame of
CCSDS 132.0-B carries 0 to 7, the TC frame of CCSDS 232.0-B 0 to 63, and the one value is used in both
directions), a TM frame above 65,535 bytes.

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

The dictionary is the JSON dictionary F Prime builds from v3.5 on; the XML dictionary of an older version is
not read. Flight software before v4.0 takes `--framing fprime`, and its packet type field is 4 bytes: the GDS
uses that size when the `frameworkVersion` of the dictionary is a version 3 and the dictionary does not define
`FwPacketDescriptorType`.
A dictionary of F Prime v3 holds none of the types of the project configuration, so a v3 project that changed
`FwPacketDescriptorType` in its `FpConfig.h` says so by adding the definition to `typeDefinitions` of the
dictionary file it gives the GDS (here 2 bytes); a definition in the dictionary is always the one used:

```json
{"kind": "alias", "qualifiedName": "FwPacketDescriptorType",
 "type": {"name": "U16", "kind": "integer", "size": 16, "signed": false},
 "underlyingType": {"name": "U16", "kind": "integer", "size": 16, "signed": false}}
```

`fprime-gk check` prints the size of the field and where it comes from. With the wrong size the link connects
and every packet is stored as `gds.unknown_packet`.

A link that drops is tried again every second. The GDS prints `link connected: <peer>` when the flight
software connects and `link disconnected` when that connection ends, and `stopped: the run is in <directory>`
as its last line after an ordinary stop. The header of the page and
`GET /api/v1/status` show its state and last error. The status also has the time data was last received
(`link.last_received`), and `fprime-gk files queue` prints it beside the link state; the page does not show it.

A link that connects and delivers no packet is most often framed otherwise than `--framing` says: after 1024
bytes discarded, or 8192 bytes received, on a connection that gave no packet a decoder decoded yet, the GDS
says so once, in its log and in the warnings of its status (in the second case the dictionary may be the
cause as well, and the warning names both).

With CCSDS framing, a TM frame count or a Space Packet sequence count that does not follow the one before it
tells of frames or packets lost, repeated or out of order. Each is a `gds.sequence_gap` record of the run,
with the count received and the one expected in its `reason` (`GET /api/v1/records?kind=gds.sequence_gap`,
the `gds` log), and `sequence_gaps` of the status counts them. Nothing is dropped or put back in order for
it; the first frame, and the first packet of an application identifier, of a connection follow none.
F Prime keeps one count per application identifier for both directions (`Svc.Ccsds.ApidManager`): after a
packet it received, the next one it sends goes on from that count. So a Space Packet whose count follows one
the GDS sent on its identifier is no gap (a file sent up between two downlinks), which also hides a loss that
happens to end on such a count. A count that stays the same packet after packet is recorded once.
A TM frame received twice is kept twice, as by the Python GDS: each record of it is there two times with
the same flight time, beside the `gds.sequence_gap` records that end with `(repeated or out of order)`.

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
  so in place of its content. When the GDS is restarted, with or without `--database`, a page left open is
  loaded again on the new live run and says so, once, naming the run that is over with the time it started
  (without `--database` the new run is run 1 as well): the notice goes with `Dismiss`, when the page is loaded
  again or another run is chosen, and is not in a window opened from the page. One that shows a stored run
  stays on it. What is pressed in the page before it learns of the restart is refused by the GDS and not
  sent. An address that names a run the database does not hold says so; the run selector offers the runs it
  holds.
- **GDS** and **Link** badges: whether the page reaches the GDS, and the state of the flight link (`connected`,
  `disconnected`, `disabled`) with its last error as a tooltip. The round light is green while records arrive.
  A GDS that runs but gives no answer within 3 s (frozen, or its machine overloaded) is shown `not answering`
  and the link `unknown`. A command pressed meanwhile says after 5 s that the GDS did not answer: whether it
  was sent is not known until the GDS answers again and the history lists it or not. The page gives each
  command of any tab 5 s: a GDS that had the request and could not write it to the link within that refuses it and
  does not send it later.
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
| Commanding | Choose a command from a list that a search box narrows; each argument has the input of its type (a select for an enumeration or a boolean, one input per member of an array or a structure) and a tooltip with its type. A value the type refuses is marked and nothing is sent. The history lists every command sent by any client, with its outcome; a row is sent again with `Resend`, whatever the form holds, or put back in the form with `Load`. The `Command String` shows the command of the form as one line and fills the form from a line typed there; a `"` or a `\` of a text is written with a `\` before it. A line with more than the command takes (an argument, an element of an array, a member the structure does not have) is refused and nothing is sent. A float is shown in its field as it is sent (`+1.5` as `1.5`); `inf` and `nan`, which the field cannot show, mark it and are not sent. `Resend` and `Send Command` wait for the answer of the GDS before they send again. |
| Events | The events received, coloured by severity, filtered by severity and component. |
| Channels | The latest sample of each channel, filtered by component. `Age` is how long ago it was received, by the clock of the GDS (read from its answers about every second, to the second); a sample older than a minute is marked `stale`. `Show the last sample received`, ticked by default, shows every sample as it arrives; not ticked, a sample with an earlier flight time than the one shown is left out. An array or a structure opens into its members. A sample beyond a limit of the dictionary has the colour of the limit. `Edit View` keeps a list of channels to show; `Load` reads their names from a file, one per line, and a file without a name is no view: every channel is listed. The view is kept by the browser; a kept value that is not a list of names is no view either. When the latest values cannot be read as the tab is first shown, the tab says so and shows the samples received from then on. |
| Uplink | Type the destination folder, add files, `Begin Uplink`. A file goes to the folder its row shows, the one typed when it was added. `Seconds between packets` holds the pause of the GDS (`--files-cooldown`, 0.05) and takes another, from 0 to 60, for the files uplinked from the page. The queue can be paused and resumed, a file canceled or removed; a file whose last packet is sent can no longer be canceled, and a file name with a control character is refused. With file packets, a file uplinked over a longer one on board keeps the end of the old one and is still reported received, because the flight software (`Svc.FileUplink`) does not empty the destination: remove the file on board first, or use [CFDP](#file-transfer-over-cfdp). A file is `finished` when the flight software confirms it; the next file of the queue starts after that answer, or 2 s after the last packet without one. A file that fails after its first packet is followed by a cancel packet, and the next file starts when the flight software reports `UplinkCanceled`, or after 2 s. |
| Downlink | The files the flight software sent, with their progress; a finished file is downloaded from its row. A file that lost packets is failed and listed as `<name>.incomplete` ([Files](#logs-and-files-of-a-run)). |
| Sequences | An editor for command sequences with completion of command names and arguments. Enter takes the entry chosen in the completion list, and starts a new line when that entry is already written in full. Errors are listed with line and column as the text is written. In the editor Tab indents: `Esc` then `Tab` (or `Shift`+`Tab`) leaves it for the next (or the previous) control. `Uplink` builds the binary and uplinks it to `Uplink Directory`, a directory on board, `/seq` unless another is typed: the flight software must be able to write there, and a `Ref` run on a workstation is given a directory relative to where it runs, or the uplink fails with `FileOpenError`. It says when the file only waits in the queue (the queue is paused, or the link is not connected); `Run` sends the command that runs the sequence uplinked last. `Run` is enabled once the uplink is accepted, before the file is on board: confirm the events of the uplink, listed under the editor, first. It is disabled again when the flight software says that it could not open, write or check the file, until a file is received there. `Load` and `Save` read and write a file of the workstation. |
| Dictionaries | The commands, events, channels, parameters and other definitions of the dictionary of the run shown. |
| Charts | Channels plotted over time. A chart starts empty and plots the samples received from then on: what is stored is not plotted. Alt and the wheel zoom, Alt and a drag zoom on a selection, Shift and a drag pan; `Help` in the tab lists the keys and the time modes. `Save` and `Load` keep a set of charts in a file; a chart exports its samples as CSV, with each value as its record gives it, and its picture as PNG. `Data Window` is the number of seconds of samples a chart keeps, 1 or more: another value is refused and the field shows the window kept. In `Realtime`, when the flight time is not the time of day (a time base other than the workstation clock, or a time more than a minute from the clock of the GDS), the chart ends at its newest sample instead of the present and says so. A sample earlier than the newest one by more than the minute the axis shows is of a flight clock that stepped back (flight software that started again with an earlier time): the chart starts again from it and drops the samples of before, which `Export Data` then no longer holds; a smaller step back, as of two samples that arrive out of order, keeps them. `Earth Received Time` plots by the time of arrival, which such a step does not change. |
| Logs | The records as lines of text: one log per record kind, and `gds`, the records the GDS writes about itself (decode errors, discarded bytes, plugin faults, changes of the link state, and one line for each packet sent as given, `raw.sent`: every packet of a file uplink is one). The process log of `fprime-gk` is not here: it goes to the terminal. |
| Dashboard | A page of widgets laid out by a definition file: [dashboard.md](dashboard.md). |
| Advanced | Link and storage state with the link switch; the count of each record kind; the problems (discarded bytes, packets no decoder matches, decode errors, plugin faults, storage gaps, sequence gaps) with the reason and the bytes; versions, plugins and runs. |
| Data Products | The data products found in the directory of `--data-products-dir`: the files named `*.fdp`, and `*.fdp.<n>`, the name a downlink takes when a file already has its own; a product opens decoded, and downloads as the file or as JSON. A product over `--data-products-max-bytes` (256 MiB) or with more records than `--data-products-max-records` (100,000) is listed with that error and is not decoded. |

## Subcommands

### On a running GDS

These reach the GDS at `--url` (default: the address of `--bind`). The GDS has 30 s to answer a request or to open a
stream of records; an upload has in addition the time the GDS gives its body
([api.md](api.md#the-stream)).
They follow no redirect: an address that answers 301, 302, 303, 307 or 308 is an error that names where it
redirects to, and nothing is sent again. Give `--url` the address of the GDS itself.

| Subcommand | Does |
|---|---|
| `fprime-gk events`, `fprime-gk channels` | Print events or channel samples as they arrive. They wait for a slow reader (`\| less`) and Ctrl-C ends the command at once. `--history` starts with what is stored, `--timeout` waits for one item and exits 1 when none came (`--timeout 0` does not wait: it takes the item from what the GDS already holds, which `--history` includes; a negative value is refused), with `--history --no-follow` it waits for nothing and exits 1 when no stored item matched (without `--timeout`, `--history --no-follow` exits 0 whatever it printed); `--ids`, `--components` and `--search` filter (`--search` reads the text line, with `--json` too), `--json` prints records, `--list` prints the definitions. |
| `fprime-gk commands` | List the commands of the dictionary of the GDS; with `-d <dictionary>`, of that file, without a GDS. |
| `fprime-gk command-send <name> --arguments ...` | Send a command. A refusal (unknown name, wrong argument, link down) prints the reason on the error output, followed for a known command by its arguments and description, and exits 1. `--dry-run` prints the packet and sends nothing. `--deadline <seconds>` (10 at most, the default) is how long the GDS may take to write the command to the link: past it the command is refused and not sent later. `--wait [seconds]` waits for the outcome, see below. |
| `fprime-gk send-raw` | Send the bytes of `--hex-string` or `--bin-path` as one packet. Each group of `--hex-string` between spaces is a whole number of bytes (`"0x1 0x2"` is refused). `--bin-path` names a regular file of at most 256 MiB: a pipe or a device is refused, so is `/dev/stdin` unless it is redirected from a file. |
| `fprime-gk file-uplink <file> <destination>` | Uplink a file and wait until the flight software confirms it. A file that is not there, a value the GDS refuses and an uplink that failed, was not confirmed, stopped progressing or did not end in `--timeout` print the reason on the error output and exit 1; without a destination it is a wrong usage, exit 2. `--file-uplink-cooldown <seconds>` is the pause between two packets of this file; `--files-cooldown` of the GDS (0.05) otherwise. |
| `fprime-gk files` | `upload`, `queue`, `pause`, `resume`, `cancel`, `list`, `download`: the uplink queue and the downlinked files. `files list --wait <name>` waits until the latest downlink of that name (the name of the file on the ground, or the destination the flight software gave) has ended and prints its line: exit 0 when it is `finished`, the file whole on the ground, 1 when it failed or when `--timeout <seconds>` (60) has passed. A downlink that started before the last command of the run that names the file (an earlier one to the same name) is not the one waited for. The wait of the command that starts a downlink ends when the flight software has taken the command, before the file is down. |
| `fprime-gk repl` | An interactive prompt: [repl.md](repl.md). |
| `fprime-gk tui` | The same prompt on a screen of three panes: [tui.md](tui.md). |

A command is named in full, as `fprime-gk commands` lists it (`Ref.cmdSeq.CS_RUN`); a name is never completed.
One that is not known is refused with the names that resemble it, first the one command it is the end of.
An array or a structure is one argument, written as JSON and quoted for the shell:
`--arguments '{"firstChoice":"ONE","secondChoice":"TWO"}'`, `--arguments '["ONE","TWO"]'`.

`fprime-gk file-uplink` waits as long as the uplink progresses, whatever the size of the file; `--no-wait`
queues the file and returns at once. The wait ends, exit 1, when nothing progressed for 60 s and the pause
between two packets: no byte of the file sent, no change of its state and, while it waits behind others, no
byte of a file before it. `--timeout <seconds>` is a limit on the whole wait instead, progress or not. In both
cases the message says that the file is still queued, or still being sent: its uplink goes on, and
`fprime-gk files queue` shows it. While it waits it prints `Uplinking '<name>': <n>%`
for each new percentage on a terminal, and at most once a second when its output is a pipe or a file.

A file of the queue starts when the flight software has answered for the one before. When the flight software
sends no `FileReceived` (a deployment whose events are filtered, for one), each file starts up to 2 s after
the one before. Such a file ends `sent`, and the next `FileReceived` or refusal that names its destination is
taken as its late answer: it says nothing of a later file sent there
([Known limitations](known-limitations.md#uplink-queue)). A refusal that comes after the receipt of a file,
until 2 s after its end packet or until the next file starts, makes that file `failed`.

When the GDS stops, the file being sent is canceled, as a pause does, and nothing is sent of the files that
wait: the queue is not kept, so they are uploaded again after the next start.

When the link drops, the file being sent fails and the queue is paused. It stays paused when the link is back,
until `fprime-gk files resume` or `Unpause` in the Uplink tab: a file queued meanwhile is not sent, and
`fprime-gk file-uplink` ends after 60 s without progress, or at its `--timeout`, and says that the queue is paused. `fprime-gk files queue` and the
Uplink tab say `paused`.

Without `--wait`, `command-send` ends when the command is written to the link. With `--wait [seconds]` (10
by default) it waits for the event by which the command dispatcher of the flight software says how that
command ended, prints it on one line (its record with `--json`) and exits 0 for `OpCodeCompleted`, 1 for
`OpCodeError`, for `InvalidCommand` (the flight software has no command of that opcode: the dictionary is
not its own) or when none came in time. When the command was sent and the wait fails after it (the GDS
stops, or cannot be read), it also exits 1 and the error output says so:
`nothing was reported: <name> was sent, its outcome could not be followed: <why>`. The command is on the
link: do not send it again for that.
`--wait` reads stored records to count the earlier sends: when storage refuses that read before the send
(503 `storage_failed`), the command is not sent and the refusal says so.

The flight software does not say which send an outcome belongs to: the event names the opcode only. So
`--wait` counts. Of the sends of this command that the GDS recorded in the time of the wait before this one
(by its clock: one recorded with a later time, before the clock was put back, is not counted),
those that no outcome answered yet take the next outcomes, in order, and this send takes the one after. It is
wrong when something the GDS does not record sends the same command at the same time (a sequence on board,
another ground system), or when an earlier send that is still counted was lost and is never answered.
The outcome is read from a stream opened before the send, so it is found while storage has failed too
(the record then says `"stored": false`); the earlier sends are counted from what is stored.
The GDS numbers a send once it is written to the link, so an outcome can have a number before the one of
its send: the outcomes are read from the last record made before the send, not from the record of the send.

```
fprime-gk command-send CdhCore.cmdDisp.CMD_NO_OP
fprime-gk command-send CdhCore.cmdDisp.CMD_NO_OP_STRING --arguments "hello"
fprime-gk events --history --no-follow
fprime-gk channels --timeout 10 --search CommandsDispatched
```

`events` and `channels` print in the order of the flight times, as far as 1000 items reach: the stored history is
printed while it is read, so an item that arrived after more than 1000 printable items of later flight times
is printed after them. With `--json`, `seq` gives the order of arrival.

### On files

| Subcommand | Does |
|---|---|
| `fprime-gk seqgen <sequence> [output]` | Build the binary of a command sequence. |
| `fprime-gk prm-write dat <json>`, `fprime-gk prm-write seq <json>` | Write parameter values as a parameter database file or as a sequence that sets them. |
| `fprime-gk prm-decode <dat>` | Decode a parameter database file (`--format json`, `text` or `csv`). |
| `fprime-gk dp decode`, `fprime-gk dp validate` | Decode a data product file to JSON; check its header and checksums. Without `--dictionary` both read the dictionary of the configuration file; `dp validate` guesses the size of the header when there is none, or with `--guess-size`. |
| `fprime-gk merge-dictionary <first> <second>` | Merge two dictionaries into one. |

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

A sequence keeps a quoted text as it is written, with no escapes. `prm-write seq` writes a string between
the quotes that give it back, and refuses, with the name of the parameter, a string that no quoted text
gives: one with a line break, with a `\` at its end, or with both `"` and `'`. `prm-write dat` takes any
string. `prm-decode` warns on the error output, with the name of the parameter, when a value of the file has
no exact JSON, as a string that is not UTF-8 (shown with U+FFFD): `prm-write` would not write that value
back unchanged.

A `.dat` file starts as the `Svc::PrmDb` of the F Prime version of the dictionary (its `frameworkVersion`)
reads and writes it:

| F Prime | Start of the file |
|---|---|
| Before v4.2 | The first record: no checksum |
| v4.2 | The checksum of the records in the byte order of the processor of the flight software. `prm-write` writes it little-endian; `prm-decode` takes either order |
| v4.3 and newer, or a version that is not a number | The checksum of the records, big-endian |

A development build between two releases names itself by the release before it and a count of commits
(`v4.2.0-719-g921de8e2bc`): the checksum is there from `v4.1.1-47` and big-endian from `v4.2.0-7`.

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
not guess the protocol from what it receives. It only gives a hint: when the dictionary has commands of an
instance named `cfdpManager`, none of `fileDownlink`, and the protocol is `fprime`, it says so once at start, in
its log and in the warnings of its status; likewise for `cfdp` with a dictionary that has `fileDownlink`
commands and none of `cfdpManager`. A deployment that names its instances otherwise gets no hint.
The transfers are class 1 (unacknowledged); what is not supported is in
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
packet (`POST /files/uplink/cancel-packet`). An uplink is canceled in the queue; the ground then sends an EOF
PDU that says so.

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
receives.

| Layer | Content |
|---|---|
| Frame | TM frame down, TC frame up (profile `ccsds`) |
| Space Packet | APID 3, the one of file packets |
| Packet type | `FwPacketDescriptorType`, value `FW_PACKET_FILE` (3): 2 bytes unless the dictionary says otherwise (4 for a dictionary of F Prime v3) |
| CFDP PDU | Metadata, File Data or EOF |

The Metadata PDU of a downlink of the 11 bytes of `few.bin`, as `Ref` sent it (`fixtures/cfdp/`). It writes
entity ids and transaction number in the fewest bytes that hold them:

```
00 03 c0 00 00 27      Space Packet: TM, APID 3, unsegmented, count 0, 40 bytes of data
00 03                  packet type: FW_PACKET_FILE
24                     CFDP version 1, file directive, toward the receiver, unacknowledged, no CRC, 32-bit sizes
00 1f                  31 bytes follow the header
00                     entity ids of 1 byte, transaction number of 1 byte, no segment metadata
2a 02 64               source entity 42, transaction 2, destination entity 100
07                     directive: Metadata
00                     closure not requested, modular checksum
00 00 00 0b            file size 11
07 "few.bin"           source name
10 "downlink/few.bin"  destination name; no options
```

The EOF PDU of an uplink of the same file, as the ground sent it. It writes entity ids and transaction number
in 4 bytes each, and starts its transaction numbers at the time of the start of the GDS:

```
20 44 04 28 00         TC frame header
10 03 c0 02 00 1b      Space Packet: TC, APID 3, unsegmented, count 2, 28 bytes of data
00 03                  packet type: FW_PACKET_FILE
24 00 0a               as above; 10 bytes follow the header
33                     entity ids of 4 bytes, transaction number of 4 bytes
00 00 00 64            source entity 100
6b 29 e0 97            transaction
00 00 00 2a            destination entity 42
04                     directive: EOF
00                     condition: no error
1b d5 b9 b2            modular checksum of the file
00 00 00 0b            file size 11
cc 7b                  TC frame error control
```

## Storage, runs and replay

Each start of `fprime-gk run` is a run. Records are stored as they are received, before anything is shown, each with
a sequence number.

- By default each run has its own database, `gds.db` in its run directory.
- `--database <file>` keeps one database across runs. The run selector of the page then offers the earlier
  runs, and `--storage-sqlite-keep-runs <n>` deletes, at start, the runs before the last `n`.
- `--storage memory` keeps the records in memory only (`--storage-memory-max-records`).
- `fprime-gk run --replay <database>` serves the runs of a database with no link and without writing to it, with
  the dictionary stored with its last run. The page and the API work as on a stored run: no run is labelled
  `(live)`, and Send Command and the tabs of the live GDS (Uplink among them) are not available. Such a tab
  says that there is no live run to choose, and Advanced gives `none (--replay)` as the live run.
  A command, a raw send, a file upload and the uplink queue are refused with 503 `read_only` and a message that
  says so: `this GDS replays a stored run (--replay or --read-only) and has no link`; `fprime-gk command-send`
  and `fprime-gk file-uplink` print it. `fprime-gk files list` and `files download` give the files of
  `files/downlink` beside the database, which are those the run downlinked when the database is the `gds.db`
  of a run directory; the transfers of the run are in its `fprime.file.downlink` records, not in that list. With
  `--database` or `--files-directory` in the run, give the replay the same `--files-directory`.
  A GDS can start on the database while it is replayed: the replay then answers from the file as that GDS
  changes it. For that SQLite makes `gds.db-shm` and an empty `gds.db-wal` beside the database, which a GDS
  that stops on that file when no replay is open removes; `gds.db` itself is not changed. A GDS that stops
  while the replay is open leaves all its records in `gds.db` and the log empty, unless the replay is answering
  a query at that moment for more than 1 s: the records then stay in `gds.db-wal`, the stop gives no error, and
  the next start reads them. In a directory that cannot be written
  no file is made, and a replay does not follow a GDS that starts on the database
  ([known-limitations.md](known-limitations.md#checks)).

About the database:

- Every commit is synchronised to the disk: what the status counts as stored survives a kill of the process
  and a power loss.
- The file is checked when it is opened. `--replay`, `--read-only` and the start that follows a GDS that did
  not stop properly (its `gds.db-wal` is still there) also compare every index with its table, and the log
  says `checking the database and its indexes`: about 1.6 s for a million records (260 MB) already in the
  cache of the operating system, against 0.4 s for the check of the other starts.
  A damaged file is refused by name and left as it is; so is one
  that holds a view or a trigger, which no GDS writes (`not a database written by a GDS: it holds the view ...`).
  So is one whose tables are not those a GDS writes: a table or a column that is missing, added, declared
  as another type or in another order (`not a database this GDS reads: the table `records` has no column
  `body`; it is left as it is: restore a copy or name another file`). A table that is missing is not made
  again. Tables and indexes of yours beside those of the GDS are accepted.
- While a GDS runs, and after one that was killed, what it stored is in `<file>-wal` beside the database (the
  whole run, up to about 4 MB), not yet in the database file. Copy, archive or attach the two together.
  `gds.db` alone is then a database with no table, or one that lacks its last records: `--replay` refuses the
  first by name (`not a GDS database: it holds no table, and what a GDS that was killed or still runs has
  stored is in <file>-wal, which is not beside it: copy the two files together`) and cannot tell the
  second. A GDS that stopped in order leaves one file.
- A record whose stored body is not JSON, or whose stored meta is not a JSON object, is served with
  `storage_error` in its place ([API](api.md#records)), and the log counts these records in one warning when
  the database is opened.
- A database of an earlier version of `fprime-gk` is copied to `<file>.bak`, then migrated; one of a later version
  is refused.
- The status reports the size of the database and the free space of its disk, and warns below
  `--storage-sqlite-min-free-mb`.
- A record waits for storage at most 2 s. After that storage is `failed` in the status and records are shown
  live, marked as not stored. When a commit succeeds again the state is `ok` and the gap is itself a record,
  listed under Problems in the Advanced tab. A gap record that storage loses in its turn is named by the
  next one, so the gap records of the database cover every record that is not in it. The key
  `commit_timeout_ms` of the configuration file changes the 2 s (2000): 1 or more; 0 is refused at start and
  by `check`, since no commit would be in time.
- A database that is no longer at its path (the run directory or the file removed, renamed, or replaced by
  another file during the run) is a failed storage too, from the next record on: the status says
  `failed: <path>: the file was removed or renamed`, the log says so once (as does a warning of the status), and records are shown live, marked
  as not stored. The GDS neither stops nor makes the file again. The raw log is treated the same way, with
  the warning `raw log not written`. A directory that is given its name back is written to again.
- A database or a write-ahead log that is shorter than after the last commit (emptied by another program),
  or that SQLite reports as malformed, as not a database or with a disk I/O error, is damaged: the status says
  `failed: <path>: the file was made shorter (...)` or `failed: <path>: sqlite: ...`, and the GDS neither
  reads nor writes that database again in this run. Records are shown live, marked as not stored; a request
  that reads stored records answers 503 `storage_failed`. `events` and `channels` that were following go on;
  one started then ends with that 503, with or without `--history`, since it asks for the records after the
  last one it knows. The files are left as they are.
- A request that reads stored records waits 10 s at most for storage. While the file system of the database
  takes no write (frozen, a network mount that hangs), such a request answers 503 `storage_failed` after
  that time, `events` and `channels` end with the error, and the status, commanding and the streams of new
  records go on.
- When the database file alone is no longer at its path and its write-ahead log still is, the log would be
  applied to whatever database is put there. The GDS renames `<file>-wal` and `<file>-shm` to
  `<file>.lost-run-<run>-wal` and `<file>.lost-run-<run>-shm`, deletes nothing, names them in the storage
  failure, and does not write to that database again in this run, even if it is given its name back. When
  no record arrives before the GDS stops, it renames them as it stops and names them in the log.
- `raw.log` is written behind the link, by a thread of its own, so that a file system that stalls does not
  hold the link. Up to 16 MiB of lines wait for the file; beyond that, lines are dropped, and the log says
  `raw log not written` with their number at most every 10 seconds, then `raw log written again`. A stop
  waits at most 2 s for the lines that still wait.

## Logs and files of a run

With `--logs <directory>` (default `logs`) every run has its own directory, `<logs>/<start time>/`:

| File | Content |
|---|---|
| `gds.db` | The records, unless `--database` names another file |
| `gds.db-wal`, `gds.db-shm` | While the GDS runs and after it was killed: the write-ahead log of `gds.db`, which holds the records not yet moved into it. A stop in order moves them and removes both |
| `raw.log` | The bytes received from and sent to the link |
| `gds.db.lost-run-<run>-wal`, `-shm` | Only after `gds.db` was removed or replaced during the run: the write-ahead log of the lost database, put aside so that no other database takes it |
| `app.log` | The output of the application started with `--app` or `--deployment` |
| `files/downlink/` | Downlinked files. The name is the path the flight software gives, without a leading `./` or `/` and with `_` for each `/` (`./DpCat/a.fdp` is `DpCat_a.fdp`); a name that would start with a dot takes a `_` before it |
| `files/uplink/` | Each file uploaded through the page or the API while it waits and is sent; removed when its uplink ends |

`--files-directory <directory>` keeps the files of every run in one place instead. At most 100 files or 1 GiB
wait in the uplink queue; an upload beyond that is refused. The queue is not kept when the GDS stops: the files
that still wait are not sent by the next run, and their copies are removed. A GDS that is killed removes
nothing: its copies stay in `files/uplink/` as `up-<start>-<number>` and can be deleted.

A downlink is written under `files/downlink/.partial/` until it ends, and takes its name in `files/downlink/`
only when it is finished: no packet is missing and the checksum agrees. What is left of one that does not finish:

| The downlink | Its file |
|---|---|
| Failed, and packets were lost (a gap in the sequence indices of the F Prime file packets that nothing filled), whatever the checksum says and whatever ended it: the end packet, the time-out, another start packet, the stop of the GDS | Kept as `files/downlink/<name>.incomplete`, then `<name>.incomplete.1` and so on; `<name>` is cut to 240 bytes. The bytes that did not come are zeros, or missing at the end. The `reason` of the transfer names the file |
| Failed with no packet known to be lost (a wrong checksum, no data for `timeout`), or in progress when the GDS stops | Removed |
| Canceled by the flight software | Removed |
| Any that does not finish, over CFDP: its PDUs have no sequence index | Removed |

A GDS that is killed removes nothing: the file stays under `.partial/`, where nothing lists it.

The GDS writes its own log to the terminal (standard error). When nobody reads it (a pipe that is full, a terminal
stopped with Ctrl-S) the GDS goes on: 10,000 lines wait, the next ones are dropped. The status then has a warning
and the counter `log_lines_dropped`, and the log says how many lines are missing where they are missing once it is
read again. A stop gives the reader 1 s to take the last lines.

The text logs of events, channels and commands are not files: they
are made from the stored records of the live run by the Logs tab and `GET /api/v1/logs/<name>`.

## Scripting and integration tests

Everything the page does goes through the HTTP and WebSocket API ([api.md](api.md)). `fprime_groundkit` is that API
in Python, with the standard library alone; it talks to a GDS that is already running.

```python
from fprime_groundkit import Client

gds = Client("http://127.0.0.1:5000")
print(gds.status()["link"]["state"])
gds.send_command("CdhCore.cmdDisp.CMD_NO_OP")
for record in gds.records(kind="fprime.event", limit=3):
    print(record["body"]["display_text"])
```

Integration tests take the fixture `fprime_test_api`, as with the Python GDS, and are run against a GDS that
is up (`fprime-gk run --deployment ...` in another terminal or started by the test job):

```python
def test_noop(fprime_test_api):
    fprime_test_api.send_and_assert_command("CdhCore.cmdDisp.CMD_NO_OP", max_delay=5)
    fprime_test_api.assert_event("CdhCore.cmdDisp.NoOpReceived", timeout=5)
```

```sh
pip install pytest          # the fixture comes with the package: see Installing
pytest --groundkit-url http://127.0.0.1:5000 --dictionary RefTopologyDictionary.json
```

Where the Python GDS is installed too, add `-p no:fprime_test_api`: without it the fixture is the one of the Python
GDS ([both in one environment](python-client.md#with-the-python-gds-in-the-same-environment)). [python-client.md](python-client.md) lists every method of the test API as supported, different or
dropped.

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
plugins, minus those it does not want, plus its own. Nothing is loaded at run time.

```toml
# Cargo.toml of the project
[dependencies]
groundkit = { path = "../fprime-groundkit/crates/groundkit" }
```

```rust
// src/main.rs
fn main() -> std::process::ExitCode {
    groundkit::Gds::builder()
        .with_defaults()        // every stock plugin
        .without("charts")      // by the name `fprime-gk check` prints
        .with(MyPlugin)         // a type that implements groundkit::core::prelude::Plugin
        .run()
}
```

The binary has the command line of `fprime-gk`, with the options and subcommands of its plugins, and
`<binary> check` prints what it is made of. [`examples/custom-gds`](../examples/custom-gds) is a complete
project (a framing layer, a decoder, a tab, a route, a subcommand):

```sh
cargo run --release -p custom-gds --bin custom-gds -- check --dictionary RefTopologyDictionary.json
```

[plugins.md](plugins.md) explains how each kind of plugin is written. Without a build, a stock plugin is
left out with `disabled_plugins` and the tabs are ordered with `[tab_order]` of the configuration file.
