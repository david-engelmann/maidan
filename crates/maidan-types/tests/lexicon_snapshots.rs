//! Canon snapshot tests over normalized `$type` wire shapes.
//!
//! A new [`EventKind`] fails the exhaustive `sample_event` match until a
//! fixture is produced. The committed JSON is the review surface for SDK 0.2.

use chrono::{DateTime, Utc};
use maidan_types::{
    catalog, event_schema, event_wire, inject_type, normalize, normalized_event_wire, pack_files,
    schema_filename, waiter_result_schema, Artifact, ArtifactKind, BlockedReason, Channel,
    DeclaredStatus, Event, EventKind, Member, MemberKind, Message, RefSide, Reference,
    RelationKind, Thread, ThreadState, Workspace, EXAMPLE_PLAN_RESULT_KIND,
    EXAMPLE_REVIEW_RESULT_KIND, WAITER_RESULT_SCHEMA,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use uuid::Uuid;

fn ts() -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp(1_700_000_000, 0).expect("fixed unix seconds")
}

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn workspace() -> Workspace {
    Workspace {
        id: maidan_types::WorkspaceId(id(1)),
        name: "ws".into(),
        created_at: ts(),
        updated_at: ts(),
        tombstoned_at: None,
    }
}

fn member() -> Member {
    Member {
        id: maidan_types::MemberId(id(2)),
        workspace_id: maidan_types::WorkspaceId(id(1)),
        handle: "agent".into(),
        display_name: Some("Agent".into()),
        kind: MemberKind::Agent,
        created_at: ts(),
        updated_at: ts(),
        tombstoned_at: None,
    }
}

fn channel() -> Channel {
    Channel {
        id: maidan_types::ChannelId(id(3)),
        workspace_id: maidan_types::WorkspaceId(id(1)),
        name: "general".into(),
        topic: Some("talk".into()),
        private: false,
        created_at: ts(),
        updated_at: ts(),
        tombstoned_at: None,
    }
}

fn thread() -> Thread {
    Thread {
        id: maidan_types::ThreadId(id(4)),
        channel_id: maidan_types::ChannelId(id(3)),
        parent_thread_id: None,
        title: Some("task".into()),
        description: None,
        state: ThreadState::Open,
        assignee_id: None,
        assignment_expires_at: None,
        claim_lease_id: None,
        work_started_at: None,
        owner_id: None,
        created_at: ts(),
        updated_at: ts(),
        tombstoned_at: None,
        status: None,
        block: None,
        attributes: None,
        closed_without_review: false,
        last_progress_at: None,
        stalled: false,
        human_wait: None,
        checkpoint: None,
        question: None,
        notices: Vec::new(),
        plan_state: None,
        withheld: None,
        ci: Vec::new(),
        created_by: None,
    }
}

fn message() -> Message {
    Message {
        id: maidan_types::MessageId(id(5)),
        thread_id: maidan_types::ThreadId(id(4)),
        author_id: maidan_types::MemberId(id(2)),
        body: "hello".into(),
        metadata: serde_json::json!({}),
        content: None,
        posted_at: ts(),
        edited_at: None,
        tombstoned_at: None,
        provenance: None,
    }
}

fn reference() -> Reference {
    Reference {
        id: id(6),
        src_kind: RefSide::Message,
        src_id: id(5),
        dst_kind: RefSide::Thread,
        dst_id: id(4),
        relation: RelationKind::Supports,
        created_at: ts(),
    }
}

fn artifact() -> Artifact {
    Artifact {
        id: maidan_types::ArtifactId(id(7)),
        sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        size_bytes: 4,
        mime_type: Some("text/plain".into()),
        filename: None,
        kind: ArtifactKind::Attachment,
        uploaded_by: Some(maidan_types::MemberId(id(2))),
        created_at: ts(),
    }
}

