# Known limitations

What `fprime-gk` 0.1.0 does not do. Differences from the Python GDS that are deliberate are in
[migrating-from-fprime-gds.md](migrating-from-fprime-gds.md).

## Access

- There is no sign-in, token or role, and the HTTP server does not serve TLS. Whoever reaches the address of
  `--bind` reads the data and commands the flight software; whoever reaches the address of the link is taken
  for the flight software. Both default to this machine only. A client names itself: its address is not
  recorded with a command.
- The server serves 256 connections at once and ends a request body that arrives slower than 8 KiB a second.
  Clients that each stay above that rate are not limited in number: 256 slow uploads hold every connection
  for as long as they last (2 h 17 min for 64 MiB each), and other requests wait meanwhile.

## Running

- The supported F Prime is v4.4.0 and later: flight software and dictionaries of an older version are not.
- `fprime-gk run` starts one application. It does not read `settings.ini` and has no `--root`: a deployment
  is found from the current directory under `build-artifacts` only.
- `disabled_plugins`, `framing_layers`, `[tab_order]` and `max_body_bytes` can be set in the configuration
  file only. `--help` still lists the options and the subcommands of a plugin named in `disabled_plugins`;
  using one is refused.
- The plugin `files` cannot be left out alone: `sequences` uses its routes, so `disabled_plugins = ["files"]`
  is refused, for every subcommand, until `sequences` is in the list too.
- A path that is not UTF-8 is refused by every option (`invalid UTF-8 was detected in one or more arguments`,
  exit 2), though such a file name is legal on Linux.
- A dictionary is bounded by two constants, not options: one type expands to at most 100,000 types (it counts
  each type it contains, down to the integers, at each use) and the whole dictionary to at most 1,000,000
  (the one of `Ref`: 1,857). One beyond them is refused by every subcommand, with the file and the place,
  also when it is the one stored in a database given to `--replay`.
- Telemetry packets are decoded with the first packet set of the dictionary; no option chooses another. With
  more than one set the GDS warns at start. A packet whose values are not the size of its channels in that
  set is a decode error; a packet of another set that has the same identifier and the same size is decoded
  with the wrong channels. The result of `fprime-gk merge-dictionary` holds the packet sets of both inputs.
- CCSDS framing: a TM frame count or a Space Packet sequence count that does not follow the one before is no
  record and no count of the status. It is at most a warning in the log of the GDS.
- The `tcp-server` adapter keeps listening while the link is disabled.
- The log of the GDS itself goes to the terminal, not to a file. When nobody reads it (a pipe that is full,
  a terminal stopped with Ctrl-S) the GDS goes on: 10,000 lines wait and the next ones are dropped, with a
  warning in the status and the counter `log_lines_dropped`.
- The deadline of a command (`?deadline=`, 10 s) counts from when the GDS reads the request: a GDS process
  that is stopped (`SIGSTOP`, a suspended machine) before it reads a command sends it when it goes on.
  `send-raw` (`POST /raw`) and the packets of a file uplink have no deadline.

Stopping, and the flight application:

- A GDS that a script started with `&` ignores SIGINT, as any such process does: stop it with SIGTERM.
  A second Ctrl-C does not shorten the stop.
- A GDS that is killed (`kill -9`, the out-of-memory killer) cannot stop the application it started: the
  application keeps running, and the next `run --deployment` starts a second one. Stop it by hand
  (`pkill -x <name>`, as `pkill -x Ref`) before starting again.
- An application that ended is not started again, and one started by hand in its place is not followed:
  `application` of `GET /status` stays `ended` while the link is `connected` again. Its arguments are in the
  log of the GDS; a restart of the GDS starts it anew.
- An application that ends by itself while the GDS runs (a script that starts the flight software and does
  not wait for it) is no longer stopped with the GDS: what it started keeps running.
