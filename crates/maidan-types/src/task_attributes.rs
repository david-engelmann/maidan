//! Task attributes: what kind of work a thread is, who or what should do
//! it, and whether it needs a threat model.
//!
//! Routing and the swarm ramp metrics read these: a claimer can ask the
//! queue only for work meant for its engine, and the metrics can split a
//! workspace's pull requests by the kind and engine of the task behind
//! them. The attributes belong to the thread, are set at intake or replaced
//! later, and are stored beside it; a thread nobody ever described reads as
//! the defaults (a change, no engine, no threat model).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::MemberId;

/// What kind of work a task is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum TaskKind {
    /// Work that lands a change (the default).
    #[default]
    Change,
    /// Work that plans other work; its fan-out is the planner's children.
    Plan,
    /// Work that reviews a change.
    Review,
}

impl TaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Change => "change",
            Self::Plan => "plan",
            Self::Review => "review",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "change" => Some(Self::Change),
            "plan" => Some(Self::Plan),
            "review" => Some(Self::Review),
            _ => None,
        }
    }
}

/// Who or what a task is meant for. `None` on a thread means nobody has
/// routed it yet; an engine-filtered claim never takes a thread routed to
/// another engine, nor one not routed at all. A workspace's default engine
/// routes the threads created there without one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum TaskEngine {
    /// An unattended worker: an automated producer that runs a task with
    /// no person watching.
    Unattended,
    /// An interactive agent session.
    Session,
    /// A person.
    Human,
}

impl TaskEngine {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unattended => "unattended",
            Self::Session => "session",
            Self::Human => "human",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "unattended" => Some(Self::Unattended),
            "session" => Some(Self::Session),
            "human" => Some(Self::Human),
            _ => None,
        }
    }
}

/// How big a task is, as its planner judged it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum TaskSize {
    S,
    M,
    L,
}

impl TaskSize {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::S => "S",
            Self::M => "M",
            Self::L => "L",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "S" => Some(Self::S),
            "M" => Some(Self::M),
            "L" => Some(Self::L),
            _ => None,
        }
    }
}

/// How much review a change needs before it merges: Tier A takes the fast
/// path, Tier B a full review. A thread with no tier stored counts as B in
/// the metrics, while the stored value stays unset, so a later restatement
/// can tell "never said" from "B".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum TaskTier {
    A,
    B,
}

impl TaskTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "A" => Some(Self::A),
            "B" => Some(Self::B),
            _ => None,
        }
    }
}

/// The service lane a thread's model calls may run in (Context Economics
/// C7). A thread whose deadline has slack can be marked for a provider's
/// batch API (about half price, results within hours) or its flex tier
/// (discounted, slower, may be refused under load). Unset is the realtime
/// lane, the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum TaskLane {
    Batch,
    Flex,
}

impl TaskLane {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Batch => "batch",
            Self::Flex => "flex",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "batch" => Some(Self::Batch),
            "flex" => Some(Self::Flex),
            _ => None,
        }
    }
}

/// A workspace's default engine: where a thread created there with no
/// engine named is routed. `None` leaves such threads unrouted, and an
/// engine-filtered claim never takes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct WorkspaceDefaultEngine {
    pub engine: Option<TaskEngine>,
}

/// Whether a change entering review spawns its second-family review child.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum ReviewChildren {
    /// Spawn a `kind: review` child routed away from the author's family.
    #[default]
    Spawn,
    /// Spawn none; review stays with the pull request's own reviewers.
    Off,
}

impl ReviewChildren {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Spawn => "spawn",
            Self::Off => "off",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "spawn" => Some(Self::Spawn),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// A workspace's review-children setting, read and set by
/// `/workspaces/{id}/review-children`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct WorkspaceReviewChildren {
    pub review_children: ReviewChildren,
}

/// A task attribute a workspace can name in a unique key set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum UniqueAttributeKey {
    /// The Linear issue a task is for.
    LinearIssue,
    /// The repository a task changes.
    Repo,
}