/// Deterministic sample for every kind. Compile-time tripwire: a new variant
/// without an arm here fails to build (no wildcard).
fn sample_event(kind: EventKind) -> Event {
    let occurred_at = ts();
    let workspace_id = maidan_types::WorkspaceId(id(1));
    let channel_id = maidan_types::ChannelId(id(3));
    let thread_id = maidan_types::ThreadId(id(4));
    let member_id = maidan_types::MemberId(id(2));
    let message_id = maidan_types::MessageId(id(5));
    match kind {
        EventKind::WorkspaceCreated => Event::WorkspaceCreated {
            occurred_at,
            workspace: workspace(),
        },
        EventKind::MemberJoined => Event::MemberJoined {
            occurred_at,
            workspace_id,
            member: member(),
        },
        EventKind::ChannelCreated => Event::ChannelCreated {
            occurred_at,
            workspace_id,
            channel: channel(),
        },
        EventKind::ThreadCreated => Event::ThreadCreated {
            occurred_at,
            workspace_id,
            channel_id,
            thread: thread(),
        },
        EventKind::ThreadStateChanged => Event::ThreadStateChanged {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            actor_id: member_id,
            from_state: ThreadState::Open,
            to_state: ThreadState::Closed,
            thread: thread(),
            previous_assignee_id: None,
        },
        EventKind::ThreadAssignmentChanged => Event::ThreadAssignmentChanged {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            actor_id: member_id,
            previous_assignee_id: None,
            assignee_id: Some(member_id),
            note: Some("handoff".into()),
            thread: thread(),
        },
        EventKind::ThreadReady => Event::ThreadReady {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            thread: thread(),
        },
        EventKind::ThreadResultSet => Event::ThreadResultSet {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            produced_by: member_id,
        },
        EventKind::ThreadCancelled => Event::ThreadCancelled {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            reason: "superseded".into(),
            cancelled_by: member_id,
        },
        EventKind::ThreadAttributesSet => Event::ThreadAttributesSet {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            attributes: maidan_types::TaskAttributes {
                kind: maidan_types::TaskKind::Review,
                review_family: Some("openai".into()),
                ..Default::default()
            },
            author_family: Some("anthropic".into()),
            actor_id: member_id,
        },
        EventKind::ApprovalRequested => Event::ApprovalRequested {
            occurred_at,
            workspace_id,
            channel_id: Some(channel_id),
            thread_id: Some(thread_id),
            gate_id: maidan_types::ApprovalGateId(id(10)),
            requested_by: member_id,
        },
        EventKind::ApprovalResolved => Event::ApprovalResolved {
            occurred_at,
            workspace_id,
            channel_id: Some(channel_id),
            thread_id: Some(thread_id),
            gate_id: maidan_types::ApprovalGateId(id(10)),
            state: maidan_types::ApprovalGateState::Accepted,
            requested_by: member_id,
            resolved_by: maidan_types::MemberId(id(13)),
        },
        EventKind::ThreadBlocked => Event::ThreadBlocked {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            reason: BlockedReason::Human,
            set_by: member_id,
            note: None,
        },
        EventKind::BlockedResolved => Event::BlockedResolved {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            reason: BlockedReason::Human,
            resolved_by: member_id,
        },
        EventKind::StatusDeclared => Event::StatusDeclared {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            status: DeclaredStatus::Working,
            note: "working on it".into(),
            declared_by: member_id,
        },
        EventKind::ClaimExpired => Event::ClaimExpired {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            member_id,
            thread: thread(),
        },
        EventKind::ClaimUnacknowledged => Event::ClaimUnacknowledged {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            member_id,
            claimed_at: occurred_at - chrono::Duration::seconds(120),
            thread: thread(),
        },
        EventKind::ClaimStalled => Event::ClaimStalled {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            member_id,
            reason: maidan_types::ClaimStallReason::NoProgress,
            last_progress_at: Some(occurred_at - chrono::Duration::seconds(900)),
            lease_expires_at: occurred_at + chrono::Duration::seconds(60),
            thread: thread(),
        },
        EventKind::ClaimFailed => Event::ClaimFailed {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            member_id,
            reason: "tokens".into(),
            thread: thread(),
        },
        EventKind::UsageReported => Event::UsageReported {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            usage_report_id: id(11),
            stamp: maidan_types::PayerStamp {
                payer: workspace_id,
                reporter: member_id,
                claim_lease_id: maidan_types::ClaimLeaseId(id(12)),
                model: "provider/model".into(),
                tokens: maidan_types::TokenUsage {
                    input: 100,
                    output: 20,
                    cache_read: 10,
                    cache_write_5m: 0,
                    cache_write_1h: 0,
                },
                usd_micros: 2,
                price_snapshot: maidan_types::PriceSnapshot {
                    input_usd_micros_per_million: 10_000,
                    output_usd_micros_per_million: 20_000,
                    cache_read_usd_micros_per_million: 1_000,
                    cache_write_5m_usd_micros_per_million: 5_000,
                    cache_write_1h_usd_micros_per_million: 0,
                },
            },
            turns: 1,
            budget: maidan_types::ThreadBudget {
                thread_id,
                max_tokens: Some(1_000),
                max_usd_micros: Some(100),
                max_turns: Some(10),
                max_wall_secs: None,
                used_tokens: 130,
                used_usd_micros: 2,
                used_turns: 1,
                used_wall_secs: 0,
                used_input_tokens: 100,
                used_output_tokens: 20,
                used_cache_read_tokens: 10,
                used_cache_write_5m_tokens: 0,
                used_cache_write_1h_tokens: 0,
                created_at: occurred_at,
                updated_at: occurred_at,
            },
        },
        EventKind::ThreadLanded => Event::ThreadLanded {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            repo: "example/repo".into(),
            pr_number: 1,
            merged_by: Some("octocat".into()),
            merge_commit_sha: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
            title: Some("land".into()),
        },
        EventKind::ThreadNotice => Event::ThreadNotice {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            notice: maidan_types::ThreadNoticeKind::RebaseNeeded,
            repo: "example/repo".into(),
            pr_number: 1,
            paths: vec!["src/bridge/x.rs".into()],
            base_branch: Some("main".into()),
            base_behind: None,
            head_sha: None,
            status: None,
            failing_jobs: Vec::new(),
            reasons: Vec::new(),
            environment: None,
            deploy_url: None,
            reviewer: None,
            review_state: None,
        },
        EventKind::ThreadHandoff => Event::ThreadHandoff {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            rounds: 3,
            repo: "example/repo".into(),
            pr_number: 1,
            to_engine: maidan_types::TaskEngine::Session,
        },
        EventKind::ResultDeliveryFailed => Event::ResultDeliveryFailed {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            surface: "slack".into(),
            selector: "C0123ABCDEF".into(),
            status: "skipped".into(),
            last_error: Some("target not in the workspace egress allowlist".into()),
        },
        EventKind::ReviewSubmitted => Event::ReviewSubmitted {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            reviewer_id: member_id,
            actor_id: None,
            decision: maidan_types::ReviewDecision::RequestChanges,
            sent_back: true,
            worker_id: Some(maidan_types::MemberId(id(13))),
        },
        EventKind::ApprovalDismissed => Event::ApprovalDismissed {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            reviewer_id: member_id,
            approved_head: "a".repeat(40),
            head_sha: "b".repeat(40),
        },
        EventKind::EvidenceAdded => Event::EvidenceAdded {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            record: maidan_types::EvidenceRecord {
                id: id(14),
                thread_id,
                kind: maidan_types::EvidenceRecordKind::CiRun,
                source: "ci".into(),
                url: Some("https://ci.example.com/runs/1".into()),
                sha256: None,
                note: None,
                recorded_by: member_id,
                recorded_at: occurred_at,
            },
        },
        EventKind::WaitTimedOut => Event::WaitTimedOut {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            policy: "notify".into(),
            reason: Some("waiting".into()),
        },
        EventKind::ScheduleSkipped => Event::ScheduleSkipped {
            occurred_at,
            workspace_id,
            channel_id,
            schedule_id: maidan_types::TaskScheduleId(id(8)),
            recipe_id: maidan_types::RecipeId(id(9)),
            reason: "prior run still in flight".into(),
        },
        EventKind::ThreadSpawnDenied => Event::ThreadSpawnDenied {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            member_id: Some(member_id),
            axis: "children".into(),
            limit: 3,
            observed: 3,
        },
        EventKind::ProjectorMisconfigured => Event::ProjectorMisconfigured {
            occurred_at,
            workspace_id,
            channel_id: Some(channel_id),
            thread_id,
            surface: "github".into(),
            selector: "example/repo#1".into(),
            error: "401".into(),
        },
        EventKind::MemberFrozen => Event::MemberFrozen {
            occurred_at,
            workspace_id,
            member_id,
            frozen_by: maidan_types::MemberId(id(13)),
            reason: Some("runaway spend".into()),
            released: 1,
        },
        EventKind::MemberUnfrozen => Event::MemberUnfrozen {
            occurred_at,
            workspace_id,
            member_id,
            unfrozen_by: maidan_types::MemberId(id(13)),
        },
        EventKind::MemberDisplayNameChanged => Event::MemberDisplayNameChanged {
            occurred_at,
            workspace_id,
            member_id,
            display_name: Some("Ada Lovelace".into()),
        },
        EventKind::IntakeProposed => Event::IntakeProposed {
            occurred_at,
            workspace_id,
            intake_id: id(14),
            title: "Add a retry budget".into(),
            source: maidan_types::IntakeSource::Agent,
            proposed_by: member_id,
        },
        EventKind::IntakeAccepted => Event::IntakeAccepted {
            occurred_at,
            workspace_id,
            intake_id: id(14),
            thread_id: maidan_types::ThreadId(id(4)),
            channel_id: maidan_types::ChannelId(id(3)),
            triaged_by: maidan_types::MemberId(id(13)),
        },
        EventKind::IntakeRejected => Event::IntakeRejected {
            occurred_at,
            workspace_id,
            intake_id: id(14),
            reason: "duplicate".into(),
            triaged_by: maidan_types::MemberId(id(13)),
        },
        EventKind::UsageOverAllowance => Event::UsageOverAllowance {
            occurred_at,
            workspace_id,
            meter: maidan_types::UsageMeter::Requests,
            month: "2026-10".into(),
            quantity: 100_001,
            allowance: 100_000,
        },
        EventKind::CreditsDeposited => Event::CreditsDeposited {
            occurred_at,
            workspace_id,
            top_up_id: id(15),
            usd_micros: 5_001_234,
            balance_micros: 5_001_234,
            chain: "base".into(),
            tx_hash: "0x54e2797a303047b8271f8c7cd19947e4e96eda740a01591dc2839d7b8820d997".into(),
        },
        EventKind::MessagePosted => Event::MessagePosted {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            dm_conversation_id: None,
            message: message(),
            sealed: None,
        },
        EventKind::MessageEdited => Event::MessageEdited {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            dm_conversation_id: None,
            editor_id: member_id,
            message: message(),
            sealed: None,
        },
        EventKind::MessageTombstoned => Event::MessageTombstoned {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            dm_conversation_id: None,
            message_id,
        },
        EventKind::MentionRecorded => Event::MentionRecorded {
            occurred_at,
            workspace_id,
            thread_id,
            message_id,
            member_id,
        },
        EventKind::VoteCast => Event::VoteCast {
            occurred_at,
            workspace_id,
            thread_id,
            message_id,
            member_id,
            vote_kind: "approve".into(),
        },
        EventKind::VoteRetracted => Event::VoteRetracted {
            occurred_at,
            workspace_id,
            thread_id,
            message_id,
            member_id,
            vote_kind: "approve".into(),
        },
        EventKind::ReactionAdded => Event::ReactionAdded {
            occurred_at,
            workspace_id,
            thread_id,
            message_id,
            member_id,
            emoji: "👍".into(),
        },
        EventKind::ReactionRemoved => Event::ReactionRemoved {
            occurred_at,
            workspace_id,
            thread_id,
            message_id,
            member_id,
            emoji: "👍".into(),
        },
        EventKind::MessagePinned => Event::MessagePinned {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            message_id,
            member_id,
        },
        EventKind::MessageUnpinned => Event::MessageUnpinned {
            occurred_at,
            workspace_id,
            channel_id,
            thread_id,
            message_id,
            member_id,
        },
        EventKind::ReferenceAdded => Event::ReferenceAdded {
            occurred_at,
            reference: reference(),
        },
        EventKind::ArtifactUpserted => Event::ArtifactUpserted {
            occurred_at,
            artifact: artifact(),
        },
        EventKind::MemoryBlockUpdated => Event::MemoryBlockUpdated {
            occurred_at,
            workspace_id,
            block_id: maidan_types::MemoryBlockId(id(10)),
            label: "persona".into(),
            updated_by: member_id,
        },
    }
}

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lexicon")
}