- The flight application is started before storage is opened, so that one that cannot start leaves no run
  in the database. When storage then refuses the database, the application has run for a moment and is
  stopped: the run directory is removed, and what the application wrote in the directory it runs in (`DpCat/`
  for `Ref`) stays. While a large database is opened ([Storage](#storage)) the application runs and nothing
  reads the link: what it sends waits in the connection and is read once storage is open.
- A flight application started by the GDS writes its `app.log` in the run directory: when the file system of
  the log directory takes no write, the application stalls on that file as any program would (`Ref` then
  aborts). The GDS goes on, without a flight side.

Plugins:

- Framing layers and decoders run on the task of the link, one packet after the other. One that does not
  return stalls the link and may stall the API ([plugins.md](plugins.md#a-handler)); one slower than the
  packets arrive makes the GDS fall behind the flight software. Neither is detected or shown in the status,
  and what was not decoded when the GDS stops is not stored: with 1 s a packet against `Ref`, 35 events were
  stored in 20 s of about 540. Only the stop is bounded.
- A panic in an adapter or a framing layer while a command is sent is reported as a fault of the plugin that
  sent (`commands`), not of the adapter or the framing plugin. A panic in a storage while it answers a query
  closes the HTTP connection without an answer and leaves no `gk.plugin_fault` record. The GDS keeps running
  in both cases.
- [plugins.md](plugins.md) has no section on writing an encoder, and shows a storage that wraps the stock
  one only: `plugins/commands` and `plugins/storage-sqlite` are the models. What that storage and its test use
  (`MemoryStorage`, `StorageConfig`, `testing::conformance`) is outside the prelude, so outside what
  "What is stable" promises.

## API

- The stream cannot be limited to one run: it sends the stored records of every run after `after_seq`. So
  `events --history` and `channels --history` without `--no-follow` print every run of a reused database;
  with `--no-follow` they give the current run only.
- Python client: a `TestApi` used without `with` (or the fixture `groundkit_api`) fails at its first call
  with `AttributeError`. A name the dictionary does not have raises `KeyError`, as with `fprime-gds`, not
  `ApiError`. After a restart of the GDS, make a new `TestApi`.
- `assert_*` and `await_*` of the Python client search from when the `TestApi` was made, or from the last
  `clear_histories()`: `assert_telemetry` passes on a sample received before the call, also after the flight
  software ended. Call `clear_histories()` first to ask for a new one.
- A `gk.storage_gap` record is sent on a stream whatever kinds were asked: `events` and `channels` print it as
  a line without a name, and the page gives it to every tab that follows records.
- `GET /records?run=<n>` of a run that is not in the database answers an empty page, not 404.
- `limit=0` is refused by `/records` (400) and is one line of `/logs/<name>`.
- `POST /raw` refuses a packet whose type the framing does not know with the message of the Python GDS
  (`Value <n> out of range!`), which does not name the packet type.
- `GET /commands/definitions`, `/events/definitions` and `/channels/definitions` give no argument types.
- A page of the record API is read whole into memory before it is answered, and nothing bounds how many
  are answered at once: about 2 to 3 kB a record while it is written, part of which the allocator keeps.
  On a database of 132,000 records, one page of 10,000 records (the largest) took 23 MB, and 32 clients
  asking at once 600 MB, of which 220 MB were still held 15 s later.
- At most 128 record streams are open at a time; the next one is refused with status 503. A page holds up to
  9 of them (two from its start, one more for each tab that follows records once it was shown), so 14 pages
  with every tab shown leave 3. `events`, `channels`, `tui` and a stream of the Python client each take
  one, `command-send --wait` two. Opening many at once over a very large run is slow: 16 streams over 30
  million records took 3 s for the first and 37 s for the last.

## Commands and their outcome

- A command sent again while an earlier send of it is not answered yet can be given the answer of the earlier
  one: the flight software names the opcode only. `command-send --wait` sets aside the earlier sends recorded
  in the time of the wait before its own, not older ones, and is wrong when something the GDS does not record
  sends the same command at the same time (a sequence on board, another ground system).
  `send_and_assert_command` of the Python client sets aside none, and passes on the first dispatch and
  completion of that opcode after its send.
- A flight time whose microseconds are 1,000,000 or more is printed with seven digits after the point by the
  command line and the page: it is not carried into the seconds.
- The uplink has no flow control. A command leaves when it is asked for and a file packet every
  `--files-cooldown` seconds (0.05), whether or not the flight software has read the ones before. What is
  written while the flight software or the link is held arrives at once: `Ref` queues 10 file packets and 10
  commands and ends with an assert when one does not fit (`FileUplinkComponentAc.cpp`,
  `CommandDispatcherComponentAc.cpp`), or drops commands with `CommandDroppedQueueOverflow`. The upload is
  then shown as failed and the flight software has to be started again. Measured on `Ref`: a longer cooldown
  makes the assert rarer and the upload slower (100 kB in 5.5 s at 0.01 s, 21.5 s at 0.05 s, 40.5 s at
  0.1 s); 0.05 s does not remove it for a `Ref` stopped 1 s or more. The Python GDS (4.4.2a3, cooldown 0)
  does the same.
- Flight side: on a machine whose cores are all busy, `Ref` leaves events of a burst out of what it sends. Of
  10 events it logged within 105 microseconds at the end of a sequence, the last 4 (`OpCodeCompleted` of
  `CS_RUN` among them) were in no byte the GDS received, with no gap in the frame counts and no decode error.
  A test that waits for the completion of a sequence then fails at its time-out, those of `Ref`'s own
  integration tests included. `Ref` logs no overflow, and where it drops them was not found.

## Uplink queue

- Pausing the queue cancels the file being sent; it is not continued on resume and must be queued again.
  When the link drops, the file being sent fails and the queue stays paused after the link is back, until
  it is resumed.
- The queue is not kept when the GDS stops: a file that still waits is not sent by the next run and must be
  queued again. A GDS that is killed leaves the copies of those files in `files/uplink/`. An upload
  (`POST /files/uplink`) whose content ends after the stop signal, before the queue has stopped, is
  answered 200 `queued`; its copy is then removed and it is not sent.
- With file packets, a file uplinked over a longer one keeps the end of the old file on board, and both sides
  report it received: `Svc.FileUplink` of the flight software opens the destination without emptying it. Remove
  the file on board first, or uplink with CFDP (`--files-protocol cfdp`), which writes the file sent only.
- File packets: the events of `Svc.FileUplink` name the destination, not the transfer. After a file ended
  `sent`, the next `FileReceived` that names its destination is taken as its late receipt. When that receipt
  was lost for good, the receipt of the next file sent to that destination is taken for it: that file, though
  received, ends `sent`, and so does each later one to that destination until the GDS is restarted. A file
  whose receipt was printed by `fprime-gk file-uplink` can still become `failed` within 2 s of its end packet.
- The wait for the receipt after the last packet is fixed: 2 s, 5 s with CFDP. On a link that brings events
  later than that, a file that arrived ends `sent`, not `finished`, and `fprime-gk file-uplink` exits with 1.
- An uplink that fails with `no progress` while one of its packets is being written (`--files-timeout` under
  the 5 s of a write) does not stop that write. When the receiver reads again within those 5 s, the packet is
  still written and recorded as `sent` after its uplink has failed, and no cancel packet follows it: the next
  file starts while the flight software may still hold the failed one open.
- With the files protocol the deployment does not speak (`--files-protocol`), the one warning at start is all
  that names the cause: an uplink ends `sent` (`uplink unconfirmed`), and a downlink is not listed.
- The source in the start packet of a file uplink is the path of the copy the GDS made under its logs
  directory (`<store>/fprime-uplink/<name>` with `store`): a path of the GDS host, which shares the 255 bytes.

## Storage

- Retention is by run (`--storage-sqlite-keep-runs`), applied at start. There is no size limit: a disk that
  fills is a storage failure, with a warning before it. Records received while storage has failed are shown
  live and are not stored afterwards. The warning `storage failed, records since are not stored` stays in
  `warnings` after storage takes records again (`storage.state` is `ok`): records of the run were lost, and
  the `gk.storage_gap` record names them.
- The packets of a file transfer (`fprime.file.packet`) are not stored: they cannot be read again, and their
  sequence numbers are gaps in the history ([api.md](api.md#records)).
- Opening a database that already holds runs takes time in proportion to its size: its integrity is checked
  first (STO-15, SQLite's `PRAGMA quick_check`), which reads the whole file, and nothing is served until that
  ends. A database of 8.1 GB (30 million records) answered after 21 s when the file was in the cache of the
  operating system; the check alone took 66 s when it was not. `--replay`, `--read-only` and the start after
  a GDS that did not stop properly make the longer check that also compares the indexes with their tables
  (`PRAGMA integrity_check`): 1.6 s against 0.4 s on a million records (260 MB) in the cache, 9 s when not.
  A start with `--database` after a proper stop does not: an index damaged since then is found by the others.
- A database or a write-ahead log made shorter during a run is noticed at the next record, and damage that
  only SQLite sees (bytes written over in place) at the next read and then the next record: until then the
  status says `ok`. Storage is then `failed` for the rest of the run: records are shown live with
  `stored: false`, and a request that reads stored records answers 503 `storage_failed`. What the database
  held is not repaired, and a clean stop does not make it readable. A program that makes these files shorter
  for a good reason during a run (`VACUUM`, `PRAGMA wal_checkpoint(TRUNCATE)` from another connection) ends
  storage for that run in the same way. `gk-run.db-shm` emptied during a run ends the GDS (a bus error in
  SQLite's mapped file).
- A run directory removed during a run is not noticed: the status stays `ok`.
- A `gk-run.db` copied without its `gk-run.db-wal` is refused by `--read-only` as `not a GDS database`, with no
  mention of the log. A database with a view or with other columns than the GDS makes is opened.
- While storage does not answer (a file system that takes no write), a read is refused after 10 s, not
  answered from memory: the records delivered meanwhile are read from a stream only. `events` and `channels`
  started then end with the error, also with `--timeout`, since they read the stored records first. At most
  16 reads run at once, so a slow read of a very large database makes the 17th wait, and refuses it after 10 s.
- Sequence numbers cannot be reserved in a database that has failed. At least 500,000,000,000 are reserved
  before (500 days at 10,000 records a second). When one failure lasts for more records than that, up to the
  end of the GDS, the next run on the database uses their numbers again; a warning in the status and the log
  says when the reservation is passed. After a GDS that was killed, or that stopped while storage had failed,
  the numbers of the next run start up to 1,000,000,000,000 higher.

Files beside the database:

- `event.log`, `channel.log` and `command.log` are written when the GDS stops in order, not during the run;
  during the run the text logs are served for the live run only. A GDS that is killed (`kill -9`, out of
  memory, power loss) leaves none, and neither does a stop that has no time left for them: they have what the
  plugin tasks left of their 2 s, 0.8 s at most (150,000 events written 3 times of 3, 200,000 events 2 times
  of 3, release build on 8 cores). The log then says `event.log, channel.log and command.log are not written`,
  and `fprime-gk export-logs --database <gk-run.db>` writes them afterwards from what the database holds, with
  its `gk-run.db-wal`. Records that were not stored (a storage failure) are in neither. A GDS started with
  `--replay` or `--read-only` writes none.
- The three files take their names one after the other, not in one step: an export that is killed, or a stop
  whose time ends, between two of them leaves the first ones only, each whole. An `export-logs` that is
  killed may leave `<name>.log.tmp` files, which the next one replaces; so may a stop whose time ends on a
  file system that takes no call.
- `raw.log` is not rotated and has no size limit: it grows with the bytes of the link for as long as the run
  lasts (7.4 MB an hour with `Ref` at its default rates). It is written by a thread of its own, from a queue
  of at most 16 MiB of lines (about 8 MB of link bytes). While the file system of the log directory takes no
  write, the lines beyond that are not written: only the log says so, not the status (`raw log not written`
  with their number, at most every 10 seconds, then `raw log written again`). At a stop the GDS waits at most
  2 s for the lines still queued; a GDS that is killed does not write them. A process whose thread is held
  inside a write by a frozen file system is not reaped until the file system takes writes again.
- A downlink that does not finish leaves no file, except one that lost file packets, kept as
  `<name>.incomplete` ([user guide](user-guide.md#logs-and-files-of-a-run)). A GDS that is killed removes
  nothing: the file stays under `files/downlink/.partial/`, where nothing lists it.

## The page

- In a stored run, Uplink, Downlink, Charts, Logs and Sequences are not available: they work on the live GDS.
- A chart of Charts, and a `chart` widget of the Dashboard, start with the newest 50,000 stored samples of
  their data window at most; a chart of Charts says so when there were more. The window is of the time the
  GDS received the samples, also when the chart plots by flight time.
- Charts are not kept over a reload of the page: `Save` writes them to a file that `Load` reads.
- Events keeps the last 200,000 events in the browser, and Advanced the last 200,000 problems; older ones
  are reached through the API.
- `Run` of Sequences is enabled as soon as the uplink is accepted, also while the file is still queued or in
  transfer: the tab does not follow the transfer. Confirm the events of the uplink, listed under the editor,
  before running.
- The Dashboard reads its own JSON format, not the XML dashboards of `fprime-gds`. A widget type of a project
  is found by the name of its custom element (`gk-widget-<name>`); there is no list of the types offered.
  A dashboard larger than what the browser keeps for a site (about 5 MB) is shown, with a message, and is
  not shown again at the next visit.
- The page is laid out for a window of about 900 px or wider. Narrower (320 to 480 px), the page scrolls
  sideways and the tab buttons stack in one column; at 300% zoom the header and the tab list fill the window
  before the content.
- Commanding does not send `inf`, `-inf` or `nan` for a float: the number field cannot show them, so a
  `Command String` or a history row that holds one marks the field and `Send Command` is refused.
  `fprime-gk command-send` and the API send them.
- While the command history follows the latest (`Following latest`), its rows move down when another page
  sends a command: a press on `Resend` or `Load` at that instant acts on the row that came under the pointer,
  the other command. With the switch off the rows are held.
- A command pressed while the GDS does not answer says so after 5 s: whether it was sent is not known until
  the GDS answers again and the history lists it or not.
- The page has no automatic accessibility audit. Controls are labelled and reachable by keyboard; a chart is
  not described to a screen reader.

## CFDP

File transfer over CFDP ([user-guide.md](user-guide.md#file-transfer-over-cfdp)) is class 1 only, with what
`Svc.Ccsds.CfdpManager` sends by default. Not supported:

- Class 2 (acknowledged). A class 2 downlink is refused. `CfdpManager` sends a file it is given without a
  class (a data product of `DpCatalog`) as class 2 until its parameter is set:
  `FileHandlingCfdp.cfdpManager.FILEINDEFAULTCLASS_PRM_SET CLASS_1`.
- A CRC on PDUs, large-file PDUs (64-bit sizes), a checksum type other than the modular one.
- More than one CFDP channel; segment metadata and TLV options.
- Starting a downlink from the ground other than by the flight command `SendFile`: there is no
  `file-downlink` tool.
- An empty file cannot be downlinked from `Ref`: `CfdpManager` refuses it (`TxZeroLengthFile`).
- A downlink the flight software refuses (`TxFileTransferFailed`) starts nothing on the ground:
  `fprime-gk files list --wait` and `await_file_downlink` of Python wait until their timeout.
- A lost PDU is not asked for again: the transfer fails or stays unconfirmed, and is started again by hand.
- The pacing of the uplink queue is that of the defaults of `CfdpManager`, `MaxSimultaneousRx = 5` and an
  `ack_timer` of 2 s: with other values the queue waits without need, or files are refused with
  `RxTransactionLimitReached`.

## Not built

- The `udp-fast` and `tcp-fast` adapters, and running without a link adapter
  (`--communication-selection none`).
- An equivalent of the Python tools that are not part of `fprime-gds`: the YAMCS and XTCE tools
  (`fprime-yamcs`, `fprime-to-xtce`) and the Fpy sequence tools (`fprime-fpyc`, `fprime-fpy-asm`).
- Project rules checked before a command is sent.
- A package on PyPI. A release has wheels for Linux (x86_64, aarch64) and macOS, installed by their address
  ([Installing](user-guide.md#installing)); `pip install fprime-groundkit` finds nothing.

## Requirements not met

[requirements.md](requirements.md) gives a status to each requirement. Those that 0.1.0 does not meet, or
meets in part:

| Requirement | What is missing |
|---|---|
| CLI-1 | `--deployment`, `--app`, `--no-app`, `--replay` and `--open` cannot be set in the configuration file |
| CUS-6, MNT-8 | `examples/` has no project adapter, encoder or storage. The stock plugins are the models |
| CUS-8 | A project cannot give the stock tabs a renderer for a channel or a type, or an input for a command argument |
| CUS-11 | No tool checks that a change of the plugin interface comes with a new version |
| LNK-9 | A downlinked file has no maximum size. It takes the disk space of the bytes received |
| LNK-9, MNT-6 | There is no fuzzing target. Property tests give generated bytes to every framing layer and decoder |
| LNK-12 | The page does not show the time of last received data. `link.last_received` of `GET /api/v1/status` and `fprime-gk files queue` have it |
| LNK-15 | No check shows that the UDP adapter keeps to one peer |
| CLI-4 | There is no bridge (`fprime-comm-bridge`) |
| CLI-6 | `fprime-gk --version` prints the version of the GDS only |
| DP-1 | Data products are indexed from the watched directory only. A downlinked product is listed when `--data-products-dir` is the downlink directory |
| STO-12 | On macOS, and for a database in a directory that cannot be written, a replay does not follow a GDS that starts on its database ([Checks](#checks)) |
| API-2 | There is no OpenAPI document. [api.md](api.md) is written by hand |
| SEC-5 | The address of the client is not recorded |
| MNT-9 | On macOS the release workflow builds the wheels and runs a part of the tests, not all of them, and not on every change |

## Checks

- `check.yml` runs on Linux only. macOS is built by `release.yml`, for a release or a change of the packaging, with
  the tests of the Python client, of the command line and of data products; no test runs `Ref` or the page there. The
  wheels are run on the macOS of the runner, not on macOS 11, the oldest they are built for. Windows is not built.
- On macOS, a process the flight application started that has ended and that its new parent has not waited for
  yet still counts as running: the stop of the application then waits its 2 s and logs that it killed a process.
- On macOS no other process reads the database of a running GDS: `--replay` of it ends with `database is locked`.
  A replay that began before is not locked out: there, and on Linux when the directory of the database cannot be
  written, a database that was closed properly is read as a file that does not change, so a GDS can start on
  it. The replay then does not follow that GDS: its pages can show runs that were deleted or answer
  `database disk image is malformed`; start the replay again. On macOS the replay of a database whose GDS was
  killed (a `gk-run.db-wal` remains) keeps a GDS from starting on it until the replay is stopped.
- A replay makes `gk-run.db-shm` and an empty `gk-run.db-wal` beside the database it reads, which a GDS that stops
  on that file when no replay is open removes; `gk-run.db` itself is not changed.
- A GDS that stops while a replay of its database is answering a query waits 1 s for it, then stops without
  an error and leaves its last records in `gk-run.db-wal`: the next start reads them and makes the longer check.
- The code blocks of [plugins.md](plugins.md) are compared with the code, not compiled: a block whose parts
  around a `// ...` are each in the file is accepted whatever they make together, and the TOML and shell
  blocks, like the blocks of the other documents, are not compared at all.
- The file uplink and downlink are checked against `Ref`, not against a simulated flight side with losses.
- No check runs a GDS for hours (a soak), and none measures throughput: growth of memory or of the database
  over a long run, and a loss of speed, are not caught.
- `Ref` is the only deployment the checks run against.
- No test opens a database to show SQLite's defensive settings are in force (STO-13 is met by inspection).
