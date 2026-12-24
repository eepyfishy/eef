//! Link quality between the coordinator and each connected eef node.
//!
//! The coordinator sends the authenticated `system.ping` control call (which
//! 0.4 eef nodes also answer) every [`INTERVAL`] and keeps the last
//! [`WINDOW`] results per eef node: round trip, jitter and loss. Placement
//! moves work away from degraded and bad links when another eef node can do
//! it; nothing is refused because of a link. No bandwidth is measured.
use serde::Serialize;
use std::collections::VecDeque;
use std::time::Duration;

/// Time between pings to each eef node.
pub const INTERVAL: Duration = Duration::from_secs(10);
/// A ping without an answer in this time counts as lost.
pub const TIMEOUT: Duration = Duration::from_secs(2);
/// Pings kept per eef node (five minutes at the default interval).
pub const WINDOW: usize = 30;
/// Pings kept for the charts (fifteen minutes at the default interval).
pub const HISTORY: usize = 90;
/// Pings needed before a link is graded.
pub const MIN_SAMPLES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Grade {
    Good,
    Degraded,
    Bad,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub grade: Grade,
    /// Pings in the window, answered or not.
    pub samples: usize,
    pub lost: usize,
    pub loss_percent: f64,
    /// Median round trip of the answered pings.
    pub rtt_ms: Option<f64>,
    pub rtt_p95_ms: Option<f64>,
    /// Mean change in round trip between consecutive answered pings.
    pub jitter_ms: Option<f64>,
    pub last_rtt_ms: Option<f64>,
}

/// The recent pings to one eef node; `None` is a lost ping.
#[derive(Debug, Clone, Default)]
pub struct Window {
    samples: VecDeque<Option<f64>>,
    /// The same pings with their time, for longer; never used for grading.
    history: VecDeque<(u64, Option<f64>)>,
}

impl Window {
    pub fn push(&mut self, rtt_ms: Option<f64>) {
        if self.samples.len() == WINDOW {
            self.samples.pop_front();
        }
        let rtt_ms = rtt_ms.filter(|value| value.is_finite() && *value >= 0.0);
        self.samples.push_back(rtt_ms);
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history
            .push_back((eefn::protocol::now_ms(), rtt_ms.map(round)));
    }

    /// Time and round trip of each kept ping, oldest first; null when lost.
    pub fn history(&self) -> Vec<(u64, Option<f64>)> {
        self.history.iter().copied().collect()
    }

    pub fn summary(&self) -> Option<Summary> {
        if self.samples.len() < MIN_SAMPLES {
            return None;
        }
        let answered = self.samples.iter().flatten().copied().collect::<Vec<_>>();
        let lost = self.samples.len() - answered.len();
        let loss_percent = round(lost as f64 * 100.0 / self.samples.len() as f64);
        let mut sorted = answered.clone();
        sorted.sort_by(f64::total_cmp);
        let at = |fraction: f64| {
            (!sorted.is_empty())
                .then(|| sorted[((sorted.len() - 1) as f64 * fraction).round() as usize])
        };
        let jitter = (answered.len() >= 2).then(|| {
            answered
                .windows(2)
                .map(|pair| (pair[1] - pair[0]).abs())
                .sum::<f64>()
                / (answered.len() - 1) as f64
        });
        let p95 = at(0.95);
        Some(Summary {
            grade: grade(loss_percent, p95, jitter),
            samples: self.samples.len(),
            lost,
            loss_percent,
            rtt_ms: at(0.5).map(round),
            rtt_p95_ms: p95.map(round),
            jitter_ms: jitter.map(round),
            last_rtt_ms: self.samples.back().copied().flatten().map(round),
        })
    }
}

