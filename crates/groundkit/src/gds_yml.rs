//! The `fprime-gds.yml` of a project that comes from the Python GDS: `fprime-gk` does not read it, and
//! `run` and `check` say so in one line, with the options that do the same for the link
//! (docs/migrating-from-fprime-gds.md).

use std::path::{Path, PathBuf};

const NAME: &str = "fprime-gds.yml";

/// Larger than any such file: one beyond it is named, and its keys are not read.
const MAX_BYTES: u64 = 64 * 1024;

/// The file the Python GDS would read for this start: the one of the working directory, else the one of
/// the deployment, else the one of the project.
pub fn find(here: &Path, deployment: Option<&Path>) -> Option<PathBuf> {
    let mut places = vec![here.to_path_buf()];
    if let Some(deployment) = deployment.map(|deployment| here.join(deployment)) {
        let deployment = deployment.as_path();
        // <project>/build-artifacts/<platform>/<name>, as given or found below the directory given.
        let project = deployment.ancestors().nth(3).filter(|_| {
            deployment.ancestors().nth(2).and_then(Path::file_name).is_some_and(|name| name == "build-artifacts")
        });
        let name = deployment.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        places.extend(project.and_then(|project| source_directory(project, &name)));
        places.push(deployment.to_path_buf());
        places.extend(project.map(Path::to_path_buf));
    }
    // The project the working directory is in: the nearest directory with a `settings.ini`.
    places.extend(here.ancestors().find(|dir| dir.join("settings.ini").is_file()).map(Path::to_path_buf));
    places.into_iter().map(|dir| dir.join(NAME)).find(|file| file.is_file())
}

/// The directory below `project` the deployment `name` was built from, when it has the file: `Ref` for
/// `Ref`, `MathProject/MathDeployment` for `MathProject_MathDeployment`.
fn source_directory(project: &Path, name: &str) -> Option<PathBuf> {
    let skipped = |dir: &str| dir.starts_with('.') || dir.starts_with("build-") || dir == "lib" || dir == "fprime";
    let mut level = vec![(project.to_path_buf(), String::new())];
    for _ in 0..3 {
        let mut next = Vec::new();
        for (dir, joined) in &level {
            let mut below: Vec<PathBuf> =
                std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
            below.sort();
            for path in below.into_iter().filter(|path| path.is_dir()) {
                let last = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if skipped(&last) {
                    continue;
                }
                let joined = if joined.is_empty() { last.clone() } else { format!("{joined}_{last}") };
                if (last == name || joined == name) && path.join(NAME).is_file() {
                    return Some(path);
                }
                next.push((path, joined));
            }
        }
        level = next;
    }
    None
}

/// The keys of `command-line-options` with their values as written, a key without a value being a flag.
/// Not a YAML reader: one key per line at the first indentation, which is how these files are written.
pub fn options(text: &str) -> Vec<(String, Option<String>)> {
    let mut options = Vec::new();
    let mut lines = text.lines().skip_while(|line| line.trim_end() != "command-line-options:").skip(1);
    let mut indentation = None;
    for line in &mut lines {
        let entry = line.trim_start();
        if entry.is_empty() || entry.starts_with('#') {
            continue;
        }
        let indent = line.len() - entry.len();
        if indent == 0 {
            break;
        }
        if indent != *indentation.get_or_insert(indent) {
            continue;
        }
        let Some((key, value)) = entry.split_once(':') else { continue };
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            continue;
        }
        // A comment starts at a `#` after a space.
        let value = value.split(" #").next().unwrap_or_default().trim();
        let value = value.trim_matches(|c| c == '"' || c == '\'');
        options.push((key.to_string(), Some(value.to_string()).filter(|value| !value.is_empty())));
    }
    options
}

/// The values `fprime-gk run` has for the options of the link when they are not given.
const DEFAULTS: [(&str, &str); 3] =
    [("comm", "tcp-server"), ("framing", "ccsds"), ("comm-tcp-address", "127.0.0.1:50000")];

