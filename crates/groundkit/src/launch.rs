//! What `fprime-gk run` starts beside the GDS: the flight application of a deployment (`--app`,
//! `--deployment`) and the browser (`--open`).

use groundkit_core::{Error, Result};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// How long the flight application has to end after it is asked to, before it is killed.
const STOP_APP: Duration = Duration::from_secs(2);

/// The dictionary and the flight application of a deployment that was built.
#[derive(Debug, PartialEq)]
pub struct Deployment {
    pub dictionary: PathBuf,
    pub app: PathBuf,
}

impl Deployment {
    /// Find the deployment in `dir`: `dir` is the build artefact directory of
    /// one deployment (`build-artifacts/<platform>/<name>`, holding `dict/` and `bin/`) or a
    /// directory whose `build-artifacts` holds exactly one.
    pub fn find(dir: &Path) -> Result<Deployment> {
        let is_deployment = |dir: &PathBuf| dir.join("dict").is_dir() && dir.join("bin").is_dir();
        let mut found = vec![dir.to_path_buf()];
        if !is_deployment(&found[0]) {
            // <dir>/build-artifacts/<platform>/<name>
            found = vec![dir.join("build-artifacts")];
            for _ in 0..2 {
                found = found.iter().flat_map(|dir| entries(dir)).collect();
            }
            found.retain(is_deployment);
        }
        let root = match found.as_slice() {
            [root] => root,
            [] => return Err(not_one(dir, "no deployment (a directory with dict/ and bin/)", &found)),
            _ => return Err(not_one(dir, "more than one deployment; name one", &found)),
        };
        let dictionaries: Vec<PathBuf> = entries(&root.join("dict"))
            .into_iter()
            .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().ends_with("Dictionary.json")))
            .collect();
        let apps: Vec<PathBuf> = entries(&root.join("bin")).into_iter().filter(|path| path.is_file()).collect();
        match (dictionaries.as_slice(), apps.as_slice()) {
            ([dictionary], [app]) => Ok(Deployment { dictionary: dictionary.clone(), app: app.clone() }),
            ([_], _) => Err(not_one(&root.join("bin"), "not exactly one application; give --app", &apps)),
            _ => Err(not_one(&root.join("dict"), "not exactly one *Dictionary.json; give --dictionary", &dictionaries)),
        }
    }
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> =
        std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
    entries.sort();
    entries
}

fn not_one(dir: &Path, what: &str, found: &[PathBuf]) -> Error {
    let found: Vec<String> = found.iter().map(|path| path.display().to_string()).collect();
    let found = if found.is_empty() { String::new() } else { format!(" (found: {})", found.join(", ")) };
    Error::Config(format!("--deployment {}: {what}{found}", dir.display()))
}

