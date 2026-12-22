# Data product checks

| Where | What is compared | Ground truth |
|---|---|---|
| `cargo test -p groundkit-data-products` | `fixtures.rs` (library on every product and mode), `index.rs` (watched directory, limit of records) | `fixtures/dp/expected` |
| `cargo test -p groundkit-data-products --test robustness` | `robustness.rs`: truncated, corrupted and random inputs never panic. Half a minute, so not in `cargo test`; `scripts/check.sh fast` runs it | none |
| `test_dp_cli.py` | `fprime-gk dp` on every product in every recorded mode and on every case of `cli_cases.json`: exit code, decoded values, files written | `fixtures/dp/expected` |
| `test_dp_server.py` | A running GDS with a watched directory: tab module, list, duplicate content, symbolic link, invalid product, export, missing and changed files, more products than one page of records, requests answered while products are decoded | `fixtures/dp/expected` for the exported JSON |

The two pytest files run the stock binary and need no flight software.

## Comparison rules

`fprime-gk dp decode` writes the decoded values: a scalar is its value, an array a list, a struct an object of its members. `fprime-dp` writes each value with a description of its type (`{"value": ..., "type": ...}`, `{"values": [...], "value_type": ...}`, the format and description of each struct member, the Python class of a record). The checks take the values out of the `fprime-dp` document and compare them with the `fprime-gk` document; the name of a record type is not compared (`U32` here, `U32Type` there).

What else is not compared:

- The text of an error: both tools must refuse the same products, each in its words. `fprime-gk` checks the data checksum before it reads the records.
- `--help` output and the text of a refused command line.
- The API detail route (`GET /api/v1/data-products/<hash>`) gives integers beyond 2^53 as text; the export route gives the file `fprime-gk dp decode` writes.