impl UniqueAttributeKey {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LinearIssue => "linear_issue",
            Self::Repo => "repo",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "linear_issue" => Some(Self::LinearIssue),
            "repo" => Some(Self::Repo),
            _ => None,
        }
    }

    /// The `maidan_thread_attributes` column holding this key. Spelled here,
    /// never taken from a request, so it is safe to splice into SQL.
    pub fn column(self) -> &'static str {
        match self {
            Self::LinearIssue => "linear_issue",
            Self::Repo => "repo",
        }
    }

    /// The value `attributes` gives this key, or `None` when it gives none.
    pub fn value_of(self, attributes: &TaskAttributes) -> Option<&str> {
        match self {
            Self::LinearIssue => attributes.linear_issue.as_deref(),
            Self::Repo => attributes.repo.as_deref(),
        }
    }

    /// The values `attributes` gives every key of `set`, in the set's order,
    /// or `None` when it lacks one: a thread missing a key of a set is not
    /// constrained by that set.
    pub fn values_of<'a>(set: &[Self], attributes: &'a TaskAttributes) -> Option<Vec<&'a str>> {
        set.iter().map(|key| key.value_of(attributes)).collect()
    }
}

/// A held key set and its values, as a refusal names them:
/// `linear_issue ENG-5150, repo example/widgets`.
pub fn describe_held(held: &[(UniqueAttributeKey, String)]) -> String {
    held.iter()
        .map(|(key, value)| format!("{} {value}", key.as_str()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A workspace's unique thread attributes, read and set by
/// `/workspaces/{id}/unique-thread-attributes`. Each entry of `unique` is a
/// key set: no two open threads in the workspace that both give every key of
/// a set may give the same values for all of them. Empty by default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct WorkspaceUniqueThreadAttributes {
    /// The key sets held unique, such as `[["linear_issue", "repo"]]`: one
    /// open thread per ticket in each repository.
    pub unique: Vec<Vec<UniqueAttributeKey>>,
}

impl WorkspaceUniqueThreadAttributes {
    /// Refuse an empty key set, which would make every thread a holder of
    /// every other's empty tuple.
    pub fn validated(self) -> Result<Self, String> {
        if self.unique.iter().any(Vec::is_empty) {
            return Err("a unique key set names at least one key".into());
        }
        Ok(self.normalized())
    }

    /// Each set sorted and without repeats, empty sets dropped, and the sets
    /// sorted and without repeats, as they are stored. The fixed order also
    /// makes two writers checking several sets take their locks in the same
    /// order.
    pub fn normalized(mut self) -> Self {
        for set in &mut self.unique {
            set.sort();
            set.dedup();
        }
        self.unique.retain(|set| !set.is_empty());
        self.unique.sort();
        self.unique.dedup();
        self
    }

    /// Read the stored form: a JSON array of arrays of key names. A set
    /// naming a key this build does not know is skipped, rather than failing
    /// every thread write or holding a narrower set than was asked for.
    pub fn from_stored(stored: &str) -> Self {
        let sets: Vec<Vec<String>> = serde_json::from_str(stored).unwrap_or_default();
        Self {
            unique: sets
                .iter()
                .filter_map(|set| {
                    set.iter()
                        .map(String::as_str)
                        .map(UniqueAttributeKey::parse)
                        .collect::<Option<Vec<_>>>()
                })
                .collect(),
        }
        .normalized()
    }

    /// The stored form: a JSON array of arrays of key names.
    pub fn to_stored(&self) -> String {
        let sets: Vec<Vec<&str>> = self
            .unique
            .iter()
            .map(|set| set.iter().map(|key| key.as_str()).collect())
            .collect();
        serde_json::json!(sets).to_string()
    }
}

/// The model provider families a review can be routed between, in the
/// order a review family is picked, each with the words that name it in a
/// usage record's provider or model. The SQL twin is built from this table.
pub const PROVIDER_FAMILIES: &[(&str, &[&str], &[&str])] = &[
    // Order matters: the first family that matches wins, so Claude hosted on
    // Vertex or Bedrock resolves to anthropic before google.
    ("anthropic", &["anthropic", "claude"], &[]),
    // OpenAI's reasoning models are named by a bare prefix (`o3`, `o4-mini`).
    ("openai", &["openai", "gpt", "codex"], &["o1", "o3", "o4"]),
    ("google", &["google", "gemini", "vertex"], &[]),
    ("xai", &["xai", "grok"], &[]),
    // A DeepSeek review seat reports `provider: "deepseek"` with models named
    // `deepseek-chat` and `deepseek-reasoner`.
    ("deepseek", &["deepseek"], &[]),
    // Zhipu's GLM models, on its coding plan through z.ai or bigmodel.cn.
    // A seat that drives GLM from an Anthropic-compatible harness must report
    // the provider as `z.ai` (or the model as `glm-…`), or the harness's
    // "anthropic" would name the family first.
    ("zhipu", &["zhipu", "z.ai", "bigmodel", "glm"], &[]),
];

/// The provider family a usage record names, from its provider and model
/// (lowercased, first family in [`PROVIDER_FAMILIES`] whose word appears in
/// either, or whose model prefix is the model or starts it before a `-`),
/// or `None` when neither names one.
pub fn provider_family(provider: Option<&str>, model: &str) -> Option<&'static str> {
    let named = format!("{} {}", provider.unwrap_or(""), model).to_lowercase();
    let model = model.to_lowercase();
    PROVIDER_FAMILIES
        .iter()
        .find(|(_, words, prefixes)| {
            words.iter().any(|word| named.contains(word))
                || prefixes
                    .iter()
                    .any(|prefix| model == *prefix || model.starts_with(&format!("{prefix}-")))
        })
        .map(|(family, _, _)| *family)
}

/// The provider families a result says served it, named the way
/// [`provider_family`] names a usage record: `served.family`,
/// `served.provider` with `served.model`, and each `route[]` entry's
/// `provider` with `model`. A producer that runs its model outside Maidan's
/// usage ledger, such as an external waiter, says here which model did the
/// work, so a review's result write can refuse one naming the author's
/// family. Read on any result, enveloped or not; a field that is absent, not
/// a string, or names no family Maidan knows is skipped, so a result that
/// declares nothing names no family. Sorted, without repeats.
pub fn served_families(result: &serde_json::Value) -> Vec<&'static str> {
    use serde_json::Value;
    let named = |entry: &Value| {
        let provider = entry.get("provider").and_then(Value::as_str);
        let model = entry.get("model").and_then(Value::as_str).unwrap_or("");
        provider_family(provider, model)
    };
    let mut families = Vec::new();
    if let Some(served) = result.get("served") {
        let declared = served
            .get("family")
            .and_then(Value::as_str)
            .and_then(|family| provider_family(Some(family), ""));
        families.extend(declared);
        families.extend(named(served));
    }
    if let Some(route) = result.get("route").and_then(Value::as_array) {
        families.extend(route.iter().filter_map(named));
    }
    families.sort_unstable();
    families.dedup();
    families
}

