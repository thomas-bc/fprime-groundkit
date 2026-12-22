# Checks of the checks

| File | What it checks |
|---|---|
| `test_manifests.py` | `scripts/check-manifests.py` on a small workspace written by the test: a plugin that names another plugin in `[dependencies]` or `[build-dependencies]` is refused, one that names it in `[dev-dependencies]` is not |
