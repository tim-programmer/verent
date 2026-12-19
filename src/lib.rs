//! Verent versioned scalar semantic kernel and bounded reference evaluator.
//!
//! Snapshot acceptance establishes structural validity, reference resolution
//! and scalar typing. Evaluation is exploratory; verification is a later milestone.

mod api;
mod backend_c;
mod backend_llvm;
mod bench;
mod cert;
mod check;
mod edit;
mod effects;
mod evaluator;
mod model;
mod query;
mod req_graph;
mod sim;
mod smt;
mod snapshot;
mod synth;
mod text;
mod tx;
mod verify;

pub use api::{handle_api_json, parse_operations_json, schema_json, ApiRequest, ApiResponse};
pub use backend_c::{emit_c, emit_c_harness};
pub use backend_llvm::{emit_llvm, emit_llvm_harness};
pub use bench::{
    format_markdown_report, read_jsonl, run_pilot_benchmark, summarize_attempts, write_jsonl,
    write_w7_scale_fixture, Arm, ArmStats, AttemptRecord, BenchmarkSummary, DistributionStats,
    FailureMode,
};
pub use cert::{
    emit_certificates, verify_certificate, verify_certificate_with_options, CertCheckResult,
    CertKind, ProofCertificate,
};
pub use edit::{
    analyze_impact, apply_edits, ChangeKind, EditOp, EntityChange, ImpactReport, ImpactedEntity,
};
pub use effects::{
    check_effects, default_unverified_target_constraints, EffectKind, EffectReport,
    FunctionEffects, OwnershipMode, TargetConstraint,
};
pub use evaluator::{execute, Execution, Fault, Value, MAX_ACTIVE_CALLS, MAX_STEPS};
pub use model::*;
pub use query::{
    describe_entity, get_context, list_symbols, query_dependencies, ContextGoal, ContextPackage,
    ContextRequest, ContractSummary, Direction, EntityRecord, ListSymbolsFilter, Omission,
    SymbolKind, SymbolSummary,
};
pub use req_graph::{
    check_compatibility, governed_requirement_change, impact_of_requirement, validate_req_graph,
    CompatReport, CompatStatus, Decision, EntityCompat, GovernedReqChangeReport, Requirement,
    RequirementGraph, RequirementImpact, RequirementStatus,
};
pub use sim::{run_metrology_pilot, OverflowPolicy, PilotReport, PilotSampleOutcome, RingBuffer};
pub use smt::emit_smt2;
pub use snapshot::{Snapshot, MAX_EXPRESSION_DEPTH, MAX_JSON_BYTES};
pub use synth::{
    rank_candidates, CandidateMetrics, CandidateSpec, RankedCandidate, SynthesisReport,
};
pub use text::{export_source, import_source, MAX_MANIFEST_BYTES, MAX_SOURCE_BYTES};
pub use tx::{
    Approval, CounterexampleReplay, Policy, PolicyMode, RegressionTest, Repository, SemanticDiff,
    TestResult, Transaction, TxStatus, ValidationRecord,
};
pub use verify::{
    check_evidence, replay_counterexample, verify_function, Counterexample, Evidence,
    ObligationKind, SolverOption, Status, VerifyOptions, VerifyReport,
};
