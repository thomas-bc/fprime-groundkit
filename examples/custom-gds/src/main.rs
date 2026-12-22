//! A project's GDS: the stock one without the channels and charts plugins, with the project's plugins.

fn main() -> std::process::ExitCode {
    custom_gds::gds().run()
}
