#!/usr/bin/env python3
"""A screenshot of the page of a running GDS, opened the way the browser tests open it.

    target/test-venv/bin/python scripts/page-shot.py <url> [tab ...] [--out <directory>] [--dark]

One PNG per tab (default: the tab the page opens on), named after the tab; the paths are printed, then the
script errors and console errors of the page, if any (exit 1 with any). The tabs are those of `TABS` in
tests/browser/pages.py: commands, events, channels, ...
"""
import argparse
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path[:0] = [str(ROOT / "tests"), str(ROOT / "tests/browser"), str(ROOT / "python")]

from playwright.sync_api import sync_playwright  # noqa: E402

from pages import TABS, open_page, show  # noqa: E402


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("url")
    parser.add_argument("tabs", nargs="*", choices=[[], *TABS], metavar="tab", help=", ".join(TABS))
    parser.add_argument("--out", default="target/dev/page", help="directory of the screenshots [%(default)s]")
    parser.add_argument("--dark", action="store_true", help="with the dark theme")
    args = parser.parse_args()
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    problems = []
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch()
        page = open_page(browser, args.url, problems)
        if args.dark:
            page.click("#theme")
        for tab in args.tabs or [None]:
            if tab:
                show(page, tab)
            path = out / f"{tab or 'page'}.png"
            page.screenshot(path=path)
            print(path)
        browser.close()
    for problem in problems:
        print(f"page error: {problem}", file=sys.stderr)
    sys.exit(1 if problems else 0)


if __name__ == "__main__":
    main()
