//! The stock GDS with one more tab, which fails, and one more widget type for the Dashboard tab: the
//! browser tests check that the page contains the failure and that a dashboard shows the widget.

use groundkit::core::prelude::*;

const FILES: &[(&str, &[u8])] = &[("broken.js", include_bytes!("../ui/broken.js"))];
const WIDGET_FILES: &[(&str, &[u8])] = &[("link-widget.js", include_bytes!("../ui/link-widget.js"))];

struct BrokenTabPlugin;

impl Plugin for BrokenTabPlugin {
    fn manifest(&self) -> Manifest {
        Manifest { name: "broken", version: env!("CARGO_PKG_VERSION"), ..Default::default() }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_tab(UiBundle {
            tab_id: "broken",
            title: Some("Broken"),
            order: 70,
            module: "broken.js",
            files: FILES,
        })?;
        // Without a title: no tab, the module is loaded for what it defines.
        reg.add_tab(UiBundle {
            tab_id: "link-widget",
            title: None,
            order: 0,
            module: "link-widget.js",
            files: WIDGET_FILES,
        })
    }
}

fn main() -> std::process::ExitCode {
    groundkit::Gds::builder().with_defaults().with(BrokenTabPlugin).run()
}
