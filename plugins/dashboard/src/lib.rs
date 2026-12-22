//! The Dashboard tab. It has no route of its own: the definition is a file the operator loads into the page,
//! and the widgets read the records and send commands through the public API (see `docs/dashboard.md`).

use groundkit_core::{Manifest, Plugin, Registry, Result, UiBundle};

const FILES: &[(&str, &[u8])] = &[
    ("dashboard.js", include_bytes!("../ui/dashboard.js")),
    ("widgets.js", include_bytes!("../ui/widgets.js")),
    ("dashboard.css", include_bytes!("../ui/dashboard.css")),
];

pub struct DashboardPlugin;

impl Plugin for DashboardPlugin {
    fn manifest(&self) -> Manifest {
        Manifest { name: "dashboard", version: env!("CARGO_PKG_VERSION"), ..Default::default() }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_tab(UiBundle {
            tab_id: "dashboard",
            title: Some("Dashboard"),
            order: 95,
            module: "dashboard.js",
            files: FILES,
        })
    }
}
