#!/usr/bin/env python3
"""A GDS to work on a bug with: `fprime-gk` and `Ref` on free ports, in a directory of their own.

    target/test-venv/bin/python scripts/dev-gds.py [options] [-- options of `fprime-gk run`] &

It starts both with the harness of the tests (tests/lib), writes `gds.json` in its directory once telemetry
arrives (the address, the directories, the process), and runs until SIGTERM or SIGINT, which stops what it
started. SIGUSR1 pauses the link, SIGUSR2 resumes it (with `--link`; without it they do nothing and say so).

It needs `scripts/check.sh setup` (or `ref`) to have built `fprime-gk` and `Ref`.
"""
import argparse
import json
import os
import shutil
import signal
import sys
import threading
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path[:0] = [str(ROOT / "tests"), str(ROOT / "python")]

from lib.gds import Gds, start_ref  # noqa: E402
from lib.process import stop  # noqa: E402
from lib.wire import Faults, Proxy  # noqa: E402

REF = {"ccsds": "target/ref-ccsds", "fprime": "target/ref"}
FAULTS = ("delay", "drop", "corrupt")


def fault(text):
    name, _, size = text.partition("=")
    if name not in FAULTS or not size:
        raise argparse.ArgumentTypeError(f"{text}: expected one of {', '.join(f'{f}=<number>' for f in FAULTS)}")
    return name, float(size)


def arguments():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--out", default="target/dev/gds", help="directory of this GDS, emptied first [%(default)s]")
    parser.add_argument("--framing", choices=sorted(REF), default="ccsds", help="the Ref build and the framing [%(default)s]")
    parser.add_argument("--link", type=fault, action="append", default=[], metavar="FAULT=SIZE",
                        help="degrade the link: delay=<seconds per chunk>, drop=<fraction of chunks>, "
                             "corrupt=<fraction of chunks with one bit flipped>; may be repeated; delay=0 adds "
                             "the proxy alone, for SIGUSR1 and SIGUSR2")
    parser.add_argument("--replay", metavar="DATABASE", help="serve a copy of this gds.db, without Ref and without a link")
    parser.add_argument("--fprime-gk", default=os.environ.get("FPRIME_GK") or "target/debug/fprime-gk")
    parser.add_argument("options", nargs="*", help="after --: more options of `fprime-gk run`")
    return parser.parse_args()


def built(path, how):
    if not Path(path).exists():
        sys.exit(f"{path} is not there: {how}")
    return str(Path(path).resolve())


def main():
    args = arguments()
    binary = built(args.fprime_gk, "run `scripts/check.sh setup`")
    out = Path(args.out).resolve()
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
    ended = threading.Event()
    for number in (signal.SIGTERM, signal.SIGINT):
        signal.signal(number, lambda *_: ended.set())
    # Without --link there is no link to pause, and a signal left to its default action would end this process
    # and leave fprime-gk and Ref running. Not `print`: it fails when a signal arrives while another is answered.
    for number in (signal.SIGUSR1, signal.SIGUSR2):
        signal.signal(number, lambda *_: os.write(2, b"no --link: nothing to pause or resume\n"))
    state = {"pid": os.getpid(), "directory": str(out), "gds_log": f"{out}/fprime-gk.log"}
    ref = proxy = None
    if args.replay:
        # A copy: the database attached to an issue stays as it was received.
        database = str(shutil.copy(built(args.replay, "give the gds.db of a run"), out / "replayed.db"))
        # After a GDS that was killed the records are in the log beside the database: it goes with it.
        if os.path.exists(f"{args.replay}-wal"):
            shutil.copy(f"{args.replay}-wal", f"{database}-wal")
        gds = Gds(binary, out, "--replay", database, *args.options)
        state["replay"] = database
    else:
        build = ROOT / REF[args.framing] / "TestDeploymentsProject/build-artifacts/Linux/Ref"
        ref_bin = built(build / "bin/Ref", "run `scripts/check.sh setup`")
        gds = Gds(binary, out, "--framing", args.framing, *args.options, dictionary=build / "dict/RefTopologyDictionary.json")
        if args.link:
            faults = Faults(**dict(args.link))
            proxy = Proxy(gds.link_port, faults)
            signal.signal(signal.SIGUSR1, lambda *_: faults.pause())
            signal.signal(signal.SIGUSR2, lambda *_: faults.resume())
            gds.link_port = proxy.port
        ref = start_ref(ref_bin, gds, f"{out}/ref")
        gds.wait_for_telemetry()
        state |= {"run": gds.run_dir(), "raw_log": f"{gds.run_dir()}/raw.log", "database": f"{gds.run_dir()}/gds.db",
                  "ref_log": f"{out}/ref/ref.log", "ref_directory": f"{out}/ref", "framing": args.framing,
                  "link": dict(args.link)}
    state |= {"url": gds.url, "command": gds.command}
    (out / "gds.json").write_text(json.dumps(state, indent=2) + "\n")
    print(json.dumps(state, indent=2), flush=True)
    try:
        while not ended.wait(0.5):
            if gds.process.poll() is not None:
                sys.exit(f"fprime-gk ended with {gds.process.returncode}: see {gds.log}")
            if ref and ref.poll() is not None:
                sys.exit(f"Ref ended with {ref.returncode}: see {out}/ref/ref.log")
    finally:
        if ref:
            stop(ref)
        gds.stop()


if __name__ == "__main__":
    main()