/// The flight application, running as a child of the GDS.
pub struct App {
    /// For `kill`: the process when it started.
    pub pid: Option<u32>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl App {
    /// Start `path`; what it prints goes to `app.log` in the log directory of the run.
    pub fn start(path: &Path, arguments: &[String], run_dir: Option<&Path>) -> Result<App> {
        let at = |e: std::io::Error| Error::Config(format!("--app {}: {e}", path.display()));
        let output = |dir: &Path| std::fs::File::options().create(true).append(true).open(dir.join("app.log"));
        let (out, err) = match run_dir {
            Some(dir) => (Stdio::from(output(dir).map_err(at)?), Stdio::from(output(dir).map_err(at)?)),
            None => (Stdio::null(), Stdio::null()),
        };
        let mut child = tokio::process::Command::new(path)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .kill_on_drop(true)
            .spawn()
            .map_err(at)?;
        tracing::info!(app = %path.display(), ?arguments, "flight application started");
        let pid = child.id();
        let (stop, stopped) = oneshot::channel();
        let name = path.display().to_string();
        let task = tokio::spawn(async move {
            tokio::select! {
                // The GDS keeps running: its records stay readable and the link waits for an application.
                status = child.wait() => match status {
                    Ok(status) => tracing::error!(app = %name, %status, "the flight application ended"),
                    Err(e) => tracing::error!(app = %name, error = %e, "the flight application is lost"),
                },
                _ = stopped => {
                    let pid = child.id().and_then(|pid| i32::try_from(pid).ok()).and_then(rustix::process::Pid::from_raw);
                    if let Some(pid) = pid {
                        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
                    }
                    if tokio::time::timeout(STOP_APP, child.wait()).await.is_err() {
                        tracing::warn!(app = %name, "the flight application did not end when asked: killed");
                        let _ = child.kill().await;
                    }
                }
            }
        });
        Ok(App { pid, stop, task })
    }

    /// Ask the application to end and wait until it has, at most `STOP_APP` (LNK-14).
    pub async fn stop(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}

/// Kill the application at once, from a thread that cannot wait for `App::stop` (LNK-14).
pub fn kill(pid: u32) {
    if let Some(pid) = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
}

/// Show the page in the browser of the operator. A machine without one is not an error of the GDS.
pub fn open_browser(url: &str) {
    if let Err(e) = open::that_detached(url) {
        tracing::warn!(error = %e, "the browser could not be opened: open {url}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str, files: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("groundkit-launch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for file in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        dir
    }

    #[test]
    fn a_deployment_is_found_in_its_directory_or_above_build_artifacts() {
        let files = ["build-artifacts/Linux/Ref/dict/RefTopologyDictionary.json", "build-artifacts/Linux/Ref/bin/Ref"];
        let dir = scratch("one", &[&files[..], &["build-artifacts/Linux/Ref/dict/notes.txt"]].concat());
        let expected = Deployment { dictionary: dir.join(files[0]), app: dir.join(files[1]) };
        assert_eq!(Deployment::find(&dir).unwrap(), expected);
        assert_eq!(Deployment::find(&dir.join("build-artifacts/Linux/Ref")).unwrap(), expected);
    }

    #[test]
    fn what_is_missing_or_ambiguous_is_said() {
        let none = scratch("none", &["build-artifacts/Linux/readme"]);
        assert!(Deployment::find(&none).unwrap_err().to_string().contains("no deployment"));
        let two = scratch(
            "two",
            &[
                "build-artifacts/Linux/A/dict/ADictionary.json",
                "build-artifacts/Linux/A/bin/A",
                "build-artifacts/Linux/B/dict/BDictionary.json",
                "build-artifacts/Linux/B/bin/B",
            ],
        );
        let error = Deployment::find(&two).unwrap_err().to_string();
        assert!(error.contains("more than one deployment") && error.contains("Linux/A") && error.contains("Linux/B"));
        let apps = scratch("apps", &["dict/ADictionary.json", "bin/A", "bin/A-tool"]);
        assert!(Deployment::find(&apps).unwrap_err().to_string().contains("not exactly one application; give --app"));
        let dictionaries = scratch("dictionaries", &["dict/readme", "bin/A"]);
        assert!(Deployment::find(&dictionaries).unwrap_err().to_string().contains("give --dictionary"));
    }

    #[tokio::test]
    async fn the_application_is_stopped_and_its_output_is_kept() {
        let dir = scratch("app", &["x"]);
        let script = "echo started; trap 'echo ended; exit 0' TERM; while :; do sleep 0.05; done";
        let app = App::start(Path::new("/bin/sh"), &["-c".into(), script.into()], Some(&dir)).unwrap();
        let log = || std::fs::read_to_string(dir.join("app.log")).unwrap_or_default();
        while log() != "started\n" {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let started = std::time::Instant::now();
        app.stop().await;
        assert_eq!(log(), "started\nended\n", "asked to end, not killed");
        assert!(started.elapsed() < STOP_APP);

        // An application that ignores the request is killed after the time allowed.
        let app = App::start(Path::new("/bin/sh"), &["-c".into(), "trap '' TERM; sleep 60".into()], None).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let started = std::time::Instant::now();
        app.stop().await;
        assert!(started.elapsed() < STOP_APP + Duration::from_secs(1));
        assert!(App::start(Path::new("/no/such/app"), &[], None).is_err());
    }
}
