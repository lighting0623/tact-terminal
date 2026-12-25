//! What the two views of the monitor have in common: the figures, and when to worry about them.

use std::time::Duration;

use gpui::{Div, FontWeight, Hsla, SharedString, div, prelude::*, px};
use term_ssh::{DiskMountInfo, RemoteMetrics};

use super::plot::Place;
use crate::tab::Sample;
use crate::theme::Theme;

/// Samples come every four seconds. After a longer pause the host was out of sight.
const PAUSE: Duration = Duration::from_secs(14);

/// Whether a host may be measured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Access {
    #[default]
    Free,
    /// It keeps a record of each time, so the user has to say so first.
    OnRequest,
    /// Only its terminal can be reached.
    Closed,
}

/// How the host in front is doing.
#[derive(Clone, Default)]
pub struct MonitorData {
    pub host: SharedString,
    pub is_production: bool,
    pub access: Access,
    /// The connection is gone, so the figures are not going to change any more.
    pub is_lost: bool,
    pub metrics: Option<RemoteMetrics>,
    pub samples: Vec<Sample>,
}

impl MonitorData {
    /// The dot beside the name of the host.
    pub fn state_color(&self, theme: Theme) -> Hsla {
        match self.is_lost {
            true => theme.accent_red,
            false => theme.accent_green,
        }
    }

    /// How busy the CPU is, if the host tells and there has been time to find out.
    pub fn cpu(&self) -> Option<f32> {
        let m = self.metrics.as_ref()?;
        (m.cpu_cores > 0 && !self.samples.is_empty()).then_some(m.cpu_pct)
    }

    pub fn memory(&self) -> Option<f32> {
        let m = self.metrics.as_ref()?;
        (m.mem_total_mb > 0).then(|| m.mem_pct())
    }

    /// The disk with the least room left, in proportion.
    pub fn fullest_disk(&self) -> Option<&DiskMountInfo> {
        let disks = &self.metrics.as_ref()?.disks;
        disks.iter().max_by_key(|disk| disk.used_pct)
    }

    /// The time that a curve covers: all there is, but no more than `most`. It fills its room from
    /// the start instead of growing out of a corner.
    pub fn span(&self, most: Duration) -> Duration {
        const LEAST: Duration = Duration::from_secs(20);
        let (Some(oldest), Some(newest)) = (self.samples.first(), self.samples.last()) else {
            return LEAST;
        };
        newest.at.duration_since(oldest.at).clamp(LEAST, most)
    }

    /// `value` of the samples over the last `span`, out of `most`, and what counts as a gap.
    pub fn places(
        &self,
        span: Duration,
        most: f32,
        value: impl Fn(&Sample) -> f32,
    ) -> (Vec<Place>, f32) {
        let part = |time: Duration| time.as_secs_f32() / span.as_secs_f32();
        let Some(newest) = self.samples.last() else {
            return (Vec::new(), 0.0);
        };
        let places = self.samples.iter().filter_map(|sample| {
            let x = 1.0 - part(newest.at.duration_since(sample.at));
            (x >= 0.0).then(|| (x, value(sample) / most.max(f32::EPSILON)))
        });
        (places.collect(), part(PAUSE))
    }
}

/// The figure keeps the colour `fine` while all is well, then turns yellow and red.
fn alarm(theme: Theme, percent: f32, high: f32, critical: f32, fine: Hsla) -> Hsla {
    match percent {
        p if p >= critical => theme.accent_red,
        p if p >= high => theme.accent_yellow,
        _ => fine,
    }
}

pub fn cpu_color(theme: Theme, percent: f32) -> Hsla {
    alarm(theme, percent, 65.0, 85.0, theme.accent_green)
}

pub fn memory_color(theme: Theme, percent: f32) -> Hsla {
    alarm(theme, percent, 75.0, 88.0, theme.accent_warp)
}

pub fn disk_color(theme: Theme, percent: f32, fine: Hsla) -> Hsla {
    alarm(theme, percent, 75.0, 90.0, fine)
}

pub fn process_color(theme: Theme, percent: f32) -> Hsla {
    alarm(theme, percent, 50.0, 80.0, theme.text_primary)
}

pub fn heat_color(theme: Theme, celsius: f32) -> Hsla {
    alarm(theme, celsius, 72.0, 85.0, theme.text_primary)
}

/// A number that is read at a glance.
pub fn figure(font: &SharedString, text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .flex_shrink_0()
        .font_family(font.clone())
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .whitespace_nowrap()
        .child(text.into())
}

/// For what the host does not tell, as those without `/proc` do.
pub const UNKNOWN: &str = "—";

pub fn percent(value: Option<f32>) -> String {
    value.map_or(UNKNOWN.to_string(), |v| format!("{v:.0}%"))
}