/// The `review_family` label of a review child spawned for a change by
/// `author`: the first family that is not the author's. A label only: who may
/// claim the review is decided by its `author_family`, and any other family
/// may. `None` when the author's family is unknown.
pub fn review_family_for(author: Option<&str>) -> Option<&'static str> {
    let author = author?;
    PROVIDER_FAMILIES
        .iter()
        .map(|(family, _, _)| *family)
        .find(|family| *family != author)
}

/// Why a claimant released a claim it will not work, as a request spells it.
/// Recorded with the release ([`ClaimDecline`]) so `claim_next` does not hand
/// the same thread straight back.
/// Without it a seat with no usage evidence yet passes the review-family
/// guard on every pass and is handed the oldest review it just refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum DeclineReason {
    /// The thread is a review whose change was written by the claimant's own
    /// model family.
    OwnFamily,
    /// The claimant cannot work the thread: the head it names would not
    /// fetch, or it names nothing to work on. Any thread may be declined so;
    /// other members are still handed it.
    Unworkable,
    /// Nothing is wrong with the thread: the claimant has run out of what it
    /// works with (its provider's quota, say) until a time it may name. It is
    /// offered nothing in the workspace until then, and every other member is
    /// handed the thread at once.
    NoCapacity,
}

/// The furthest ahead a `no_capacity` release may say its member is out, from
/// when it is made: 31 days, so a monthly quota fits. A member that would be
/// out for longer is a member to freeze.
pub const NO_CAPACITY_MAX_SECS: i64 = 31 * 86_400;

