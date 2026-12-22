# Checks of the checks

| File | What it checks |
|---|---|
| `test_manifests.py` | `scripts/check-manifests.py` on a small workspace written by the test: a plugin that names another plugin in `[dependencies]` or `[build-dependencies]` is refused, one that names it in `[dev-dependencies]` is not |
| `test_scripts.py` | `scripts/build-ref.sh` fails when the build left no `Ref`; `scripts/fprime.sh` fetches again the submodules a failed run did not get; `scripts/check.sh` builds `Ref` whatever the environment holds, installs the test tools in an emptied environment, names at its end the processes of this checkout only, and builds `Ref` with the tools of a checkout named by a relative path; `scripts/fprime.sh` keeps a directory that holds work, takes a relative directory from where it is called, and installs again the tools a failed or interrupted run did not finish, and uses the checkout it made when the source cannot be read; `scripts/build-ref.sh` builds again for another variant and for a checkout changed without a commit |
