---
name: gk-dev-page
description: For work on the fprime-groundkit repository itself, not for users of fprime-gk. Look at the web page of a running fprime-gk - take a screenshot of a tab, read its script errors, run one browser test and find the screenshots it wrote. Use when a bug is in the page (a tab, a table, a form, a chart, the theme), when a change of the files under ui/ must be seen, or before and after pictures are wanted for a pull request.
---

# Look at the page of a running GDS

The page has no build step, but its files are compiled into the binary: after a change under
`crates/groundkit-shell/ui` or `plugins/*/ui`, run `cargo build --locked --workspace` and start the GDS again.

## A screenshot

With a GDS running (the skill `gk-dev-reproduce`: `scripts/dev-gds.py`, its address in `gds.json`):

```sh
target/test-venv/bin/python scripts/page-shot.py $URL events commands     # target/dev/page/events.png, commands.png
target/test-venv/bin/python scripts/page-shot.py $URL channels --dark --out target/dev/after
```

It opens the page as the browser tests do, waits until it is ready, prints the path of each picture, then
the script errors and console errors of the page (exit 1 when there is one). The tabs are the keys of `TABS`
in `tests/browser/pages.py`. Read the picture before and after the change.

To do more than look (click, type, read a table), write the steps as a browser test: it is the test the fix
needs anyway. An agent that has a browser tool of its own can open `$URL` with it; the page polls for ever,
so wait for `body[data-ready=true]`, never for the network to be idle.

## One browser test

```sh
target/test-venv/bin/pytest -c tests/pytest.ini tests/browser/test_commanding.py -k history
```

- `tests/browser/README.md` lists what each file covers; `tests/browser/pages.py` has the steps they share
  (`open_page`, `show`, `rows`, `choose`); the fixtures `gds` and `page` are in `tests/browser/conftest.py`.
- The fixture `page` fails the test when the page had a script error.
- Output of a file: `target/check/tests/browser/test_<file>/`, with `fprime-gk.log`, `ref/ref.log` and the
  PNG files its tests wrote. To get a picture at the point of a failure, add
  `page.screenshot(path=f"{gds.out}/<name>.png")` before the assertion that fails.
- The tests of the page that take `ref_bin` are of the level `ref`: `scripts/check.sh ref` runs them all.
