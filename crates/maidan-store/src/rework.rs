//! The read behind [`maidan_types::Rework`], which both backends share: the
//! verdicts and review spend in a window, each with the claim whose work it
//! read, and what those claims spent and on what.

use std::collections::BTreeSet;

use maidan_types::{ReviewSpendRow, ReworkRows, VerdictRow};
use uuid::Uuid;

/// How one backend writes a parameter and compares an instant.
pub(crate) struct Dialect {
    pub mark: char,
    /// SQLite's ledger stamps `YYYY-MM-DD HH:MM:SS` and every other writer RFC
    /// 3339, so a window never compares them as text.
    pub instant: fn(&str) -> String,
    /// A parameter that is an id where nothing else says so.
    pub id: fn(&str) -> String,
}

pub(crate) const POSTGRES: Dialect = Dialect {
    mark: '$',
    instant: |at| format!("CAST({at} AS TIMESTAMPTZ)"),
    id: |id| format!("CAST({id} AS UUID)"),
};
pub(crate) const SQLITE: Dialect = Dialect {
    mark: '?',
    instant: |at| format!("julianday({at})"),
    id: str::to_owned,
};

/// Task ids one statement names.
pub(crate) const IN_CHUNK: usize = 400;

impl Dialect {
    fn param(&self, n: usize) -> String {
        format!("{}{n}", self.mark)
    }

    /// `at` is inside the window parameters 2 and 3 bound, either of them open.
    fn in_window(&self, at: &str) -> String {
        let at = (self.instant)(at);
        let since = (self.instant)(&self.param(2));
        let until = (self.instant)(&self.param(3));
        format!("({since} IS NULL OR {at} >= {since}) AND ({until} IS NULL OR {at} < {until})")
    }

    /// Parameters 2 onwards, one for each of `ids`.
    fn ids(&self, ids: usize) -> String {
        (2..2 + ids)
            .map(|n| self.param(n))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Workspace, since, until, limit: each approval and send-back, newest
    /// first.
    pub(crate) fn verdicts(&self) -> String {
        format!(
            "SELECT v.thread_id, v.sent_back, {author} AS author_claim
             FROM maidan_thread_review_verdicts v
             JOIN maidan_threads t ON t.id = v.thread_id
             JOIN maidan_channels ch ON ch.id = t.channel_id
             WHERE ch.workspace_id = {ws} AND t.tombstoned_at IS NULL
               AND (v.sent_back OR v.decision = 'approve') AND {window}
             ORDER BY v.id DESC LIMIT {limit}",
            author = claim_read_at("v.thread_id", "v.recorded_at"),
            ws = self.param(1),
            window = self.in_window("v.recorded_at"),
            limit = self.param(4),
        )
    }

    /// Workspace, since, until, limit: what each claim on a review task spent,
    /// newest first. The round it read is the one last claimed when the review
    /// was: a reviewer often reports after sending the work back, when the
    /// next round may have begun.
    pub(crate) fn reviews(&self) -> String {
        format!(
            "SELECT s.review_id, s.change_id, s.usd, {author} AS author_claim
             FROM (
                 SELECT r.id AS review_id, r.parent_thread_id AS change_id,
                        l.claim_lease_id AS lease_id,
                        MAX(CASE WHEN r.claim_lease_id = l.claim_lease_id
                                 THEN r.claimed_at END) AS held_since,
                        CAST(COALESCE(SUM(l.usd_micros), 0) AS BIGINT) AS usd
                 FROM maidan_usage_ledger l
                 JOIN maidan_threads r ON r.id = l.thread_id
                 JOIN maidan_thread_attributes a ON a.thread_id = r.id AND a.kind = 'review'
                 WHERE l.workspace_id = {ws} AND l.budget IS NOT NULL
                   AND r.tombstoned_at IS NULL AND {window}
                 GROUP BY r.id, r.parent_thread_id, l.claim_lease_id
                 ORDER BY MAX(l.accepted_at) DESC, l.claim_lease_id LIMIT {limit}
             ) s",
            author = claim_read_at(
                "s.change_id",
                "COALESCE(s.held_since, (SELECT c.claimed_at FROM maidan_ended_claims c
                                         WHERE c.lease_id = s.lease_id))"
            ),
            ws = self.param(1),
            window = self.in_window("l.accepted_at"),
            limit = self.param(4),
        )
    }

    /// Workspace, then `ids` tasks: what each claim on them spent, by model
    /// and effort.
    pub(crate) fn claims(&self, ids: usize) -> String {
        format!(
            "SELECT l.claim_lease_id, l.model, l.effort,
                    CAST(COALESCE(SUM(l.usd_micros), 0) AS BIGINT) AS usd
             FROM maidan_usage_ledger l
             WHERE l.workspace_id = {ws} AND l.budget IS NOT NULL
               AND l.thread_id IN ({ids})
             GROUP BY l.claim_lease_id, l.model, l.effort",
            ws = self.param(1),
            ids = self.ids(ids),
        )
    }

    /// Workspace, `ids` tasks, the reader and the direct-message channel's
    /// name: each task's kind and repository, and whether the reader may read
    /// it.
    pub(crate) fn tasks(&self, ids: usize) -> String {
        let ws = self.param(1);
        format!(
            "SELECT t.id, COALESCE(a.kind, 'change') AS kind, a.repo, ({readable}) AS readable
             FROM maidan_threads t
             JOIN maidan_channels ch ON ch.id = t.channel_id
             LEFT JOIN maidan_thread_attributes a ON a.thread_id = t.id
             WHERE ch.workspace_id = {ws} AND t.id IN ({ids})",
            readable = crate::thread_access::readable_thread(
                "t.id",
                &ws,
                &(self.id)(&self.param(2 + ids)),
                &self.param(3 + ids),
            ),
            ids = self.ids(ids),
        )
    }

    /// Workspace, then `ids` tasks: their footprints, one row an item.
    pub(crate) fn footprints(&self, ids: usize) -> String {
        format!(
            "SELECT f.thread_id, f.repo, f.kind, f.value FROM maidan_thread_footprints f
             WHERE f.workspace_id = {ws} AND f.thread_id IN ({ids})
             ORDER BY f.thread_id, f.kind, f.value",
            ws = self.param(1),
            ids = self.ids(ids),
        )
    }
}