/// How long a `no_capacity` release that names no time holds its member out:
/// half an hour. Long enough that a claimant with no quota does not take and
/// drop a task every few minutes, short enough that a brief limit costs little.
pub const NO_CAPACITY_DEFAULT_SECS: i64 = 1_800;

/// A decline as the store takes it: the reason, with the one thing a
/// `no_capacity` carries. There is no text in it, so a claimant cannot put the
/// account or the credential that ran out where the event log would keep it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClaimDecline {
    OwnFamily,
    Unworkable,
    /// Out until `until`, or for [`NO_CAPACITY_DEFAULT_SECS`] without one.
    NoCapacity {
        until: Option<DateTime<Utc>>,
    },
}

impl ClaimDecline {
    /// The decline a release asks for with its `decline` and `until`. A time
    /// means something only with `no_capacity`, and one more than
    /// [`NO_CAPACITY_MAX_SECS`] after `now` is refused; one already past is
    /// accepted and holds nothing, since a provider's limit may reset while
    /// the release is on its way.
    pub fn requested(
        reason: Option<DeclineReason>,
        until: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<Option<Self>, String> {
        let decline = match (reason, until) {
            (Some(DeclineReason::NoCapacity), until) => {
                if until.is_some_and(|t| t - now > chrono::Duration::seconds(NO_CAPACITY_MAX_SECS))
                {
                    return Err(format!(
                        "until is at most {NO_CAPACITY_MAX_SECS} seconds from now"
                    ));
                }
                Self::NoCapacity { until }
            }
            (_, Some(_)) => {
                return Err("until goes with decline: \"no_capacity\" and nothing else".to_owned())
            }
            (Some(DeclineReason::OwnFamily), None) => Self::OwnFamily,
            (Some(DeclineReason::Unworkable), None) => Self::Unworkable,
            (None, None) => return Ok(None),
        };
        Ok(Some(decline))
    }

    /// The name of the reason, as a request spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OwnFamily => "own_family",
            Self::Unworkable => "unworkable",
            Self::NoCapacity { .. } => "no_capacity",
        }
    }

    /// The note the release's assignment event carries, so the event log
    /// says why the claimant let go.
    pub fn note(self) -> String {
        match self {
            Self::OwnFamily => {
                "declined: the review's change was written by this member's family".to_owned()
            }
            Self::Unworkable => "declined: this member cannot work the thread (its head would not fetch, or it names nothing to work on)".to_owned(),
            Self::NoCapacity { until: Some(until) } => format!(
                "declined: this member has no capacity until {}",
                until.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
            ),
            Self::NoCapacity { until: None } => {
                "declined: this member has no capacity for now".to_owned()
            }
        }
    }
}

/// The most characters an acceptance criterion may hold.
pub const ACCEPTANCE_MAX_CHARS: usize = 4000;

/// The furthest ahead a `prefer_until` may be, from when it is set: an hour.
/// A preferred claimant holds the thread back from everyone else, so a turn
/// that outlived its member (a seat that stopped claiming, say) must still
/// end soon; a re-review's turn is minutes long.
pub const PREFER_MAX_SECS: i64 = 3600;

