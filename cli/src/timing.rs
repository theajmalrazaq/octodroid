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
    pub observe_ms: PhaseSummary,
    #[serde(default)]
    pub act_http_ms: PhaseSummary,
    #[serde(default)]
    pub settle_ms: PhaseSummary,
    #[serde(default)]
    pub diff_ms: PhaseSummary,
    #[serde(default)]
    pub llm_ms: PhaseSummary,
    #[serde(default)]
    pub total_ms: PhaseSummary,
    #[serde(default)]
    pub tokens_in: PhaseSummary,
    #[serde(default)]
    pub tokens_out: PhaseSummary,
    #[serde(default)]
    pub act_requests: PhaseSummary,
    #[serde(default)]
    pub est_prompt_tokens: PhaseSummary,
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

pub fn summarize_steps(samples: &[StepTiming]) -> TimingSummary {
    let mut observe = Vec::new();
    let mut act_http = Vec::new();
    let mut settle = Vec::new();
    let mut diff = Vec::new();
    let mut llm = Vec::new();
    let mut total = Vec::new();
    let mut tokens_in = Vec::new();
    let mut tokens_out = Vec::new();
    let mut act_requests = Vec::new();
    let mut est_prompt_tokens = Vec::new();
    for sample in samples {
        observe.push(sample.observe_ms);
        act_http.push(sample.act_http_ms);
        settle.push(sample.settle_ms);
        diff.push(sample.diff_ms);
        llm.push(sample.llm_ms);
        total.push(sample.total_ms);
        tokens_in.push(sample.tokens_in);
        tokens_out.push(sample.tokens_out);
        act_requests.push(u64::from(sample.act_requests));
        est_prompt_tokens.push(sample.est_prompt_tokens);
    }
    TimingSummary {
        steps: samples.len(),
        observe_ms: phase_summary(&observe),
        act_http_ms: phase_summary(&act_http),
        settle_ms: phase_summary(&settle),
        diff_ms: phase_summary(&diff),
        llm_ms: phase_summary(&llm),
        total_ms: phase_summary(&total),
        tokens_in: phase_summary(&tokens_in),
        tokens_out: phase_summary(&tokens_out),
        act_requests: phase_summary(&act_requests),
        est_prompt_tokens: phase_summary(&est_prompt_tokens),
    }
}

impl TaskTiming {
    pub fn push(&mut self, sample: StepTiming) {
        self.steps.push(sample);
        self.summary = summarize_steps(&self.steps);
    }
}

pub fn step_line(sample: &StepTiming) -> String {
    format!(
        "step {} observe_ms={} act_http_ms={} settle_ms={} diff_ms={} llm_ms={} total_ms={} tokens_in={} tokens_out={} est_prompt_tokens={} actions={} act_requests={}",
        sample.step,
        sample.observe_ms,
        sample.act_http_ms,
        sample.settle_ms,
        sample.diff_ms,
        sample.llm_ms,
        sample.total_ms,
        sample.tokens_in,
        sample.tokens_out,
        sample.est_prompt_tokens,
        sample.actions,
        sample.act_requests
    )
}

pub fn summary_table(t: &TaskTiming) -> String {
    let mut out = String::new();
    out.push_str("timing summary\n");
    out.push_str(&format!(
        "{:<12} {:>10} {:>10} {:>10} {:>10}\n",
        "phase", "sum", "mean", "median", "p95"
    ));
    let rows: [(&str, PhaseSummary); 10] = [
        ("observe_ms", t.summary.observe_ms),
        ("act_http_ms", t.summary.act_http_ms),
        ("settle_ms", t.summary.settle_ms),
        ("diff_ms", t.summary.diff_ms),
        ("llm_ms", t.summary.llm_ms),
        ("total_ms", t.summary.total_ms),
        ("tokens_in", t.summary.tokens_in),
        ("tokens_out", t.summary.tokens_out),
        ("act_requests", t.summary.act_requests),
        ("est_prompt_tokens", t.summary.est_prompt_tokens),
    ];
    for row in rows {
        let name = row.0;
        let stats = row.1;
        out.push_str(&format!(
            "{:<12} {:>10} {:>10.1} {:>10.1} {:>10.1}\n",
            name, stats.sum, stats.mean, stats.median, stats.p95
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_math_computes_sum_mean_median_and_p95() {
        let stats = phase_summary(&[10, 20, 30, 40, 50]);
        assert_eq!(stats.sum, 150);
        assert!((stats.mean - 30.0).abs() < 1e-9);
        assert_eq!(stats.median, 30.0);
        assert_eq!(stats.p95, 50.0);

        let even = phase_summary(&[10, 20, 30, 40]);
        assert_eq!(even.sum, 100);
        assert_eq!(even.mean, 25.0);
        assert_eq!(even.median, 25.0);
        assert_eq!(even.p95, 40.0);

        let single = phase_summary(&[42]);
        assert_eq!(single.sum, 42);
        assert_eq!(single.mean, 42.0);
        assert_eq!(single.median, 42.0);
        assert_eq!(single.p95, 42.0);

        let empty = phase_summary(&[]);
        assert_eq!(empty, PhaseSummary::default());
    }

    #[test]
    fn step_timings_summarize_and_format() {
        let mut timing = TaskTiming::default();
        timing.push(StepTiming {
            step: 1,
            observe_ms: 10,
            act_http_ms: 20,
            settle_ms: 30,
            diff_ms: 40,
            llm_ms: 50,
            total_ms: 150,
            tokens_in: 100,
            tokens_out: 10,
            actions: 1,
            act_requests: 1,
            est_prompt_tokens: 90,
        });
        timing.push(StepTiming {
            step: 2,
            observe_ms: 20,
            act_http_ms: 30,
            settle_ms: 40,
            diff_ms: 50,
            llm_ms: 60,
            total_ms: 200,
            tokens_in: 110,
            tokens_out: 20,
            actions: 2,
            act_requests: 1,
            est_prompt_tokens: 110,
        });
        assert_eq!(timing.summary.steps, 2);
        assert_eq!(timing.summary.observe_ms.sum, 30);
        assert_eq!(timing.summary.observe_ms.median, 15.0);
        assert_eq!(timing.summary.tokens_out.sum, 30);
        assert_eq!(timing.summary.act_requests.sum, 2);
        assert_eq!(timing.summary.est_prompt_tokens.sum, 200);
        let line = step_line(&timing.steps[0]);
        assert!(line.contains("observe_ms=10"));
        assert!(line.contains("tokens_out=10"));
        assert!(line.contains("act_requests=1"));
        assert!(line.contains("est_prompt_tokens=90"));
        let table = summary_table(&timing);
        assert!(table.contains("phase"));
        assert!(table.contains("act_http_ms"));
        assert!(table.contains("observe_ms"));
    }
}
