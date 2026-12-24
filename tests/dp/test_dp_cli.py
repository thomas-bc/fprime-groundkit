"""`fprime-gk dp` on every product and mode of fixtures/dp and on every command-line case recorded there."""
import json
import os
import shutil
import subprocess

import pytest

from dp_fixtures import DATA, EXPECTED, same_json, scratch

PRODUCTS = sorted(entry.name for entry in EXPECTED.iterdir() if entry.is_dir())
CASES = json.loads((EXPECTED / "cli_cases.json").read_text())["cases"]


def run(fprime_gk, args, cwd):
    result = subprocess.run([fprime_gk, "dp", *args], cwd=cwd, capture_output=True, text=True, timeout=120)
    mask = lambda text: text.replace(os.path.realpath(cwd), "<WORKDIR>")  # noqa: E731
    return result.returncode, mask(result.stdout), mask(result.stderr)


@pytest.mark.parametrize("product", PRODUCTS)
def test_product_ends_as_recorded_in_every_mode(groundkit_bin, out, product):
    """Exit code, output text, an error or none, and the values of the JSON written."""
    modes = json.loads((EXPECTED / product / "expected.json").read_text())["runs"]
    assert modes
    for mode in modes:
        cwd = scratch(out, mode["mode"])
        code, stdout, stderr = run(groundkit_bin, mode["args"], cwd)
        assert (code, stdout, bool(stderr)) == (mode["exit_code"], mode["stdout"], bool(mode["stderr"])), (mode["mode"], stderr)
        written = os.path.join(cwd, "out.json")
        if mode.get("output_json"):
            with open(written, encoding="utf-8") as file:
                assert same_json(file.read(), (EXPECTED / product / mode["output_json"]).read_text()), mode["mode"]
        else:
            assert not os.path.exists(written), f"{mode['mode']}: a file was written"


@pytest.mark.parametrize("case", CASES, ids=[case["name"] for case in CASES])
def test_command_line_case_ends_as_recorded(groundkit_bin, out, case):
    """Exit code, an error or none, and the files written."""
    cwd = scratch(out, "case")
    os.makedirs(os.path.join(cwd, "in"))
    for staged in case["stage"]:
        content = bytearray((DATA / staged["source"]).read_bytes())
        if staged["invert_byte_at"] is not None:
            content[staged["invert_byte_at"]] ^= 0xFF
        with open(os.path.join(cwd, "in", staged["name"]), "wb") as file:
            file.write(content)
    code, stdout, stderr = run(groundkit_bin, case["args"], cwd)
    if case["exit_code"] == 2:
        # A command line that is refused: the wording and the exit code are fprime-gk's own.
        assert code != 0 and stdout == "" and stderr
    else:
        assert (code, bool(stderr)) == (case["exit_code"], bool(case["stderr"])), stderr
    written = sorted(f for f in os.listdir(os.path.join(cwd, "in")) if f.endswith(".json"))
    assert written == sorted(f["name"] for f in case["json_files_written"])


@pytest.mark.parametrize("name, extra", [
    ("product.json", []),
    ("product.fdp", ["-o", "product.fdp"]),
    ("product.fdp", ["-o", "./link.json"]),
    ("product.fdp", ["-o", "hard.json"]),
], ids=["default", "output", "symbolic-link", "hard-link"])
def test_decode_does_not_write_over_the_product_it_reads(groundkit_bin, out, name, extra):
    """The default output is the input when the product is named *.json; -o can name the input too."""
    cwd = scratch(out, "overwrite")
    product = os.path.join(cwd, name)
    shutil.copy(DATA / "DpDemoUncompressed.fdp", product)
    os.symlink(name, os.path.join(cwd, "link.json"))
    os.link(product, os.path.join(cwd, "hard.json"))
    code, _, stderr = run(groundkit_bin, ["decode", "-b", name, "-d", str(DATA / "dictionary_ref.json"), *extra], cwd)
    with open(product, "rb") as file:
        assert file.read() == (DATA / "DpDemoUncompressed.fdp").read_bytes(), f"{name} was replaced by its JSON"
    assert code == 1 and name in stderr and "--output" in stderr, stderr


def test_validate_failure_is_two_lines(groundkit_bin, out):
    """The file, then the reason, each on its line."""
    product = DATA / "DpDemoUncompressed.fdp"
    code, _, stderr = run(groundkit_bin, ["validate", "-b", str(product), "-s", "4"], scratch(out, "message"))
    assert code == 1
    assert stderr.splitlines() == [
        f"Unable to validate Data Product file {product}",
        "Expected Header Size to be at least 4 bytes",
    ]


def test_the_help_of_validate_lists_no_option_it_refuses(groundkit_bin, out):
    """The limits of `decode` are in its help, and not in the help of `validate`, which refuses them."""
    cwd = scratch(out, "help")
    for option in ("--data-products-max-bytes", "--data-products-max-records"):
        assert option in run(groundkit_bin, ["decode", "--help"], cwd)[1]
        assert option not in run(groundkit_bin, ["validate", "--help"], cwd)[1]
        product = str(DATA / "DpDemoUncompressed.fdp")
        code, _, stderr = run(groundkit_bin, ["validate", "-b", product, option, "5"], cwd)
        assert (code, stderr.strip()) == (
            2, f"fprime-gk: error: {option} is an option of `fprime-gk dp decode`; `fprime-gk dp validate` cannot honour it")