/// The one line said at start about `file`: the options of `fprime-gk` that do the same as its keys of the
/// link. `None` when it has no such key, or each is given (`given` takes the name of an option) or is what
/// `fprime-gk` does without it.
pub fn notice(file: &Path, given: &dyn Fn(&str) -> bool) -> Option<String> {
    if std::fs::metadata(file).ok()?.len() > MAX_BYTES {
        return None;
    }
    let options = options(&std::fs::read_to_string(file).ok()?);
    let value = |key: &str| options.iter().find(|(k, _)| k == key).and_then(|(_, value)| value.as_deref());
    // A flag written `key: false` is not set.
    let unset = |text: Option<&str>| text.is_some_and(|text| text.eq_ignore_ascii_case("false"));
    let has = |key: &str| options.iter().any(|(k, text)| k == key && !unset(text.as_deref()));
    let address =
        |host: &str, port: &str| format!("{}:{}", value(host).unwrap_or("127.0.0.1"), value(port).unwrap_or("50000"));
    let mut same: Vec<(&str, String)> = Vec::new();
    for (key, text) in &options {
        if matches!(key.as_str(), "ip-client" | "no-app") && unset(text.as_deref()) {
            continue;
        }
        let text = text.clone().unwrap_or_default();
        let (option, text) = match key.as_str() {
            "ip-client" => ("comm", "tcp-client".into()),
            "communication-selection" => match text.as_str() {
                "ip" if !has("ip-client") => ("comm", "tcp-server".into()),
                "uart" | "udp" => ("comm", text),
                _ => continue,
            },
            "framing-selection" => match text.as_str() {
                "fprime" => ("framing", text),
                "space-packet-space-data-link" => ("framing", "ccsds".into()),
                "space-packet" => ("framing", "ccsds-space-packet".into()),
                _ => continue,
            },
            "ip-address" | "ip-port" => ("comm-tcp-address", address("ip-address", "ip-port")),
            "udp-address" | "udp-send-port" => ("comm-udp-address", address("udp-address", "udp-send-port")),
            "udp-recv-port" => ("comm-udp-recv-port", text),
            "uart-device" => ("comm-uart-device", text),
            "uart-baud" => ("comm-uart-baud", text),
            "no-app" => ("no-app", String::new()),
            _ => continue,
        };
        // What `fprime-gk` does without the option is not something to add.
        if DEFAULTS.contains(&(option, text.as_str())) {
            continue;
        }
        if !given(option) && !same.iter().any(|(named, _)| *named == option) {
            same.push((option, text));
        }
    }
    if same.is_empty() {
        return None;
    }
    let same: Vec<String> =
        same.iter().map(|(option, text)| format!("--{option} {text}").trim_end().to_string()).collect();
    Some(format!("notice: {} is not read; the same with fprime-gk: {}", file.display(), same.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_of_the_command_line_options_are_read_with_their_values() {
        let text = "# A comment\nother:\n  ip-client:\ncommand-line-options:\n  # Why\n  ip-client:\n\n  ip-port: 50055 # the port\n  \
                    uart-device: \"/dev/ttyUSB0\"\n  application-arguments: [\"-p\", \"1\"]\n  list:\n    - a: b\n    - c\n  \
                    not a key: 1\nafter:\n  no-app:\n";
        let flag = |key: &str| (key.to_string(), None);
        let valued = |key: &str, value: &str| (key.to_string(), Some(value.to_string()));
        assert_eq!(
            options(text),
            [
                flag("ip-client"),
                valued("ip-port", "50055"),
                valued("uart-device", "/dev/ttyUSB0"),
                valued("application-arguments", "[\"-p\", \"1\"]"),
                flag("list"),
            ]
        );
        assert_eq!(options("command-line-options:\n"), []);
        assert_eq!(options("ip-client:\n"), []);
    }

    /// `ip-client: false` and `no-app: false` are flags that are not set: nothing is said for them.
    #[test]
    fn a_flag_written_false_is_not_said_as_set() {
        let dir = std::env::temp_dir().join(format!("fprime-gk-gds-yml-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let said = |text: &str| {
            let file = dir.join(NAME);
            std::fs::write(&file, format!("command-line-options:\n{text}")).unwrap();
            notice(&file, &|_| false)
                .map(|line| line.split_once(": ").unwrap().1.split_once(": ").unwrap().1.to_string())
        };
        assert_eq!(said("  ip-client: false\n  no-app: False\n"), None);
        // The link is then the server, which `fprime-gk` is without an option: only the port is said.
        assert_eq!(said("  ip-client: false\n  communication-selection: ip\n"), None);
        assert_eq!(
            said("  ip-client: false\n  communication-selection: ip\n  ip-port: 50055\n").as_deref(),
            Some("--comm-tcp-address 127.0.0.1:50055")
        );
        assert_eq!(
            said("  ip-client:\n  communication-selection: ip\n  ip-port: 50055\n").as_deref(),
            Some("--comm tcp-client --comm-tcp-address 127.0.0.1:50055")
        );
        assert_eq!(said("  ip-client: true\n  no-app:\n").as_deref(), Some("--comm tcp-client --no-app"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
