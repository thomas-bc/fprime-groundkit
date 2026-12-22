# The first bytes of a connection

`test_link.py` starts the stock `fprime-gk` and `Ref` (CCSDS) eight times, with a proxy between them that keeps the
bytes. Each time the raw log of the run must be the byte stream `Ref` wrote, and the event records must be the
event packets of that stream, one for one.

`Ref` prints its two version events (`CdhCore.version.FrameworkVersion`, `ProjectVersion`) at every start and, in a
few starts out of a hundred, does not write them to the socket; the Python GDS then lacks them as well. The check
compares with the bytes, so it does not fail on it.

A second test kills `fprime-gk` with `Ref` connected and requires that it listens on the same port again within 5 s.
