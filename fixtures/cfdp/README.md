# CFDP packets of F Prime `Ref`

Class 1 (unacknowledged) CFDP transfers between GroundKit and `Ref` built with `Svc.Ccsds.CfdpManager`
(`scripts/build-ref.sh <fprime> target/ref-cfdp cfdp`, F Prime at the revision of `scripts/fprime.rev`), for the
tests of a ground implementation. `capture.py` made every file here.

| File | What |
| --- | --- |
| `downlink/<name>.pdus` | The packets `Ref` sent for `SendFile` of `<name>.bin`, in order, as read from `raw.log` |
| `uplink/<name>.pdus` | The packets sent to `Ref`, which wrote the file byte for byte and reported `RxFileTransferCompleted` |
| `<name>.bin` | The file transferred; `large.bin` (300 000 bytes) is not kept |
| `files.sha256` | SHA-256 of the five files, `large.bin` included |

The files: `empty` (0 bytes), `few` (11), `segment` (981, one File Data PDU), `segment-plus-1` (982),
`large` (300 000 random bytes, 306 File Data PDUs).

A `.pdus` file is a sequence of packets, each a big-endian U16 length and then that many bytes: the data
field of one Space Packet of APID 3, which is `00 03` (the F Prime packet descriptor, `FW_PACKET_FILE`)
and then one CFDP PDU: Metadata, the File Data PDUs, EOF.

- There is no `downlink/empty.pdus`: `Ref` refuses to send a file of no bytes (`TxZeroLengthFile`) and
  sends nothing.
- There is no `uplink/large.pdus`: it would be `downlink/large.pdus` with the entity ids exchanged and
  another file name. `capture.py` does send it and checks the file `Ref` wrote.
- The downlink is entity 42 (`LocalEid` of `CfdpManager`) to entity 100; the uplink is 100 to 42.
- The uplink PDUs come from the Python library `spacepackets` (0.32.0), not from GroundKit and not
  from F Prime.

## Making them again

```bash
scripts/check.sh ref                       # builds target/debug/fprime-gk and target/ref-cfdp
python3 -m venv /tmp/cfdp-venv && /tmp/cfdp-venv/bin/pip install spacepackets==0.32.0
/tmp/cfdp-venv/bin/python fixtures/cfdp/capture.py target/debug/fprime-gk \
    target/ref-cfdp/TestDeploymentsProject/build-artifacts/Linux/Ref /tmp/cfdp-capture
```

`capture.py` starts `fprime-gk run --deployment <Ref>` in the work directory, which is also the working
directory of `Ref`, then:

- downlink: for each file, the command
  `FileHandlingCfdp.cfdpManager.SendFile 0, 100, CLASS_1, KEEP, 0, "<name>.bin", "downlink/<name>.bin"`
  (channel, destination entity, class, keep, priority, source, destination) through `POST /api/v1/commands`,
  then the Space Packets of APID 3 in the TM frames of `logs/<run>/raw.log`, grouped by transaction
  sequence number;
- uplink: for each file, Metadata, File Data and EOF from `spacepackets`, each after `00 03` in one
  `POST /api/v1/raw`, which sends the bytes as one packet; the file `uplink-<name>.bin` that `Ref` wrote
  is compared with the original.

The transaction sequence numbers are 2 to 5 in the downlink and 1 to 5 in the uplink. The content of the
files is fixed (`random.Random(name)`), so a new capture gives the same bytes.
