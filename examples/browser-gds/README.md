# browser-gds

The stock GDS with two plugins for the browser checks (`tests/browser/test_plugins.py`): a tab whose module
fails on purpose, and a dashboard widget type (`link-state`), which
[docs/plugins.md](../../docs/plugins.md#a-dashboard-widget) explains.

```sh
cargo run -p browser-gds -- run --dictionary tests/data/dictionary.json
```

It has the command line of `fprime-gk`.
