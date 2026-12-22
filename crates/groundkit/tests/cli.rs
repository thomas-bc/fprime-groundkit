//! The stock binary's commands that end by themselves; `run` is covered by `scripts/check.sh`.

use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output};

const DICTIONARY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/dictionary.json");

fn fprime_gk(args: &[&str], dir: &std::path::Path) -> (Output, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_fprime-gk")).args(args).current_dir(dir).output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (output.clone(), text(&output.stdout), text(&output.stderr))
}

/// `fprime-gk check | head -1` ends with status 0, a full device with status 1 and its cause: no panic.
#[test]
fn a_standard_output_that_cannot_be_written_ends_the_command_without_a_panic() {
    let dir = scratch("stdout");
    let sequence = dir.join("one.seq");
    std::fs::write(&sequence, "R00:00:00 T.c.NO_OP\n").unwrap();
    let commands: [&[&str]; 3] = [
        &["check", "--dictionary", DICTIONARY],
        &["events", "--list", "--dictionary", DICTIONARY],
        &["seqgen", "--dictionary", DICTIONARY, sequence.to_str().unwrap(), "one.bin"],
    ];
    let run = |args: &[&str], stdout: std::process::Stdio| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_fprime-gk"));
        let output =
            child.args(args).current_dir(&dir).stdout(stdout).stderr(std::process::Stdio::piped()).output().unwrap();
        (output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned())
    };
    for args in commands {
        // A pipe whose reader is gone before the first line.
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let (status, stderr) = run(args, writer.into());
        assert_eq!(status, Some(0), "{args:?}: {stderr}");
        assert!(!stderr.contains("panicked") && !stderr.contains("error"), "{args:?}: {stderr}");

        if let Ok(full) = std::fs::OpenOptions::new().write(true).open("/dev/full") {
            let (status, stderr) = run(args, full.into());
            assert_eq!(status, Some(1), "{args:?}: {stderr}");
            assert!(!stderr.contains("panicked") && stderr.contains("error: standard output: "), "{args:?}: {stderr}");
        }
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("fprime-gk-cli-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A packet type field of another size than the flight software has gives packets no decoder takes: `check`
/// prints the size and whether the dictionary, its F Prime version or nothing gave it.
#[test]
fn check_prints_the_size_of_the_packet_type_field_and_where_it_comes_from() {
    let dir = scratch("packet-type");
    let written = std::fs::read_to_string(DICTIONARY).unwrap();
    let metadata = "\"metadata\": {";
    assert!(written.contains(metadata) && written.contains("\"typeDefinitions\": ["));
    let version_3 = written.replacen(metadata, "\"metadata\": {\"frameworkVersion\": \"v3.6.0\",", 1);
    let alias = "\"typeDefinitions\": [{\"kind\": \"alias\", \"qualifiedName\": \"FwPacketDescriptorType\", \
         \"type\": {\"name\": \"U16\", \"kind\": \"integer\", \"size\": 16, \"signed\": false}, \
         \"underlyingType\": {\"name\": \"U16\", \"kind\": \"integer\", \"size\": 16, \"signed\": false}},";
    let defined = version_3.replacen("\"typeDefinitions\": [", alias, 1);
    for (name, text, line) in [
        ("plain.json", &written, "  packet type: 2 bytes (the dictionary does not define FwPacketDescriptorType)"),
        (
            "version-3.json",
            &version_3,
            "  packet type: 4 bytes (a dictionary of F Prime v3 that does not define FwPacketDescriptorType)",
        ),
        ("defined.json", &defined, "  packet type: 2 bytes (FwPacketDescriptorType of the dictionary)"),
    ] {
        std::fs::write(dir.join(name), text).unwrap();
        let (output, stdout, stderr) = fprime_gk(&["check", "--dictionary", name], &dir);
        assert!(output.status.success(), "{name}: {stderr}");
        assert!(stdout.lines().any(|printed| printed == line), "{name}: {line:?} is not in:\n{stdout}");
    }
}

/// `check` does not listen and its help says so: an address another process holds passes.
#[test]
fn check_says_in_its_help_that_it_does_not_listen() {
    let dir = scratch("check-listen");
    let (_, help, _) = fprime_gk(&["check", "--help"], &dir);
    assert!(help.contains("check does not listen"), "{help}");
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let bind = held.local_addr().unwrap().to_string();
    let (output, stdout, stderr) = fprime_gk(&["check", "--dictionary", DICTIONARY, "--bind", &bind], &dir);
    assert!(output.status.success() && stdout.contains(&format!("server: http://{bind}")), "{stderr}");
}

/// A refusal of `seqgen` is on the standard output, where `fprime-seqgen` prints it, and its help says so.
#[test]
fn seqgen_says_a_refusal_on_the_standard_output_and_its_help_says_so() {
    let dir = scratch("seqgen-refusals");
    let (_, help, _) = fprime_gk(&["seqgen", "--help"], &dir);
    assert!(help.contains("on the standard output, as by fprime-seqgen"), "{help}");
    std::fs::write(dir.join("bad.seq"), "R00:00:00 T.c.NOPE\n").unwrap();
    std::fs::write(dir.join("same.bin"), "R00:00:00 T.c.NO_OP\n").unwrap();
    for refused in [&["bad.seq"][..], &["absent.seq"], &["same.bin"], &["bad.seq", "-t", "zz"]] {
        let (output, stdout, stderr) = fprime_gk(&[&["seqgen", "-d", DICTIONARY], refused].concat(), &dir);
        assert_eq!(output.status.code(), Some(1), "{refused:?}");
        assert!(!stdout.is_empty() && stderr.is_empty(), "{refused:?}: {stdout} {stderr}");
    }
}

#[test]
fn check_prints_what_would_start_and_command_line_wins_over_the_file() {
    let dir = scratch("check");
    let config = format!(
        "dictionary = \"{DICTIONARY}\"\ncomm = \"tcp-client\"\nbind = \"127.0.0.1:1\"\n\
         [plugins.comm-tcp]\naddress = \"10.0.0.1:7\"\n"
    );
    std::fs::write(dir.join("fprime-gk.toml"), config).unwrap();
    let (output, stdout, stderr) = fprime_gk(&["check", "--bind", "127.0.0.1:2"], &dir);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("configuration: fprime-gk.toml"));
    for line in [
        "2 commands, 2 events, 3 channels",
        "adapter: tcp-client",
        "framing: ccsds-tm-tc > ccsds-space-packet",
        "server: http://127.0.0.1:2",
        "--comm-tcp-address = 10.0.0.1:7",
        "record kinds: raw.discarded, gds.decode_error, gds.unknown_packet, gds.plugin_fault, gds.storage_gap, gds.status, gds.storage_recovered",
    ] {
        assert!(stdout.contains(line), "missing \"{line}\" in:\n{stdout}");
    }
}

/// `check` reads the address of `--bind` by the code of `run`: what is no address of a listener is refused
/// by both in the same words. A port that is held or not permitted is not tried by `check`.
#[test]
fn check_refuses_the_bind_address_run_refuses() {
    let dir = scratch("check-bind");
    for bind in ["a b:80", "999.1.1.1:5", "256.0.0.1:80", "nonsense", "127.0.0.1:99999"] {
        let refusal = |subcommand: &str| {
            let (output, _, stderr) = fprime_gk(&[subcommand, "--dictionary", DICTIONARY, "--bind", bind], &dir);
            assert_eq!(output.status.code(), Some(1), "{subcommand} --bind {bind:?}: {stderr}");
            stderr.lines().find(|line| line.contains("error: configuration:")).map(str::to_string)
        };
        let (check, run) = (refusal("check"), refusal("run"));
        assert!(check.is_some() && check == run, "--bind {bind:?}: check {check:?}, run {run:?}");
    }
    assert!(!dir.join("logs").exists());
    let (output, _, stderr) = fprime_gk(&["check", "--dictionary", DICTIONARY, "--bind", "::1:5050"], &dir);
    assert!(output.status.success() && stderr.is_empty(), "{stderr}");
}

/// An empty file that may be executed, as the application of a deployment.
fn executable(path: &std::path::Path) {
    std::fs::write(path, "").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// `check` takes what `run` takes to find the flight software, and says what `run` would start and where.
#[test]
fn check_finds_the_dictionary_and_the_application_of_a_deployment() {
    let dir = scratch("deployment");
    let deployment = dir.join("build-artifacts/Linux/Demo");
    for part in ["dict", "bin"] {
        std::fs::create_dir_all(deployment.join(part)).unwrap();
    }
    let dictionary = deployment.join("dict/DemoTopologyDictionary.json");
    std::fs::copy(DICTIONARY, &dictionary).unwrap();
    executable(&deployment.join("bin/Demo"));
    // `check` asks whether the application can be started: one that can.
    std::fs::create_dir(dir.join("other")).unwrap();
    executable(&dir.join("other/app"));
    let here = dir.canonicalize().unwrap();
    let app = format!("application: {}\n  runs in {}\n", deployment.join("bin/Demo").display(), here.display());

    let (output, stdout, stderr) = fprime_gk(&["check", "--deployment", dir.to_str().unwrap()], &dir);
    assert!(output.status.success(), "{stderr}");
    assert!(stdout.contains(&format!("dictionary: {} ", dictionary.display())) && stdout.contains(&app), "{stdout}");

    let (_, stdout, _) = fprime_gk(&["check", "--deployment", dir.to_str().unwrap(), "--no-app"], &dir);
    assert!(stdout.contains("application: none"), "{stdout}");
    // The application run from bin/ writes there: a file that is not executable is not an application.
    std::fs::write(deployment.join("bin/PrmDb.dat"), "").unwrap();
    let (output, stdout, stderr) = fprime_gk(&["check", "--deployment", dir.to_str().unwrap()], &dir);
    assert!(output.status.success() && stdout.contains(&app), "{stdout}{stderr}");
    // Two are not chosen between; what is not started is not looked for.
    executable(&deployment.join("bin/Demo-tool"));
    let (output, _, stderr) = fprime_gk(&["check", "--deployment", dir.to_str().unwrap()], &dir);
    assert!(!output.status.success() && stderr.contains("not exactly one application; give --app"), "{stderr}");
    let (output, stdout, stderr) = fprime_gk(&["check", "--deployment", dir.to_str().unwrap(), "--no-app"], &dir);
    assert!(output.status.success() && stdout.contains("application: none"), "{stdout}{stderr}");
    let (output, stdout, stderr) =
        fprime_gk(&["check", "--deployment", dir.to_str().unwrap(), "--app", "other/app"], &dir);
    assert!(output.status.success() && stdout.contains("application: other/app\n"), "{stdout}{stderr}");
    let (_, stdout, _) = fprime_gk(&["check", "-d", DICTIONARY, "--app", "other/app"], &dir);
    assert!(stdout.contains(&format!("application: other/app\n  runs in {}\n", here.display())), "{stdout}");
    let (_, stdout, _) = fprime_gk(&["check", "-d", DICTIONARY], &dir);
    assert!(stdout.contains("application: none"), "{stdout}");
    let (output, _, stderr) = fprime_gk(&["check", "--deployment", "nowhere"], &dir);
    assert!(!output.status.success() && stderr.contains("--deployment nowhere: no deployment"), "{stderr}");
}

/// `check` refuses the application, the database and the log directory that `run` refuses, in the words
/// of `run`, and makes no file to find out.
#[test]
fn check_refuses_the_application_the_database_and_the_logs_run_refuses() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("check-run");
    std::fs::write(dir.join("data"), "").unwrap();
    std::fs::copy("/bin/true", dir.join("Ref")).unwrap();
    std::fs::create_dir(dir.join("closed")).unwrap();
    std::fs::set_permissions(dir.join("closed"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let before = || std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name()).collect::<Vec<_>>();
    let files = before();
    // Not taken by `run` either: the test of a start that cannot be refused would start a GDS.
    let ports = ["--bind", "127.0.0.1:0", "--comm-tcp-address", "127.0.0.1:0"];
    // As root every directory can be written: those two are refused by neither.
    let root = std::fs::File::create(dir.join("closed/x")).is_ok();
    for (options, said) in [
        (&["--app", "/nonexistent/app"][..], "--app /nonexistent/app: No such file or directory"),
        (&["--app", ""], "--app : No such file or directory"),
        (&["--app", "."], "--app .: Permission denied"),
        (&["--app", "data"], "--app data: No such file or directory"),
        (&["--app", "./data"], "--app ./data: Permission denied"),
        // A name alone is looked for in PATH, not here.
        (&["--app", "Ref"], "--app Ref: No such file or directory"),
        (&["--database", ""], ": No such file or directory"),
        (&["--database", "."], ".: Is a directory"),
        (&["--database", "missing/gds.db"], "missing/gds.db: No such file or directory"),
        (&["--database", "data/gds.db"], "data/gds.db: Not a directory"),
        (&["--database", "closed/gds.db"], "closed/gds.db: Permission denied"),
        (&["--logs", "data"], "data: File exists"),
        (&["--logs", "data/logs"], "data/logs: Not a directory"),
        (&["--logs", "closed/logs"], "closed/logs: Permission denied"),
    ] {
        if root && said.contains("closed") {
            continue;
        }
        let refusal = |subcommand: &str| {
            let arguments = [&[subcommand, "--dictionary", DICTIONARY], &ports[..], options].concat();
            let (output, stdout, stderr) = fprime_gk(&arguments, &dir);
            assert_eq!(output.status.code(), Some(1), "{subcommand} {options:?}: {stdout}{stderr}");
            assert!(!stdout.contains("check passed"), "{subcommand} {options:?}: {stdout}");
            stderr.lines().find(|line| line.starts_with("error: ")).map(str::to_string)
        };
        let (check, run) = (refusal("check"), refusal("run"));
        assert!(check.is_some() && check == run, "{options:?}: check {check:?}, run {run:?}");
        assert!(check.as_ref().unwrap().contains(said), "{options:?}: {check:?}");
        assert_eq!(before(), files, "{options:?} left a file");
    }
    // What `run` starts with passes, and nothing is made by asking.
    for options in [
        &["--app", "./Ref"][..],
        &["--app", "true"],
        &["--database", "new.db"],
        &["--logs", "new/logs"],
        &["--storage", "memory", "--database", "."],
        &["--logs", "data", "--read-only", "--database", "none.db", "--storage", "memory"],
    ] {
        let (output, stdout, stderr) = fprime_gk(&[&["check", "--dictionary", DICTIONARY], options].concat(), &dir);
        assert!(output.status.success() && stdout.contains("check passed"), "{options:?}: {stdout}{stderr}");
        assert_eq!(before(), files, "{options:?} left a file");
    }
}

/// A project that comes from the Python GDS has options in `fprime-gds.yml`: `run` and `check` say that the
/// file is not read and what does the same for its keys of the link, in one line, and do not apply it (CLI-8).
#[test]
fn the_fprime_gds_yml_of_a_project_is_named_as_not_read_with_the_options_that_do_the_same() {
    let dir = scratch("gds-yml").canonicalize().unwrap();
    let deployment = dir.join("build-artifacts/Linux/Project_Demo");
    for part in ["dict", "bin"] {
        std::fs::create_dir_all(deployment.join(part)).unwrap();
    }
    std::fs::copy(DICTIONARY, deployment.join("dict/DemoTopologyDictionary.json")).unwrap();
    executable(&deployment.join("bin/Demo"));
    let source = dir.join("Project/Demo");
    std::fs::create_dir_all(&source).unwrap();
    let notice = |args: &[&str], from: &std::path::Path| {
        let (output, stdout, stderr) = fprime_gk(&[&["check"], args].concat(), from);
        assert!(output.status.success(), "{stderr}");
        // Nothing of the file is applied.
        assert!(stdout.contains("adapter: tcp-server") && stdout.contains("--comm-tcp-address = 127.0.0.1:50000"));
        stderr
    };
    let here = ["--deployment", "."];

    // No such file: nothing is said.
    assert_eq!(notice(&here, &dir), "");

    let file = source.join("fprime-gds.yml");
    let yml = "# Options of the GDS\ncommand-line-options:\n  ip-client:\n  ip-port: 50055 # not the default\n  \
               no-app:\n  framing-selection: fprime\n  no-zmq:\n  my-plugin-option: 3\n  communication-selection: ip\n";
    std::fs::write(&file, yml).unwrap();
    let first = format!("notice: {} is not read; the same with fprime-gk:", file.display());
    let all = format!("{first} --comm tcp-client --comm-tcp-address 127.0.0.1:50055 --no-app --framing fprime\n");
    // Found from the project, from the deployment that was built and from the directory of the file.
    assert_eq!(notice(&here, &dir), all);
    assert_eq!(notice(&["--deployment", deployment.to_str().unwrap()], &std::env::temp_dir()), all);
    let dictionary = deployment.join("dict/DemoTopologyDictionary.json");
    let line = notice(&["-d", dictionary.to_str().unwrap()], &source);
    assert_eq!(line, all.replace(" --no-app", ""), "nothing is started without --deployment");

    // An equivalent that is given is not named again.
    let (output, _, stderr) = fprime_gk(
        &["check", "--deployment", ".", "--no-app", "--comm", "tcp-client", "--comm-tcp-address", "127.0.0.1:50055"],
        &dir,
    );
    assert!(output.status.success(), "{stderr}");
    assert_eq!(stderr, format!("{first} --framing fprime\n"));

    // `run` says it as `check` does, before anything is started.
    // On a free port: the default one is taken on a machine where a GDS runs.
    let run = ["run", "--bind", "127.0.0.1:0", "--deployment", ".", "--no-app", "--comm", "none-such"];
    let (output, _, stderr) = fprime_gk(&run, &dir);
    assert!(!output.status.success() && stderr.starts_with(&first) && stderr.contains("unknown adapter"), "{stderr}");

    // Every equivalent given, in a configuration file of fprime-gk: nothing is said.
    let config = "comm = \"tcp-client\"\nframing = \"fprime\"\n[plugins.comm-tcp]\naddress = \"127.0.0.1:50055\"\n";
    std::fs::write(dir.join("fprime-gk.toml"), config).unwrap();
    let (output, stdout, stderr) = fprime_gk(&["check", "--deployment", ".", "--no-app"], &dir);
    assert!(output.status.success() && stdout.contains("adapter: tcp-client"), "{stdout}{stderr}");
    assert_eq!(stderr, "configuration: fprime-gk.toml\n");
    std::fs::remove_file(dir.join("fprime-gk.toml")).unwrap();

    // What `fprime-gk` does without an option is not named: the file of `Ref` gave `--framing ccsds`, which
    // read as something to add. The defaults are the ones `check` prints (see `notice`).
    let defaults =
        "command-line-options:\n  communication-selection: ip\n  ip-address: 127.0.0.1\n  ip-port: 50000\n  \
                    framing-selection: space-packet-space-data-link\n";
    std::fs::write(&file, defaults).unwrap();
    let (output, stdout, stderr) = fprime_gk(&["check", "--deployment", ".", "--no-app"], &dir);
    let unchanged = ["adapter: tcp-server", "framing: ccsds-tm-tc >", "--comm-tcp-address = 127.0.0.1:50000"];
    assert!(output.status.success() && unchanged.iter().all(|line| stdout.contains(line)), "{stdout}{stderr}");
    assert_eq!(stderr, "");
    std::fs::write(&file, format!("{defaults}  ip-client:\n")).unwrap();
    assert_eq!(notice(&here, &dir), format!("{first} --comm tcp-client\n"));
    std::fs::write(&file, yml).unwrap();

    // The file of the working directory is the one the Python GDS reads; one without a key of the link
    // says nothing.
    std::fs::write(dir.join("fprime-gds.yml"), "command-line-options:\n  uart-device: /dev/ttyUSB0\n").unwrap();
    let line = format!("notice: {} is not read; the same with fprime-gk:", dir.join("fprime-gds.yml").display());
    assert_eq!(notice(&here, &dir), format!("{line} --comm-uart-device /dev/ttyUSB0\n"));
    std::fs::write(dir.join("fprime-gds.yml"), "command-line-options:\n  my-plugin-option: 3\n").unwrap();
    assert_eq!(notice(&here, &dir), "");
}

/// The tip for an argument of a command that starts with a dash names a command line that is accepted.
#[test]
fn the_tip_for_an_argument_that_starts_with_a_dash_is_accepted() {
    let dir = scratch("dash");
    let send = ["command-send", "T.c.NO_OP", "--url", "http://127.0.0.1:1", "--arguments"];
    for before in [&[][..], &["first"], &["1", "-5"]] {
        let (output, _, stderr) = fprime_gk(&[&send[..], before, &["-x"]].concat(), &dir);
        assert_eq!(output.status.code(), Some(2), "{stderr}");
        assert!(stderr.contains("use '--arguments=-x'") && !stderr.contains("-- -x"), "{stderr}");
        // The advised line is read: what fails next is the GDS, which no port 1 holds.
        let (output, _, stderr) = fprime_gk(&[&send[..], before, &["--arguments=-x"]].concat(), &dir);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("no GDS answers"), "{stderr}");
    }
}

/// `-d` is `--dictionary` wherever a dictionary is taken, and stays the destination of `files upload`.
#[test]
fn the_short_form_of_dictionary_is_d_on_every_subcommand_that_takes_one() {
    let dir = scratch("short");
    for subcommand in [
        &["run"][..],
        &["check"],
        &["events"],
        &["channels"],
        &["command-send"],
        &["send-raw"],
        &["seqgen"],
        &["prm-write"],
        &["prm-decode"],
        &["dp", "decode"],
        &["dp", "validate"],
    ] {
        let (_, help, _) = fprime_gk(&[subcommand, &["--help"][..]].concat(), &dir);
        assert!(help.contains("-d, --dictionary <"), "{subcommand:?}:\n{help}");
    }
    let (_, help, _) = fprime_gk(&["files", "upload", "--help"], &dir);
    assert!(help.contains("-d, --destination <") && !help.contains("--dictionary"), "{help}");

    for listing in [&["check"][..], &["events", "--list"], &["channels", "--list"], &["command-send", "--list"]] {
        let (long, long_out, _) = fprime_gk(&[listing, &["--dictionary", DICTIONARY][..]].concat(), &dir);
        let (short, short_out, stderr) = fprime_gk(&[listing, &["-d", DICTIONARY][..]].concat(), &dir);
        assert!(long.status.success() && short.status.success(), "{listing:?}: {stderr}");
        assert!(!short_out.is_empty() && short_out == long_out, "{listing:?}");
    }
    std::fs::write(dir.join("one.seq"), "R00:00:00 T.c.NO_OP\n").unwrap();
    let (output, _, stderr) = fprime_gk(&["seqgen", "one.seq", "one.bin", "-d", DICTIONARY], &dir);
    assert!(output.status.success() && dir.join("one.bin").exists(), "{stderr}");
}

/// A `--url` without a host is refused as no address: it became a request to a host named `api`.
#[test]
fn a_url_without_a_host_is_refused_by_name() {
    let dir = scratch("url-host");
    for url in ["", "/", "http://", "http:///api/v1", ":5000"] {
        for subcommand in [&["events", "--timeout", "0"][..], &["commands"], &["send-raw", "--hex-string", "00"]] {
            let (output, stdout, stderr) = fprime_gk(&[subcommand, &["--url", url]].concat(), &dir);
            assert_eq!(output.status.code(), Some(1), "{subcommand:?} --url {url:?}: {stdout}{stderr}");
            let said = format!("error: configuration: --url: {url:?} names no host (host:port, or a URL)\n");
            assert_eq!(stderr, said, "{subcommand:?} --url {url:?}");
        }
    }
}

/// A value of `[plugins.x]` that is refused is shown as the file holds it, not as the JSON kept of it.
#[test]
fn a_refused_value_of_a_plugin_option_is_shown_as_the_file_holds_it() {
    let dir = scratch("plugin-values");
    for (table, said) in [
        ("[plugins.files]\ncooldown = nan\n", "[plugins.files] cooldown: nan and inf are not values of an option"),
        ("[plugins.files]\ntimeout = -inf\n", "[plugins.files] timeout: nan and inf are not values of an option"),
        ("[plugins.files]\ntimeout = 1979-05-27\n", "[plugins.files] timeout: \"1979-05-27\" is not accepted"),
        ("[plugins.comm-tcp]\naddress = 1979-05-27T07:32:00Z\n", "\"1979-05-27T07:32:00Z\" is not an address"),
    ] {
        std::fs::write(dir.join("fprime-gk.toml"), table).unwrap();
        for subcommand in ["check", "run"] {
            let (output, _, stderr) =
                fprime_gk(&[subcommand, "--dictionary", DICTIONARY, "--bind", "127.0.0.1:0"], &dir);
            assert_eq!(output.status.code(), Some(1), "{table}: {stderr}");
            assert!(
                stderr.contains(said) && !stderr.contains("null") && !stderr.contains("toml_private"),
                "{table}: {stderr}"
            );
        }
    }
}

/// `commands` is the listing of `command-send --list`: it reads the dictionary named too, without a GDS.
#[test]
fn commands_lists_from_the_dictionary_named_as_command_send_list_does() {
    let dir = scratch("commands-dictionary");
    let nowhere = ["--url", "127.0.0.1:1"];
    let (listed, list, stderr) =
        fprime_gk(&[&["command-send", "--list", "-d", DICTIONARY], &nowhere[..]].concat(), &dir);
    assert!(listed.status.success() && !list.is_empty(), "{stderr}");
    for option in ["-d", "--dictionary"] {
        let (output, stdout, stderr) = fprime_gk(&[&["commands", option, DICTIONARY], &nowhere[..]].concat(), &dir);
        assert!(output.status.success() && stdout == list, "commands {option}: {stdout}{stderr}");
    }
    let (output, stdout, stderr) = fprime_gk(&["commands", "-d", "none.json"], &dir);
    assert_eq!(output.status.code(), Some(1), "{stdout}{stderr}");
    assert!(stderr.starts_with("nothing was listed: ") && stderr.contains("none.json"), "{stderr}");
}

/// A filter of the listing given with a command to send is refused: the command was sent and the filter dropped.
#[test]
fn a_filter_of_the_listing_is_refused_with_a_command_to_send() {
    let dir = scratch("send-filter");
    for filter in [&["-s", "x"][..], &["--search", "x"], &["-i", "1"], &["-c", "T"]] {
        let arguments = [&["command-send", "T.c.NO_OP", "--url", "127.0.0.1:1"], filter].concat();
        let (output, _, stderr) = fprime_gk(&arguments, &dir);
        assert_eq!(output.status.code(), Some(2), "{filter:?}: {stderr}");
        assert!(stderr.contains("--list"), "{filter:?}: {stderr}");
    }
    let (output, stdout, stderr) = fprime_gk(&["command-send", "--list", "-s", "NO_OP", "-d", DICTIONARY], &dir);
    assert!(output.status.success() && stdout.contains("NO_OP"), "{stdout}{stderr}");
}

/// `seqgen`, `prm-write` and `prm-decode` do not write their output over the file they read: the default
/// output of a file that has its extension already, the input named again, a link to it.
#[cfg(unix)]
#[test]
fn an_offline_tool_does_not_write_over_the_file_it_reads() {
    let dir = scratch("same-file");
    let dictionary = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/dictionary/RefTopologyDictionary.json");
    let sequence = "R00:00:00 T.c.NO_OP\n";
    let parameters = r#"{"Ref.wasmSeq": {"SEQ_BASE_DIR": "/seq"}}"#;
    std::fs::write(dir.join("prm.json"), parameters).unwrap();
    let (output, _, stderr) = fprime_gk(&["prm-write", "dat", "prm.json", "-d", dictionary], &dir);
    assert!(output.status.success(), "{stderr}");
    let dat = std::fs::read(dir.join("prm.dat")).unwrap();
    let refused: [(&[&str], &str, &[u8]); 8] = [
        (&["seqgen", "-d", DICTIONARY, "one.bin"], "one.bin", sequence.as_bytes()),
        (&["seqgen", "-d", DICTIONARY, "one.seq", "one.seq"], "one.seq", sequence.as_bytes()),
        (&["seqgen", "-d", DICTIONARY, "one.seq", "./link.bin"], "one.seq", sequence.as_bytes()),
        (&["prm-write", "seq", "-d", dictionary, "in.json", "-o", "in.json"], "in.json", parameters.as_bytes()),
        (&["prm-write", "dat", "-d", dictionary, "in.json", "-o", "hard.dat"], "in.json", parameters.as_bytes()),
        (&["prm-decode", "-d", dictionary, "dat.json"], "dat.json", &dat),
        (&["prm-decode", "-d", dictionary, "in.dat", "-o", "in.dat"], "in.dat", &dat),
        (&["prm-decode", "-d", dictionary, "in.dat", "-f", "csv", "-o", "link.csv"], "in.dat", &dat),
    ];
    for (name, content) in [("one.bin", sequence.as_bytes()), ("one.seq", sequence.as_bytes())] {
        std::fs::write(dir.join(name), content).unwrap();
    }
    std::fs::write(dir.join("in.json"), parameters).unwrap();
    std::fs::write(dir.join("dat.json"), &dat).unwrap();
    std::fs::write(dir.join("in.dat"), &dat).unwrap();
    std::os::unix::fs::symlink("one.seq", dir.join("link.bin")).unwrap();
    std::os::unix::fs::symlink("in.dat", dir.join("link.csv")).unwrap();
    std::fs::hard_link(dir.join("in.json"), dir.join("hard.dat")).unwrap();
    for (args, input, content) in refused {
        let (output, stdout, stderr) = fprime_gk(args, &dir);
        assert_eq!(std::fs::read(dir.join(input)).unwrap(), content, "{args:?} replaced {input}");
        assert_eq!(output.status.code(), Some(1), "{args:?}: {stdout}{stderr}");
        assert!(format!("{stdout}{stderr}").contains("is the same file"), "{args:?}: {stdout}{stderr}");
    }
}

/// `run --help` and `check --help` list the names `--comm`, `--framing` and `--storage` take, and the default.
#[test]
fn the_help_of_run_lists_the_values_of_comm_framing_and_storage() {
    let dir = scratch("help-values");
    for subcommand in ["run", "check"] {
        let (_, help, _) = fprime_gk(&[subcommand, "--help"], &dir);
        for values in [
            "Communication adapter: tcp-client, tcp-server, uart, udp [default: tcp-server]",
            "Framing profile: ccsds, ccsds-space-packet, fprime [default: ccsds]; used instead of",
            "Storage: memory, sqlite [default: sqlite]",
        ] {
            assert!(help.contains(values), "{subcommand}: {values}\n{help}");
        }
    }
}

/// The help of `seqgen --timebase` names a default that the option takes: a number, and the file is the one
/// written without the option.
#[test]
fn the_default_time_base_the_help_of_seqgen_names_is_one_it_takes() {
    let dir = scratch("seqgen-timebase");
    let dir = dir.as_path();
    let (_, help, _) = fprime_gk(&["seqgen", "--help"], dir);
    let line = help.lines().find(|line| line.contains("--timebase")).expect("the option is listed");
    let named = line.split("[default: ").nth(1).expect("a default is named").split([',', ']']).next().unwrap();
    std::fs::write(dir.join("one.seq"), "R00:00:00 T.c.NO_OP\n").unwrap();
    let (output, stdout, stderr) = fprime_gk(&["seqgen", "one.seq", "named.bin", "-d", DICTIONARY, "-t", named], dir);
    assert!(output.status.success(), "-t {named}: {stdout}{stderr}");
    let (output, _, stderr) = fprime_gk(&["seqgen", "one.seq", "absent.bin", "-d", DICTIONARY], dir);
    assert!(output.status.success(), "{stderr}");
    assert_eq!(std::fs::read(dir.join("named.bin")).unwrap(), std::fs::read(dir.join("absent.bin")).unwrap());
    let (output, stdout, _) = fprime_gk(&["seqgen", "one.seq", "-d", DICTIONARY, "-t", "any"], dir);
    assert!(!output.status.success() && stdout.contains("Could not parse time base any"), "{stdout}");
}

/// A string parameter the tools cannot keep is named on the error output: a text no sequence holds is
/// refused by `prm-write seq`, and `prm-decode` warns of bytes that are not UTF-8.
#[test]
fn the_parameter_tools_name_a_string_they_cannot_keep() {
    let dir = scratch("prm");
    let dictionary = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/dictionary/RefTopologyDictionary.json");
    std::fs::write(dir.join("both.json"), r#"{"Ref.wasmSeq": {"SEQ_BASE_DIR": "it's \"a\""}}"#).unwrap();
    let (output, _, stderr) = fprime_gk(&["prm-write", "seq", "both.json", "-d", dictionary], &dir);
    assert!(!output.status.success() && !dir.join("both.seq").exists(), "{stderr}");
    assert!(stderr.contains("Ref.wasmSeq.SEQ_BASE_DIR: a sequence cannot hold this text"), "{stderr}");

    std::fs::write(dir.join("prm.json"), r#"{"Ref.wasmSeq": {"SEQ_BASE_DIR": "/s\u00e9"}}"#).unwrap();
    let (output, _, stderr) = fprime_gk(&["prm-write", "dat", "prm.json", "-d", dictionary], &dir);
    assert!(output.status.success(), "{stderr}");
    let (output, _, stderr) = fprime_gk(&["prm-decode", "prm.dat", "-d", dictionary, "-o", "whole.json"], &dir);
    assert!(output.status.success() && !stderr.contains("warning"), "{stderr}");
    // The second byte of the last character is replaced: the string is no longer UTF-8.
    let mut dat = std::fs::read(dir.join("prm.dat")).unwrap();
    assert_eq!(dat.pop(), Some(0xA9));
    dat.push(b'(');
    let checksum = !groundkit_core::crc32(&dat[4..]);
    dat[..4].copy_from_slice(&checksum.to_be_bytes());
    std::fs::write(dir.join("cut.dat"), dat).unwrap();
    let (output, _, stderr) = fprime_gk(&["prm-decode", "cut.dat", "-d", dictionary], &dir);
    assert!(output.status.success() && dir.join("cut.json").exists(), "{stderr}");
    assert!(stderr.contains("warning: Ref.wasmSeq.SEQ_BASE_DIR: "), "{stderr}");
    assert!(stderr.contains("prm-write would not write it back unchanged"), "{stderr}");
}

/// A port another program holds: the message says so and names the option that moves it.
#[test]
fn a_port_in_use_is_refused_naming_the_option_that_moves_it() {
    let dir = scratch("held");
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = held.local_addr().unwrap().to_string();
    for (options, option) in [
        (&["--bind", &address][..], "--bind"),
        (&["--bind", "127.0.0.1:0", "--comm-tcp-address", &address], "--comm-tcp-address"),
    ] {
        let run = ["run", "--dictionary", DICTIONARY, "--storage", "memory"];
        let (output, _, stderr) = fprime_gk(&[&run[..], options].concat(), &dir);
        let said = format!(
            "{address}: Address already in use (os error 98): another program holds this port, often a GDS \
             that is still running; stop it or give another address with {option}\n"
        );
        assert!(!output.status.success() && stderr.ends_with(&said), "{option}: {stderr}");
    }
}

#[test]
fn a_plugin_can_be_disabled_in_the_configuration() {
    let dir = scratch("disabled");
    std::fs::write(dir.join("off.toml"), "disabled_plugins = [\"charts\"]\n").unwrap();
    let (output, stdout, _) = fprime_gk(&["check", "--config", "off.toml", "--dictionary", DICTIONARY], &dir);
    assert!(output.status.success());
    let version = env!("CARGO_PKG_VERSION");
    assert!(!stdout.contains(&format!("charts {version}")) && stdout.contains(&format!("channels {version}")));
}

/// LNK-9: the largest TM frame is the same from the option and from the configuration file.
#[test]
fn a_ccsds_frame_size_above_65535_is_refused_from_the_option_and_from_the_file() {
    let dir = scratch("frame-size");
    let file = |size: &str| {
        std::fs::write(dir.join("size.toml"), format!("[plugins.framing-ccsds]\nframe-size = \"{size}\"\n")).unwrap();
        fprime_gk(&["check", "--config", "size.toml", "--framing", "ccsds", "--dictionary", DICTIONARY], &dir)
    };
    let option = |size: &str| {
        let size = format!("--framing-ccsds-frame-size={size}");
        fprime_gk(&["check", "--framing", "ccsds", "--dictionary", DICTIONARY, &size], &dir)
    };
    for size in ["65536", "1048576"] {
        for (output, _, stderr) in [file(size), option(size)] {
            assert!(!output.status.success(), "{size} is accepted");
            assert!(stderr.contains(&format!("frame-size: \"{size}\" is not a number from 9 to 65535")), "{stderr}");
        }
    }
    for (output, _, stderr) in [file("65535"), option("65535")] {
        assert!(output.status.success(), "{stderr}");
    }
}

/// The command line is built before the file is read: the subcommand is still parsed, then refused.
#[test]
fn a_subcommand_of_a_disabled_plugin_is_refused_naming_the_plugin() {
    let dir = scratch("disabled-subcommand");
    std::fs::write(dir.join("fprime-gk.toml"), "disabled_plugins = [\"online\", \"repl\"]\n").unwrap();
    for subcommand in ["events", "channels", "commands"] {
        let (output, _, stderr) = fprime_gk(&[subcommand, "--url", "127.0.0.1:1"], &dir);
        assert_eq!(output.status.code(), Some(1), "{subcommand}: {stderr}");
        let said = format!(
            "error: configuration: `fprime-gk {subcommand}` is a subcommand of plugin \"online\", \
             which is in disabled_plugins\n"
        );
        assert!(stderr.ends_with(&said) && !stderr.contains("panicked"), "{subcommand}: {stderr}");
    }
}

#[test]
fn an_option_of_a_disabled_plugin_is_refused_saying_it_is_disabled() {
    let dir = scratch("disabled-option");
    std::fs::write(dir.join("off.toml"), "disabled_plugins = [\"comm-uart\"]\n").unwrap();
    let arguments = ["check", "--config", "off.toml", "--dictionary", DICTIONARY, "--comm-uart-baud", "9600"];
    let (output, _, stderr) = fprime_gk(&arguments, &dir);
    assert!(!output.status.success());
    assert!(
        stderr.contains("an option of plugin \"comm-uart\" is set and the plugin is in disabled_plugins"),
        "{stderr}"
    );
    // A name no plugin has is said as before.
    std::fs::write(dir.join("unknown.toml"), "[plugins.nothing]\nlevel = 1\n").unwrap();
    let (_, _, stderr) = fprime_gk(&["check", "--config", "unknown.toml", "--dictionary", DICTIONARY], &dir);
    assert!(stderr.contains("[plugins.nothing]: no plugin has this name"), "{stderr}");
}

#[test]
fn a_configuration_file_that_does_not_parse_is_reported_on_one_line() {
    let dir = scratch("syntax");
    std::fs::write(dir.join("bad.toml"), "comm = \"tcp\"\ndisabled_plugins = \"charts\"\n").unwrap();
    let (output, _, stderr) = fprime_gk(&["check", "--config", "bad.toml", "--dictionary", DICTIONARY], &dir);
    assert!(!output.status.success());
    let error = stderr.lines().find(|line| line.starts_with("error: ")).expect("an error line");
    assert!(!stderr.contains("\\n"), "{stderr}");
    assert!(error.contains("line 2, column 20: invalid type: string \"charts\", expected a sequence"), "{stderr}");
    assert!(error.ends_with("in `disabled_plugins = \"charts\"`"), "{stderr}");
}

#[test]
fn disabling_a_plugin_that_another_needs_is_refused_naming_both() {
    let dir = scratch("needed");
    std::fs::write(dir.join("off.toml"), "disabled_plugins = [\"events\"]\n").unwrap();
    let (output, _, stderr) = fprime_gk(&["check", "--config", "off.toml", "--dictionary", DICTIONARY], &dir);
    assert!(!output.status.success());
    assert!(
        stderr.contains("plugin \"online\" requires record kind \"fprime.event\", which no plugin registers"),
        "{stderr}"
    );
    // With every plugin that needs it disabled as well, the GDS starts.
    std::fs::write(
        dir.join("off.toml"),
        "disabled_plugins = [\"events\", \"files\", \"sequences\", \"online\", \"repl\"]\n",
    )
    .unwrap();
    assert!(fprime_gk(&["check", "--config", "off.toml", "--dictionary", DICTIONARY], &dir).0.status.success());
}

#[test]
fn mistakes_stop_startup_with_a_message() {
    let dir = scratch("mistakes");
    std::fs::write(dir.join("bad.toml"), "colour = 1\n").unwrap();
    std::fs::write(dir.join("bad.json"), "{").unwrap();
    for (args, message) in [
        (&["check"][..], "no dictionary"),
        (&["check", "--dictionary", "nope.json"], "nope.json"),
        (&["check", "--dictionary", "bad.json"], "bad.json"),
        (
            &["check", "--dictionary", DICTIONARY, "--comm", "pigeon"],
            "unknown adapter \"pigeon\"; available: tcp-client, tcp-server",
        ),
        (&["check", "--dictionary", DICTIONARY, "--framing", "x"], "unknown framing profile \"x\""),
        (&["check", "--config", "bad.toml"], "colour"),
        (&["check", "--config", "missing.toml"], "missing.toml"),
    ] {
        let (output, _, stderr) = fprime_gk(args, &dir);
        assert!(!output.status.success(), "{args:?}");
        assert!(stderr.contains(message), "{args:?}: {stderr}");
    }
}

/// A commit limit of 0 would put every commit over its limit: records delivered and not stored (STO-9).
#[test]
fn a_commit_timeout_of_zero_is_refused_by_check_and_run() {
    let dir = scratch("commit-zero");
    std::fs::write(dir.join("fprime-gk.toml"), "commit_timeout_ms = 0\n").unwrap();
    for subcommand in ["check", "run"] {
        // On a free port: the default one is taken on a machine where a GDS runs.
        let (output, _, stderr) = fprime_gk(&[subcommand, "--dictionary", DICTIONARY, "--bind", "127.0.0.1:0"], &dir);
        assert_eq!(output.status.code(), Some(1), "{subcommand}: {stderr}");
        let said = "error: configuration: commit_timeout_ms = 0: a time in milliseconds, 1 or more\n";
        assert!(stderr.ends_with(said), "{subcommand}: {stderr}");
        assert!(!dir.join("logs").exists(), "{subcommand} left a run directory");
    }
    std::fs::write(dir.join("fprime-gk.toml"), "commit_timeout_ms = 1\n").unwrap();
    assert!(fprime_gk(&["check", "--dictionary", DICTIONARY, "--bind", "127.0.0.1:0"], &dir).0.status.success());
}

#[test]
fn check_without_a_dictionary_finds_the_deployment_of_the_project_it_is_started_in() {
    let dir = scratch("detect");
    let built = dir.join("build-artifacts/Linux/Hi_First");
    let source = dir.join("Hi/First");
    for made in [built.join("dict"), built.join("bin"), source.clone()] {
        std::fs::create_dir_all(made).unwrap();
    }
    std::fs::copy(DICTIONARY, built.join("dict/FirstTopologyDictionary.json")).unwrap();
    executable(&built.join("bin/First"));
    // As `fprime-gds` in the directory of the deployment: no option names the dictionary or the application.
    let (output, stdout, stderr) = fprime_gk(&["check"], &source);
    assert!(output.status.success(), "{stderr}");
    let (dictionary, app) = (built.join("dict/FirstTopologyDictionary.json"), built.join("bin/First"));
    assert!(stdout.contains(&format!("dictionary: {} ", dictionary.display())), "{stdout}");
    assert!(stdout.contains(&format!("application: {}\n", app.display())), "{stdout}");
    assert!(stderr.contains(&format!("deployment: {} (found from this directory)", dictionary.display())), "{stderr}");
    // The application is left out or replaced as with --deployment; a dictionary that is given is the one used.
    let (_, stdout, _) = fprime_gk(&["check", "--no-app"], &source);
    assert!(stdout.contains(&format!("dictionary: {} ", dictionary.display())) && stdout.contains("application: none"));
    let (_, stdout, stderr) = fprime_gk(&["check", "--dictionary", DICTIONARY], &source);
    assert!(stdout.contains(&format!("dictionary: {DICTIONARY} ")) && stdout.contains("application: none"), "{stdout}");
    assert!(!stderr.contains("found from this directory"), "{stderr}");
    // A GDS that only reads its database starts no application and looks for no deployment.
    let (output, _, stderr) = fprime_gk(&["check", "--read-only"], &source);
    assert!(!output.status.success() && !stderr.contains("found from this directory"), "{stderr}");

    // A second deployment and a directory named as neither: no guess, the error names both and the option.
    let second = dir.join("build-artifacts/Linux/Second");
    for made in [second.join("dict"), second.join("bin")] {
        std::fs::create_dir_all(made).unwrap();
    }
    let (output, _, stderr) = fprime_gk(&["check"], &dir);
    assert!(!output.status.success());
    assert!(stderr.contains("no dictionary") && stderr.contains("fprime-gk run --deployment"), "{stderr}");
    assert!(
        stderr.contains(&built.display().to_string()) && stderr.contains(&second.display().to_string()),
        "{stderr}"
    );
    let (output, _, _) = fprime_gk(&["check"], &source);
    assert!(output.status.success(), "the directory names its deployment");
}

#[test]
fn a_refused_option_of_run_leaves_no_run_directory() {
    let dir = scratch("refused");
    for options in [
        &["--bind", "1.2.3.4:99999"][..],
        &["--comm", "pigeon"],
        &["--framing", "x"],
        &["--comm-tcp-address", "nonsense"],
        &["--framing", "ccsds", "--framing-ccsds-vcid", "abc"],
        &["--framing", "ccsds", "--framing-ccsds-frame-size", "3"],
        &["--data-products-max-bytes", "abc"],
    ] {
        let (output, _, stderr) = fprime_gk(&[&["run", "--dictionary", DICTIONARY], options].concat(), &dir);
        assert!(!output.status.success(), "{options:?}");
        assert!(stderr.contains("error: configuration:"), "{options:?}: {stderr}");
        assert!(!dir.join("logs").exists(), "{options:?} left a run directory");
    }
}

/// Refusals that come after the options are read: the link port, the database, the application.
#[test]
fn a_run_refused_at_start_leaves_nothing_behind() {
    let dir = scratch("nothing");
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = held.local_addr().unwrap().to_string();
    std::fs::write(dir.join("junk.db"), "not a database").unwrap();
    let before = std::fs::read(dir.join("junk.db")).unwrap();
    for options in
        [&["--comm-tcp-address", &address][..], &["--database", "junk.db"], &["--app", "no-such-application"]]
    {
        let run = ["run", "--dictionary", DICTIONARY, "--bind", "127.0.0.1:0", "--comm-tcp-address", "127.0.0.1:0"];
        let (output, _, stderr) = fprime_gk(&[&run[..], options].concat(), &dir);
        assert!(!output.status.success(), "{options:?}");
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(left, ["junk.db"], "{options:?}: {stderr}");
        assert_eq!(std::fs::read(dir.join("junk.db")).unwrap(), before);
    }
    // A `logs` directory that was there stays, without the run.
    std::fs::create_dir(dir.join("logs")).unwrap();
    let run = ["run", "--dictionary", DICTIONARY, "--bind", "127.0.0.1:0", "--comm-tcp-address", &address];
    assert!(!fprime_gk(&run, &dir).0.status.success());
    assert_eq!(std::fs::read_dir(dir.join("logs")).unwrap().count(), 0);
}

/// An application that cannot be started ends `run` before storage is opened: a database kept across
/// runs holds no run of it and is not written.
#[test]
fn an_application_that_cannot_start_leaves_no_run_in_the_database() {
    use std::io::{BufRead, BufReader, Read, Write};
    let dir = scratch("no-run");
    let run = ["run", "--dictionary", DICTIONARY, "--bind", "127.0.0.1:0", "--comm-tcp-address", "127.0.0.1:0"];
    let run = [&run[..], &["--database", "kept.db"]].concat();
    // One run, ended as Ctrl-C does.
    let mut server = Command::new(env!("CARGO_BIN_EXE_fprime-gk"))
        .args(&run)
        .current_dir(&dir)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(server.stderr.take().unwrap()).lines().map(Result::unwrap);
    let listening = lines.find(|line| line.starts_with("listening on http://")).expect("the server started");
    // It answers: it serves, and ends on a signal.
    let mut connection = std::net::TcpStream::connect(listening.rsplit('/').next().unwrap()).unwrap();
    connection.write_all(b"GET /api/v1/status HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").unwrap();
    connection.read_to_string(&mut String::new()).unwrap();
    let pid = rustix::process::Pid::from_raw(server.id() as i32).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    assert!(server.wait().unwrap().success());
    let listing = |of: &std::path::Path| {
        let mut names: Vec<_> = std::fs::read_dir(of).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let before = (std::fs::read(dir.join("kept.db")).unwrap(), listing(&dir), listing(&dir.join("logs")));
    assert_eq!(before.1, ["kept.db", "logs"]);

    let (output, _, stderr) = fprime_gk(&[&run[..], &["--app", "no-such-application"]].concat(), &dir);
    assert!(!output.status.success() && stderr.contains("--app no-such-application: "), "{stderr}");
    assert_eq!((listing(&dir), listing(&dir.join("logs"))), (before.1, before.2), "{stderr}");
    assert!(std::fs::read(dir.join("kept.db")).unwrap() == before.0, "the database was written");
}

/// A GDS that only reads a database has no link: `--app` is refused as with `--replay`, whether the
/// command line or the file asks for read-only, and by `check` as by `run`.
#[test]
fn a_read_only_gds_refuses_a_flight_application() {
    let dir = scratch("read-only-app");
    let deployment = dir.join("build-artifacts/Linux/Demo");
    for part in ["dict", "bin"] {
        std::fs::create_dir_all(deployment.join(part)).unwrap();
    }
    std::fs::copy(DICTIONARY, deployment.join("dict/DemoTopologyDictionary.json")).unwrap();
    executable(&deployment.join("bin/Demo"));
    std::fs::write(dir.join("reads.toml"), "read_only = true\n").unwrap();
    let app: &[&str] = &["--dictionary", DICTIONARY, "--app", "/bin/true"];
    let found: &[&str] = &["--deployment", dir.to_str().unwrap()];
    // No database is there: a `run` that is not refused for the application ends on the database, not here.
    for subcommand in ["run", "check"] {
        for read_only in [&["--read-only"][..], &["--config", "reads.toml"]] {
            for (application, option) in [(app, "--app"), (found, "--deployment")] {
                let arguments = [&[subcommand, "--database", "none.db"], read_only, application].concat();
                let (output, _, stderr) = fprime_gk(&arguments, &dir);
                assert_eq!(output.status.code(), Some(1), "{arguments:?}: {stderr}");
                let said = format!("error: configuration: {option} starts a flight application, which a read-only GDS");
                assert!(stderr.contains(&said), "{arguments:?}: {stderr}");
            }
        }
    }
    // The dictionary of a deployment can still be used, with a database that is there.
    std::fs::write(dir.join("there.db"), "").unwrap();
    let arguments = [&["check", "--read-only", "--no-app", "--database", "there.db"], found].concat();
    let (output, stdout, stderr) = fprime_gk(&arguments, &dir);
    assert!(output.status.success() && stdout.contains("application: none"), "{stdout}{stderr}");
}

/// LNK-14: a signal that comes while the GDS starts, here as it says that it listens, stops it as any
/// other does: status 0, without the wait of a stop that hangs, the file alone being the database.
#[test]
fn a_signal_as_the_gds_says_it_listens_stops_it() {
    use std::io::{BufRead, BufReader};
    let dir = scratch("signal-at-start");
    let run = ["run", "--dictionary", DICTIONARY, "--bind", "127.0.0.1:0", "--comm-tcp-address", "127.0.0.1:0"];
    let mut server = Command::new(env!("CARGO_BIN_EXE_fprime-gk"))
        .args(run)
        .args(["--database", "kept.db", "--no-page"])
        .current_dir(&dir)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(server.stderr.take().unwrap()).lines().map(Result::unwrap);
    lines.find(|line| line.starts_with("listening on http://")).expect("the server started");
    let pid = rustix::process::Pid::from_raw(server.id() as i32).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    let rest: Vec<String> = lines.collect();
    let status = server.wait().unwrap();
    let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    left.sort();
    assert!(
        status.success() && left == ["kept.db", "logs"],
        "{status}; left: {left:?}; the log after the signal: {rest:?}"
    );
}

/// A signal the GDS was started ignoring (a background job of a script, `nohup`) stays ignored: no
/// handler is installed for it, it keeps serving after one, and stops on SIGTERM.
#[cfg(target_os = "linux")]
#[test]
fn a_signal_the_gds_was_started_ignoring_stays_ignored() {
    use rustix::process::Signal;
    use std::io::{BufRead, BufReader, Read, Write};
    for (name, signal) in [("INT", Signal::INT), ("HUP", Signal::HUP)] {
        let dir = scratch(&format!("ignored-{name}"));
        let mut server = Command::new("sh")
            .args(["-c", &format!("trap '' {name}; exec \"$0\" \"$@\""), env!("CARGO_BIN_EXE_fprime-gk")])
            .args(["run", "--dictionary", DICTIONARY, "--bind", "127.0.0.1:0", "--comm-tcp-address", "127.0.0.1:0"])
            .args(["--database", "kept.db", "--no-page"])
            .current_dir(&dir)
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(server.stderr.take().unwrap()).lines().map(Result::unwrap);
        let listening = lines.find(|line| line.starts_with("listening on http://")).expect("the server started");
        let address = listening.rsplit('/').next().unwrap().split(' ').next().unwrap();
        let status = std::fs::read_to_string(format!("/proc/{}/status", server.id())).unwrap();
        let mask = |field: &str| {
            let line = status.lines().find_map(|line| line.strip_prefix(field)).unwrap();
            u64::from_str_radix(line.trim(), 16).unwrap() & (1 << (signal.as_raw() - 1)) != 0
        };
        let (ignored, caught) = (mask("SigIgn:"), mask("SigCgt:"));
        let pid = rustix::process::Pid::from_raw(server.id() as i32).unwrap();
        rustix::process::kill_process(pid, signal).unwrap();
        let mut connection = std::net::TcpStream::connect(address).unwrap();
        connection.write_all(b"GET /api/v1/status HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").unwrap();
        let mut answer = String::new();
        connection.read_to_string(&mut answer).unwrap();
        rustix::process::kill_process(pid, Signal::TERM).unwrap();
        let rest: Vec<String> = lines.collect();
        let ended = server.wait().unwrap();
        assert_eq!((ignored, caught), (true, false), "SIG{name}: ignored, caught");
        assert!(answer.starts_with("HTTP/1.1 200") && ended.success(), "SIG{name}: {ended}; {answer}; {rest:?}");
    }
}

/// SEC-11: an address that is not a loopback one is said at start and in `/status`; the default is not.
#[test]
fn a_bind_address_other_machines_reach_is_warned_about_at_start_and_in_the_status() {
    use std::io::{BufRead, BufReader, Read, Write};
    for (bind, warned) in [("0.0.0.0:0", true), ("127.0.0.1:0", false)] {
        let dir = scratch(if warned { "exposed" } else { "loopback" });
        let mut server = Command::new(env!("CARGO_BIN_EXE_fprime-gk"))
            .args(["run", "--dictionary", DICTIONARY, "--storage", "memory", "--comm-tcp-address", "127.0.0.1:0"])
            .args(["--bind", bind])
            .current_dir(&dir)
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(server.stderr.take().unwrap()).lines().map(Result::unwrap);
        let listening = lines.find(|line| line.starts_with("listening on http://")).expect("the server started");
        let port = listening.rsplit(':').next().unwrap().split(' ').next().unwrap().to_string();
        let mut connection = std::net::TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        let request = format!("GET /api/v1/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
        connection.write_all(request.as_bytes()).unwrap();
        let mut status = String::new();
        connection.read_to_string(&mut status).unwrap();
        server.kill().unwrap();
        server.wait().unwrap();
        let said: Vec<String> = lines.filter(|line| line.contains("no sign-in")).collect();
        assert_eq!((said.len() == 1, status.contains("no sign-in")), (warned, warned), "{said:?}\n{status}");
        if warned {
            assert!(said[0].contains(&format!("--bind 0.0.0.0:{port}")) && said[0].contains("command the spacecraft"));
        }
    }
}

/// C-03: a time no clock can wait is a usage error as any other, not a panic.
#[test]
fn a_timeout_too_long_to_wait_is_refused_with_a_message() {
    let dir = scratch("timeout");
    for subcommand in ["events", "channels"] {
        // `1e19` is a duration, but not one that can be added to now.
        for timeout in ["1e300", "1e19"] {
            let (output, _, stderr) = fprime_gk(&[subcommand, "--dictionary", DICTIONARY, "--timeout", timeout], &dir);
            assert_eq!(output.status.code(), Some(1), "{stderr}");
            assert!(
                stderr.contains("--timeout: 1") && stderr.contains("is not between 0 and 1000000000 seconds"),
                "{stderr}"
            );
            assert!(!stderr.contains("panicked"), "{stderr}");
        }
    }
}

/// A dictionary file of one command `c.GO`, and its path.
fn dictionary_file(dir: &std::path::Path, deployment: &str, opcode: u32, framework: &str) -> String {
    let path = dir.join(format!("{deployment}.json"));
    let text = format!(
        r#"{{"metadata": {{"deploymentName": "{deployment}", "projectVersion": "1", "frameworkVersion": "{framework}",
            "dictionarySpecVersion": "1"}}, "typeDefinitions": [], "constants": [],
            "commands": [{{"name": "c.GO", "opcode": {opcode}}}], "parameters": [], "events": [],
            "telemetryChannels": [], "records": [], "containers": [], "telemetryPacketSets": []}}"#
    );
    std::fs::write(&path, text).unwrap();
    path.to_string_lossy().into_owned()
}

#[test]
fn merge_dictionary_takes_its_prefixes_and_each_flag_from_the_command_line() {
    let dir = scratch("merge");
    let one = dictionary_file(&dir, "One", 1, "4");
    let (two, newer) = (dictionary_file(&dir, "Two", 2, "4"), dictionary_file(&dir, "Newer", 2, "5"));
    // The options, and the names of the two commands in the file written (none: refused, nothing written).
    let cases: [(&[&str], &[&str]); 6] = [
        (&[&one, &newer, "--prefix", "Left", "--prefix", "Right.x", "--permissive"], &["Left.c.GO", "Right.x.c.GO"]),
        (&[&one, &newer, "--prefix", "Left", "--prefix", "Right.x", "--prefer-primary"], &[]),
        (&[&one, &two, "--no-namespace", "--prefer-primary"], &["c.GO"]),
        (&[&one, &two, "--no-namespace", "--permissive"], &[]),
        (&[&one, &two, "--no-namespace"], &[]),
        (&[&one, &two, "--namespace-all"], &["One.c.GO", "Two.c.GO"]),
    ];
    for (options, names) in cases {
        let output = dir.join("merged.json");
        let _ = std::fs::remove_file(&output);
        let (status, _, stderr) =
            fprime_gk(&[&["merge-dictionary", "--output", "merged.json"], options].concat(), &dir);
        if names.is_empty() {
            assert!(status.status.code() == Some(1) && !output.exists(), "{options:?}: {stderr}");
            continue;
        }
        assert!(status.status.success(), "{options:?}: {stderr}");
        let merged = std::fs::read_to_string(&output).unwrap();
        let written: Vec<&str> =
            merged.lines().filter_map(|line| line.trim().strip_prefix("\"name\": \"")?.strip_suffix("\",")).collect();
        assert_eq!(written, names, "{options:?}");
    }
    for (options, problem) in [
        (&["--prefix", "Left"][..], "--prefix must be given exactly twice, once per dictionary"),
        (&["--prefix", "Left", "--prefix", "Left"], "--prefix values must be distinct dotted identifiers"),
        (&["--prefix", "Left", "--prefix", "not a name"], "--prefix values must be distinct dotted identifiers"),
        (&["--prefix", "Left", "--prefix", "Right", "--no-namespace"], "cannot be used with"),
    ] {
        let (status, _, stderr) = fprime_gk(&[&["merge-dictionary", &one, &two], options].concat(), &dir);
        assert!(status.status.code() == Some(2) && stderr.contains(problem), "{options:?}: {stderr}");
        assert!(!dir.join("MergedAppDictionary.json").exists(), "{options:?}");
    }
}

/// The text of a long (`--name`) or short (`-n`) option at the start of `word`, if it is one.
fn option_in(word: &str) -> Option<&str> {
    let name = word.trim_start_matches('-');
    let dashes = word.len() - name.len();
    let end = name.find(|c: char| !(c.is_ascii_lowercase() || c == '-')).unwrap_or(name.len());
    let long = dashes == 2 && end > 1;
    let short = dashes == 1 && end == 1 && name.len() == 1;
    (long || short).then(|| &word[..dashes + end])
}

#[test]
fn skill_prints_the_skill_file_and_names_only_what_the_command_line_has() {
    const PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.agents/skills/fprime-groundkit/SKILL.md");
    let skill = std::fs::read_to_string(PATH).unwrap();
    let dir = scratch("skill");
    // A configuration file that cannot be read stops every other subcommand.
    std::fs::write(dir.join("fprime-gk.toml"), "[[[").unwrap();
    let (output, stdout, stderr) = fprime_gk(&["skill"], &dir);
    assert!(output.status.success() && stderr.is_empty(), "{stderr}");
    assert_eq!(stdout, skill, "`fprime-gk skill` does not print the file byte for byte");
    let (_, help, _) = fprime_gk(&["skill", "--help"], &dir);
    assert!(help.contains("fprime-gk skill > ") && !help.contains("--config"), "{help}");

    // The front matter of https://agentskills.io/specification, as plain one-line YAML values.
    let (front, body) = skill.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n")).expect("front matter");
    let fields: Vec<(&str, &str)> = front.lines().map(|line| line.split_once(": ").expect("key: value")).collect();
    let [("name", name), ("description", description)] = fields[..] else { panic!("name, then description: {front}") };
    assert_eq!(std::path::Path::new(PATH).parent().unwrap().file_name().unwrap(), name, "name is the directory");
    assert!((1..=64).contains(&name.len()) && !name.starts_with('-') && !name.ends_with('-') && !name.contains("--"));
    assert!(name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'), "{name}");
    assert!((1..=1024).contains(&description.chars().count()), "description: 1 to 1024 characters");
    let plain = |text: &str| text.starts_with(char::is_alphanumeric) && !text.contains(": ") && !text.contains(" #");
    assert!(plain(description) && description == description.trim(), "description is not a plain YAML value");
    assert!(!body.trim().is_empty());

    // Every `fprime-gk <subcommand>` of the text exists, with the options that follow it up to the end of
    // its code; every other long option is one of some subcommand the text names.
    let helps: std::cell::RefCell<std::collections::BTreeMap<String, String>> = Default::default();
    let help_of = |subcommand: &[&str]| {
        let key = subcommand.join(" ");
        if let Some(help) = helps.borrow().get(&key) {
            return Some(help.clone());
        }
        let (output, help, _) = fprime_gk(&[subcommand, &["--help"]].concat(), &dir);
        output.status.success().then(|| helps.borrow_mut().entry(key).or_insert(help).clone())
    };
    let has = |help: &str, option: &str| {
        help.split(|c: char| c.is_whitespace() || c == ',').any(|word| word == option || word == format!("{option}="))
    };
    for (number, line) in body.lines().enumerate() {
        for call in line.split("fprime-gk ").skip(1) {
            let call = call.split(['`', '|', '#', ';']).next().unwrap();
            let mut words = call.split_whitespace();
            let word = words.next().map(|word| word.trim_end_matches(|c: char| !c.is_ascii_alphanumeric()));
            let Some(subcommand) = word.filter(|word| word.starts_with(|c: char| c.is_ascii_lowercase())) else {
                continue;
            };
            let mut help = help_of(&[subcommand])
                .unwrap_or_else(|| panic!("line {}: no subcommand `fprime-gk {subcommand}`", number + 1));
            // `fprime-gk files list`, `fprime-gk dp decode`: the options are those of the nested subcommand.
            let rest: Vec<&str> = words.collect();
            if let Some(nested) = rest.first().and_then(|word| help_of(&[subcommand, word])) {
                help = nested;
            }
            for option in rest.iter().filter_map(|word| option_in(word)) {
                assert!(has(&help, option), "line {}: `fprime-gk {subcommand}` has no {option}", number + 1);
            }
        }
    }
    let named = helps.borrow();
    for (number, line) in body.lines().enumerate().filter(|(_, line)| !line.trim_start().starts_with("curl ")) {
        let words = line.split(|c: char| c.is_whitespace() || c == '`' || c == '(');
        for option in words.filter(|word| word.starts_with("--")).filter_map(option_in) {
            assert!(named.values().any(|help| has(help, option)), "line {}: no subcommand has {option}", number + 1);
        }
    }
    assert!(named.len() > 8, "the subcommands of the text were not found: {:?}", named.keys());
}

/// `--search` reads the line as decoded: `--json` changes what is printed, not which items are.
#[test]
fn json_output_does_not_change_what_a_search_selects() {
    let dir = scratch("search");
    let dictionary = dir.join("search.json");
    let text = r#"{"metadata": {"deploymentName": "s", "projectVersion": "1", "frameworkVersion": "1",
        "dictionarySpecVersion": "1"}, "typeDefinitions": [], "constants": [], "commands": [], "parameters": [],
        "events": [{"name": "c.Said", "severity": "ACTIVITY_HI", "formalParams": [], "id": 1, "format": "said",
                    "annotation": "café \"q\""},
                   {"name": "c.Other", "severity": "ACTIVITY_LO", "formalParams": [], "id": 2, "format": "other"}],
        "telemetryChannels": [], "records": [], "containers": [], "telemetryPacketSets": []}"#;
    std::fs::write(&dictionary, text).unwrap();
    let listed = |search: &str, json: &[&str]| {
        let list = ["events", "--list", "--dictionary", dictionary.to_str().unwrap(), "--search", search];
        let (output, stdout, stderr) = fprime_gk(&[&list[..], json].concat(), &dir);
        assert!(output.status.success(), "{stderr}");
        stdout.lines().count()
    };
    // Text that JSON escapes, the name of a JSON key, and text both forms hold.
    for (search, found) in [("café", 1), ("\"q\"", 1), ("severity", 0), ("c.", 2)] {
        assert_eq!((listed(search, &[]), listed(search, &["--json"])), (found, found), "{search}");
    }
}