fn contracts_lexicon_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../contracts/lexicon")
}

fn pretty(value: &Value) -> String {
    let mut s = serde_json::to_string_pretty(value).expect("pretty");
    if !s.ends_with('\n') {
        s.push('\n');
    }
    s
}

fn read_or_empty(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn sample_event_kind_matches_and_is_exhaustive() {
    for &kind in EventKind::ALL {
        let event = sample_event(kind);
        assert_eq!(event.kind(), kind);
        match kind {
            EventKind::WorkspaceCreated
            | EventKind::MemberJoined
            | EventKind::ChannelCreated
            | EventKind::ThreadCreated
            | EventKind::ThreadStateChanged
            | EventKind::ThreadAssignmentChanged
            | EventKind::ThreadReady
            | EventKind::ThreadResultSet
            | EventKind::ThreadCancelled
            | EventKind::ThreadAttributesSet
            | EventKind::ApprovalRequested
            | EventKind::ApprovalResolved
            | EventKind::ThreadBlocked
            | EventKind::BlockedResolved
            | EventKind::StatusDeclared
            | EventKind::ClaimExpired
            | EventKind::ClaimUnacknowledged
            | EventKind::ClaimStalled
            | EventKind::ClaimFailed
            | EventKind::UsageReported
            | EventKind::ThreadLanded
            | EventKind::ThreadNotice
            | EventKind::ThreadHandoff
            | EventKind::ResultDeliveryFailed
            | EventKind::ReviewSubmitted
            | EventKind::ApprovalDismissed
            | EventKind::EvidenceAdded
            | EventKind::WaitTimedOut
            | EventKind::ScheduleSkipped
            | EventKind::ThreadSpawnDenied
            | EventKind::ProjectorMisconfigured
            | EventKind::MemberFrozen
            | EventKind::MemberUnfrozen
            | EventKind::MemberDisplayNameChanged
            | EventKind::IntakeProposed
            | EventKind::IntakeAccepted
            | EventKind::IntakeRejected
            | EventKind::UsageOverAllowance
            | EventKind::CreditsDeposited
            | EventKind::MessagePosted
            | EventKind::MessageEdited
            | EventKind::MessageTombstoned
            | EventKind::MentionRecorded
            | EventKind::VoteCast
            | EventKind::VoteRetracted
            | EventKind::ReactionAdded
            | EventKind::ReactionRemoved
            | EventKind::MessagePinned
            | EventKind::MessageUnpinned
            | EventKind::ReferenceAdded
            | EventKind::ArtifactUpserted
            | EventKind::MemoryBlockUpdated => {}
        }
    }
}

#[test]
fn normalized_event_snapshots_match_committed_fixture() {
    let mut map = BTreeMap::new();
    for &kind in EventKind::ALL {
        let type_id = kind.type_id();
        let wire = normalized_event_wire(&sample_event(kind)).expect("wire");
        assert_eq!(
            wire.get("$type").and_then(Value::as_str),
            Some(type_id.as_str())
        );
        assert_eq!(
            wire.get("kind").and_then(Value::as_str),
            Some(kind.as_str())
        );
        map.insert(type_id, wire);
    }
    let got = pretty(&Value::Object(map.into_iter().collect()));
    let path = fixtures_dir().join("normalized-events.json");
    if std::env::var("MAIDAN_WRITE_LEXICON").ok().as_deref() == Some("1") {
        std::fs::create_dir_all(fixtures_dir()).expect("mkdir");
        std::fs::write(&path, &got).expect("write snapshot");
    }
    let expected = read_or_empty(&path);
    assert_eq!(
        got, expected,
        "normalized event snapshot drift — rerun with MAIDAN_WRITE_LEXICON=1 if intentional"
    );
}

#[test]
fn lexicon_pack_files_match_generation() {
    let dir = contracts_lexicon_dir();
    if std::env::var("MAIDAN_WRITE_LEXICON").ok().as_deref() == Some("1") {
        std::fs::create_dir_all(&dir).expect("mkdir");
        for (name, body) in pack_files() {
            std::fs::write(dir.join(name), body).expect("write pack file");
        }
    }
    let generated = pack_files();
    assert!(!generated.is_empty());
    for (name, body) in &generated {
        let path = dir.join(name);
        let expected = read_or_empty(&path);
        assert_eq!(
            body,
            &expected,
            "{} drift — rerun with MAIDAN_WRITE_LEXICON=1 if intentional",
            path.display()
        );
    }
    // No stray files in the pack directory (except we allow only generated names).
    let mut expected_names: Vec<String> = generated.iter().map(|(n, _)| n.clone()).collect();
    expected_names.sort();
    let mut on_disk: Vec<String> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    on_disk.sort();
    assert_eq!(
        on_disk, expected_names,
        "unexpected files in contracts/lexicon"
    );
}

#[test]
fn event_schema_const_matches_type_id() {
    for &kind in EventKind::ALL {
        let schema = event_schema(kind);
        assert_eq!(schema["$id"], kind.type_id());
        assert_eq!(schema["properties"]["$type"]["const"], kind.type_id());
        assert_eq!(schema["properties"]["kind"]["const"], kind.as_str());
        assert_eq!(schema["additionalProperties"], true);
        assert_eq!(
            schema_filename(&kind.type_id()),
            format!("maidan.event.{}.1.json", kind.as_str())
        );
    }
}

#[test]
fn catalog_filename_set_covers_waiter_examples() {
    let catalog = catalog();
    let types = catalog["types"].as_array().expect("types");
    let as_str: Vec<&str> = types.iter().filter_map(Value::as_str).collect();
    assert!(as_str.contains(&WAITER_RESULT_SCHEMA));
    assert!(as_str.contains(&EXAMPLE_REVIEW_RESULT_KIND));
    assert!(as_str.contains(&EXAMPLE_PLAN_RESULT_KIND));
}

#[test]
fn waiter_fixture_normalizes_with_type_without_rewriting_the_lock() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/waiter_result_v1.json")).expect("fixture");
    assert_eq!(
        fixture.get("schema").and_then(Value::as_str),
        Some(WAITER_RESULT_SCHEMA)
    );
    assert!(fixture.get("$type").is_none());
    let mut stamped = fixture.clone();
    inject_type(&mut stamped, WAITER_RESULT_SCHEMA);
    let got = pretty(&normalize(stamped));
    let path = fixtures_dir().join("normalized-waiter-result.json");
    if std::env::var("MAIDAN_WRITE_LEXICON").ok().as_deref() == Some("1") {
        std::fs::create_dir_all(fixtures_dir()).expect("mkdir");
        std::fs::write(&path, &got).expect("write");
    }
    let expected = read_or_empty(&path);
    assert_eq!(
        got, expected,
        "normalized waiter snapshot drift — rerun with MAIDAN_WRITE_LEXICON=1 if intentional"
    );
    assert_eq!(waiter_result_schema()["$id"], WAITER_RESULT_SCHEMA);
}

#[test]
fn breaking_type_is_a_new_id() {
    let event = sample_event(EventKind::MessagePosted);
    let mut wire = event_wire(&event).expect("wire");
    wire["$type"] = Value::String("maidan.event.message_posted/2".into());
    // `/2` does not parse as `/1`.
    assert_eq!(
        EventKind::parse_type_id(wire["$type"].as_str().unwrap()),
        None
    );
    // The `/1` event still deserializes (unknown $type ignored).
    let parsed: Event = serde_json::from_value(wire).expect("still an Event");
    assert_eq!(parsed.kind(), EventKind::MessagePosted);
}

#[test]
fn new_optional_field_does_not_change_type() {
    let event = sample_event(EventKind::ThreadResultSet);
    let mut wire = event_wire(&event).expect("wire");
    let type_id = wire["$type"].clone();
    wire["future_field"] = Value::String("added".into());
    let parsed: Event = serde_json::from_value(wire.clone()).expect("unknown ignored");
    assert_eq!(parsed.kind().type_id(), type_id.as_str().unwrap());
    assert_eq!(parsed.kind(), EventKind::ThreadResultSet);
}