/// The claim on `thread` that was last taken when a review looked at it, at
/// `at`. A verdict that sends the task back ends the claim in the same
/// transaction, so the claim is looked for among the ended ones too.
fn claim_read_at(thread: &str, at: &str) -> String {
    format!(
        "(SELECT k.lease_id FROM (
              SELECT e.lease_id, e.claimed_at FROM maidan_ended_claims e
              WHERE e.thread_id = {thread}
              UNION ALL
              SELECT h.claim_lease_id, h.claimed_at FROM maidan_threads h
              WHERE h.id = {thread} AND h.claim_lease_id IS NOT NULL
          ) k WHERE k.claimed_at <= {at}
          ORDER BY k.claimed_at DESC, k.lease_id DESC LIMIT 1)"
    )
}

/// Every task the rows speak of: those reviewed, and the review tasks that
/// name no other.
pub(crate) fn tasks_named(verdicts: &[VerdictRow], reviews: &[ReviewSpendRow]) -> Vec<Uuid> {
    let named: BTreeSet<Uuid> = verdicts
        .iter()
        .map(|v| v.thread_id.0)
        .chain(
            reviews
                .iter()
                .map(|r| r.change.unwrap_or(r.review_thread_id).0),
        )
        .collect();
    named.into_iter().collect()
}

/// Keep the newest [`maidan_types::ReworkQuery::MAX_ROWS`] of each, and say
/// whether that left any out.
pub(crate) fn capped(rows: &mut ReworkRows) {
    let most = usize::try_from(maidan_types::ReworkQuery::MAX_ROWS).unwrap_or(usize::MAX);
    rows.truncated = rows.verdicts.len() > most || rows.reviews.len() > most;
    rows.verdicts.truncate(most);
    rows.reviews.truncate(most);
}

