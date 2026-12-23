//! What `fprime-gk run` starts beside the GDS: the flight application of a deployment (`--app`,
//! `--deployment`) and the browser (`--open`).

use groundkit_core::{Error, Result, Status};
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// How long the flight application has to end after it is asked to, before it is killed.
const STOP_APP: Duration = Duration::from_secs(2);

/// The directory of a deployment that was built: `dict/` holds its dictionary, `bin/` its application.
#[derive(Debug, PartialEq)]
pub struct Deployment {
    root: PathBuf,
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
            [] => {
                // A name that is nearly right: the deployments beside the directory that was given.
                let beside: Vec<PathBuf> = match dir.parent() {
                    Some(parent) if !parent.as_os_str().is_empty() => entries(parent),
                    _ => entries(Path::new(".")),
                }
                .into_iter()
                .filter(is_deployment)
                .collect();
                return Err(not_one(dir, "no deployment (a directory with dict/ and bin/)", &beside));
            }
            _ => return Err(not_one(dir, "more than one deployment; name one", &found)),
        };
        Ok(Deployment { root: root.clone() })
    }

    /// The one `*Dictionary.json` of `dict/`.
    pub fn dictionary(&self) -> Result<PathBuf> {
        let dir = self.root.join("dict");
        let dictionaries: Vec<PathBuf> = entries(&dir)
            .into_iter()
            .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().ends_with("Dictionary.json")))
            .collect();
        match dictionaries.as_slice() {
            [dictionary] => Ok(dictionary.clone()),
            _ => Err(not_one(&dir, "not exactly one *Dictionary.json; give --dictionary", &dictionaries)),
        }
    }

    /// The one executable file of `bin/`: the flight software may write others there (the application run
    /// from `bin/` saves its parameters beside itself). Asked only when the application is started.
    pub fn app(&self) -> Result<PathBuf> {
        let dir = self.root.join("bin");
        let apps: Vec<PathBuf> = entries(&dir).into_iter().filter(|path| is_executable(path)).collect();
        match apps.as_slice() {
            [app] => Ok(app.clone()),
            [] => Err(not_one(&dir, "no executable file; give --app, or --no-app", &apps)),
            _ => Err(not_one(&dir, "not exactly one application; give --app, or --no-app", &apps)),
        }
    }

    /// The deployment `fprime-gk run` is for when nothing names a dictionary and it is started in `from`,
    /// a directory of an F Prime project: the build artefact directory `from` is, or the one deployment
    /// under the `build-artifacts` of the nearest directory above that has one. Of several, the one
    /// named as the path of `from` in the project is (`HiNamespace_FirstDeployment` in
    /// `HiNamespace/FirstDeployment`), and no other. The error says what was looked for and the option to give.
    pub fn detect(from: &Path) -> Result<Deployment> {
        let is_deployment = |dir: &PathBuf| dir.join("dict").is_dir() && dir.join("bin").is_dir();
        if is_deployment(&from.to_path_buf()) {
            return Deployment::find(from);
        }
        let no_dictionary = |what: String| Error::Config(format!("no dictionary: {what}"));
        let Some(artifacts) = from.ancestors().map(|dir| dir.join("build-artifacts")).find(|dir| dir.is_dir()) else {
            return Err(no_dictionary(format!(
                "give --dictionary <file> or --deployment <directory>, or set `dictionary` in the configuration \
                 (no build-artifacts directory in {} or above it: is the deployment built?)",
                from.display()
            )));
        };
        let mut found = vec![artifacts.clone()];
        for _ in 0..2 {
            found = found.iter().flat_map(|dir| entries(dir)).collect();
        }
        found.retain(is_deployment);
        // The source of a deployment is at its name from the project: `Hi/First` for `Hi_First`.
        let project = artifacts.parent().unwrap_or(&artifacts);
        let source: Option<String> = from.strip_prefix(project).ok().map(|below| {
            below.components().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("_")
        });
        let named = |dir: &PathBuf| {
            let name = dir.file_name().map(|name| name.to_string_lossy());
            name.is_some() && name.as_deref() == source.as_deref()
        };
        let same_name: Vec<PathBuf> = found.iter().filter(|dir| named(dir)).cloned().collect();
        match (found.as_slice(), same_name.as_slice()) {
            ([one], _) | (_, [one]) => Deployment::find(one),
            ([], _) => Err(no_dictionary(format!(
                "{}/<platform>/<deployment> holds no deployment that was built (a directory with dict/ and bin/); \
                 build it, or give --dictionary <file> or --deployment <directory>",
                artifacts.display()
            ))),
            _ => Err(no_dictionary(format!(
                "{} holds more than one deployment; name one: fprime-gk run --deployment <directory>, with one of {}",
                artifacts.display(),
                found.iter().map(|dir| dir.display().to_string()).collect::<Vec<_>>().join(", ")
            ))),
        }
    }
}

