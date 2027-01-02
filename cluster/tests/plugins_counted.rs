//! What the plugins cost a node, as its metrics tell it: each question counts
//! once for each change that is agreed. The copies beside the state are asked
//! the same again, and a control node asks about a change it only tries out,
//! and neither counts.

#![cfg(feature = "telemetry")]
#![allow(deprecated, reason = "tests build and read agreed states whole")]
#![allow(
    dead_code,
    reason = "the generator and the adapter are shared with same_state, which uses the rest of them"
)]

#[path = "same_state/adapter.rs"]
mod adapter;
#[path = "same_state/generator.rs"]
mod generator;
#[path = "plugins/log.rs"]
mod log;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opentelemetry::KeyValue;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData, ResourceMetrics};
use opentelemetry_sdk::metrics::exporter::PushMetricExporter;
use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider, Temporality};
use virtax_cluster::apply::{Outcome, apply_again, apply_noting, tried};
use virtax_cluster::asked::Envelope;
use virtax_cluster::proto;
use virtax_machine::proto as model;

const MACHINES: usize = 6;

/// What each of the plugins' metrics came to, by its name and what it is
/// told by: the sum of a counter, and how often a histogram was written to.
#[derive(Debug, Clone, Default)]
struct Told(Arc<Mutex<BTreeMap<String, u64>>>);

impl PushMetricExporter for Told {
    async fn export(&self, metrics: &ResourceMetrics) -> OTelSdkResult {
        fn by<'a>(told_by: impl Iterator<Item = &'a KeyValue>) -> String {
            let mut by: Vec<_> = told_by
                .map(|by| format!("{}={}", by.key, by.value))
                .collect();
            by.sort();
            by.join(" ")
        }
        let mut told = self.0.lock().expect("what was told");
        for metric in metrics.scope_metrics().flat_map(|scope| scope.metrics()) {
            let mut tell = |by: String, value| {
                told.insert(format!("{} {by}", metric.name()), value);
            };
            match metric.data() {
                AggregatedMetrics::U64(MetricData::Sum(sum)) => {
                    for point in sum.data_points() {
                        tell(by(point.attributes()), point.value());
                    }
                }
                AggregatedMetrics::F64(MetricData::Histogram(histogram)) => {
                    for point in histogram.data_points() {
                        tell(by(point.attributes()), point.count());
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }

    fn shutdown_with_timeout(&self, _: Duration) -> OTelSdkResult {
        Ok(())
    }

    fn temporality(&self) -> Temporality {
        Temporality::Cumulative
    }
}

#[test]
fn a_question_counts_once_for_each_change_that_is_agreed() {
    let told = Told::default();
    let reader = PeriodicReader::builder(told.clone())
        .with_interval(Duration::from_secs(3600))
        .build();
    let provider = SdkMeterProvider::builder().with_reader(reader).build();
    opentelemetry::global::set_meter_provider(provider.clone());

    let mut state = adapter::hold_whole(&generator::start(log::RULES, 1));
    let mut copy = state.clone();
    for change in log::of_one_point(MACHINES, true) {
        let asked = change.change.clone().expect("it is not empty");
        tried(&state, asked, Envelope::default()).expect("the cluster would take it");
        let noted = apply_noting(&mut state, change.clone());
        assert!(matches!(noted.outcome, Outcome::Done(_)), "{change:?}");
        apply_again(&mut copy, change, noted.collected).expect("the copy can ask it");
    }
    assert!(copy == state);

    provider.force_flush().expect("it is told");
    let mut told = told.0.lock().expect("what was told").clone();
    let mut of = |hook: &str, name: &str| {
        let by = format!(
            "virtax.plugin.hook={hook} virtax.plugin.name=near-1 virtax.plugin.shadow=false"
        );
        let told = told.remove(&format!("virtax.plugin.{name}{by}"));
        told.unwrap_or_default()
    };
    // What it makes of its settings, when it is installed.
    assert_eq!(of("init", "calls virtax.outcome=allowed "), 1);
    assert_eq!(of("init", "time "), 1);
    assert!(of("init", "fuel ") > 1);
    // Where the first machine goes nothing is shared yet, so it has no opinion.
    let asked = u64::try_from(MACHINES).expect("a number");
    assert_eq!(of("place", "calls virtax.outcome=no_opinion "), 1);
    assert_eq!(of("place", "calls virtax.outcome=chosen "), asked - 1);
    assert_eq!(of("place", "time "), asked);
    assert!(of("place", "fuel ") > asked);
    told.retain(|name, _| name.starts_with("virtax.plugin."));
    assert_eq!(told, BTreeMap::new(), "and nothing else");
}