/// A thread's task attributes, whole: setting them replaces every field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
// A set replaces every field, so an unknown key is refused, not dropped: a
// body wrapped as `{"attributes": {…}}` would otherwise parse as all defaults
// and wipe the thread's engine, acceptance and Linear issue.
#[serde(deny_unknown_fields)]
pub struct TaskAttributes {
    #[serde(default)]
    pub kind: TaskKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<TaskEngine>,
    #[serde(default)]
    pub threat_model: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<TaskSize>,
    /// How a reviewer verifies the task: what the change must satisfy. Shown
    /// to the worker in the thread context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptance: Option<String>,
    /// The Linear issue the task is for (`ENG-1234`). Where the workspace
    /// has turned claim comments on, the task's claim and release are said
    /// on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linear_issue: Option<String>,
    /// The change's review tier, set at intake and restated when a new head
    /// changes it. Read by the metrics only; nothing routes or gates on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<TaskTier>,
    /// The service lane the task may run in: batch or flex for work whose
    /// deadline has slack, unset for realtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<TaskLane>,
    /// A label the server sets on a review child it spawns: the first family
    /// it knows that is not the author's. Nothing routes on it: any member
    /// whose usage never named `author_family` may claim the review. It marks
    /// the child as spawned by the server, which the parent's ordering hold
    /// exempts. Set by the server only; setting attributes leaves it as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_family: Option<String>,
    /// The provider family that wrote the change this task reviews
    /// (`anthropic`, `openai`, `google`, `xai`): `claim_next` never hands
    /// the thread to a claimer whose usage names that family. Set by the
    /// producer filing a review, or by the server for a review child. Once
    /// stored it is kept: a later set neither clears nor changes it, so
    /// nobody who may set attributes, the change's author included, can
    /// lift it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_family: Option<String>,
    /// The repository the task changes, as `owner/name` (a GitHub URL is
    /// read as its `owner/name`). With `linear_issue` it names the half of a
    /// ticket a thread owns, where one ticket has a pull request in each of
    /// several repositories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// The member `claim_next` hands the thread to first, until
    /// `prefer_until`, such as the reviewer whose findings a re-review
    /// answers. Until then no other member is handed the thread while this
    /// one could be; once it could not (its usage names `author_family`, it
    /// declined the thread, is backed off from it, is frozen, cannot read
    /// it, or is gone), anyone may. A direct claim or assign is not held to
    /// it. A member of the thread's workspace, given with `prefer_until`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_claimant: Option<MemberId>,
    /// When `preferred_claimant`'s turn ends, as an RFC 3339 time at most an
    /// hour after it is set. From then any member may be handed the thread.
    /// Given with `preferred_claimant`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefer_until: Option<DateTime<Utc>>,
}

impl TaskAttributes {
    /// Trim the acceptance text (blank reads as none) and check its length.
    pub fn validated(mut self) -> Result<Self, String> {
        self.linear_issue = self
            .linear_issue
            .map(|key| key.trim().to_string())
            .filter(|key| !key.is_empty());
        if let Some(key) = &self.linear_issue
            && !crate::is_issue_key(key)
        {
            return Err(format!(
                "linear_issue `{key}` is not an issue key such as ENG-123"
            ));
        }
        self.repo = match self.repo.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(repo) => Some(crate::normalize_repo(repo).map_err(|e| format!("repo: {e}"))?),
        };
        self.author_family = self
            .author_family
            .map(|family| family.trim().to_ascii_lowercase())
            .filter(|family| !family.is_empty());
        if let Some(family) = &self.author_family
            && !PROVIDER_FAMILIES
                .iter()
                .any(|(known, _, _)| known == family)
        {
            let known: Vec<&str> = PROVIDER_FAMILIES.iter().map(|(name, _, _)| *name).collect();
            return Err(format!(
                "author_family `{family}` is not a provider family; use one of {}",
                known.join(", ")
            ));
        }
        if self.preferred_claimant.is_some() != self.prefer_until.is_some() {
            return Err(
                "preferred_claimant and prefer_until are given together: a preference ends".into(),
            );
        }
        self.acceptance = self
            .acceptance
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
        if let Some(text) = &self.acceptance {
            if text.chars().count() > ACCEPTANCE_MAX_CHARS {
                return Err(format!(
                    "acceptance is at most {ACCEPTANCE_MAX_CHARS} characters"
                ));
            }
            if text
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t')
            {
                return Err("acceptance has no control characters".into());
            }
        }
        Ok(self)
    }
}

#[cfg(test)]
mod unique_attribute_tests {
    use super::*;

    use super::UniqueAttributeKey::{LinearIssue, Repo};

