use super::{Result, stats::Timings};
use clap::ValueEnum;
use serde_json::{Value, json};
use std::{sync::Arc, time::Instant};
use typeditor_core::contracts::PageIndex;
use typeditor_preview::{
    contracts::PreviewViewMode,
    layout::{LayoutIndex, Viewport},
};

#[derive(Debug, Default, Clone, Copy, ValueEnum)]
pub enum Cadence {
    #[value(name = "120")]
    Hz120,
    #[default]
    #[value(name = "240")]
    Hz240,
}

pub(super) const STEPS: u64 = 10_000;

impl Cadence {
    fn hz(self) -> u32 {
        match self {
            Self::Hz120 => 120,
            Self::Hz240 => 240,
        }
    }
    fn period(self) -> f64 {
        1000. / f64::from(self.hz())
    }
    fn budget(self) -> f64 {
        match self {
            Self::Hz120 => 7.8,
            Self::Hz240 => 3.5,
        }
    }
    pub fn describe(self, report: &mut Value) {
        report["hz"] = json!(self.hz());
        report["frame_period_ms"] = json!(self.period());
        report["work_budget_ms"] = json!(self.budget());
        report["ui_performance"] = json!("unverified");
    }

    // Virtual clock only. Time the same geometry queries a canvas would use,
    // excluding paint, GPU submission, presentation and any sleeping.
    pub(super) fn sweep(
        self,
        pages: Arc<PageIndex>,
        window_scale: f64,
        timings: &mut Timings,
    ) -> Result<Value> {
        let layout = LayoutIndex::new(pages.clone());
        let mut over_budget = 0;
        let mut over_period = 0;
        let mut max_visible = 0;
        let mut visited = vec![false; pages.len()];
        let half = STEPS / 2;
        for i in 0..STEPS {
            let forward = i < half;
            let mut view = Viewport {
                width: 1280.,
                height: 1440.,
                mode: if forward {
                    PreviewViewMode::SingleContinuous
                } else {
                    PreviewViewMode::TwoPageSpread
                },
                ..Viewport::default()
            };
            let step = if forward { i } else { STEPS - 1 - i };
            let progress = step as f64 / (half - 1) as f64;
            let start = Instant::now();
            view.scroll_y = progress * (layout.extent(view).1 - view.height).max(0.);
            let visible = layout.visible_pages_at(view, (view.scale() * window_scale) as f32);
            let current = layout.current_page(view);
            let ms = start.elapsed().as_secs_f64() * 1000.;
            if visible.is_empty() || current.is_none() {
                return Err("layout sweep lost the visible page".into());
            }
            timings.record("viewport_geometry", ms);
            max_visible = max_visible.max(visible.len());
            over_budget += usize::from(ms > self.budget());
            over_period += usize::from(ms > self.period());
            for page in visible.iter() {
                visited[page.page_1based as usize - 1] = true;
            }
        }
        Ok(json!({
            "scope":"headless_geometry_only","clock":"simulated",
            "steps":STEPS,"simulated_duration_ms":STEPS as f64*self.period(),
            "over_work_budget":over_budget,"over_frame_period":over_period,
            "max_visible_pages":max_visible,"distinct_pages":visited.iter().filter(|v|**v).count(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frame_period_and_budget_follow_selected_cadence() {
        for (cadence, hz, budget) in [(Cadence::default(), 240, 3.5), (Cadence::Hz120, 120, 7.8)] {
            let mut report = json!({});
            cadence.describe(&mut report);
            assert_eq!(report["hz"], hz);
            assert_eq!(report["frame_period_ms"], 1000. / f64::from(hz));
            assert_eq!(report["work_budget_ms"], budget);
            assert_eq!(report["ui_performance"], "unverified");
        }
    }

    #[test]
    fn geometry_sweep_visits_all_pages_without_reporting_presentations() -> Result<()> {
        use typeditor_core::contracts::PageMeta;
        let pages = PageIndex::new(
            (1..=3000)
                .map(|i| {
                    let (width_pt, height_pt) = if i % 30 == 0 {
                        (842., 595.)
                    } else {
                        (595., 842.)
                    };
                    PageMeta {
                        width_pt,
                        height_pt,
                        structural_hash: i,
                    }
                })
                .collect::<Vec<_>>(),
        )?;
        let mut timings = Timings::default();
        let result = Cadence::default().sweep(Arc::new(pages), 1.25, &mut timings)?;
        assert_eq!(result["distinct_pages"], 3000);
        assert_eq!(result["clock"], "simulated");
        let metrics = timings.finish();
        assert_eq!(metrics["viewport_geometry"].samples, STEPS);
        assert_eq!(metrics.len(), 1);
        Ok(())
    }
}
