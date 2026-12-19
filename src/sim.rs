//! Simulated metrology & W10 fixed-capacity ring-buffer hardware pilot (M9).

use crate::effects::{
    check_effects, EffectKind, EffectReport, FunctionEffects, OwnershipMode, TargetConstraint,
};
use crate::evaluator::{execute, Value, MAX_STEPS};
use crate::model::{Diagnostic, Primitive};
use crate::snapshot::Snapshot;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverflowPolicy {
    DropOldest,
    RejectWhenFull,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RingBuffer<T> {
    buf: VecDeque<T>,
    capacity: usize,
    policy: OverflowPolicy,
    dropped: usize,
}

impl<T> RingBuffer<T> {
    pub fn new(capacity: usize, policy: OverflowPolicy) -> Self {
        Self {
            buf: VecDeque::with_capacity(capacity),
            capacity,
            policy,
            dropped: 0,
        }
    }

    pub fn push(&mut self, item: T) -> bool {
        if self.capacity == 0 {
            self.dropped += 1;
            return false;
        }
        if self.buf.len() == self.capacity {
            match self.policy {
                OverflowPolicy::DropOldest => {
                    self.buf.pop_front();
                    self.dropped += 1;
                    self.buf.push_back(item);
                    true
                }
                OverflowPolicy::RejectWhenFull => {
                    self.dropped += 1;
                    false
                }
            }
        } else {
            self.buf.push_back(item);
            true
        }
    }

    pub fn pop(&mut self) -> Option<T> {
        self.buf.pop_front()
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn is_full(&self) -> bool {
        self.buf.len() == self.capacity
    }

    pub fn dropped(&self) -> usize {
        self.dropped
    }

    pub fn as_slice_ordered(&self) -> Vec<T>
    where
        T: Clone,
    {
        self.buf.iter().cloned().collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PilotSampleOutcome {
    pub sample: i128,
    pub mv: Option<u32>,
    pub fault_code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PilotReport {
    pub snapshot_hash: String,
    pub outcomes: Vec<PilotSampleOutcome>,
    pub ring_contents: Vec<u32>,
    pub queue_contents: Vec<u32>,
    pub dropped_count: usize,
    pub fault_count: usize,
    pub effect_report: EffectReport,
    pub unverified_target_constraints: Vec<TargetConstraint>,
}

pub fn run_metrology_pilot(
    snapshot: &Snapshot,
    samples: &[i128],
    ring_capacity: usize,
) -> Result<PilotReport, Diagnostic> {
    let fn_id = snapshot
        .resolve("metrology", "adc_to_mv")
        .ok_or_else(|| {
            Diagnostic::new(
                "unknown_reference",
                "/pilot",
                "snapshot must define metrology.adc_to_mv",
                None,
            )
        })?
        .to_owned();

    let profile = FunctionEffects {
        function: fn_id.clone(),
        effects: vec![
            EffectKind::ReadRegister("adc_sample".into()),
            EffectKind::WriteQueue("mv_out".into()),
        ],
        forbids: vec![EffectKind::Allocate, EffectKind::Block, EffectKind::Sleep],
        params_ownership: vec![("sample".into(), OwnershipMode::Owned)],
    };
    let effect_report = check_effects(snapshot, &[profile])?;

    let mut ring = RingBuffer::new(ring_capacity, OverflowPolicy::DropOldest);
    let mut queue = Vec::new();
    let mut outcomes = Vec::with_capacity(samples.len());
    let mut fault_count = 0usize;

    for &sample in samples {
        let arg = Value::Int {
            ty: Primitive::U16,
            value: sample,
        };
        match execute(snapshot, &fn_id, &[arg], MAX_STEPS) {
            Ok(exec) => {
                let Value::Int { value: mv_val, .. } = exec.value else {
                    return Err(Diagnostic::new(
                        "type_mismatch",
                        "/pilot",
                        "expected integer millivolt result from adc_to_mv",
                        Some(&fn_id),
                    ));
                };
                let mv = u32::try_from(mv_val).map_err(|_| {
                    Diagnostic::new(
                        "type_mismatch",
                        "/pilot",
                        "adc_to_mv returned value outside u32 range",
                        Some(&fn_id),
                    )
                })?;
                ring.push(mv);
                queue.push(mv);
                outcomes.push(PilotSampleOutcome {
                    sample,
                    mv: Some(mv),
                    fault_code: None,
                });
            }
            Err(fault) => {
                fault_count += 1;
                outcomes.push(PilotSampleOutcome {
                    sample,
                    mv: None,
                    fault_code: Some(fault.code),
                });
            }
        }
    }

    Ok(PilotReport {
        snapshot_hash: snapshot.hash().to_owned(),
        outcomes,
        ring_contents: ring.as_slice_ordered(),
        queue_contents: queue,
        dropped_count: ring.dropped(),
        fault_count,
        unverified_target_constraints: effect_report.unverified_target_constraints.clone(),
        effect_report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_source;

    #[test]
    fn ring_buffer_policies_and_wrap_around() {
        let mut drop_ring = RingBuffer::new(3, OverflowPolicy::DropOldest);
        assert!(drop_ring.is_empty());
        assert_eq!(drop_ring.capacity(), 3);
        for v in [10, 20, 30] {
            assert!(drop_ring.push(v));
        }
        assert!(drop_ring.is_full());
        assert!(drop_ring.push(40));
        assert!(drop_ring.push(50));
        assert_eq!(drop_ring.dropped(), 2);
        assert_eq!(drop_ring.as_slice_ordered(), vec![30, 40, 50]);
        assert_eq!(drop_ring.pop(), Some(30));
        assert_eq!(drop_ring.len(), 2);

        let mut reject_ring = RingBuffer::new(2, OverflowPolicy::RejectWhenFull);
        assert!(reject_ring.push(1));
        assert!(reject_ring.push(2));
        assert!(!reject_ring.push(3));
        assert_eq!(reject_ring.dropped(), 1);
        assert_eq!(reject_ring.as_slice_ordered(), vec![1, 2]);
    }

    #[test]
    fn pilot_handles_valid_wrap_and_fault_injection_cleanly() {
        let src = include_str!("../examples/adc_verified.vrn");
        let manifest = include_bytes!("../examples/adc_verified.manifest.json");
        let snap = import_source(src, Some(manifest)).unwrap();
        let samples = [0, 1024, 2048, 4096, 4095, 512];
        let report = run_metrology_pilot(&snap, &samples, 3).unwrap();
        assert_eq!(report.fault_count, 1);
        assert_eq!(report.dropped_count, 2);
        assert_eq!(report.outcomes[3].fault_code.as_deref(), Some("refinement"));
        assert_eq!(report.outcomes[3].mv, None);
        assert_eq!(report.queue_contents, vec![0, 825, 1650, 3300, 412]);
        assert_eq!(report.ring_contents, vec![1650, 3300, 412]);
        assert!(!report.unverified_target_constraints.is_empty());
        assert!(report
            .unverified_target_constraints
            .iter()
            .all(|c| c.status == "UNKNOWN"));
    }
}