    #[test]
    fn the_unique_key_sets_round_trip_through_their_stored_form() {
        let set = WorkspaceUniqueThreadAttributes {
            unique: vec![
                vec![Repo, LinearIssue, Repo],
                vec![LinearIssue],
                vec![LinearIssue],
            ],
        }
        .validated()
        .unwrap();
        assert_eq!(set.unique, vec![vec![LinearIssue], vec![LinearIssue, Repo]]);
        assert_eq!(
            set.to_stored(),
            r#"[["linear_issue"],["linear_issue","repo"]]"#
        );
        assert_eq!(
            WorkspaceUniqueThreadAttributes::from_stored(&set.to_stored()),
            set
        );
        assert_eq!(
            WorkspaceUniqueThreadAttributes::from_stored("[]"),
            WorkspaceUniqueThreadAttributes::default()
        );
        // A set naming a key a later build added is skipped whole.
        assert_eq!(
            WorkspaceUniqueThreadAttributes::from_stored(
                r#"[["linear_issue","later_key"],["linear_issue","repo"]]"#
            )
            .unique,
            vec![vec![LinearIssue, Repo]]
        );
        assert!(WorkspaceUniqueThreadAttributes {
            unique: vec![vec![]]
        }
        .validated()
        .is_err());
    }

    #[test]
    fn a_unique_key_set_names_known_attributes_and_nothing_else() {
        let body: WorkspaceUniqueThreadAttributes =
            serde_json::from_str(r#"{"unique":[["linear_issue","repo"]]}"#).unwrap();
        assert_eq!(body.unique, vec![vec![LinearIssue, Repo]]);
        for bad in [
            r#"{"unique":[["kind"]]}"#,
            r#"{"unique":["linear_issue"]}"#,
            r#"{"keys":[["linear_issue"]]}"#,
        ] {
            assert!(
                serde_json::from_str::<WorkspaceUniqueThreadAttributes>(bad).is_err(),
                "{bad}"
            );
        }
        for key in [LinearIssue, Repo] {
            assert_eq!(UniqueAttributeKey::parse(key.as_str()), Some(key));
        }
    }

    #[test]
    fn a_thread_is_held_to_a_set_only_when_it_gives_every_key() {
        let both = TaskAttributes {
            linear_issue: Some("ENG-5150".into()),
            repo: Some("https://github.com/Example/Widgets.git".into()),
            ..TaskAttributes::default()
        }
        .validated()
        .unwrap();
        assert_eq!(both.repo.as_deref(), Some("example/widgets"));
        assert_eq!(
            UniqueAttributeKey::values_of(&[LinearIssue, Repo], &both),
            Some(vec!["ENG-5150", "example/widgets"])
        );
        let ticket_only = TaskAttributes {
            linear_issue: Some("ENG-5150".into()),
            ..TaskAttributes::default()
        };
        assert_eq!(
            UniqueAttributeKey::values_of(&[LinearIssue, Repo], &ticket_only),
            None
        );
        assert_eq!(
            UniqueAttributeKey::values_of(&[LinearIssue], &ticket_only),
            Some(vec!["ENG-5150"])
        );
        assert_eq!(
            describe_held(&[
                (LinearIssue, "ENG-5150".into()),
                (Repo, "example/widgets".into())
            ]),
            "linear_issue ENG-5150, repo example/widgets"
        );
        let blank = TaskAttributes {
            repo: Some("  ".into()),
            ..TaskAttributes::default()
        }
        .validated()
        .unwrap();
        assert_eq!(blank.repo, None);
        assert!(TaskAttributes {
            repo: Some("not a repo".into()),
            ..TaskAttributes::default()
        }
        .validated()
        .is_err());
    }
}

#[cfg(test)]
mod lane_tests {
    use super::*;

    #[test]
    fn a_lane_round_trips_by_its_lowercase_name() {
        for lane in [TaskLane::Batch, TaskLane::Flex] {
            assert_eq!(TaskLane::parse(lane.as_str()), Some(lane));
            assert_eq!(
                serde_json::to_string(&lane).unwrap(),
                format!("\"{}\"", lane.as_str())
            );
        }
        assert_eq!(TaskLane::parse("realtime"), None);
        let attrs: TaskAttributes = serde_json::from_str(r#"{"lane":"batch"}"#).unwrap();
        assert_eq!(attrs.lane, Some(TaskLane::Batch));
        assert!(!serde_json::to_string(&TaskAttributes::default())
            .unwrap()
            .contains("lane"));
    }
}

#[cfg(test)]
mod review_family_tests {
    use super::*;

