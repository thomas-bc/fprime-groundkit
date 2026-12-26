# Browser checks

The page in Chromium (Playwright, `tests/requirements.txt`) against the stock binary and the stock `Ref`
(CCSDS framing). One file per tab; each test opens a page of its own and fails when the page has a script
error or a console error.

| File | What it checks |
|---|---|
| `test_shell.py` | every tab loads; the header; the data-flow indicator; the address of each tab; the counters and Clear All; every request goes to the GDS itself; a module that is never read; a tab pressed while the modules are read |
| `test_commanding.py` | typed inputs, numbers typed key by key (the packet sent), booleans, enums, strings, markup shown as text, the history, the Command String, the command search, parameter commands |
| `test_events.py` | events of a command in the severity colour; the records of the API, none repeated or missing; pause, filter, severity boxes, component list, columns |
| `test_channels.py` | values that follow the telemetry; `Show the last sample received`; component list, an array opened into its members; Edit View, a view loaded from a file, a stored view that is not a list of names; a failed read of the latest values; columns |
| `test_files.py` | Uplink: staged files, packet selection, destinations, names, a refused file, the queue; Downlink: a file and a part of a file, download |
| `test_data_products.py` | a product `Ref` downlinks is listed, decoded, filtered and downloaded; a second click closes it |
| `test_charts.py` | the entries offered; a channel plotted from the stored samples and as it arrives, with a flight clock of its own; zoom, pan, Lock Scale, pause, collapse; export; Load |
| `test_sequences.py` | the editor and its errors; Build; a sequence uplinked and run; completion |
| `test_dashboard.py` | a definition file refused or shown live; the dashboard last loaded; what a definition names wrongly; a channels widget whose read of the latest values failed |
| `test_plugins.py` | `examples/browser-gds` (the stock GDS plus a tab whose element throws and a widget type): an error panel names the plugin, the other tabs work |
| `test_tables.py` | no `Ref`: the test is the flight side. 120,000 events in the shared table, the order of a sorted column, a held table that is full, a stored setting of another type, a column that throws for a row, a held table when a row arrives, `Follow latest` on a sorted table, CSV export, the theme, the problems of the Advanced tab, a stored run, a stream the server ends, a restart without `--database` and a command pressed before the page learns of it, a dictionary with a packet set without members, `Clear All` before another GDS at the address, 200,500 problems, the link going down |

`pages.py` holds what the tests do in the page (show a tab, read a table); `conftest.py` the GDS, `Ref` and
the page. Screenshots are written to the output directory of the test (`target/check/tests/browser/...`).
