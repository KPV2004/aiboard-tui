pub mod adlc;
pub mod eval;
pub mod harness;
pub mod loop_engine;
pub mod quarantine;
pub mod retro;

use aiboard_core::guardrails::GuardrailError;
use aiboard_db::DbError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RsiError {
    #[error("database error: {0}")]
    Db(#[from] DbError),
    #[error("guardrail violation: {0}")]
    Guardrail(#[from] GuardrailError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("git harness error: {0}")]
    Git(String),
    #[error("proposal not found: {0}")]
    ProposalNotFound(String),
    #[error("proposal `{0}` is not pending (already decided)")]
    ProposalNotPending(String),
    #[error("no golden tasks registered; add at least one golden task before running shadow eval")]
    NoGoldenTasks,
    #[error("no previous harness version available to roll back to")]
    NoRollbackTarget,
    #[error("goal not found: {0}")]
    GoalNotFound(String),
    #[error("invalid loop budget policy: {0}")]
    InvalidBudget(String),
    #[error("goal lease unavailable (another runner owns `{0}`)")]
    LeaseUnavailable(String),
    #[error("goal transition rejected: {0}")]
    GoalTransitionRejected(String),
    #[error("mutating RSI/Goal commands are forbidden inside AIBOARD_WORKER_SUBPROCESS=1")]
    WorkerSubprocessForbidden,
}
