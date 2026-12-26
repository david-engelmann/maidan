//! The Slack account a member answers questions from (Next 61).

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// How long the confirmation button works.
pub const SLACK_CONFIRM_TTL: Duration = Duration::hours(24);

/// The shortest time between two confirmation messages one member asks for, so
/// nobody uses the server to message somebody else's Slack account over and
/// over.
pub const SLACK_CONFIRM_EVERY: Duration = Duration::minutes(1);

/// A member's Slack account, asked for or confirmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SlackAccount {
    pub slack_user_id: String,
    /// When the member asked, and the confirmation was sent.
    pub requested_at: DateTime<Utc>,
    /// When the Slack account's holder confirmed. Absent until then, and no
    /// question is sent there before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_at: Option<DateTime<Utc>>,
}

/// A Slack user as a signed request names one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackUser {
    pub team_id: String,
    pub user_id: String,
}

/// What a member asked to link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackAccountRequest {
    pub id: Uuid,
    pub slack_user_id: String,
}

/// A Slack member id as a person copies it from their profile: `U` or `W`, then
/// capitals and digits. Anything else could name a channel.
pub fn slack_user_id(raw: &str) -> Result<String, String> {
    let id = raw.trim();
    let named = matches!(id.as_bytes().first(), Some(b'U' | b'W'));
    let shaped = id
        .bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    if named && shaped && (6..=24).contains(&id.len()) {
        Ok(id.to_owned())
    } else {
        Err(
            "slack_user_id is a Slack member ID, such as U012AB3CD: in Slack, open your profile, \
             then More, then Copy member ID"
                .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::slack_user_id;

    #[test]
    fn a_member_id_is_not_a_channel_a_name_or_an_address() {
        assert_eq!(slack_user_id(" U012AB3CD ").as_deref(), Ok("U012AB3CD"));
        assert!(slack_user_id("W012AB3CD").is_ok());
        for other in [
            "C012AB3CD",
            "D012AB3CD",
            "u012ab3cd",
            "U012-AB3CD",
            "U1",
            "",
            "@ada",
        ] {
            assert!(slack_user_id(other).is_err(), "{other}");
        }
    }
}
