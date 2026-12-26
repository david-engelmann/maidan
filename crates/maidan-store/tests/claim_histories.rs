//! Claims made at the same time, on Postgres (Open Work, Next 59).
//!
//! `claim_state_machine` checks one call at a time, on SQLite. Here two
//! members call at once from two sessions each, as a swarm does, and every
//! call's start, end and answer is written down. A history is right when the
//! calls can be put in one order that the claim model would have answered the
//! same way, with no call placed before one that had already ended when it
//! started (linearizability). When no order does, two sessions were told
//! things that cannot both be true: both hold the task, say, or a lost lease
//! was renewed.
//!
//! A race does not happen on every run, so a program that failed once is run
//! many times while proptest makes it shorter.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{Duration, Utc};
use maidan_store::{prelude::*, run_postgres_migrations, StoreError};
use maidan_types::{
    ChannelId, ClaimLeaseId, MemberId, MemberKind, NewChannel, NewMember, NewThread, NewWorkspace,
    ThreadId, FAILED_CLAIMS_CLAIM_REFUSAL, MAX_FAILED_CLAIMS,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, TestCaseError, TestRunner};
use sqlx::postgres::PgPoolOptions;
use testcontainers::{runners::AsyncRunner, ImageExt};
use testcontainers_modules::postgres::Postgres;

/// Few enough that the sessions meet.
const THREADS: usize = 2;
const MEMBERS: usize = 2;
/// Two for each member: a restarted worker and the one it replaced present
/// the same token.
const SESSIONS: usize = 4;
const CALLS_PER_SESSION: usize = 7;
const PROGRAMS: u32 = 120;
/// How often a program is run again once one has failed.
const RETRIES: usize = 40;
const LEASE_SECS: i64 = 3600;

/// Which of the tokens handed out so far a call presents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    /// The newest its member was given, for whichever thread.
    Newest,
    /// The newest anyone was given.
    Anyones,
    /// The oldest its member was given: a worker that missed what came after.
    Oldest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Call {
    ClaimNext {
        leased: bool,
    },
    Claim {
        thread: usize,
    },
    Renew(Token),
    Acknowledge(Token),
    Release(Token),
    /// Not a session's call: the test moves the end of the lease on the
    /// token's thread into the past.
    Lapse(Token),
    Reap,
    Read {
        thread: usize,
    },
    CountMine,
}

fn call() -> impl Strategy<Value = Call> {
    let thread = 0..THREADS;
    let token = prop_oneof![
        4 => Just(Token::Newest),
        1 => Just(Token::Anyones),
        3 => Just(Token::Oldest),
    ];
    prop_oneof![
        5 => prop::bool::weighted(0.8).prop_map(|leased| Call::ClaimNext { leased }),
        1 => thread.clone().prop_map(|thread| Call::Claim { thread }),
        3 => token.clone().prop_map(Call::Renew),
        2 => token.clone().prop_map(Call::Acknowledge),
        2 => token.clone().prop_map(Call::Release),
        4 => token.prop_map(Call::Lapse),
        2 => Just(Call::Reap),
        2 => thread.prop_map(|thread| Call::Read { thread }),
        1 => Just(Call::CountMine),
    ]
}

