//! A plugin with an option declared secret: `check.py` gives it a value and looks for that value in
//! everything this binary prints, serves and writes (SEC-6).

use groundkit::core::prelude::*;

struct StationLogin;

impl Plugin for StationLogin {
    fn manifest(&self) -> Manifest {
        Manifest {
            name: "station-login",
            version: env!("CARGO_PKG_VERSION"),
            options: vec![OptionSpec {
                name: "password",
                help: "Password of the station",
                default: None,
                secret: true,
            }],
            ..Default::default()
        }
    }

    fn register(&self, _: &mut Registry) -> Result<()> {
        Ok(())
    }
}

fn main() -> std::process::ExitCode {
    groundkit::Gds::builder().with_defaults().with(StationLogin).run()
}
