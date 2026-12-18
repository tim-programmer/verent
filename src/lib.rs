//! Verent versioned scalar semantic kernel and bounded reference evaluator.
//!
//! Snapshot acceptance establishes structural validity, reference resolution
//! and scalar typing. Evaluation is exploratory; verification is a later milestone.

mod check;
mod evaluator;
mod model;
mod snapshot;
mod text;

pub use evaluator::{execute, Execution, Fault, Value, MAX_ACTIVE_CALLS, MAX_STEPS};
pub use model::*;
pub use snapshot::{Snapshot, MAX_EXPRESSION_DEPTH, MAX_JSON_BYTES};
pub use text::{export_source, import_source, MAX_MANIFEST_BYTES, MAX_SOURCE_BYTES};
