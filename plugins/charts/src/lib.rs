//! The Charts tab. It has no route of its own: the tab reads the channel records.

use groundkit_core::{Manifest, Plugin, Registry, Result, UiBundle};

/// Chart.js 4.4.1 (MIT, `chart.umd.js` of the npm package, unchanged) is vendored: nothing is
/// fetched from elsewhere.
const FILES: &[(&str, &[u8])] =
    &[("charts.js", include_bytes!("../ui/charts.js")), ("chart.umd.js", include_bytes!("../ui/chart.umd.js"))];

pub struct ChartsPlugin;

impl Plugin for ChartsPlugin {
    fn manifest(&self) -> Manifest {
        Manifest {
            name: "charts",
            version: env!("CARGO_PKG_VERSION"),
            requires_kinds: vec![groundkit_core::kinds::CHANNEL],
            ..Default::default()
        }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_tab(UiBundle { tab_id: "charts", title: Some("Charts"), order: 70, module: "charts.js", files: FILES })
    }
}