    #[test]
    fn a_usage_record_names_its_family_by_provider_or_model() {
        assert_eq!(provider_family(Some("Anthropic"), "x"), Some("anthropic"));
        assert_eq!(provider_family(None, "claude-sonnet-4"), Some("anthropic"));
        assert_eq!(provider_family(Some("openai"), "o3"), Some("openai"));
        assert_eq!(provider_family(None, "gpt-5-codex"), Some("openai"));
        assert_eq!(provider_family(None, "gemini-2.5-pro"), Some("google"));
        assert_eq!(provider_family(Some("xai"), "m"), Some("xai"));
        assert_eq!(provider_family(None, "grok-4"), Some("xai"));
        assert_eq!(
            provider_family(Some("deepseek"), "deepseek-chat"),
            Some("deepseek")
        );
        // Claude Code driving DeepSeek reports DeepSeek: the harness is not the family.
        assert_eq!(
            provider_family(Some("deepseek"), "deepseek-reasoner"),
            Some("deepseek")
        );
        assert_eq!(provider_family(Some("z.ai"), "glm-4.6"), Some("zhipu"));
        assert_eq!(provider_family(None, "glm-4.5-air"), Some("zhipu"));
        assert_eq!(provider_family(Some("zhipu"), "x"), Some("zhipu"));
        assert_eq!(provider_family(None, "llama-3"), None);
    }

    #[test]
    fn a_result_names_the_families_that_served_it() {
        let result = serde_json::json!({
            "schema": "maidan.waiter.result/1",
            "served": { "family": "OpenAI", "provider": "anthropic", "model": "claude-opus-4-5" },
            "route": [
                { "provider": "xai", "model": "grok-4" },
                { "model": "gpt-5-codex" },
                { "provider": "local", "model": "llama-3" },
                "not an entry"
            ],
        });
        assert_eq!(served_families(&result), vec!["anthropic", "openai", "xai"]);
        assert!(served_families(&serde_json::json!({"status": "done"})).is_empty());
        assert!(served_families(&serde_json::json!({"served": "claude", "route": {}})).is_empty());
        assert_eq!(
            served_families(&serde_json::json!({"served": {"family": "Gemini"}})),
            vec!["google"]
        );
    }

    #[test]
    fn the_review_family_is_never_the_authors() {
        for (family, _, _) in PROVIDER_FAMILIES {
            let picked = review_family_for(Some(family)).unwrap();
            assert_ne!(picked, *family);
        }
        assert_eq!(review_family_for(Some("anthropic")), Some("openai"));
        assert_eq!(review_family_for(Some("openai")), Some("anthropic"));
        assert_eq!(review_family_for(None), None);
    }

    #[test]
    fn a_decline_reads_and_writes_as_its_snake_case_name() {
        for (name, reason) in [
            ("own_family", DeclineReason::OwnFamily),
            ("unworkable", DeclineReason::Unworkable),
            ("no_capacity", DeclineReason::NoCapacity),
        ] {
            let read: DeclineReason = serde_json::from_str(&format!("\"{name}\"")).unwrap();
            assert_eq!(read, reason);
            assert_eq!(
                serde_json::to_string(&reason).unwrap(),
                format!("\"{name}\"")
            );
            let decline = ClaimDecline::requested(Some(reason), None, Utc::now()).unwrap();
            assert_eq!(decline.unwrap().as_str(), name);
        }
        assert!(serde_json::from_str::<DeclineReason>("\"busy\"").is_err());
    }

    #[test]
    fn only_no_capacity_takes_a_time_and_only_within_a_month() {
        let now = Utc::now();
        let at = |secs| Some(now + chrono::Duration::seconds(secs));
        let ask = |reason, until| ClaimDecline::requested(reason, until, now);
        assert_eq!(ask(None, None), Ok(None));
        for reason in [
            None,
            Some(DeclineReason::OwnFamily),
            Some(DeclineReason::Unworkable),
        ] {
            assert!(ask(reason, at(60)).is_err(), "{reason:?} takes no time");
        }
        let out = Some(DeclineReason::NoCapacity);
        for until in [None, at(-60), at(NO_CAPACITY_MAX_SECS)] {
            assert_eq!(
                ask(out, until),
                Ok(Some(ClaimDecline::NoCapacity { until }))
            );
        }
        assert!(ask(out, at(NO_CAPACITY_MAX_SECS + 1)).is_err());
    }

