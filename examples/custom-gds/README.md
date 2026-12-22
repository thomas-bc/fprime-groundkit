# custom-gds

A project binary with its own plugins: a record kind, a decoder, a handler, a route, a tab, a framing layer and
a subcommand. [docs/plugins.md](../../docs/plugins.md) explains each from this code.

```sh
cargo run -p custom-gds --bin custom-gds -- check --dictionary tests/data/dictionary.json   # what would start
cargo run -p custom-gds --bin custom-gds -- run --dictionary tests/data/dictionary.json     # the GDS, with the Notes tab
cargo test -p custom-gds                                                                    # the tests of "Testing a plugin"
python3 examples/custom-gds/check.py target/debug tests/data/dictionary.json /tmp/custom-gds  # what `scripts/check.sh fast` runs
```

`--bin conflict` shows two plugins that register one name, `--bin secret` an option declared secret.
