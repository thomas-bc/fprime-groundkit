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
    "framing-ccsds-vcid": ["x", "8", "64", "99", "-1", ""],
    "framing-ccsds-frame-size": ["x", "0", "8", "1048577", "-1", "1.5", ""],
    "framing-fprime-flight-frame-size": ["x", "0", "12", "4108", "-1", "1.5", ""],
    "framing-fprime-start-word": ["x", "DECAFBAD", "0x", "0x1DECAFBAD", "4294967296", "-1", "1.5", ""],
    "files-directory": ["", "/etc/passwd", "/etc/passwd/under"],
    # 998: one more than the CCSDS framing carries (tests/files/test_chunk.py has both framings against Ref).
    "files-chunk-size": ["x", "0", "70000", "-1", "1.5", "998", ""],
    "files-protocol": ["x", "CFDP", "class2", ""],
    "files-cfdp-ground-entity": ["x", "-1", "1.5", "4294967296", ""],
    "files-cfdp-flight-entity": ["x", "-1", "1.5", "4294967296", ""],
    "files-cooldown": ["x", "-1", "nan", "inf", "1e19", ""],
    "files-timeout": ["x", "0", "-1", "nan", "1e19", ""],
    "files-confirm": ["x", "-1", "nan", "inf", "1e19", ""],
    "files-max-upload-bytes": ["x", "-1", "1.5", "4294967296", ""],
    "data-products-dir": ["", "/etc/passwd", "/etc/passwd/under"],
    "data-products-settle-ms": ["x", "-1", "1.5", ""],
    "data-products-max-bytes": ["x", "-1", "1.5", ""],
    "data-products-max-records": ["x", "-1", "1.5", ""],
}
# Values that must stay accepted, so that the refusals above are not a refusal of everything.
VALID = {
    "storage-memory-max-records": "0", "comm-tcp-address": "127.0.0.1:0", "storage-sqlite-keep-runs": "1",
    "storage-sqlite-min-free-mb": "0", "comm-udp-recv-address": "0.0.0.0",
    "comm-uart-device": "/dev/ttyUSB7", "comm-uart-baud": "9600", "comm-udp-address": "localhost:50000",
    "comm-udp-recv-port": "50001", "framing-ccsds-scid": "0x44", "framing-ccsds-vcid": "0",
    "framing-ccsds-frame-size": "1024", "framing-fprime-flight-frame-size": "2048",
    "framing-fprime-start-word": "0xDECAFBAD", "files-directory": "/tmp/groundkit-not-made/files", "files-chunk-size": "997",
    "files-cooldown": "0", "files-timeout": "0.5", "files-confirm": "0", "files-max-upload-bytes": "0",
    "files-protocol": "cfdp", "files-cfdp-ground-entity": "0", "files-cfdp-flight-entity": "4294967295",
    "data-products-dir": "/tmp/groundkit-not-made/dp", "data-products-settle-ms": "0", "data-products-max-bytes": "0",
    "data-products-max-records": "0",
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


def test_check_refuses_the_bind_address_run_refuses(groundkit_bin, dictionary_kept, out):
    for bind in ("nonsense", "127.0.0.1:99999", ":5000"):
        results = [subprocess.run([groundkit_bin, subcommand, "--dictionary", dictionary_kept, "--bind", bind, "--logs", f"{out}/logs"],
                                  capture_output=True, text=True, timeout=20) for subcommand in ("check", "run")]
        for done in results:
            assert done.returncode != 0 and "--bind" in done.stderr and "host:port" in done.stderr, (bind, done)
            assert "server:" not in done.stdout, (bind, done.stdout)
    assert not os.path.exists(f"{out}/logs")


def test_a_tab_order_for_a_tab_that_does_not_exist_is_refused(groundkit_bin, dictionary_kept, out):
    def check(tab_order, *more):
        with open(f"{out}/fprime-gk.toml", "w") as file:
            file.write(f'dictionary = "{dictionary_kept}"\n{"".join(more)}[tab_order]\n{tab_order}\n')
        return subprocess.run([groundkit_bin, "check"], capture_output=True, text=True, cwd=out, timeout=20)
    refused = check("nosuch = 0")
    assert refused.returncode != 0 and "[tab_order]" in refused.stderr and '"nosuch"' in refused.stderr, refused
    assert "events" in refused.stderr, f"the tabs that exist are not named: {refused.stderr}"
    assert check("events = 0").returncode == 0
    # The tab of a disabled plugin may stay in the file.
    assert check("charts = 0", 'disabled_plugins = ["charts"]\n').returncode == 0


def test_dp_decode_reads_the_dictionary_as_the_other_subcommands_do(groundkit_bin, out):
    fixtures = os.path.join(os.path.dirname(__file__), "..", "..", "fixtures", "dp")
    dictionary, product = os.path.abspath(f"{fixtures}/test_dp_data/dictionary_ref.json"), os.path.abspath(f"{fixtures}/test_dp_data/DpDemoUncompressed.fdp")

    def decode(name, *before, after=()):
        command = [groundkit_bin, "dp", *before, "decode", "-b", product, "-o", name, *after]
        done = subprocess.run(command, capture_output=True, text=True, cwd=out, timeout=20)
        if done.returncode != 0:
            return done
        with open(f"{out}/{name}") as file:
            return file.read()
    none = decode("none.json")
    assert none.returncode == 2 and "--dictionary" in none.stderr and "fprime-gk.toml" in none.stderr, none
    assert not os.path.exists(f"{out}/none.json")
    expected = decode("after.json", after=["--dictionary", dictionary])
    assert isinstance(expected, str) and expected, expected
    assert decode("before.json", "--dictionary", dictionary) == expected
    with open(f"{out}/fprime-gk.toml", "w") as file:
        file.write(f'dictionary = "{dictionary}"\n')
    assert decode("file.json") == expected
    # The dictionary of the command line is the one read: the one of the file here does not exist.
    with open(f"{out}/fprime-gk.toml", "w") as file:
        file.write('dictionary = "none.json"\n')
    assert decode("over.json", after=["-d", dictionary]) == expected


def test_dp_validate_reads_the_dictionary_of_the_configuration_file(groundkit_bin, out):
    fixtures = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", "fixtures", "dp", "test_dp_data"))
    dictionary, product = f"{fixtures}/dictionary_ref.json", f"{fixtures}/DpDemoUncompressed.fdp"

    def validate(*more):
        command = [groundkit_bin, "dp", "validate", "-v", "-b", product, *more]
        return subprocess.run(command, capture_output=True, text=True, cwd=out, timeout=20)

    def configure(path):
        with open(f"{out}/fprime-gk.toml", "w") as file:
            file.write(f'dictionary = "{path}"\n')
    guessed, calculated = "Valid checksum found with header size 61\nValidation OK!\n", "Calculated a header size of 61\nValidation OK!\n"
    assert (validate().returncode, validate().stdout) == (0, guessed)
    assert validate("-d", dictionary).stdout == calculated
    configure(dictionary)
    assert (validate().returncode, validate().stdout) == (0, calculated)
    # The size is still guessed on request, or given; the dictionary of the file is then not read.
    assert validate("-g").stdout == guessed
    configure("none.json")
    assert validate("-g").stdout == guessed and validate("-s", "61").stdout == "Validation OK!\n"
    # The dictionary of the command line is the one read: the one of the file here does not exist.
    assert validate("-d", dictionary).stdout == calculated
    missing = validate()
    assert missing.returncode == 1 and "none.json" in missing.stderr, missing


def test_framing_of_the_command_line_wins_over_the_layers_of_the_file(groundkit_bin, dictionary_kept, out):
    def framing(file, *options):
        with open(f"{out}/fprime-gk.toml", "w") as config:
            config.write(f'dictionary = "{dictionary_kept}"\n{file}')
        done = subprocess.run([groundkit_bin, "check", *options], capture_output=True, text=True, cwd=out, timeout=20)
        assert done.returncode == 0, done
        return re.search(r"^framing: (.*)$", done.stdout, re.M).group(1)
    layers = 'framing_layers = ["ccsds-space-packet-stream"]\n'
    # In the file, the layers are used instead of a profile, the one of the file included.
    assert framing(layers) == "ccsds-space-packet-stream"
    assert framing('framing = "fprime"\n' + layers) == "ccsds-space-packet-stream"
    # The command line wins over the file, as for every other option.
    assert framing(layers, "--framing", "fprime") == "fprime"
    assert framing(layers, "--framing", "ccsds") == "ccsds-tm-tc > ccsds-space-packet"