/// What each session calls, one call after another.
fn program() -> impl Strategy<Value = Vec<Vec<Call>>> {
    prop::collection::vec(
        prop::collection::vec(call(), 0..=CALLS_PER_SESSION),
        SESSIONS,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Answer {
    /// Nothing to claim, or for a claim by name, somebody holds it.
    Nothing,
    Took {
        thread: usize,
        lease: ClaimLeaseId,
    },
    /// The task failed too often to be claimed by name.
    Refused,
    Done,
    Lost,
    Reaped(Vec<usize>),
    Holder(Option<Seen>),
    Count(i64),
}

/// A claim as a read of the thread shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    member: MemberId,
    lease: Option<ClaimLeaseId>,
    lapsed: bool,
    working: bool,
}

/// One call as it happened. `start` and `end` are readings of one counter, so
/// a call that ended before another started has the smaller number.
#[derive(Debug, Clone)]
struct Made {
    session: usize,
    member: usize,
    call: Call,
    /// The thread it is about, for a call that names one.
    thread: Option<usize>,
    /// The token it presents, for a call that is fenced by one.
    lease: Option<ClaimLeaseId>,
    answer: Answer,
    start: u64,
    end: u64,
}

impl Made {
    fn overlaps(&self, other: &Made) -> bool {
        self.start < other.end && other.start < self.end
    }

    /// Whether this call may have held `thread`'s row while it ran. A
    /// `claim_next` or a reaper can lock a row it then leaves alone, but the
    /// reaper only picks one whose claim had lapsed.
    fn may_lock(&self, thread: usize, all: &[&Made]) -> bool {
        match self.call {
            Call::ClaimNext { .. } => true,
            Call::Reap => all.iter().any(|m| {
                matches!(m.call, Call::Lapse(_)) && m.thread == Some(thread) && m.start < self.end
            }),
            Call::Read { .. } | Call::CountMine => false,
            _ => self.thread == Some(thread),
        }
    }
}

/// What ran beside a call, by thread, which the rules below allow for.
#[derive(Debug, Clone, Copy, Default)]
struct Beside {
    /// Another call may have held the row, so one that skips locked rows may
    /// have passed the thread over.
    locked: [bool; THREADS],
    /// The member was letting go of it: `claim_next` reads who is held back
    /// from a thread as of its own start, so it may not know yet.
    letting_go: [bool; THREADS],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Held {
    member: usize,
    lease: ClaimLeaseId,
    /// A claim without a lease never lapses.
    leased: bool,
    lapsed: bool,
    working: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Task {
    held: Option<Held>,
    /// Members an empty release holds back from it, for longer than a run.
    held_back: [bool; MEMBERS],
    /// Claims that ended with nothing to show for them.
    failed: i64,
}

impl Task {
    /// Whether `claim_next` offers it to `member`.
    fn offered(&self, member: usize, letting_go: bool) -> bool {
        let free = self.held.is_none_or(|h| h.lapsed);
        free && !self.spent() && (letting_go || !self.held_back[member])
    }

    /// Whether it failed too often, counting a lapsed claim as the failure
    /// it is about to be.
    fn spent(&self) -> bool {
        let lapsed = self.held.is_some_and(|h| h.lapsed);
        self.failed + i64::from(lapsed) >= MAX_FAILED_CLAIMS
    }

    fn live_under(&self, member: usize, lease: Option<ClaimLeaseId>) -> bool {
        self.held
            .is_some_and(|h| h.member == member && Some(h.lease) == lease && !h.lapsed)
    }

    fn give(&mut self, member: usize, lease: ClaimLeaseId, leased: bool) {
        if self.held.is_some() {
            self.failed += 1;
        }
        self.held = Some(Held {
            member,
            lease,
            leased,
            lapsed: false,
            working: false,
        });
    }
}

/// Who holds what, as the rules in the docs say it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Model([Task; THREADS]);

impl Model {
    /// The model after `made`, or `None` when it would have answered
    /// something else.
    fn after(mut self, made: &Made, beside: &Beside, members: &[MemberId]) -> Option<Self> {
        let who = made.member;
        let on = made.thread.unwrap_or_default();
        let fits = match (made.call, &made.answer) {
            (Call::ClaimNext { leased }, Answer::Took { thread, lease }) => {
                let task = &mut self.0[*thread];
                let offered = task.offered(who, beside.letting_go[*thread]);
                task.give(who, *lease, leased);
                offered
            }
            (Call::ClaimNext { .. }, Answer::Nothing) => {
                (0..THREADS).all(|t| beside.locked[t] || !self.0[t].offered(who, false))
            }
            (Call::Claim { .. }, answer) => {
                let task = &mut self.0[on];
                match answer {
                    Answer::Refused => task.spent(),
                    Answer::Nothing => task.held.is_some() && !task.spent(),
                    Answer::Took { lease, .. } => {
                        let free = task.held.is_none() && task.failed < MAX_FAILED_CLAIMS;
                        task.give(who, *lease, false);
                        free
                    }
                    _ => false,
                }
            }
            (Call::Renew(_) | Call::Acknowledge(_) | Call::Release(_), Answer::Lost) => {
                !self.0[on].live_under(who, made.lease)
            }
            (Call::Renew(_) | Call::Acknowledge(_) | Call::Release(_), Answer::Done) => {
                let task = &mut self.0[on];
                let live = task.live_under(who, made.lease);
                match (made.call, &mut task.held) {
                    (Call::Renew(_), Some(h)) => h.leased = true,
                    (Call::Acknowledge(_), Some(h)) => h.working = true,
                    _ => {
                        task.held = None;
                        task.held_back[who] = true;
                        task.failed += 1;
                    }
                }
                live
            }
            (Call::Lapse(_), answer) => {
                let leased = self.0[on].held.is_some_and(|h| h.leased);
                if let (true, Some(h)) = (leased, &mut self.0[on].held) {
                    h.lapsed = true;
                }
                leased == (*answer == Answer::Done)
            }
            (Call::Reap, Answer::Reaped(reaped)) => (0..THREADS).all(|t| {
                let lapsed = self.0[t].held.is_some_and(|h| h.lapsed);
                if reaped.contains(&t) {
                    self.0[t].held = None;
                    self.0[t].failed += 1;
                    lapsed
                } else {
                    !lapsed || beside.locked[t]
                }
            }),
            (Call::Read { .. }, Answer::Holder(seen)) => {
                *seen
                    == self.0[on].held.map(|h| Seen {
                        member: members[h.member],
                        lease: Some(h.lease),
                        lapsed: h.lapsed,
                        working: h.working,
                    })
            }
            (Call::CountMine, Answer::Count(n)) => {
                let live = |t: &&Task| t.held.is_some_and(|h| h.member == who && !h.lapsed);
                *n == self.0.iter().filter(live).count() as i64
            }
            _ => false,
        };
        fits.then_some(self)
    }
}

/// Look for an order of `history` (each session's calls, in its own order)
/// that the model answers the same way. The error shows the history and the
/// longest order that was found.
fn explain(history: &[Vec<Made>], members: &[MemberId]) -> Result<(), String> {
    let all: Vec<&Made> = history.iter().flatten().collect();
    let beside: Vec<Vec<Beside>> = history
        .iter()
        .map(|calls| {
            calls
                .iter()
                .map(|made| {
                    let mut beside = Beside::default();
                    for other in &all {
                        if std::ptr::eq(*other, made) || !made.overlaps(other) {
                            continue;
                        }
                        for t in 0..THREADS {
                            beside.locked[t] |= other.may_lock(t, &all);
                            beside.letting_go[t] |= other.member == made.member
                                && matches!(other.call, Call::Release(_))
                                && other.thread == Some(t);
                        }
                    }
                    beside
                })
                .collect()
        })
        .collect();

    // Depth first over (how far each session is, the model there). A pair seen
    // before leads nowhere new.
    let mut seen = HashSet::new();
    let mut longest: Vec<&Made> = Vec::new();
    let start = (vec![0_usize; history.len()], Model::default());
    let mut open = vec![(start, Vec::new())];
    while let Some(((at, model), order)) = open.pop() {
        if order.len() > longest.len() || longest.is_empty() {
            longest.clone_from(&order);
        }
        if order.len() == all.len() {
            return Ok(());
        }
        let next: Vec<Option<&Made>> = at.iter().zip(history).map(|(i, h)| h.get(*i)).collect();
        let first_end = next.iter().flatten().map(|made| made.end).min();
        for (session, made) in next.iter().enumerate() {
            let Some(made) = made else { continue };
            // A call that had ended when this one started comes before it.
            if first_end.is_some_and(|end| end < made.start) {
                continue;
            }
            let Some(after) = model.after(made, &beside[session][at[session]], members) else {
                continue;
            };
            let mut at = at.clone();
            at[session] += 1;
            if seen.insert((at.clone(), after)) {
                let mut order = order.clone();
                order.push(made);
                open.push(((at, after), order));
            }
        }
    }

    let mut all = all;
    all.sort_by_key(|made| made.start);
    let placed: HashSet<u64> = longest.iter().map(|made| made.start).collect();
    let mut why = String::from("no order of these calls explains their answers:\n");
    for made in all {
        let _ = writeln!(
            why,
            "  {:>3}-{:<3} session {} (member {}) {:?}{}{} -> {:?}{}",
            made.start,
            made.end,
            made.session,
            made.member,
            made.call,
            made.thread.map(|t| format!(" on {t}")).unwrap_or_default(),
            made.lease
                .map(|l| format!(" with {}", l.0))
                .unwrap_or_default(),
            made.answer,
            if placed.contains(&made.start) {
                ""
            } else {
                "   <- not explained"
            }
        );
    }
    Err(why)
}

struct World {
    store: PostgresStore,
    pool: sqlx::PgPool,
    channel: ChannelId,
    threads: Vec<ThreadId>,
    members: Vec<MemberId>,
    clock: AtomicU64,
    /// Every token handed out, oldest first: `(thread, member, token)`.
    tokens: Mutex<Vec<(usize, usize, ClaimLeaseId)>>,
}

async fn world(pool: &sqlx::PgPool) -> World {
    let store = PostgresStore::for_tests(pool.clone());
    let ws = store
        .create_workspace(NewWorkspace { name: "w".into() })
        .await
        .expect("workspace")
        .id;
    let mut members = Vec::new();
    for i in 0..MEMBERS {
        members.push(
            store
                .create_member(NewMember {
                    workspace_id: ws,
                    handle: format!("m{i}"),
                    display_name: None,
                    kind: MemberKind::Agent,
                })
                .await
                .expect("member")
                .id,
        );
    }
    let channel = store
        .create_channel(NewChannel {
            workspace_id: ws,
            name: "queue".into(),
            topic: None,
            private: false,
        })
        .await
        .expect("channel")
        .id;
    let mut threads = Vec::new();
    for i in 0..THREADS {
        threads.push(
            store
                .create_thread(NewThread {
                    channel_id: channel,
                    parent_thread_id: None,
                    title: Some(format!("t{i}")),
                    description: None,
                    created_by: None,
                })
                .await
                .expect("thread")
                .id,
        );
    }
    World {
        store,
        pool: pool.clone(),
        channel,
        threads,
        members,
        clock: AtomicU64::new(0),
        tokens: Mutex::new(Vec::new()),
    }
}

impl World {
    fn thread(&self, id: ThreadId) -> Option<usize> {
        self.threads.iter().position(|t| *t == id)
    }

    /// The thread and token `which` means for `member` now. A member that was
    /// given none presents one that nobody was.
    fn token(&self, member: usize, which: Token) -> (usize, ClaimLeaseId) {
        let tokens = self.tokens.lock().expect("tokens");
        let mut mine = tokens.iter().filter(|(_, m, _)| *m == member);
        match which {
            Token::Newest => mine.next_back(),
            Token::Anyones => tokens.last(),
            Token::Oldest => mine.next(),
        }
        .map_or_else(Default::default, |(thread, _, lease)| (*thread, *lease))
    }

    async fn make(&self, session: usize, call: Call) -> Made {
        let member = session % MEMBERS;
        let (thread, lease) = match call {
            Call::Claim { thread } | Call::Read { thread } => (Some(thread), None),
            Call::Renew(which) | Call::Acknowledge(which) | Call::Release(which) => {
                let (thread, lease) = self.token(member, which);
                (Some(thread), Some(lease))
            }
            Call::Lapse(which) => (Some(self.token(member, which).0), None),
            Call::ClaimNext { .. } | Call::Reap | Call::CountMine => (None, None),
        };
        let start = self.clock.fetch_add(1, Ordering::SeqCst);
        let answer = self
            .answer(
                member,
                call,
                thread.unwrap_or_default(),
                lease.unwrap_or_default(),
            )
            .await;
        let end = self.clock.fetch_add(1, Ordering::SeqCst);
        if let Answer::Took { thread, lease } = answer {
            let mut tokens = self.tokens.lock().expect("tokens");
            tokens.push((thread, member, lease));
        }
        Made {
            session,
            member,
            call,
            thread,
            lease,
            answer,
            start,
            end,
        }
    }

    /// Call the store the way the server's routes do. Any error that is not
    /// one of the claim's own answers, a deadlock say, fails the run.
    async fn answer(
        &self,
        member: usize,
        call: Call,
        thread: usize,
        lease: ClaimLeaseId,
    ) -> Answer {
        let who = self.members[member];
        let on = self.threads[thread];
        let fenced = |result: Result<(), StoreError>| match result {
            Ok(()) => Answer::Done,
            Err(StoreError::ClaimLost(_)) => Answer::Lost,
            Err(err) => panic!("{call:?}: {err:?}"),
        };
        match call {
            Call::ClaimNext { leased } => {
                let (got, _) = self
                    .store
                    .claim_next_thread_with_event(
                        self.channel,
                        who,
                        leased.then_some(LEASE_SECS),
                        None,
                        None,
                        None,
                        None,
                    )
                    .await
                    .expect("claim next");
                got.map_or(Answer::Nothing, |t| Answer::Took {
                    thread: self.thread(t.id).expect("a thread of this channel"),
                    lease: t.claim_lease_id.expect("a claim carries a token"),
                })
            }
            Call::Claim { .. } => match self.store.claim_thread_with_event(on, who).await {
                Ok((got, _)) if got.claimed => Answer::Took {
                    thread,
                    lease: got.thread.claim_lease_id.expect("a claim carries a token"),
                },
                Ok(_) => Answer::Nothing,
                Err(StoreError::Conflict(why)) if why == FAILED_CLAIMS_CLAIM_REFUSAL => {
                    Answer::Refused
                }
                Err(err) => panic!("claim: {err:?}"),
            },
            Call::Renew(_) => fenced(
                self.store
                    .renew_claim(on, who, lease, LEASE_SECS)
                    .await
                    .map(drop),
            ),
            Call::Acknowledge(_) => {
                fenced(self.store.acknowledge_claim(on, who, lease).await.map(drop))
            }
            Call::Release(_) => fenced(
                self.store
                    .release_claim_with_event(on, who, lease, None)
                    .await
                    .map(drop),
            ),
            Call::Lapse(_) => {
                let moved = sqlx::query(
                    "UPDATE maidan_threads SET assignment_expires_at = $1
                     WHERE id = $2 AND assignment_expires_at IS NOT NULL",
                )
                .bind(Utc::now() - Duration::hours(1))
                .bind(on.0)
                .execute(&self.pool)
                .await
                .expect("lapse")
                .rows_affected();
                if moved == 1 {
                    Answer::Done
                } else {
                    Answer::Nothing
                }
            }
            Call::Reap => {
                let events = self
                    .store
                    .reap_expired_claims(Utc::now(), 100)
                    .await
                    .expect("reap");
                // An earlier run's threads may be among them.
                Answer::Reaped(
                    events
                        .iter()
                        .filter_map(|e| self.thread(e.thread_id?))
                        .collect(),
                )
            }
            Call::Read { .. } => {
                let t = self.store.get_thread(on).await.expect("read");
                Answer::Holder(t.assignee_id.map(|member| Seen {
                    member,
                    lease: t.claim_lease_id,
                    lapsed: t.assignment_expires_at.is_some_and(|end| end < Utc::now()),
                    working: t.work_started_at.is_some(),
                }))
            }
            Call::CountMine => {
                Answer::Count(self.store.count_live_claims(who).await.expect("count"))
            }
        }
    }
}

/// Run `program`, every session at once, then have one session look at what
/// is left: who holds what, and whether each task still on offer can be
/// claimed. Nothing runs beside those calls, so nothing excuses their answers.
async fn play(pool: &sqlx::PgPool, program: &[Vec<Call>]) -> Result<(), String> {
    let world = Arc::new(world(pool).await);
    let ready = Arc::new(tokio::sync::Barrier::new(program.len()));
    let sessions: Vec<_> = program
        .iter()
        .cloned()
        .enumerate()
        .map(|(session, calls)| {
            let (world, ready) = (world.clone(), ready.clone());
            tokio::spawn(async move {
                ready.wait().await;
                let mut made = Vec::with_capacity(calls.len());
                for call in calls {
                    made.push(world.make(session, call).await);
                }
                made
            })
        })
        .collect();
    let mut history = Vec::new();
    for session in sessions {
        history.push(session.await.expect("session"));
    }
    let reads = (0..THREADS).map(|thread| Call::Read { thread });
    let mut look = |session: usize, made: Made| {
        if history.len() <= session {
            history.resize_with(session + 1, Vec::new);
        }
        history[session].push(made);
    };
    for call in reads.clone().chain([Call::CountMine, Call::Reap]) {
        look(0, world.make(0, call).await);
    }
    for session in 0..MEMBERS {
        loop {
            let made = world.make(session, Call::ClaimNext { leased: true }).await;
            let more = made.answer != Answer::Nothing;
            look(session, made);
            if !more {
                break;
            }
        }
    }
    for call in reads {
        look(0, world.make(0, call).await);
    }
    explain(&history, &world.members)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn claims_made_at_the_same_time_are_answered_as_if_made_one_by_one() {
    let container = match Postgres::default()
        .with_name("pgvector/pgvector")
        .with_tag("pg17")
        .start()
        .await
    {
        Ok(c) => c,
        Err(err) => {
            maidan_store::test_support::docker::skip_start_failure(err).await;
            return;
        }
    };
    let port = container.get_host_port_ipv4(5432).await.expect("port");
    let pool = PgPoolOptions::new()
        .max_connections(SESSIONS as u32 * 2)
        .connect(&format!(
            "postgres://postgres:postgres@127.0.0.1:{port}/postgres"
        ))
        .await
        .expect("connect");
    run_postgres_migrations(&pool).await.expect("migrate");

    let failed = AtomicBool::new(false);
    let runtime = tokio::runtime::Handle::current();
    let mut runner = TestRunner::new(Config {
        cases: PROGRAMS,
        // A race found again from a seed is not the same race.
        failure_persistence: None,
        // A rare race takes many runs to find again at every step.
        max_shrink_time: 60_000,
        ..Config::default()
    });
    let outcome = tokio::task::block_in_place(|| {
        runner.run(&program(), |program| {
            let runs = if failed.load(Ordering::SeqCst) {
                RETRIES
            } else {
                1
            };
            for _ in 0..runs {
                runtime
                    .block_on(play(&pool, &program))
                    .inspect_err(|_| failed.store(true, Ordering::SeqCst))
                    .map_err(TestCaseError::fail)?;
            }
            Ok(())
        })
    });
    if let Err(err) = outcome {
        panic!("{err}");
    }
}

/// The search itself, on histories written by hand: a check that accepts
/// everything would pass every run.
mod the_search {
    use super::*;

    struct Hand {
        members: Vec<MemberId>,
        history: Vec<Vec<Made>>,
    }

    impl Hand {
        fn new() -> Self {
            Self {
                members: vec![MemberId::new(), MemberId::new()],
                history: vec![Vec::new(); SESSIONS],
            }
        }

        fn add(
            &mut self,
            session: usize,
            (start, end): (u64, u64),
            call: Call,
            lease: Option<ClaimLeaseId>,
            answer: Answer,
        ) -> &mut Self {
            self.history[session].push(Made {
                session,
                member: session % MEMBERS,
                call,
                thread: Some(0),
                lease,
                answer,
                start,
                end,
            });
            self
        }

        fn explained(&self) -> bool {
            explain(&self.history, &self.members).is_ok()
        }
    }

    const NEXT: Call = Call::ClaimNext { leased: true };
    const RELEASE: Call = Call::Release(Token::Newest);
    const RENEW: Call = Call::Renew(Token::Newest);

    fn took(lease: ClaimLeaseId) -> Answer {
        Answer::Took { thread: 0, lease }
    }

    #[test]
    fn two_sessions_told_they_took_one_task_has_no_order() {
        let (a, b) = (ClaimLeaseId::new(), ClaimLeaseId::new());
        let mut both = Hand::new();
        both.add(0, (0, 2), NEXT, None, took(a))
            .add(1, (1, 3), NEXT, None, took(b));
        assert!(!both.explained());
        // Unless the first let go of it in between.
        both.add(0, (4, 5), RELEASE, Some(a), Answer::Done);
        assert!(!both.explained(), "it let go after the second had it");
        let mut handed_on = Hand::new();
        handed_on
            .add(0, (0, 1), NEXT, None, took(a))
            .add(0, (2, 4), RELEASE, Some(a), Answer::Done)
            .add(1, (3, 5), NEXT, None, took(b));
        assert!(handed_on.explained());
    }

    #[test]
    fn a_call_is_never_placed_before_one_that_had_ended() {
        let a = ClaimLeaseId::new();
        let free = Call::Read { thread: 0 };
        for ((start, end), fits) in [((1, 3), true), ((3, 4), false)] {
            let mut hand = Hand::new();
            hand.add(0, (0, 2), NEXT, None, took(a)).add(
                1,
                (start, end),
                free,
                None,
                Answer::Holder(None),
            );
            assert_eq!(hand.explained(), fits, "read at {start}-{end}");
        }
    }

    #[test]
    fn a_lapsed_claim_is_lost_to_its_holder_and_may_be_taken() {
        let (a, b) = (ClaimLeaseId::new(), ClaimLeaseId::new());
        let lapse = Call::Lapse(Token::Newest);
        for (answer, fits) in [(Answer::Lost, true), (Answer::Done, false)] {
            let mut hand = Hand::new();
            hand.add(0, (0, 1), NEXT, None, took(a))
                .add(2, (2, 3), lapse, None, Answer::Done)
                .add(1, (4, 5), NEXT, None, took(b))
                .add(0, (6, 7), RENEW, Some(a), answer);
            assert_eq!(hand.explained(), fits);
        }
    }

    #[test]
    fn a_task_on_offer_may_be_missed_only_beside_a_call_that_locks_it() {
        let read = Call::Read { thread: 0 };
        for (call, answer, fits) in [
            (RENEW, Answer::Lost, false),
            (read, Answer::Holder(None), false),
        ] {
            let mut hand = Hand::new();
            hand.add(0, (0, 2), call, None, answer)
                .add(1, (1, 3), NEXT, None, Answer::Nothing);
            // The other task is on offer and nothing touches it.
            assert_eq!(hand.explained(), fits);
        }
    }

    #[test]
    fn a_reaper_hides_a_task_only_once_its_claim_had_lapsed() {
        let lapse = Call::Lapse(Token::Newest);
        for lapsed in 0..=THREADS {
            let mut hand = Hand::new();
            for thread in 0..lapsed {
                let at = 4 * thread as u64;
                let lease = ClaimLeaseId::new();
                hand.add(0, (at, at + 1), NEXT, None, Answer::Took { thread, lease })
                    .add(2, (at + 2, at + 3), lapse, None, Answer::Done);
                hand.history[2].last_mut().expect("the lapse").thread = Some(thread);
            }
            hand.add(0, (20, 22), Call::Reap, None, Answer::Reaped(Vec::new()))
                .add(1, (21, 23), NEXT, None, Answer::Nothing);
            assert_eq!(hand.explained(), lapsed == THREADS, "{lapsed} lapsed");
        }
    }
}