fn is_executable(path: &Path) -> bool {
    path.metadata().is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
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

/// The error starting `path` would end with, when there is one, without starting it.
pub fn check_app(path: &Path) -> Result<()> {
    use rustix::{fs::Access, io::Errno};
    let runs = |file: &Path| match file.is_dir() {
        true => Err(Errno::ACCESS),
        false => rustix::fs::access(file, Access::EXEC_OK),
    };
    // A name alone is looked for in PATH, as the start does.
    let found = match path.to_string_lossy().contains('/') || path == Path::new("") {
        true => runs(path),
        false => {
            let dirs = std::env::var_os("PATH").unwrap_or_default();
            let tried: Vec<_> = std::env::split_paths(&dirs).map(|dir| runs(&dir.join(path))).collect();
            match tried.iter().any(|found| found.is_ok()) {
                true => Ok(()),
                false => {
                    Err(tried.into_iter().filter_map(|t| t.err()).find(|e| *e == Errno::ACCESS).unwrap_or(Errno::NOENT))
                }
            }
        }
    };
    found.map_err(|e| Error::Config(format!("--app {}: {}", path.display(), std::io::Error::from(e))))
}

/// The flight application, running as a child of the GDS.
pub struct App {
    alive: Alive,
    told: Arc<Mutex<Told>>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

/// What the status is told of the application: the status may be made after the application started.
#[derive(Default)]
struct Told {
    status: Option<Status>,
    /// The exit code and the signal, once it ended by itself.
    ended: Option<(Option<i32>, Option<i32>)>,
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
            // A group of its own: what the application starts is stopped with it (LNK-13).
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(at)?;
        tracing::info!(app = %path.display(), ?arguments, "flight application started");
        let alive = Alive(Arc::new(Mutex::new(child.id())));
        let (stop, stopped) = oneshot::channel();
        let told = Arc::new(Mutex::new(Told::default()));
        let ended = told.clone();
        let name = path.display().to_string();
        // In this order, which is the one they are dropped in: a task that is dropped forgets the process first.
        let mut held = (Forget(alive.clone()), child);
        let task = tokio::spawn(async move {
            let (alive, child) = (&held.0, &mut held.1);
            tokio::select! {
                // The GDS keeps running: its records stay readable and the link waits for an application.
                status = alive.0.wait(child) => {
                    match &status {
                        Ok(status) => tracing::error!(app = %name, %status, "the flight application ended"),
                        Err(e) => tracing::error!(app = %name, error = %e, "the flight application is lost"),
                    }
                    let how = status.map(|status| (status.code(), status.signal())).unwrap_or_default();
                    let mut told = ended.lock().unwrap_or_else(|e| e.into_inner());
                    told.ended = Some(how);
                    if let Some(status) = &told.status {
                        status.set_application_ended(how.0, how.1);
                    }
                },
                _ = stopped => {
                    let deadline = tokio::time::Instant::now() + STOP_APP;
                    let pid = child.id().and_then(|pid| i32::try_from(pid).ok()).and_then(rustix::process::Pid::from_raw);
                    if let Some(pid) = pid {
                        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::TERM);
                    }
                    if tokio::time::timeout(STOP_APP, alive.0.wait(child)).await.is_err() {
                        tracing::warn!(app = %name, "the flight application did not end when asked: killed");
                        let _ = child.start_kill();
                        let _ = alive.0.wait(child).await;
                    }
                    if let Some(group) = pid {
                        end_group(group, deadline, &name).await;
                    }
                }
            }
        });
        Ok(App { alive, told, stop, task })
    }

    /// Keep `application` of the status: running, or ended by itself and how (LNK-13).
    pub fn tell(&self, status: &Status) {
        let mut told = self.told.lock().unwrap_or_else(|e| e.into_inner());
        match told.ended {
            Some((exit_code, signal)) => status.set_application_ended(exit_code, signal),
            None => status.set_application_running(),
        }
        told.status = Some(status.clone());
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
        // The group, of which it is the leader: what it started is killed with it.
        pid.is_some_and(|pid| rustix::process::kill_process_group(pid, rustix::process::Signal::KILL).is_ok())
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

/// Wait until no process is left in the group of the application, and kill what is left at `deadline`:
/// a script that started the application ends before it.
async fn end_group(group: rustix::process::Pid, deadline: tokio::time::Instant, name: &str) {
    while group_runs(group) {
        if tokio::time::Instant::now() >= deadline {
            tracing::warn!(app = %name, "a process the flight application started did not end when asked: killed");
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Whether a process of the group still runs. One that ended and that its parent has not waited for yet is
/// still in the group for a signal: what the application started has another parent once the application
/// has ended, which may wait for it late. `/proc` tells them apart; without it, such a process counts.
fn group_runs(group: rustix::process::Pid) -> bool {
    if rustix::process::test_kill_process_group(group).is_err() {
        return false;
    }
    let Ok(processes) = std::fs::read_dir("/proc") else { return true };
    let group = group.as_raw_nonzero().to_string();
    processes.flatten().filter_map(|process| std::fs::read_to_string(process.path().join("stat")).ok()).any(|stat| {
        // After the name, which may hold spaces: the state, the parent, the group.
        let mut fields = stat.rsplit(") ").next().unwrap_or_default().split(' ');
        fields.next() != Some("Z") && fields.nth(1) == Some(&group)
    })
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
            std::fs::write(&path, "").unwrap();
            // An application of `bin/` is executable, a file it wrote there (`PrmDb.dat`) is not.
            if path.parent().unwrap().ends_with("bin") && path.extension().is_none() {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        dir
    }

    #[test]
    fn a_deployment_is_found_in_its_directory_or_above_build_artifacts() {
        let files = ["build-artifacts/Linux/Ref/dict/RefTopologyDictionary.json", "build-artifacts/Linux/Ref/bin/Ref"];
        let dir = scratch("one", &[&files[..], &["build-artifacts/Linux/Ref/dict/notes.txt"]].concat());
        for root in [dir.clone(), dir.join("build-artifacts/Linux/Ref")] {
            let deployment = Deployment::find(&root).unwrap();
            assert_eq!(deployment.dictionary().unwrap(), dir.join(files[0]));
            assert_eq!(deployment.app().unwrap(), dir.join(files[1]));
        }
    }

    #[test]
    fn what_is_missing_or_ambiguous_is_said() {
        let none = scratch("none", &["build-artifacts/Linux/readme"]);
        assert!(Deployment::find(&none).unwrap_err().to_string().contains("no deployment"));
        // A name that is nearly right: the deployments beside it are named.
        let beside = scratch(
            "beside",
            &["Linux/Led_LedDeployment/dict/ADictionary.json", "Linux/Led_LedDeployment/bin/A", "Linux/other/readme"],
        );
        let error = Deployment::find(&beside.join("Linux/Led")).unwrap_err().to_string();
        let found = format!(
            "no deployment (a directory with dict/ and bin/) (found: {})",
            beside.join("Linux/Led_LedDeployment").display()
        );
        assert!(error.ends_with(&found), "{error}");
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
        let apps = Deployment::find(&scratch("apps", &["dict/ADictionary.json", "bin/A", "bin/A-tool"])).unwrap();
        assert!(apps.app().unwrap_err().to_string().contains("not exactly one application; give --app, or --no-app"));
        let dictionaries = Deployment::find(&scratch("dictionaries", &["dict/readme", "bin/A"])).unwrap();
        assert!(dictionaries.dictionary().unwrap_err().to_string().contains("give --dictionary"));
    }

    /// The application run from `bin/` saves its parameters there: only an executable file is an application.
    #[test]
    fn a_file_the_application_wrote_beside_itself_is_not_an_application() {
        let written = scratch("written", &["dict/ADictionary.json", "bin/A", "bin/PrmDb.dat", "bin/DpCat/state.dat"]);
        assert_eq!(Deployment::find(&written).unwrap().app().unwrap(), written.join("bin/A"));
        // A copy that lost its permissions: the message says what is looked for.
        let lost = scratch("lost", &["dict/ADictionary.json", "bin/A.dat"]);
        let error = Deployment::find(&lost).unwrap().app().unwrap_err().to_string();
        assert!(error.contains("no executable file; give --app, or --no-app"), "{error}");
    }

    /// Each of the two is looked for only when it is used: `--no-app` and `--app` with a `bin/` of
    /// several applications, `--dictionary` with a `dict/` of several dictionaries.
    #[test]
    fn what_is_given_by_another_option_is_not_looked_for() {
        let apps = scratch("apps-unused", &["dict/ADictionary.json", "bin/A", "bin/A-tool"]);
        assert_eq!(Deployment::find(&apps).unwrap().dictionary().unwrap(), apps.join("dict/ADictionary.json"));
        let dictionaries = scratch("dictionaries-unused", &["dict/ADictionary.json", "dict/BDictionary.json", "bin/A"]);
        assert_eq!(Deployment::find(&dictionaries).unwrap().app().unwrap(), dictionaries.join("bin/A"));
    }

    #[test]
    fn without_a_name_the_deployment_of_the_project_is_found_from_a_directory_inside_it() {
        let hi = [
            "build-artifacts/Linux/Hi_First/dict/FirstTopologyDictionary.json",
            "build-artifacts/Linux/Hi_First/bin/First",
        ];
        let one =
            scratch("detect-one", &[&hi[..], &["Hi/First/Top/topology.fpp", "build-artifacts/hashes.txt"]].concat());
        let expected = Deployment { root: one.join("build-artifacts/Linux/Hi_First") };
        // From the root of the project, from the source directory of the deployment and below it, and
        // from the build artefact directory itself.
        for from in ["", "Hi/First", "Hi/First/Top", "build-artifacts/Linux/Hi_First"] {
            assert_eq!(Deployment::detect(&one.join(from)).unwrap(), expected, "from {from:?}");
        }

        // Of several, the one named as the path of the directory in the project is.
        let files = [
            &hi[..],
            &[
                "build-artifacts/Linux/Second/dict/SecondTopologyDictionary.json",
                "build-artifacts/Linux/Second/bin/Second",
                "build-artifacts/Linux/TheFirst/dict/TheFirstTopologyDictionary.json",
                "build-artifacts/Linux/TheFirst/bin/TheFirst",
                "Hi/First/Top/x",
                "Second/x",
                "Other/x",
                "Hi/Second/x",
                "Other/First/x",
                "First/x",
            ],
        ]
        .concat();
        let several = scratch("detect-several", &files);
        assert_eq!(Deployment::detect(&several.join("Hi/First")).unwrap().app().unwrap(), several.join(hi[1]));
        assert_eq!(
            Deployment::detect(&several.join("Second")).unwrap().app().unwrap(),
            several.join("build-artifacts/Linux/Second/bin/Second")
        );
        // No guess: the error names the deployments and the option to give.
        // A directory named as a deployment elsewhere in the project is not the source of that deployment.
        for from in ["", "Other", "Hi/Second", "Other/First", "First", "Hi/First/Top"] {
            let error = Deployment::detect(&several.join(from)).unwrap_err().to_string();
            assert!(error.starts_with("configuration: no dictionary: "), "{error}");
            assert!(
                error.contains("more than one deployment") && error.contains("fprime-gk run --deployment"),
                "{error}"
            );
            for name in ["Hi_First", "Second", "TheFirst"] {
                assert!(
                    error.contains(&several.join("build-artifacts/Linux").join(name).display().to_string()),
                    "{error}"
                );
            }
        }

        // Nothing built, and no project at all: what was looked for, and what to give.
        let unbuilt = scratch("detect-unbuilt", &["build-artifacts/Linux/readme", "First/x"]);
        let error = Deployment::detect(&unbuilt.join("First")).unwrap_err().to_string();
        assert!(error.contains(&unbuilt.join("build-artifacts").display().to_string()), "{error}");
        assert!(error.contains("dict/ and bin/") && error.contains("--deployment <directory>"), "{error}");
        let nowhere = scratch("detect-nowhere", &["x"]);
        let error = Deployment::detect(&nowhere).unwrap_err().to_string();
        assert!(error.starts_with("configuration: no dictionary: give --dictionary"), "{error}");
        assert!(
            error.contains("--deployment <directory>") && error.contains("no build-artifacts directory"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn the_application_is_stopped_and_its_output_is_kept() {
        let dir = scratch("app", &["x"]);
        // No `sleep` in the loop: the group is signalled, and the shell would log that its `sleep` was terminated.
        let script = "echo started; trap 'echo ended; exit 0' TERM; while :; do :; done";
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

        // How it ended is in the status, told before or after the end; one that is stopped is not said ended.
        let status = Status::default();
        let said = |status: &Status| status.snapshot()["application"].to_string();
        assert_eq!(said(&status), "null");
        app.tell(&status);
        assert_eq!(said(&status), r#"{"state":"ended","exit_code":3,"signal":null}"#);
        let mut app = App::start(Path::new("/bin/sh"), &["-c".into(), "kill -SEGV $$".into()], None).unwrap();
        // The status may be told on either side of its end.
        let status = Status::default();
        app.tell(&status);
        assert_eq!(status.snapshot()["application"]["state"], if app.task.is_finished() { "ended" } else { "running" });
        (&mut app.task).await.unwrap();
        assert_eq!(said(&status), r#"{"state":"ended","exit_code":null,"signal":11}"#);
        let app = App::start(Path::new("/bin/sh"), &["-c".into(), "sleep 60".into()], None).unwrap();
        let status = Status::default();
        app.tell(&status);
        app.stop().await;
        assert_eq!(status.snapshot()["application"]["state"], "running");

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

    /// The state of a process in `/proc`; `None` once it is gone or only waits to be read by its parent.
    fn running(pid: &str) -> Option<String> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let state = stat.rsplit(") ").next()?.chars().next()?;
        (state != 'Z').then_some(stat)
    }

    /// `stop` waited the whole `STOP_APP` and said it had killed a process, when what the application had
    /// started had ended and its new parent had not waited for it yet.
    #[test]
    fn a_process_that_ended_and_is_not_waited_for_does_not_run_in_its_group() {
        use std::os::unix::process::CommandExt as _;
        let mut child = std::process::Command::new("/bin/sh").args(["-c", "exit"]).process_group(0).spawn().unwrap();
        let group = rustix::process::Pid::from_child(&child);
        while running(&child.id().to_string()).is_some() {
            std::thread::sleep(Duration::from_millis(10));
        }
        // Not waited for: it is still there for a signal to its group.
        assert!(rustix::process::test_kill_process_group(group).is_ok());
        assert!(!group_runs(group));
        child.wait().unwrap();
    }

    #[tokio::test]
    async fn what_the_application_started_is_stopped_with_it() {
        // A script that starts the application, as a wrapper does: it ends at once when asked, and the
        // second one leaves a process that ignores the request.
        for (name, ignore, restore) in [("wrapper", "", ""), ("deaf", "trap '' TERM; ", "trap - TERM; ")] {
            let dir = scratch(name, &["x"]);
            let pid_file = dir.join("pid");
            let script = format!("{ignore}sleep 600 & echo $! > {}; {restore}wait", pid_file.display());
            let app = App::start(Path::new("/bin/sh"), &["-c".into(), script], None).unwrap();
            let started = || std::fs::read_to_string(&pid_file).ok().filter(|text| text.ends_with('\n'));
            let pid = loop {
                match started() {
                    Some(text) => break text.trim().to_string(),
                    None => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            };
            assert!(running(&pid).is_some());
            let asked = std::time::Instant::now();
            app.stop().await;
            // The signal was sent before `stop` returned; the process ends on it without a wait of ours.
            while let Some(stat) = running(&pid) {
                if asked.elapsed() > STOP_APP + Duration::from_secs(10) {
                    let _ = std::process::Command::new("kill").args(["-KILL", &pid]).status();
                    panic!("{name}: process {pid}, started by the application, still runs: {stat}");
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            // Killed only when it did not end by itself in the time allowed.
            assert_eq!(asked.elapsed() >= STOP_APP, name == "deaf", "{name}");
        }
    }
}
