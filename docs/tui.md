# `fprime-gk tui`: three panes on a running GDS

`fprime-gk tui` is a full screen for a GDS that is already running (`fprime-gk run`): a command line,
with the events and the channels in panes of their own. It is an extra of fprime-gk: the Python GDS has no counterpart.

```
fprime-gk run --dictionary RefTopologyDictionary.json      # one terminal: the GDS
fprime-gk tui                                              # another: the screen
fprime-gk tui --url http://127.0.0.1:5000                  # a GDS at another address
```

Without `--url` the address is the configured `--bind`, as for `fprime-gk command-send`.

```
┌ Events and commands ──────────────────────────────┐┌ Channels: 21 of 21 ─────────────────────────┐
│fprime-gk> cmd CdhCore.cmdDisp.CMD_NO_OP                ││CdhCore.cmdDisp.CommandsDispatched 3  11:02:4│
│2026-11-24T11:02:43.772634Z CMD   CdhCore.cmdDisp.C││Ref.sendBuffComp.SendState  SEND_IDLE 11:02:4│
│2026-11-24T11:02:43.772713 EVENT ACTIVITY_HI CdhCor││Ref.systemResources.CPU  1.01 percent 11:02:4│
└───────────────────────────────────────────────────┘└─────────────────────────────────────────────┘
┌ Tab completes, PgUp/PgDn events, Alt-Up/Down channels, `help`, `quit` ───────────────────────────┐
│fprime-gk>                                                                                             │
└──────────────────────────────────────────────────────────────────────────────────────────────────┘
```

## The panes

- **Events and commands**: events, the commands of every client, each line typed and its answer (`cmds`, `help`, a
  refusal). Long lines continue on the next row. The last 5000 lines are kept; Page Up and
  Page Down move by half a pane, and the title says how far back the pane is. A typed line
  returns it to the end.
- **Channels**: one row per channel, with its latest value and the time of it, sorted by name.
  Alt-Up and Alt-Down move the table when it is longer than the pane.
  In a narrow pane the time is left out first, then the start of the names (`…cmdDisp.CommandErrors`).