    #[test]
    fn an_author_family_is_a_known_family_with_its_case_folded() {
        let named = TaskAttributes {
            author_family: Some(" OpenAI ".into()),
            ..TaskAttributes::default()
        }
        .validated()
        .unwrap();
        assert_eq!(named.author_family.as_deref(), Some("openai"));
        let blank = TaskAttributes {
            author_family: Some("  ".into()),
            ..TaskAttributes::default()
        }
        .validated()
        .unwrap();
        assert_eq!(blank.author_family, None);
        let err = TaskAttributes {
            author_family: Some("gpt".into()),
            ..TaskAttributes::default()
        }
        .validated()
        .unwrap_err();
        assert!(err.contains("author_family `gpt`"), "{err}");
        assert!(err.contains("anthropic, openai, google, xai"), "{err}");
        let parsed: TaskAttributes =
            serde_json::from_str(r#"{"kind":"review","author_family":"xai"}"#).unwrap();
        assert_eq!(parsed.author_family.as_deref(), Some("xai"));
        assert!(!serde_json::to_string(&TaskAttributes::default())
            .unwrap()
            .contains("author_family"));
    }

    #[test]
    fn a_preferred_claimant_comes_with_the_time_its_turn_ends() {
        let until: DateTime<Utc> = "2026-12-14T15:00:00Z".parse().unwrap();
        let member = MemberId::new();
        let both = TaskAttributes {
            preferred_claimant: Some(member),
            prefer_until: Some(until),
            ..TaskAttributes::default()
        }
        .validated()
        .unwrap();
        assert_eq!(both.preferred_claimant, Some(member));
        assert_eq!(both.prefer_until, Some(until));
        for half in [
            TaskAttributes {
                preferred_claimant: Some(member),
                ..TaskAttributes::default()
            },
            TaskAttributes {
                prefer_until: Some(until),
                ..TaskAttributes::default()
            },
        ] {
            let err = half.validated().unwrap_err();
            assert!(err.contains("given together"), "{err}");
        }
        let parsed: TaskAttributes = serde_json::from_str(&format!(
            r#"{{"kind":"review","preferred_claimant":"{}","prefer_until":"2026-12-14T15:00:00Z"}}"#,
            member.0
        ))
        .unwrap();
        assert_eq!(parsed.preferred_claimant, Some(member));
        assert_eq!(parsed.prefer_until, Some(until));
        let unset = serde_json::to_string(&TaskAttributes::default()).unwrap();
        assert!(!unset.contains("preferred_claimant"), "{unset}");
        assert!(!unset.contains("prefer_until"), "{unset}");
    }

    #[test]
    fn openai_reasoning_models_are_named_by_their_prefix() {
        assert_eq!(provider_family(None, "o3"), Some("openai"));
        assert_eq!(provider_family(None, "o4-mini"), Some("openai"));
        assert_eq!(provider_family(None, "O1-preview"), Some("openai"));
        assert_eq!(provider_family(None, "o5"), None);
        assert_eq!(provider_family(None, "o30x"), None);
    }

    #[test]
    fn the_unattended_engine_is_accepted_and_the_retired_pi_value_is_refused() {
        assert_eq!(
            TaskEngine::parse("unattended"),
            Some(TaskEngine::Unattended)
        );
        assert_eq!(TaskEngine::Unattended.as_str(), "unattended");
        let parsed: TaskEngine = serde_json::from_str(r#""unattended""#).unwrap();
        assert_eq!(parsed, TaskEngine::Unattended);
        assert_eq!(
            serde_json::to_string(&TaskEngine::Unattended).unwrap(),
            r#""unattended""#
        );

        // No alias: the old value is an unknown engine like any other.
        assert_eq!(TaskEngine::parse("pi"), None);
        assert!(serde_json::from_str::<TaskEngine>(r#""pi""#).is_err());
    }
}