fn round(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// Lenient on purpose: a busy PC answering slowly now and then is still good.
fn grade(loss_percent: f64, p95_ms: Option<f64>, jitter_ms: Option<f64>) -> Grade {
    let (Some(p95), jitter) = (p95_ms, jitter_ms.unwrap_or(0.0)) else {
        return Grade::Bad;
    };
    if loss_percent > 20.0 || p95 > 1000.0 || jitter > 300.0 {
        Grade::Bad
    } else if loss_percent > 5.0 || p95 > 300.0 || jitter > 100.0 {
        Grade::Degraded
    } else {
        Grade::Good
    }
}

/// Placement order: good and not yet graded links first, then degraded, then bad.
pub fn rank(summary: Option<&Summary>) -> u8 {
    match summary.map(|summary| summary.grade) {
        None | Some(Grade::Good) => 0,
        Some(Grade::Degraded) => 1,
        Some(Grade::Bad) => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(samples: &[Option<f64>]) -> Window {
        let mut window = Window::default();
        for sample in samples {
            window.push(*sample);
        }
        window
    }

    #[test]
    fn a_link_is_graded_by_its_round_trip_jitter_and_loss() {
        assert_eq!(window(&[Some(1.0), Some(2.0)]).summary(), None);
        let good = window(&[Some(4.0), Some(6.0), Some(5.0), Some(5.0)])
            .summary()
            .unwrap();
        assert_eq!(good.grade, Grade::Good);
        assert_eq!((good.samples, good.lost, good.loss_percent), (4, 0, 0.0));
        assert_eq!(good.rtt_ms, Some(5.0));
        assert_eq!(good.jitter_ms, Some(1.0));
        assert_eq!(good.last_rtt_ms, Some(5.0));

        let mut lossy = vec![Some(5.0); 18];
        lossy.extend([None, None]);
        let degraded = window(&lossy).summary().unwrap();
        assert_eq!(
            (degraded.grade, degraded.loss_percent),
            (Grade::Degraded, 10.0)
        );
        assert_eq!(degraded.last_rtt_ms, None);

        let slow = window(&[Some(400.0), Some(420.0), Some(410.0)]).summary();
        assert_eq!(slow.unwrap().grade, Grade::Degraded);
        let silent = window(&[None, None, None]).summary().unwrap();
        assert_eq!((silent.grade, silent.rtt_ms), (Grade::Bad, None));
        let shaky = window(&[Some(10.0), Some(900.0), Some(10.0), Some(900.0)]);
        assert_eq!(shaky.summary().unwrap().grade, Grade::Bad);
    }

    #[test]
    fn the_window_keeps_only_the_latest_pings() {
        let mut link = window(&[None; WINDOW]);
        assert_eq!(link.summary().unwrap().grade, Grade::Bad);
        for _ in 0..WINDOW {
            link.push(Some(3.0));
        }
        let summary = link.summary().unwrap();
        assert_eq!(
            (summary.grade, summary.samples, summary.lost),
            (Grade::Good, WINDOW, 0)
        );
        link.push(Some(f64::NAN));
        assert_eq!(
            link.summary().unwrap().lost,
            1,
            "a nonsense time counts as lost"
        );
    }

    #[test]
    fn the_chart_keeps_more_pings_than_the_grade() {
        let mut link = window(&[Some(1.26); HISTORY]);
        link.push(None);
        let kept = link.history();
        assert_eq!(kept.len(), HISTORY);
        assert_eq!(kept[0].1, Some(1.3));
        assert_eq!(kept[HISTORY - 1].1, None);
        assert_eq!(link.summary().unwrap().samples, WINDOW);
    }

    #[test]
    fn placement_prefers_healthy_links() {
        let graded = |samples: &[Option<f64>]| window(samples).summary();
        let good = graded(&[Some(5.0); 3]);
        let bad = graded(&[None; 3]);
        assert_eq!(
            rank(None),
            rank(good.as_ref()),
            "a new link is not held back"
        );
        assert!(rank(good.as_ref()) < rank(graded(&[Some(500.0); 3]).as_ref()));
        assert!(rank(graded(&[Some(500.0); 3]).as_ref()) < rank(bad.as_ref()));
    }
}