/// `send-raw --bin-path` reads a regular file only: a named pipe is refused, not waited on.
#[cfg(unix)]
#[test]
fn send_raw_refuses_a_path_that_is_not_a_regular_file() {
    use std::process::Stdio;
    let dir = scratch("pipe");
    let pipe = dir.join("pipe");
    let _ = std::fs::remove_file(&pipe);
    assert!(Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    // The pipe is held open and never written, as by a program that would feed it later.
    let _writer = std::fs::OpenOptions::new().read(true).write(true).open(&pipe).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_fprime-gk"))
        .args(["send-raw", "--url", "127.0.0.1:1", "--bin-path", "pipe"])
        .current_dir(&dir)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let ended = loop {
        match child.try_wait().unwrap() {
            Some(status) => break Some(status),
            None if std::time::Instant::now() > deadline => break None,
            None => std::thread::yield_now(),
        }
    };
    child.kill().ok();
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(ended.is_some(), "send-raw did not end on a named pipe");
    assert_eq!(ended.and_then(|status| status.code()), Some(1), "{stderr}");
    assert!(stderr.ends_with("nothing was sent: binary file pipe: not a file\n"), "{stderr}");
}

/// `--timeout` exits 1 when no item matched, with `--no-follow` as without it.
#[test]
fn a_timeout_without_a_match_fails_with_no_follow_too() {
    use std::io::{BufRead, BufReader};
    let dir = scratch("no-follow");
    let mut server = Command::new(env!("CARGO_BIN_EXE_fprime-gk"))
        .args(["run", "--dictionary", DICTIONARY, "--storage", "memory", "--comm-tcp-address", "127.0.0.1:0"])
        .args(["--no-page", "--bind", "127.0.0.1:0"])
        .current_dir(&dir)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(server.stderr.take().unwrap()).lines().map(Result::unwrap);
    let listening = lines.find(|line| line.starts_with("listening on http://")).expect("the server started");
    let address = listening.trim_start_matches("listening on http://").split(' ').next().unwrap().to_string();
    let ended = |options: &[&str]| {
        let events = ["events", "--url", &address, "--history", "--search", "no such event"];
        let (output, stdout, stderr) = fprime_gk(&[&events[..], options].concat(), &dir);
        (output.status.code(), stdout, stderr)
    };
    let results = [ended(&["--timeout", "0"]), ended(&["--no-follow", "--timeout", "0"]), ended(&["--no-follow"])];
    server.kill().unwrap();
    server.wait().unwrap();
    let nothing = |code| (Some(code), String::new(), String::new());
    assert_eq!(results, [nothing(1), nothing(1), nothing(0)]);
}

/// `seqgen` with a dictionary whose time base field is one byte (`FwTimeBaseStoreType`): what
/// `fprime-seqgen` prints, for a sequence without a command too.
#[test]
fn seqgen_prints_the_size_of_the_records_whatever_the_width_of_the_time_base() {
    let dir = scratch("seqgen-time-base");
    let u8 = r#"{"name": "U8", "kind": "integer", "size": 8, "signed": false}"#;
    let alias = format!(
        r#"{{"kind": "alias", "qualifiedName": "FwTimeBaseStoreType", "type": {u8}, "underlyingType": {u8}}},"#
    );
    let dictionary = std::fs::read_to_string(DICTIONARY).unwrap();
    std::fs::write(
        dir.join("d.json"),
        dictionary.replacen("\"typeDefinitions\": [", &format!("\"typeDefinitions\": [{alias}"), 1),
    )
    .unwrap();
    std::fs::write(dir.join("empty.seq"), "; nothing\n").unwrap();
    std::fs::write(dir.join("one.seq"), "R00:00:00 T.c.NO_OP\n").unwrap();
    for (sequence, first) in
        [("empty.seq", "Sequence is 0 bytes with timebase 0x2"), ("one.seq", "Sequence is 19 bytes with timebase 0x2")]
    {
        let (output, stdout, stderr) = fprime_gk(&["seqgen", sequence, "-d", "d.json", "-t", "2"], &dir);
        assert!(output.status.success(), "{sequence}: {stderr}");
        assert_eq!(stdout.lines().next(), Some(first), "{sequence}");
    }
}

/// A stand-in for a GDS that answers its version and takes any other request without answering it:
/// its address, and the first line of each request it was sent.
fn silent_after_the_version() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = requests.clone();
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let mut request = Vec::new();
            let mut part = [0u8; 4096];
            // The head, and the body its `content-length` gives.
            let complete = |request: &[u8]| {
                let text = String::from_utf8_lossy(request).to_ascii_lowercase();
                let Some(head) = text.find("\r\n\r\n") else { return false };
                let length = text[..head].lines().find_map(|line| line.strip_prefix("content-length:"));
                text.len() >= head + 4 + length.and_then(|n| n.trim().parse::<usize>().ok()).unwrap_or(0)
            };
            while !complete(&request) {
                match socket.read(&mut part) {
                    Ok(read) if read > 0 => request.extend_from_slice(&part[..read]),
                    _ => break,
                }
            }
            let line = String::from_utf8_lossy(&request).lines().next().unwrap_or_default().to_string();
            if line.starts_with("GET /api/v1/version ") {
                let body = r#"{"api":1}"#;
                let head = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\n";
                let _ = write!(socket, "{head}content-length: {}\r\n\r\n{body}", body.len());
            }
            seen.lock().unwrap().push(line);
        }
    });
    (address, requests)
}

