# Python client and integration-test API

`python/fprime_groundkit` scripts a running `fprime-gk` over its HTTP and WebSocket API. It needs only the Python
standard library (Python 3.12 or newer, the version the checks run), not the Rust build and not the Python GDS.

It is in the same package as `fprime-gk` ([Installing](user-guide.md#installing)); the fixture needs `pytest` too.
From a checkout, without building anything, `PYTHONPATH=<checkout>/python` is enough for a script.

| Module | Holds |
| --- | --- |
| `fprime_groundkit.Client` | The API as methods: records, stream, commands, dictionary, file uplink and downlink, data products |
| `fprime_groundkit.TestApi` | The integration-test API: histories, `send_and_*`, `await_*`, `assert_*`, test log |
| `fprime_groundkit.predicates` | The predicates of the Python GDS, under the same names |
| `fprime_groundkit.pytest_plugin` | The fixtures `groundkit_api` and `fprime_test_api` |

The package is typed (`py.typed`). Predicates run in the client, on the records it received: the server never
evaluates code of a test.

## A script

```python
from fprime_groundkit import TestApi

with TestApi("http://127.0.0.1:5000", logpath="logs") as api:
    api.send_and_assert_command("CdhCore.cmdDisp.CMD_NO_OP", max_delay=5)
    update = api.await_telemetry("CdhCore.cmdDisp.CommandsDispatched", timeout=10)
    print(update.get_val())
```

## Records as they come

```python
from fprime_groundkit import Client

client = Client("http://127.0.0.1:5000")
with client.stream("fprime.event", after_seq=client.cursor()) as stream:
    for record in stream:
        print(record["seq"], record["body"]["name"])
```

| What happens | What the loop does |
| --- | --- |
| `stream.close()`, from this thread or another one | Ends, without an exception |
| The GDS stops (Ctrl-C, SIGTERM), is killed, or its machine closes the connection | Raises `StreamLost`, a `ConnectionError`. A normal stop is not told apart: no record can come any more in either case |
| The script did not read for 10 s and the GDS dropped it; for 30 s to 60 s when no record came meanwhile | Raises `StreamLost`, once the records already received are read |
| The GDS says that the script fell behind | Raises `Lagged` |

`last_seq` of both exceptions is the last record received (of `StreamLost`, the `after_seq` given when no record came,
`None` without one): `client.stream(..., after_seq=error.last_seq)` goes on from there with nothing lost and nothing
twice. A GDS started again with a new database numbers its records from 1: when `client.cursor()` is below `last_seq`,
start again from 0. `TestApi` connects again by itself, and its searches raise `ConnectionError` in that last case.
It goes on trying for 30 s (`TestApi.RECONNECT_SECONDS`) while the GDS does not answer, the time of a GDS that is
started again; past it every search raises `ConnectionError`. A search during that time waits as it does for a
record that has not come.

`Client` follows no redirect, as the command line: a request or a stream answered by 301, 302, 303, 307 or 308 raises
`ApiError` with the code `redirect`, which names where the address redirects to, and nothing is sent again. Give
`Client` the address of the GDS itself.

## A request without an answer

A GDS that is stopped (`SIGSTOP`, a suspended machine) still takes a request, and may act on it when it goes on, long
after the client stopped waiting (`Client(timeout=)`, 10 s). `deadline=` does not cover that: it counts from when the
GDS reads the command ([known-limitations.md](known-limitations.md)). A script that sends again can send twice.

| What happens | What is raised |
| --- | --- |
| The GDS answers that the command waited for the link longer than its deadline | `ApiError` with the code `not_sent_in_time`: the command is not sent later |
| A request that acts was written, and no answer came in time | `OutcomeUnknown`, also a `TimeoutError`: `whether the command was sent is not known: the GDS did not answer within 10s; check the records before sending again` |
| A request that acts was written, and the connection was lost before the whole answer | `OutcomeUnknown`, also a `ConnectionResetError` (a `ConnectionError`) |
| No GDS listens, or the request could not be written whole | `urllib.error.URLError`: the GDS does not act on it |
| A request that only asks gets no answer | What Python raises, a `TimeoutError` or a `ConnectionError`; not `OutcomeUnknown` |

After `OutcomeUnknown`, wait until the GDS answers (`client.status()`) and read the records from before the request:

```python
from fprime_groundkit import OutcomeUnknown

before = client.cursor()
try:
    client.send_command("CdhCore.cmdDisp.CMD_NO_OP")
except OutcomeUnknown:
    ...  # once client.status() answers:
    sent = list(client.records("fprime.command", after_seq=before))
```

The requests that act are `send_command`, `upload` and every `Client.post` (`raw`, `link`, the uplink queue, the
routes of plugins), so also `send_command`, `send_and_*` and `uplink_*` of `TestApi`. A sequence is uplinked as a file
and run by a command. A dry run, `sequences/check` and `sequences/compile` only ask.

## pytest

Installing the package registers the plugin. A test asks for `groundkit_api`, or for `fprime_test_api`, which is the
same object under the name the Python GDS uses.

```sh
pytest --groundkit-url http://127.0.0.1:5000 --dictionary <dictionary.json> --deployment-config int_config.json
```

| Option | Meaning |
| --- | --- |
| `--groundkit-url` | Address of the running `fprime-gk`. Default: `$GROUNDKIT_URL`, then `http://127.0.0.1:5000` |
| `--groundkit-logs` | Directory of the test log (`test-<time>.log`). Default: no log |
| `--dictionary` | Path that `fprime_test_api.dictionaries.dictionary_path` reports. Default: a copy fetched from the server into the temporary directory, removed by `teardown` |
| `--deployment-config` | The JSON file `get_mnemonic`, `get_prm_db_path` and `load_config_file` read. `get_deployment` is the deployment name of the dictionary of the GDS, whatever the file holds |

`uplink_sequence` runs `fprime-gk seqgen`: `fprime-gk` must be on the path, or `$FPRIME_GK` name the binary.

The fixture is one `TestApi` for the whole pytest session. When the GDS is started again with a new database
during the session, every test after it fails at once with a `ConnectionError` that says so
([Records as they come](#records-as-they-come)): run pytest again.

Test files written for the Python GDS import `fprime_gds.common.testing_fw.predicates` and
`fprime_gds.common.utils.event_severity`. With the plugin loaded these names give the modules of `fprime_groundkit`,
so those files run unchanged. Where the Python GDS is installed too, that takes `-p no:fprime_test_api`
([below](#with-the-python-gds-in-the-same-environment)).

## Compared with `IntegrationTestAPI`

Compared method by method with `fprime_gds.common.testing_fw.api.IntegrationTestAPI`, its histories and
`fprime_gds.common.testing_fw.predicates` of fprime-gds 4.4.2a3.

**Supported under the same name, with the same arguments**

| Area | Methods |
| --- | --- |
| Life cycle | `setup`, `teardown`, `start_test_case` |
| Test log | `log`, `set_event_log_filter` |
| Assertions | `test_assert`, `predicate_assert` |
| Histories | `get_command_test_history`, `get_event_test_history`, `get_telemetry_test_history`, `get_event_subhistory`, `get_telemetry_subhistory`, `remove_event_subhistory`, `remove_telemetry_subhistory`, `clear_histories`, `get_latest_time` |
| A history | `retrieve`, `retrieve_new`, `clear`, `size`, `len()`, indexing |
| Names | `translate_command_name`, `translate_event_name`, `translate_telemetry_name`, `get_event_pred`, `get_telemetry_pred`, `dictionaries` |
| Commands | `send_command`, `send_and_assert_command`, `send_and_await_event`, `send_and_assert_event`, `send_and_await_telemetry`, `send_and_assert_telemetry`, `set_tlm_packet_level` |
| Events | `await_event`, `await_event_sequence`, `await_event_count`, `assert_event`, `assert_event_sequence`, `assert_event_count` |
| Telemetry | `await_telemetry`, `await_telemetry_sequence`, `await_telemetry_count`, `assert_telemetry`, `assert_telemetry_sequence`, `assert_telemetry_count`, `wait_for_dataflow` |
| Searches | `find_history_item`, `find_history_sequence`, `find_history_count` |
| Files | `uplink_file`, `uplink_file_and_await_completion`, `uplink_sequence`, `uplink_sequence_and_await_completion` |
| Deployment | `get_deployment`, `get_config_file_path`, `load_config_file`, `get_mnemonic`, `get_prm_db_path` |
| Predicates | `predicate`, `is_predicate`, `get_descriptive_string`, `less_than`, `greater_than`, `equal_to`, `not_equal_to`, `less_than_or_equal_to`, `greater_than_or_equal_to`, `within_range`, `is_a_member_of`, `is_not_a_member_of`, `always_true`, `invert`, `satisfies_all`, `satisfies_any`, `args_predicate`, `event_predicate`, `telemetry_predicate` |
| Data | `EventData`, `ChData`, `CmdData`: `get_id`, `get_time`, `get_str`, `get_args`, `get_val`, `get_severity`, `get_display_text`, `get_template`; an argument also has `.val`. `EventSeverity` |

A failed `send_and_assert_command`, `assert_event_sequence` or `assert_telemetry_sequence` says, before the
count the Python GDS gives (`F(1), where F(x) evaluates x == 3`), which items it did not find:

```text
searched, in order: CdhCore.cmdDisp.OpCodeDispatched, CdhCore.cmdDisp.NoOpStringReceived, CdhCore.cmdDisp.OpCodeCompleted
found: CdhCore.cmdDisp.OpCodeDispatched
not found: CdhCore.cmdDisp.NoOpStringReceived (True IFF: x is an EventData object and x's id satisfies (x ∈ [16777224]))
```

**Supported with a difference**

| Python GDS | `fprime_groundkit` | Difference |
| --- | --- | --- |
| `IntegrationTestAPI(pipeline, deployment_config, logpath, fsw_order)` | `TestApi(client_or_url, logpath, dictionary_path, deployment_config)` | There is no pipeline in the test process: the API reads a running `fprime-gk`. Tests that take the fixture are not affected |
| fixture `fprime_test_api` | `groundkit_api`, also registered as `fprime_test_api` | |
| `fsw_order` of the constructor | `fsw_order` of `get_event_subhistory` and `get_telemetry_subhistory` | The three histories are always in flight-time order; `history.arrivals` gives the order of arrival |
| Test log as `.xlsx`, with colours | Text log, one line a message; `color` is accepted and ignored | A log that `grep` and a diff read, and no `openpyxl` |
| `send_command` returns nothing | Returns the answer of the GDS (`seq`, `entity`) | Arguments may be given as values, not only as text, and by the names of the parameters in a `dict`. `deadline=<seconds>` (10 at most) is how long the GDS may take to write the command to the link; past it `ApiError` with the code `not_sent_in_time` is raised and the command is not sent later. When the GDS does not answer at all, `OutcomeUnknown` is raised and it may be sent later ([above](#a-request-without-an-answer)) |
| `dictionaries` (the `Dictionaries` of the pipeline) | `command_name`, `command_id`, `event_name`, `event_id`, `channel_name`, `channel_id`, `dictionary_path` | The definitions are those of the API (JSON objects), not template classes |
| `pipeline.down_store`, `pipeline.dictionaries` | Same names | `down_store` is a path on the machine of the GDS |
| Time-outs by `SIGALRM` | A condition variable | Works in any thread and on Windows; a search ends as soon as the record arrives |
| A link that stops goes unnoticed until the time-out | A search raises `ConnectionError` when the stream of records cannot be read any more | |
| A failed `assert_event` or `assert_telemetry` says `F(None)` and the predicate, with the identifier as a number | The same text, after a line with the name asked for and the last five events or samples of that name that did arrive | The wrong argument or value is read in the failure; nothing arrived at all is said as such |
| `uplink_file`, `uplink_sequence` without `destination` send to `/<file name>` | They raise `ValueError` before anything is sent | As `fprime-gk file-uplink`: no file goes to a place the test did not name. Give the destination |
| `uplink_file_and_await_completion`, `uplink_sequence_and_await_completion` return `True` at the first `FileReceived`, of any file | They follow their own uplink: `True` when it is `finished`, `False` as soon as it is `failed`, `sent`, `canceled` or `removed`, or when `timeout` ends | The receipt of another file says nothing of this one. `sent` is `False`: every packet left and the flight software did not confirm the file, as `fprime-gk file-uplink` exits 1. The same with CFDP, where the receipt is `RxFileTransferCompleted` |
| `uplink_file(packets=...)` | `packets` raises `NotImplementedError` | `TestApi` sends every packet of a file. Leaving packets out is in the `packets` of `POST /files/uplink` (`Client.post`) and in `Select Packets` of the Uplink tab |

**Added**

| Method | Does |
| --- | --- |
| `await_file_downlink(name, timeout)` | Waits for the downlink of a file to finish and returns its content, so the test need not share a disk with the GDS. A second call for the same name in a test case waits for a second downlink |
| `await_data_product(name, timeout)` | Waits for the GDS to index a data product file and returns it decoded |
| `Client.downlinks`, `download`, `data_products`, `data_product` | The file and data-product routes |

**Dropped**

| Python GDS | Reason |
| --- | --- |
| `data_callback` of the API and of the histories | The hook by which the pipeline fed the histories; here one reader thread does it. A test that wants every record registers a subhistory |
| `TimeoutException` | Internal to the `SIGALRM` time-out |
| `pipeline.client_socket` and the rest of `pipeline` | Tests used it to write raw bytes to the ZeroMQ bus of the Python GDS; `fprime-gk` has no such bus. `fprime-gk send-raw` sends raw bytes |
| `fprime_gds.common.dp.decoder.DataProductDecoder` | Not part of the test API, and its JSON is the shape `fprime-dp` writes ([migrating-from-fprime-gds.md](migrating-from-fprime-gds.md)). Use `await_data_product`, or `fprime-gk dp decode`; the Python decoder still works where the Python GDS is installed (see below) |

An array or a struct is a `list` or a `dict`, not a wrapper object; the other differences in what an item holds are
in [migrating-from-fprime-gds.md](migrating-from-fprime-gds.md#integration-tests). 64-bit integers and non-finite
floats, which the API writes as text, are `int` and `float` in events, telemetry, sent commands and the products of
`await_data_product`. `Client` gives records and products as the API writes them, with the text. Both take a float
argument that is not finite (`math.nan`, `math.inf`) and send it as that text.

## With the Python GDS in the same environment

pytest loads the plugin of every installed package, so both plugins are in every run. A project that uses neither has
nothing to do. The names both know belong to the Python GDS (`fprime-gds`) unless its plugin is turned off:

| Name | Both plugins loaded | With `-p no:fprime_test_api` |
| --- | --- | --- |
| `--groundkit-url`, `--groundkit-logs`, `groundkit_api`, `groundkit_api_session` | `fprime_groundkit` | `fprime_groundkit` |
| `fprime_test_api`, `fprime_test_api_session` | Python GDS | `fprime_groundkit` |
| `--dictionary`, `--deployment-config` | Declared by the Python GDS; `groundkit_api` reads their values too | `fprime_groundkit` |
| `fprime_gds.common.testing_fw.predicates`, `fprime_gds.common.utils.event_severity` | Python GDS | `fprime_groundkit` |
| The other options of the Python GDS (`--logs`, `--deployment`, `--tts-port`, ...) | Python GDS; `groundkit_api` does not read them | Not there |

- To run tests written for `fprime_test_api` against `fprime-gk`, turn the plugin of the Python GDS off: on the command
  line, or for the project with `addopts = -p no:fprime_test_api` in `pytest.ini`.
- To use both in one run, ask for `groundkit_api` and import `EventSeverity` from `fprime_groundkit`. An enumeration
  value of the Python GDS (its `EventSeverity`, or an `EnumType`, for which the name of the constant is used here) equals
  nothing `groundkit_api` receives: given as a value or inside a predicate of either package, it raises `TypeError`
  with what to use instead. In a predicate class or a function of your own it is not looked for.
- The predicates of either package work, except `event_predicate` and `telemetry_predicate`: take those of
  `fprime_groundkit`, or `groundkit_api.get_event_pred` and `get_telemetry_pred`.
- `--deployment-config` is in `fprime-gds` from 4.0 on. With an older one, `-p no:fprime_test_api` is needed to give it.

## Verified against flight software

`fprime-gk` and the flight software were started, then pytest with `-p no:fprime_test_api -p fprime_groundkit.pytest_plugin`.

| Suite | Result | Edits |
| --- | --- | --- |
| fprime `TestDeploymentsProject/Ref/test/int`, stock `Ref` (run by `tests/cli/test_ref_integration.py` in `scripts/check.sh ref`) | pass; the count and what is skipped are in [tests/cli/README.md](../tests/cli/README.md) | none |
| fprime-python-reference `test/int`, its `ReferenceDeployment` (`fprime-gk run --comm tcp-client`) | 4 of 4 pass | none |
| fprime `TestDeploymentsProject/Ref/DpDemo/test/int`, stock `Ref`, pytest started in the directory of `Ref` | `test_dp_send` and `test_dp_delete` pass; `test_dp_decode` needs the edit | one, below |

The edit of `test_dp_decode`: the Python decoder wants the dictionaries of the Python GDS, which its pipeline
loaded as a side effect. With `fprime-gk` the test loads them itself:

```python
from fprime_gds.common.models.dictionaries import Dictionaries
...
DataProductDecoder(Dictionaries.load_dictionaries_into_config(fprime_test_api.dictionaries.dictionary_path),
                   dp_file_path, decoded_file_name).process()
```
