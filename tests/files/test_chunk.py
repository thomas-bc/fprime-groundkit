"""The largest uplink chunk size of each framing, against Ref: the largest the framing carries arrives whole,
one byte more is refused before anything is sent, by the command line, the page route and `fprime-gk run`."""
import os
import subprocess

import pytest

from fprime_groundkit import ApiError
from lib.process import free_port, wait_for
from transfers import content, file_packets, files_gds, read, write

# F´ framing: the largest frame the flight software accepts is an option, 2048 bytes as the stock Ref
# (`ComFprime.frameAccumulatorSize`, not in the dictionary), that is 2023 bytes of file data.
LARGEST = {"ccsds": 997, "fprime": 2023}
# The largest F´ frame of all (a packet of 4095 bytes), for flight software that takes it.
FPRIME_FRAME, FPRIME_CHUNK = 4107, 4082


@pytest.mark.parametrize("framing", ["ccsds", "fprime"])
def test_the_largest_chunk_arrives_whole_and_one_byte_more_is_refused(
        framing, groundkit_bin, ref_bin, dictionary, ref_fprime_bin, dictionary_fprime, out):
    ref, dictionary = (ref_bin, dictionary) if framing == "ccsds" else (ref_fprime_bin, dictionary_fprime)
    largest = on_ref = LARGEST[framing]
    size = 3 * on_ref + 10
    write(f"{out}/local/big.bin", content("big.bin", size))

    # `fprime-gk run` and `fprime-gk check` refuse the option alike, with the largest size in the message.
    for subcommand in ("run", "check"):
        done = subprocess.run([groundkit_bin, subcommand, "--framing", framing, "--dictionary", dictionary, "--storage", "memory",
                               "--bind", f"127.0.0.1:{free_port()}", "--comm-tcp-address", f"127.0.0.1:{free_port()}",
                               "--files-chunk-size", str(largest + 1)], capture_output=True, text=True, timeout=30)
        assert done.returncode != 0 and f"at most {largest} bytes of file data" in done.stderr, (subcommand, done)
        # The F´ framing names what sets its limit; the CCSDS framing has its own number and nothing to add.
        assert ("frameAccumulatorSize of ComFprime: --framing-fprime-flight-frame-size" in done.stderr) == (framing == "fprime"), done

    if framing == "fprime":
        check = lambda frame, chunk: subprocess.run(
            [groundkit_bin, "check", "--framing", "fprime", "--dictionary", dictionary, "--framing-fprime-flight-frame-size", str(frame),
             "--files-chunk-size", str(chunk)], capture_output=True, text=True, timeout=30)
        assert check(FPRIME_FRAME, FPRIME_CHUNK).returncode == 0
        done = check(FPRIME_FRAME, FPRIME_CHUNK + 1)
        assert done.returncode != 0 and f"at most {FPRIME_CHUNK} bytes of file data" in done.stderr, done
        assert check(FPRIME_FRAME + 1, 100).returncode != 0

    with files_gds(groundkit_bin, ref, dictionary, out, "--files-chunk-size", on_ref, framing=framing) as gds:
        proxy = gds.proxy
        packets = lambda: file_packets(gds)  # noqa: E731

        def uplink(chunk, destination):
            return subprocess.run([groundkit_bin, "file-uplink", "--url", gds.url, "--file-uplink-chunk-size", str(chunk),
                                   "local/big.bin", destination], capture_output=True, text=True, cwd=out, timeout=90)

        # The largest size: by the option of the command line and by the option of `fprime-gk run`.
        for destination, done in (("cli.bin", uplink(on_ref, "cli.bin")),
                                  ("run.bin", subprocess.run([groundkit_bin, "file-uplink", "--url", gds.url, "local/big.bin", "run.bin"],
                                                             capture_output=True, text=True, cwd=out, timeout=90))):
            assert done.returncode == 0, done
            assert read(f"{out}/{destination}") == content("big.bin", size), destination
        data = [p for p in packets() if p[2] == 1]
        assert len(data) == 8 and max(len(p) for p in data) == on_ref + 13, [len(p) for p in data]
        # One more: refused, nothing sent, no file on Ref, no transfer listed.
        before, listed = len(packets()), len(gds.client.get("files/uplink")["files"])
        done = uplink(largest + 1, "over.bin")
        assert done.returncode != 0 and f"at most {largest} bytes of file data" in done.stdout + done.stderr, done
        with pytest.raises(ApiError) as over:
            gds.client.post("files/uplink", b"x", name="over.bin", destination="over.bin", chunk=largest + 1)
        assert over.value.status == 422 and f"at most {largest} bytes" in over.value.message
        assert len(packets()) == before and len(gds.client.get("files/uplink")["files"]) == listed
        assert not os.path.exists(f"{out}/over.bin")
        if framing == "fprime":
            # The limit is the framer's, for every packet: a raw packet of one byte more than the frame takes is not sent.
            sent = len(proxy.uplink)
            for length, accepted in ((2036, True), (2037, False)):
                done = subprocess.run([groundkit_bin, "send-raw", "--url", gds.url, "--hex-string", "00" * length],
                                      capture_output=True, text=True, timeout=30)
                assert (done.returncode == 0) == accepted, (length, done)
                assert accepted or "frameAccumulatorSize of ComFprime" in done.stdout + done.stderr, done
            wait_for("the raw packet on the link", lambda: len(proxy.uplink) >= sent + 2048)
            assert len(proxy.uplink) == sent + 2048, len(proxy.uplink) - sent
        gds.healthy()
