//! What `fprime-gk run` starts beside the GDS: the flight application of a deployment (`--app`,
//! `--deployment`) and the browser (`--open`).

use groundkit_core::{Error, Result};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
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
    alive: Alive,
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
        let child = tokio::process::Command::new(path)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .kill_on_drop(true)
            .spawn()
            .map_err(at)?;
        tracing::info!(app = %path.display(), ?arguments, "flight application started");
        let alive = Alive(Arc::new(Mutex::new(child.id())));
        let (stop, stopped) = oneshot::channel();
        let name = path.display().to_string();
        // In this order, which is the one they are dropped in: a task that is dropped forgets the process first.
        let mut held = (Forget(alive.clone()), child);
        let task = tokio::spawn(async move {
            let (alive, child) = (&held.0, &mut held.1);
            tokio::select! {
                // The GDS keeps running: its records stay readable and the link waits for an application.
                status = alive.0.wait(child) => match status {
                    Ok(status) => tracing::error!(app = %name, %status, "the flight application ended"),
                    Err(e) => tracing::error!(app = %name, error = %e, "the flight application is lost"),
                },
                _ = stopped => {
                    let pid = child.id().and_then(|pid| i32::try_from(pid).ok()).and_then(rustix::process::Pid::from_raw);
                    if let Some(pid) = pid {
                        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
                    }
                    if tokio::time::timeout(STOP_APP, alive.0.wait(child)).await.is_err() {
                        tracing::warn!(app = %name, "the flight application did not end when asked: killed");
                        let _ = child.start_kill();
                        let _ = alive.0.wait(child).await;
                    }
                }
            }
        });
        Ok(App { alive, stop, task })
    }

    /// Ask the application to end and wait until it has, at most `STOP_APP` (LNK-14).
    pub async fn stop(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }

    /// What kills the application from a thread that cannot wait for `stop` (LNK-14).
    pub(crate) fn alive(&self) -> Alive {
        self.alive.clone()
    }
}

/// The process of the application for as long as it has not been waited for: after that its number may be
/// the one of another process, and is forgotten. The wait and the kill hold the same lock, so a kill never
/// reaches a process that was waited for.
#[derive(Clone)]
pub(crate) struct Alive(Arc<Mutex<Option<u32>>>);

impl Alive {
    /// Kill the application at once, when it still runs. Says whether a signal was sent.
    pub(crate) fn kill(&self) -> bool {
        let mut process = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let pid = process.take().and_then(|pid| i32::try_from(pid).ok()).and_then(rustix::process::Pid::from_raw);
        pid.is_some_and(|pid| rustix::process::kill_process(pid, rustix::process::Signal::KILL).is_ok())
    }

    /// `child.wait()`, which forgets the process in the step that ends the wait.
    async fn wait(&self, child: &mut tokio::process::Child) -> std::io::Result<ExitStatus> {
        std::future::poll_fn(|context| {
            let mut process = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let ended = std::pin::pin!(child.wait()).poll(context);
            if ended.is_ready() {
                *process = None;
            }
            ended
        })
        .await
    }
}

/// Forgets the process when the task that waits for it is dropped with the runtime: the runtime then kills
/// the application and waits for it.
struct Forget(Alive);

impl Drop for Forget {
    fn drop(&mut self) {
        *(self.0).0.lock().unwrap_or_else(|e| e.into_inner()) = None;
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

    #[tokio::test]
    async fn an_application_that_has_ended_is_not_killed_its_number_may_be_of_another_process() {
        // It still runs: the kill of a stop that takes too long reaches it, once.
        let mut app = App::start(Path::new("/bin/sh"), &["-c".into(), "sleep 60".into()], None).unwrap();
        let alive = app.alive();
        assert!(alive.kill());
        (&mut app.task).await.unwrap();
        assert!(!alive.kill());

        // It ended by itself and was waited for: nothing is sent to its number.
        let mut app = App::start(Path::new("/bin/sh"), &["-c".into(), "exit 3".into()], None).unwrap();
        let alive = app.alive();
        (&mut app.task).await.unwrap();
        assert_eq!(*alive.0.lock().unwrap(), None);
        assert!(!alive.kill());

        // The same after an ordinary stop, and when the task is dropped before the application ends.
        let app = App::start(Path::new("/bin/sh"), &["-c".into(), "sleep 60".into()], None).unwrap();
        let alive = app.alive();
        app.stop().await;
        assert!(!alive.kill());
        let app = App::start(Path::new("/bin/sh"), &["-c".into(), "sleep 60".into()], None).unwrap();
        let alive = app.alive();
        app.task.abort();
        assert!(app.task.await.unwrap_err().is_cancelled());
        assert!(!alive.kill());
    }
}
