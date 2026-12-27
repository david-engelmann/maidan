//! Core domain types for Maidan.
//!
//! Workspace, Member, Channel, Thread, Message, Mention, Vote, Reference,
//! Artifact, AuditEvent, plus typed IDs. Other crates depend on this one
//! for shared schema; nothing here depends on other Maidan crates.

#![forbid(unsafe_code)]

pub mod cancel;
pub mod change_metrics;
pub mod ci_evidence;
pub mod claim_checkpoint;
pub mod claim_release;
pub mod connection;
pub mod content_seal;
pub mod credits;
pub mod cursor;
pub mod delegation;
pub mod egress;
pub mod ended_claim;
pub mod erase;
pub mod event_chain;
pub mod events;
pub mod evidence_record;
pub mod evidence_timeline;
pub mod explorer;
pub mod failed_claims;
pub mod fleet_profile;
pub mod footprint;
pub mod freeze;
pub mod ids;
pub mod intake;
pub mod land_gate;
pub mod land_gate_advice;
pub mod lexicon;
pub mod linear_notice;
pub mod log_snapshot;
pub mod lsn;
pub mod memory_block;
pub mod models;
pub mod pack;
pub mod plan;
pub mod pull_ci;
pub mod purge;
pub mod question;
pub mod recipe;
pub mod result_delivery;
pub mod retention;
pub mod review;
pub mod rework;
pub mod room;
pub mod room_lsn;
pub mod room_uri;
pub mod run_record;
pub mod secret;
pub mod share;
pub mod signed_export;
pub mod skills;
pub mod slack_account;
pub mod spawn;
pub mod suspension;
pub mod tap;
pub mod task_attributes;
pub mod task_class_routing;
pub mod task_fingerprint;
pub mod thread_lookup;
pub mod trace;
pub mod usage;
pub mod usage_ledger;
pub mod usage_meter;
pub mod waiter;
pub mod wasi;
pub mod workspace_import;
pub mod workspace_invite;

pub use cancel::*;
pub use change_metrics::*;
pub use ci_evidence::*;
pub use claim_checkpoint::*;
pub use claim_release::*;
pub use connection::*;
pub use content_seal::*;
pub use credits::*;
pub use cursor::*;
pub use delegation::*;
pub use egress::*;
pub use ended_claim::*;
pub use erase::*;
pub use event_chain::*;
pub use events::*;
pub use evidence_record::*;
pub use evidence_timeline::*;
pub use explorer::*;
pub use failed_claims::*;
pub use fleet_profile::*;
pub use footprint::*;
pub use freeze::*;
pub use ids::*;
pub use intake::*;
pub use land_gate::*;
pub use land_gate_advice::*;
pub use lexicon::*;
pub use linear_notice::*;
pub use log_snapshot::*;
pub use lsn::*;
pub use memory_block::*;
pub use models::*;
pub use pack::*;
pub use plan::*;
pub use pull_ci::*;
pub use purge::*;
pub use question::*;
pub use recipe::*;
pub use result_delivery::*;
pub use retention::*;
pub use review::*;
pub use rework::*;
pub use room::*;
pub use room_lsn::*;
pub use room_uri::*;
pub use run_record::*;
pub use secret::*;
pub use share::*;
pub use signed_export::*;
pub use skills::*;
pub use slack_account::*;
pub use spawn::*;
pub use suspension::{
    LiftedSuspension, SuspendWorkspace, WorkspaceSuspension, WORKSPACE_SUSPENDED,
};
pub use tap::*;
pub use task_attributes::*;
pub use task_class_routing::*;
pub use task_fingerprint::*;
pub use thread_lookup::{ExternalThreadRef, ThreadLookup};
pub use trace::*;
pub use usage::*;
pub use usage_ledger::*;
pub use usage_meter::{
    over_allowance_detail, MeterUsage, MonthlyUsage, OverAllowance, UsageAllowance, UsageMeter,
    UsageMeterDay, UsageMonth,
};
pub use waiter::*;
pub use wasi::*;
pub use workspace_import::*;
pub use workspace_invite::*;
