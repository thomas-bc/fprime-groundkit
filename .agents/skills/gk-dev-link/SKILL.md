---
name: gk-dev-link
description: For work on the fprime-groundkit repository itself, not for users of fprime-gk. Degrade the link between the Ref flight software and fprime-gk - delay, drop or corrupt bytes, pause and resume - by hand or in a test. Use when a bug appears only on a slow or lossy link, after a disconnection, or with frames split or lost, and when writing a test of how fprime-gk handles bad bytes.
---

# Degrade the link between Ref and fprime-gk

`Degraded` of `tests/lib/wire.py` is a TCP proxy between `Ref` and the GDS that keeps the bytes of both
directions (`downlink`, `uplink`) and applies faults to both. A chunk is what one read of the socket returned,
not a frame: a dropped chunk may take the end of one frame and the start of the next.

| Fault | Effect |
|---|---|
| `delay=<seconds>` | Each chunk is held that long: what was sent meanwhile arrives at once |
| `drop=<fraction>` | That fraction of the chunks is lost |
| `corrupt=<fraction>` | That fraction of the chunks has one bit flipped |
| pause, resume | Every byte is held, then passed on; nothing is lost |

The same faults fall on the same chunks at each run (`seed`).

## By hand

`scripts/dev-gds.py` (the skill `gk-dev-reproduce` says how to start it and read `gds.json`) takes the faults:

```sh
target/test-venv/bin/python scripts/dev-gds.py --link drop=0.05 --link delay=0.2 > target/dev-gds.out 2>&1 &
kill -USR1 <pid of gds.json>     # pause the link
kill -USR2 <pid of gds.json>     # resume
```

`--link delay=0` adds the proxy with no fault, for pause and resume alone. What the GDS made of the bytes:
`curl -s "$URL/api/v1/records?kind=gds.decode_error&kind=raw.discarded&limit=20"`, and `raw.log` of the run.

## In a test

```python
from lib.gds import Gds, start_ref
from lib.process import stop
from lib.wire import Degraded

gds = Gds(groundkit_bin, out, dictionary=dictionary)
proxy = Degraded(gds.link_port, corrupt=0.1)
gds.link_port = proxy.port                      # Ref connects to the proxy
ref = start_ref(ref_bin, gds)
```

`tests/dev/test_dev_tools.py` is a whole example, with the stops. For exact bytes rather than random faults
(a frame cut at a chosen place, a bad checksum), no `Ref` is needed and the test is `fast`: the tests of
`tests/link` write the bytes themselves to the port of the GDS.

A real loss of the connection is the end of `Ref`: `stop(ref)`, then `start_ref` again.