/// A send the GDS took and did not answer may still be sent: the tool says so and asks nothing more.
#[test]
fn a_send_that_is_not_answered_is_said_to_be_not_known() {
    let dir = scratch("send-not-answered");
    let not_known = |what: &str, stderr: &str| {
        let line = stderr.trim_end();
        assert!(
            line.starts_with(&format!("error: whether {what} is not known: the GDS at http://127.0.0.1:")),
            "{line}"
        );
        assert!(line.ends_with("; check the records before sending again"), "{line}");
        assert_eq!(line.lines().count(), 1, "{line}");
    };

    let (url, requests) = silent_after_the_version();
    let (output, stdout, stderr) = fprime_gk(&["command-send", "Ref.cmdDisp.CMD_NO_OP", "--url", &url], &dir);
    assert_eq!((output.status.code(), stdout.as_str()), (Some(1), ""), "{stderr}");
    not_known("the command was sent", &stderr);
    let asked: Vec<String> = requests.lock().unwrap().iter().map(|line| line.replace(" HTTP/1.1", "")).collect();
    assert_eq!(asked, ["GET /api/v1/version", "POST /api/v1/commands"]);

    let (url, _) = silent_after_the_version();
    let (output, _, stderr) = fprime_gk(&["send-raw", "--hex-string", "0102", "--url", &url], &dir);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    not_known("the bytes were sent", &stderr);

    let (url, requests) = silent_after_the_version();
    let (output, _, stderr) = fprime_gk(&["files", "pause", "--url", &url], &dir);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    match requests.lock().unwrap().iter().any(|line| line.starts_with("POST ")) {
        true => not_known("the pause was done", &stderr),
        false => panic!("files pause asked {:?}: {stderr}", requests.lock().unwrap()),
    }

    // No GDS took the connection: nothing was sent, and the message says no more than that.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let (output, _, stderr) =
        fprime_gk(&["command-send", "Ref.cmdDisp.CMD_NO_OP", "--url", &format!("http://{closed}")], &dir);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.starts_with("error: no GDS answers at ") && !stderr.contains("not known"), "{stderr}");
}
