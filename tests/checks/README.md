# Checks of the checks

| File | What it checks |
|---|---|
| `test_manifests.py` | `scripts/check-manifests.py` on a small workspace written by the test: a plugin that names another plugin in `[dependencies]` or `[build-dependencies]` is refused, one that names it in `[dev-dependencies]` is not |
| `test_scripts.py` | `scripts/build-ref.sh` fails when the build left no `Ref`; `scripts/fprime.sh` fetches again the submodules a failed run did not get; `scripts/check.sh` builds `Ref` whatever the environment holds, installs the test tools in an emptied environment, and names at its end the processes of this checkout only |
