//! Persistent limit/timing structs for agent runs.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BackendTiming {
    #[serde(default)]
    pub observe_ms: u64,
    #[serde(default)]
    pub act_http_ms: u64,
    #[serde(default)]
    pub settle_ms: u64,
    #[serde(default)]
    pub diff_ms: u64,
    #[serde(default)]
    pub actions: u32,
    #[serde(default)]
    pub act_requests: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StepTiming {
    #[serde(default)]
    pub step: u32,
    #[serde(default)]
    pub observe_ms: u64,
    #[serde(default)]
    pub act_http_ms: u64,
    #[serde(default)]
    pub settle_ms: u64,
    #[serde(default)]
    pub diff_ms: u64,
    #[serde(default)]
    pub llm_ms: u64,
    #[serde(default)]
    pub ttft_ms: u64,
    #[serde(default)]
    pub total_ms: u64,
    #[serde(default)]
    pub tokens_in: u64,
    #[serde(default)]
    pub tokens_out: u64,
    #[serde(default)]
    pub actions: u32,
    #[serde(default)]
    pub act_requests: u32,
    #[serde(default)]
    pub est_prompt_tokens: u64,
    #[serde(default)]
    pub phase: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PhaseSummary {
    #[serde(default)]
    pub sum: u64,
    #[serde(default)]
    pub mean: f64,
    #[serde(default)]
    pub median: f64,
    #[serde(default)]
    pub p95: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TimingSummary {
    #[serde(default)]
    pub steps: usize,
    #[serde(default)]
    pub llm_ms: PhaseSummary,
    #[serde(default)]
    pub ttft_ms: PhaseSummary,
    #[serde(default)]
    pub total_ms: PhaseSummary,
    #[serde(default)]
    pub tokens_in: PhaseSummary,
    #[serde(default)]
    pub tokens_out: PhaseSummary,
    #[serde(default)]
    pub tokens_per_sec: f64,
    #[serde(default)]
    pub time_to_first_token_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TaskTiming {
    #[serde(default)]
    pub steps: Vec<StepTiming>,
    #[serde(default)]
    pub summary: TimingSummary,
}

pub fn phase_summary(values: &[u64]) -> PhaseSummary {
    let n = values.len();
    if n == 0 {
        return PhaseSummary::default();
    }
    let mut total = 0u64;
    let mut sorted = Vec::with_capacity(n);
    for value in values {
        total = total.saturating_add(*value);
        sorted.push(*value);
    }
    sorted.sort_unstable();
    let median = if n % 2 == 1 {
        sorted[n / 2] as f64
    } else {
        (sorted[n / 2 - 1] as f64 + sorted[n / 2] as f64) / 2.0
    };
    let rank = (0.95 * n as f64).ceil() as usize;
    let index = if rank == 0 { 0 } else { rank - 1 };
    let index = index.min(n - 1);
    let p95 = sorted[index] as f64;
    PhaseSummary {
        sum: total,
        mean: total as f64 / n as f64,
        median,
        p95,
    }
}

impl TaskTiming {
    pub fn push(&mut self, sample: StepTiming) {
        self.steps.push(sample);
        self.recompute();
    }

    pub fn recompute(&mut self) {
        let steps = &self.steps;
        let llm: Vec<u64> = steps.iter().map(|s| s.llm_ms).collect();
        let ttft: Vec<u64> = steps.iter().map(|s| s.ttft_ms).filter(|v| *v > 0).collect();
        let total: Vec<u64> = steps.iter().map(|s| s.total_ms).collect();
        let tokens_in: Vec<u64> = steps.iter().map(|s| s.tokens_in).collect();
        let tokens_out: Vec<u64> = steps.iter().map(|s| s.tokens_out).collect();
        let out_total: u64 = tokens_out.iter().sum();
        let llm_total: u64 = llm.iter().sum();
        let tokens_per_sec = if llm_total > 0 {
            (out_total as f64) / (llm_total as f64 / 1000.0)
        } else {
            0.0
        };
        let first_ttft = steps
            .iter()
            .find(|s| s.ttft_ms > 0)
            .map(|s| s.ttft_ms as f64)
            .unwrap_or(0.0);
        self.summary = TimingSummary {
            steps: steps.len(),
            llm_ms: phase_summary(&llm),
            ttft_ms: phase_summary(&ttft),
            total_ms: phase_summary(&total),
            tokens_in: phase_summary(&tokens_in),
            tokens_out: phase_summary(&tokens_out),
            tokens_per_sec,
            time_to_first_token_ms: first_ttft,
        };
    }
}

pub fn format_duration_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_tracks_tokens_per_second_and_ttft() {
        let mut timing = TaskTiming::default();
        timing.push(StepTiming {
            llm_ms: 2000,
            ttft_ms: 400,
            total_ms: 2500,
            tokens_in: 1000,
            tokens_out: 100,
            ..Default::default()
        });
        assert_eq!(timing.summary.steps, 1);
        assert!((timing.summary.tokens_per_sec - 50.0).abs() < 0.01);
        assert!((timing.summary.time_to_first_token_ms - 400.0).abs() < 0.01);
    }
}
