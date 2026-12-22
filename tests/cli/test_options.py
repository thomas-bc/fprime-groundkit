"""Every plugin option of `fprime-gk run`, with values it cannot honour: `fprime-gk check` and `fprime-gk run` refuse each with
the same message, and `fprime-gk run` has opened nothing. An option that is not in the table fails the check."""
import os
import re
import subprocess

from lib.process import free_port

# The values refused, by option. A new plugin option must be added here with the values it refuses.
INVALID = {
    "storage-memory-max-records": ["x", "-1", "1.5", ""],
    "comm-tcp-address": ["x", ":5", "host:", "host:70000", "host:x", ""],
    "storage-sqlite-keep-runs": ["x", "0", "-1", "1.5", ""],
    "storage-sqlite-min-free-mb": ["x", "-1", "1.5", ""],
    "comm-uart-device": [""],
    "comm-uart-baud": ["x", "7", "0", "-9600", "9600.5", ""],
    "comm-udp-address": ["x", ":5", "host:0", "host:70000", ""],
    "comm-udp-recv-port": ["x", "0", "70000", "-1", ""],
    "comm-udp-recv-address": ["x", "1.2.3", "host:5", ""],
    "framing-ccsds-scid": ["x", "0", "1024", "-1", "0x400", ""],
    "framing-ccsds-vcid": ["x", "64", "99", "-1", ""],
    "framing-ccsds-frame-size": ["x", "0", "8", "-1", "1.5", ""],
    "framing-fprime-flight-frame-size": ["x", "0", "12", "4108", "-1", "1.5", ""],
    "files-directory": ["", "/etc/passwd", "/etc/passwd/under"],
    # 998: one more than the CCSDS framing carries (tests/files/test_chunk.py has both framings against Ref).
    "files-chunk-size": ["x", "0", "70000", "-1", "1.5", "998", ""],
    "files-protocol": ["x", "CFDP", "class2", ""],
    "files-cfdp-ground-entity": ["x", "-1", "1.5", "4294967296", ""],
    "files-cfdp-flight-entity": ["x", "-1", "1.5", "4294967296", ""],
    "files-cooldown": ["x", "-1", "nan", "inf", "1e19", ""],
    "files-timeout": ["x", "0", "-1", "nan", "1e19", ""],
    "files-max-upload-bytes": ["x", "-1", "1.5", "4294967296", ""],
    "data-products-dir": ["", "/etc/passwd", "/etc/passwd/under"],
    "data-products-settle-ms": ["x", "-1", "1.5", ""],
    "data-products-max-bytes": ["x", "-1", "1.5", ""],
}
# Values that must stay accepted, so that the refusals above are not a refusal of everything.
VALID = {
    "storage-memory-max-records": "0", "comm-tcp-address": "127.0.0.1:0", "storage-sqlite-keep-runs": "1",
    "storage-sqlite-min-free-mb": "0", "comm-udp-recv-address": "0.0.0.0",
    "comm-uart-device": "/dev/ttyUSB7", "comm-uart-baud": "9600", "comm-udp-address": "localhost:50000",
    "comm-udp-recv-port": "50001", "framing-ccsds-scid": "0x44", "framing-ccsds-vcid": "0",
    "framing-ccsds-frame-size": "1024", "framing-fprime-flight-frame-size": "2048", "files-directory": "/tmp/groundkit-not-made/files", "files-chunk-size": "997",
    "files-cooldown": "0", "files-timeout": "0.5", "files-max-upload-bytes": "0",
    "files-protocol": "cfdp", "files-cfdp-ground-entity": "0", "files-cfdp-flight-entity": "4294967295",
    "data-products-dir": "/tmp/groundkit-not-made/dp", "data-products-settle-ms": "0", "data-products-max-bytes": "0",
}


def test_check_and_run_refuse_the_same_option_values(groundkit_bin, dictionary_kept, out):
    usage = subprocess.run([groundkit_bin, "run", "--help"], capture_output=True, text=True, check=True).stdout
    options = re.findall(r"^\s+--([a-z0-9-]+)", usage, re.M)
    # The plugin options are those after the options of fprime-gk itself, which end with --bind.
    plugin = options[options.index("bind") + 1:]
    plugin = [name for name in plugin if name not in ("help", "version")]
    assert sorted(plugin) == sorted(INVALID) == sorted(VALID), \
        f"plugin options and this table differ: {sorted(set(plugin) ^ set(INVALID) | set(plugin) ^ set(VALID))}"

    common = ["--dictionary", dictionary_kept, "--bind", f"127.0.0.1:{free_port()}", "--comm-tcp-address", "127.0.0.1:0"]

    def run(subcommand, option, value, logs):
        command = [groundkit_bin, subcommand, *(common[:4] if option == "comm-tcp-address" else common), "--logs", logs]
        return subprocess.run([*command, f"--{option}={value}"], capture_output=True, text=True, timeout=20)

    for option in plugin:
        logs = f"{out}/logs"
        passed = run("check", option, VALID[option], logs)
        assert passed.returncode == 0, (option, VALID[option], passed.stderr)
        for value in INVALID[option]:
            check = run("check", option, value, logs)
            started = run("run", option, value, logs)
            for done in (check, started):
                assert done.returncode != 0 and done.stderr.startswith("error: "), (option, value, done)
            assert check.stderr == started.stderr, (option, value, check.stderr, started.stderr)
            # The message names the option, by its name in the plugin.
            plugin_name = max((p for p in ("storage-memory", "storage-sqlite", "comm-tcp", "comm-uart", "comm-udp", "framing-ccsds", "framing-fprime", "files", "data-products")
                               if option.startswith(p + "-")), key=len)
            assert plugin_name in check.stderr and option[len(plugin_name) + 1:].replace("-", " ") in check.stderr.replace("-", " "), \
                (option, value, check.stderr)
            assert not os.path.exists(logs), f"fprime-gk run --{option}={value} opened its storage before refusing"
        assert not os.path.exists("/tmp/groundkit-not-made")
