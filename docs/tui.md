# `fprime-gk tui`: three panes on a running GDS

`fprime-gk tui` is [`fprime-gk repl`](repl.md) on a full screen: the same command line, with the events
and the channels in panes of their own. It is an extra of fprime-gk: the Python GDS has no counterpart.

```
fprime-gk run --dictionary RefTopologyDictionary.json      # one terminal: the GDS
fprime-gk tui                                              # another: the screen
fprime-gk tui --url http://127.0.0.1:5000                  # a GDS at another address
```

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

- **Events and commands**: what `fprime-gk repl` prints above its prompt, except channel samples:
  events, the commands of every client, each line typed and its answer (`cmds`, `help`, a
  refusal). Long lines continue on the next row. The last 5000 lines are kept; Page Up and
  Page Down move by half a pane, and the title says how far back the pane is. A typed line
  returns it to the end.
- **Channels**: one row per channel, with its latest value and the time of it, sorted by name.
  Alt-Up and Alt-Down move the table when it is longer than the pane.
  In a narrow pane the time is left out first, then the start of the names (`…cmdDisp.CommandErrors`).
- **Command line**: takes what [`fprime-gk repl` takes](repl.md#what-can-be-typed). Tab completes
  from the dictionary as there; when several names fit, what they share is completed and the
  names are listed above the line until the next key.
  A paste is taken whole between the marks the terminal puts around it (bracketed paste), by the
  rule of the prompt: a line break or a tab becomes a space, so nothing pasted runs before Enter
  is pressed, and what would not be shown as it is does not enter the line. On a terminal
  without bracketed paste, or after an end mark held by the pasted text itself on a terminal
  that does not take it out, a pasted line break is Enter: a carriage return, a line feed, or
  the two together as one. Each line runs in order as if typed, so a `cmd` or `raw-uplink` line that
  comes while another waits for the GDS is refused and not kept.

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

`mute`, `unmute`, `subscribe`, `unsubscribe`, `filters` and `clear-filters` are those of the
prompt. On events they decide what enters the events pane from then on. On channels they
decide which rows the table shows: every channel is still recorded, and the title gives the
rows shown and the channels received (`Channels: 1 of 23`).

## Limits

- Those of [`fprime-gk repl`](repl.md#limits): a running GDS is needed, and only records that arrive after the start are shown.
- It needs a terminal on its input and output; without one it stops and names `fprime-gk repl`, which prints the stream.
- The history of typed lines is not kept across sessions, and is not the file of `fprime-gk repl`.
- One line is asked of the GDS at a time. A `cmd` or `raw-uplink` entered while the one before is not answered is refused on the screen and not kept; the title of the command pane names the line waited for. Lines that ask the GDS nothing (`help`, filters) run meanwhile.
- Leaving does not wait for the answer: nothing is posted after `quit`, and the line that was not answered is named on the terminal, since the GDS may have sent it.
- Text is escaped as in [`fprime-gk repl`](repl.md#what-is-printed); wide characters take two columns, in the panes and for the cursor.
- SIGINT, SIGTERM, SIGHUP, SIGQUIT, SIGALRM, SIGUSR1 and SIGUSR2 leave the alternate screen and put the terminal back, as `quit` does. That is the complete set: another signal that ends the process (SIGVTALRM, SIGPROF, SIGXCPU and the like, and SIGKILL) leaves the terminal as it is, and `reset` puts it back.
- A GDS that stops, and another dictionary when it is back, are handled as in `fprime-gk repl`.
- No mouse, and no choice of layout: the events pane has 62% of the width.
- `NO_COLOR` set to anything turns the colours of event severities off.