- **Command line**: takes [these lines](#what-can-be-typed). Tab completes
  from the dictionary; when several names fit, what they share is completed and the
  names are listed above the line until the next key.
  A paste is taken whole between the marks the terminal puts around it (bracketed paste):
  a line break or a tab becomes a space, so nothing pasted runs before Enter
  is pressed, and what would not be shown as it is does not enter the line. On a terminal
  without bracketed paste, or after an end mark held by the pasted text itself on a terminal
  that does not take it out, a pasted line break is Enter: a carriage return, a line feed, or
  the two together as one. Each line runs in order as if typed, so a `cmd` or `raw-uplink` line that
  comes while another waits for the GDS is refused and not kept.

## What can be typed

| Line | Does |
|---|---|
| `cmd <name> [argument ...]` | Sends a command. Arguments in order, as `fprime-gk command-send --arguments` takes them, or all of them as `<parameter>=<value>` in any order; a parameter named twice is refused. A value that itself starts with `<parameter>=` is written by name: `cmd CdhCore.cmdDisp.CMD_NO_OP_STRING arg1=arg1=x` sends `arg1=x`. An array or a structure is its JSON text in single quotes, with each member in the forms of a value given alone: `"NaN"`, `"Infinity"`, an integer as a number or as text. Quote an argument that holds spaces: `cmd CdhCore.cmdDisp.CMD_NO_OP_STRING "hello there"` |
| `raw-uplink <hexadecimal bytes>` | Sends the bytes as one packet, unchecked: `raw-uplink 00000001 01000000` |
| `cmds [pattern]`, `events [pattern]`, `channels [pattern]` | Lists the dictionary of the GDS. Also `dict commands\|events\|channels [pattern]` |
| `help [name]` | The list of lines, or one command, event or channel with its parameters |
| `mute events\|channels\|<pattern>`, `unmute ...` | Stops printing all events, all channel samples, or the names that match |
| `subscribe <pattern>`, `unsubscribe <pattern>` | With a subscription, only the names that match one are printed |
| `filters`, `clear-filters` | Lists the mutes and subscriptions; removes them all |
| `quit`, `exit` | Leaves |

- A pattern matches a whole name: `*` is any text, `?` one character (`mute Ref.systemResources.CPU_*`).
  In a list, a pattern without `*` or `?` is looked for anywhere in the name, in any case (`cmds no_op`).
- Outside quotes and between `"` `"`, a `\` keeps the character after it (a space, a quote) and is not
  itself sent: write `\\` for one backslash, or put the argument between `'` `'`, where a backslash is a
  backslash. `C:\\dir` and `'C:\dir'` both send `C:\dir`.
- Tab reads the line as Enter does: an argument in quotes that holds spaces is one argument.
- Tab completes the first word, the names of the dictionary (by their start or by their last part:
  `cmd CMD_NO` and Tab) and the values of enumeration and boolean arguments.

## Commands

The command line sends `{"name", "args"}` to `POST /api/v1/commands` of the GDS, as `fprime-gk command-send`
does. The GDS checks the arguments against its dictionary, encodes the packet and records the
command; the screen encodes nothing. A command the GDS refuses is not sent: the screen shows the
reason of the GDS and how the command is typed.

After a send the screen shows the command record (opcode and packet). The events that name the
opcode of a command sent from this screen (`OpCodeDispatched`, `OpCodeCompleted`, `OpCodeError` of
the command dispatcher) are shown for 10 seconds whatever the filters. Commands sent by other
clients (the browser, `fprime-gk command-send`, a test) are shown with the name of the client.

## Keys

| Key | Does |
|---|---|
| Enter, Ctrl-J (a line feed) | Runs the line |
| Tab | Completes |
| Up, Down | Lines typed before, in this session |
| Left, Right, Home, End, Ctrl-A, Ctrl-E | Move in the line |
| Backspace, Delete, Ctrl-U, Ctrl-K | Erase: a character, to the start, to the end |
| Ctrl-C | Empties the line |
| Page Up, Page Down | Scroll the events pane |
| Alt-Up, Alt-Down | Scroll the channel table |
| Ctrl-D on an empty line, `quit`, `exit` | Leave; the terminal is as it was |

## Filters

`mute`, `unmute`, `subscribe`, `unsubscribe`, `filters` and `clear-filters`: on events they decide what enters the events pane from then on. On channels they
decide which rows the table shows: every channel is still recorded, and the title gives the
rows shown and the channels received (`Channels: 1 of 23`).

## Limits

- It needs a running GDS; it does not start one in its own process.
- Only records that arrive after the start are shown; `fprime-gk events` and the browser show the history.
- It needs a terminal on its input and output; without one it stops.
- The history of typed lines is not kept across sessions.
- One line is asked of the GDS at a time. A `cmd` or `raw-uplink` entered while the one before is not answered is refused on the screen and not kept; the title of the command pane names the line waited for. Lines that ask the GDS nothing (`help`, filters) run meanwhile.
- Leaving does not wait for the answer: nothing is posted after `quit`, and the line that was not answered is named on the terminal, since the GDS may have sent it.
- SIGINT, SIGTERM, SIGHUP, SIGQUIT, SIGALRM, SIGUSR1 and SIGUSR2 leave the alternate screen and put the terminal back, as `quit` does. That is the complete set: another signal that ends the process (SIGVTALRM, SIGPROF, SIGXCPU and the like, and SIGKILL) leaves the terminal as it is, and `reset` puts it back.
- If the GDS stops, the screen says so once, tries again after 1 s, 2 s, 4 s and so on up to 30 s, and says once that it is back. A command typed meanwhile gets `not sent` when no GDS took the connection, and `no answer, it may have been sent` when the request left and no answer came. An error answer of the GDS with a status of 500 or above (`link down`, where the GDS records the command as rejected) is shown as `refused: 503 Service Unavailable: link down`.
- The dictionary is read again each time the stream is opened, and replaces the one in use when its content differs, whatever its version says. A name the screen does not know is still sent: the GDS decides.
- No mouse, and no choice of layout: the events pane has 62% of the width.
- `NO_COLOR` set to anything turns the colours of event severities off.

## What is shown

Text from flight, from the GDS and from the dictionary is never written to the terminal as it is.
Text is shown by the rule of every text output of fprime-gk (`groundkit_core::visible`): ASCII control characters are printed as text (`\x1b`, `\r`, `\n`, `\t`, others `\xNN`), a backslash is doubled, and the C1 control characters and the characters that change the direction of text or have no width (U+2028, U+2029, U+061C, U+200E, U+200F, U+202A to U+202E, U+2066 to U+2069, U+200B to U+200D, U+2060, U+FEFF) are printed as `\u{9b}`, `\u{202e}` (hexadecimal, small letters).

An error before the screen (no GDS at `--url`, an error answer of the GDS) is printed escaped by the same rule. A character the rule would change does not enter the line being typed, typed or pasted. Wide characters take two columns, in the panes and for the cursor.