/// The read itself, over one backend's pool: the statements are shared and
/// each driver decodes its own rows.
macro_rules! rework_read {
    ($pool:ty, $dialect:expr) => {
        pub async fn read(pool: &$pool, query: ReworkQuery) -> Result<Rework, StoreError> {
            query.validate().map_err(StoreError::InvalidInput)?;
            let dialect = $dialect;
            let mut rows = ReworkRows::default();
            let fetch = ReworkQuery::MAX_ROWS + 1;
            for row in sqlx::query(&dialect.verdicts())
                .bind(query.workspace_id.0)
                .bind(query.since)
                .bind(query.until)
                .bind(fetch)
                .fetch_all(pool)
                .await?
            {
                rows.verdicts.push(VerdictRow {
                    thread_id: ThreadId(row.try_get("thread_id")?),
                    author_claim: row
                        .try_get::<Option<Uuid>, _>("author_claim")?
                        .map(ClaimLeaseId),
                    sent_back: row.try_get("sent_back")?,
                });
            }
            for row in sqlx::query(&dialect.reviews())
                .bind(query.workspace_id.0)
                .bind(query.since)
                .bind(query.until)
                .bind(fetch)
                .fetch_all(pool)
                .await?
            {
                rows.reviews.push(ReviewSpendRow {
                    review_thread_id: ThreadId(row.try_get("review_id")?),
                    change: row.try_get::<Option<Uuid>, _>("change_id")?.map(ThreadId),
                    author_claim: row
                        .try_get::<Option<Uuid>, _>("author_claim")?
                        .map(ClaimLeaseId),
                    usd_micros: row.try_get("usd")?,
                });
            }
            crate::rework::capped(&mut rows);

            let named = crate::rework::tasks_named(&rows.verdicts, &rows.reviews);
            for ids in named.chunks(crate::rework::IN_CHUNK) {
                let claims = dialect.claims(ids.len());
                let mut claims = sqlx::query(&claims).bind(query.workspace_id.0);
                let tasks = dialect.tasks(ids.len());
                let mut tasks = sqlx::query(&tasks).bind(query.workspace_id.0);
                let items = dialect.footprints(ids.len());
                let mut items = sqlx::query(&items).bind(query.workspace_id.0);
                for id in ids {
                    claims = claims.bind(*id);
                    tasks = tasks.bind(*id);
                    items = items.bind(*id);
                }
                for row in claims.fetch_all(pool).await? {
                    rows.claims.push(ClaimSpendRow {
                        claim: ClaimLeaseId(row.try_get("claim_lease_id")?),
                        model: row.try_get("model")?,
                        effort: row.try_get("effort")?,
                        usd_micros: row.try_get("usd")?,
                    });
                }
                let mut footprints: HashMap<Uuid, (String, Vec<FootprintItem>)> = HashMap::new();
                for row in items.fetch_all(pool).await? {
                    let (_, items) = footprints
                        .entry(row.try_get("thread_id")?)
                        .or_insert((row.try_get("repo")?, Vec::new()));
                    items.push(FootprintItem {
                        kind: crate::footprints::parse_kind(&row.try_get::<String, _>("kind")?)?,
                        value: row.try_get("value")?,
                    });
                }
                let tasks = tasks
                    .bind(query.reader.0)
                    .bind(DM_CHANNEL_NAME)
                    .fetch_all(pool)
                    .await?;
                for row in tasks {
                    let id: Uuid = row.try_get("id")?;
                    let (declared, footprint) = match footprints.remove(&id) {
                        Some((repo, items)) => (Some(repo), items),
                        None => (None, Vec::new()),
                    };
                    rows.tasks.push(ReviewedTask {
                        thread_id: ThreadId(id),
                        readable: row.try_get("readable")?,
                        kind: row.try_get("kind")?,
                        repo: row.try_get::<Option<String>, _>("repo")?.or(declared),
                        footprint,
                    });
                }
            }
            Rework::from_rows(query, &rows).map_err(StoreError::InvalidInput)
        }
    };
}
pub(crate) use rework_read;
