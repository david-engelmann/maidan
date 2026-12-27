//! A question an agent asks a person, in a shape the person can answer with
//! one click (Next 60).
//!
//! `needs_input` used to carry one line, and the answer was whatever message
//! came next. A question says why it is asked now, names the choices with the
//! one the agent would take first, and shows in full anything it would send
//! out. The person picks one or answers in their own words, and the agent
//! says that it has the answer.
//!
//! Nothing here ever answers for the person. With no answer the task goes back
//! to the queue and the question stays open, so an answer that comes late
//! still reaches whoever holds the task then.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{DeclaredStatus, MemberId, MessageId, QuestionId, ThreadId};

/// The fewest and the most options a question offers. One is not a choice, and
/// more than four are not read.
pub const QUESTION_OPTIONS: std::ops::RangeInclusive<usize> = 2..=4;

/// The longest option label, in characters: it is a button, and 75 is what a
/// Slack button holds.
pub const QUESTION_LABEL_MAX_CHARS: usize = 75;

/// The longest `why_now` and option `detail`, in characters.
pub const QUESTION_TEXT_MAX_CHARS: usize = 500;

/// The most links, and the longest of them in bytes.
pub const QUESTION_LINKS_MAX: usize = 5;
pub const QUESTION_LINK_MAX_BYTES: usize = 2000;

/// The longest recipient and the longest text of a draft, in characters.
pub const DRAFT_TO_MAX_CHARS: usize = 200;
pub const DRAFT_TEXT_MAX_CHARS: usize = 4000;

/// The longest answer in the person's own words, in characters.
pub const ANSWER_TEXT_MAX_CHARS: usize = 4000;

/// One way to answer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct QuestionOption {
    /// What the button says, at most 75 characters.
    pub label: String,
    /// What choosing it means.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Something the agent would send out, shown in full before the person
/// answers. Maidan does not send it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct OutgoingDraft {
    /// Who would get it.
    pub to: String,
    pub text: String,
}

/// What a question holds beside its one line.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct QuestionAsk {
    /// Why it cannot wait, or what it holds up.
    pub why_now: String,
    /// Two to four, the one the agent recommends first.
    pub options: Vec<QuestionOption>,
    /// What the person may want to read first: `http` or `https`, at most 5.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<OutgoingDraft>,
}

/// The question on a task and, once a person answered, the answer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ThreadQuestion {
    pub id: QuestionId,
    pub thread_id: ThreadId,
    /// The question itself, one line.
    pub question: String,
    #[serde(flatten)]
    pub ask: QuestionAsk,
    pub asked_by: MemberId,
    pub asked_at: DateTime<Utc>,
    /// Absent while nobody has answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<QuestionAnswer>,
}

/// What the person said.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct QuestionAnswer {
    /// The option chosen, as its place in `options` from 0. Absent when the
    /// person answered in their own words only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option: Option<u8>,
    /// The chosen option's label, so nobody has to count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The message that holds the answer, in the person's name. Their own
    /// words are there and nowhere else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<MessageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<MemberId>,
    pub answered_at: DateTime<Utc>,
    /// When a holder of the task said it has the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_at: Option<DateTime<Utc>>,
}

/// An answer as a person sends it: an option, their own words, or both.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct NewQuestionAnswer {
    #[serde(default)]
    pub option: Option<u8>,
    #[serde(default)]
    pub text: Option<String>,
}

/// What a status declaration says about a question, beside the status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionStep {
    /// Ask this; the note is the question.
    Ask(QuestionAsk),
    /// The holder has the answer to this question.
    Received(QuestionId),
}

impl QuestionStep {
    /// Read the two optional fields of a declaration, or say why they do not
    /// go with its status. REST and MCP both call this.
    pub fn read(
        status: DeclaredStatus,
        question: Option<QuestionAsk>,
        answer_received: Option<QuestionId>,
    ) -> Result<Option<Self>, String> {
        match (status, question, answer_received) {
            (_, None, None) => Ok(None),
            (DeclaredStatus::NeedsInput, Some(ask), None) => Ok(Some(Self::Ask(ask.checked()?))),
            (_, Some(_), _) => {
                Err("`question` goes with `needs_input`, and without `answer_received`".into())
            }
            (DeclaredStatus::NeedsInput, None, Some(_)) => Err(
                "`answer_received` goes with what you do next, such as `working`, not with \
                 `needs_input`"
                    .into(),
            ),
            (_, None, Some(id)) => Ok(Some(Self::Received(id))),
        }
    }
}

/// What a status declaration answers: the declaration and, when it asked or
/// confirmed one, the question.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DeclaredThreadStatus {
    #[serde(flatten)]
    pub declaration: crate::ThreadStatusDeclaration,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<ThreadQuestion>,
}

fn too_long(what: &str, value: &str, max: usize) -> Result<(), String> {
    let chars = value.chars().count();
    if chars > max {
        return Err(format!(
            "{what} holds at most {max} characters (it is {chars})"
        ));
    }
    Ok(())
}

fn text(what: &str, value: &str, max: usize) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(format!("{what} must say something"));
    }
    too_long(what, value, max)?;
    Ok(value.to_string())
}

fn line(what: &str, value: &str, max: usize) -> Result<String, String> {
    let value = text(what, value, max)?;
    // Whatever breaks a line or hides part of one: the person reads this on a
    // button, or as the name of who would get a message.
    if value.chars().any(|c| {
        c.is_control()
            || matches!(c, '\u{2028}' | '\u{2029}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
    }) {
        return Err(format!("{what} is one line of plain text"));
    }
    Ok(value)
}

impl QuestionAsk {
    /// The question to store, trimmed, or why it is refused. REST and MCP both
    /// call this, so the two surfaces cannot drift.
    pub fn checked(self) -> Result<Self, String> {
        if !QUESTION_OPTIONS.contains(&self.options.len()) {
            return Err(format!(
                "a question offers {} to {} options, the recommended one first (it has {})",
                QUESTION_OPTIONS.start(),
                QUESTION_OPTIONS.end(),
                self.options.len()
            ));
        }
        let mut options: Vec<QuestionOption> = Vec::with_capacity(self.options.len());
        for option in self.options {
            let label = line("an option's label", &option.label, QUESTION_LABEL_MAX_CHARS)?;
            if options
                .iter()
                .any(|o| o.label.to_lowercase() == label.to_lowercase())
            {
                return Err(format!("two options say {label:?}"));
            }
            let detail = option
                .detail
                .filter(|d| !d.trim().is_empty())
                .map(|d| text("an option's detail", &d, QUESTION_TEXT_MAX_CHARS))
                .transpose()?;
            options.push(QuestionOption { label, detail });
        }
        if self.links.len() > QUESTION_LINKS_MAX {
            return Err(format!(
                "a question holds at most {QUESTION_LINKS_MAX} links"
            ));
        }
        let links = self
            .links
            .iter()
            .map(|l| link(l))
            .collect::<Result<_, _>>()?;
        let draft = self
            .draft
            .map(|draft| {
                Ok::<_, String>(OutgoingDraft {
                    to: line("the draft's recipient", &draft.to, DRAFT_TO_MAX_CHARS)?,
                    text: text("the draft", &draft.text, DRAFT_TEXT_MAX_CHARS)?,
                })
            })
            .transpose()?;
        Ok(Self {
            why_now: text("why_now", &self.why_now, QUESTION_TEXT_MAX_CHARS)?,
            options,
            links,
            draft,
        })
    }
}

fn link(value: &str) -> Result<String, String> {
    let value = value.trim();
    let web = ["https://", "http://"]
        .iter()
        .any(|scheme| value.len() > scheme.len() && value.starts_with(scheme));
    if !web
        || value.len() > QUESTION_LINK_MAX_BYTES
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(format!(
            "a link is an http or https address of at most {QUESTION_LINK_MAX_BYTES} bytes"
        ));
    }
    Ok(value.to_string())
}

impl NewQuestionAnswer {
    /// The answer to `ask`: the option chosen and the message to post in the
    /// person's name, or why it is refused.
    pub fn checked(self, ask: &QuestionAsk) -> Result<(Option<u8>, String), String> {
        let label = self
            .option
            .map(|i| {
                ask.options
                    .get(usize::from(i))
                    .map(|o| o.label.as_str())
                    .ok_or_else(|| format!("there is no option {i}: they count from 0"))
            })
            .transpose()?;
        let words = self
            .text
            .filter(|t| !t.trim().is_empty())
            .map(|t| text("an answer", &t, ANSWER_TEXT_MAX_CHARS))
            .transpose()?;
        let body = match (label, words) {
            (Some(label), Some(words)) => format!("{label}\n\n{words}"),
            (Some(label), None) => label.to_string(),
            (None, Some(words)) => words,
            (None, None) => return Err("choose an option or answer in words".into()),
        };
        Ok((self.option, body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn option(label: &str) -> QuestionOption {
        QuestionOption {
            label: label.into(),
            detail: None,
        }
    }

    fn ask() -> QuestionAsk {
        QuestionAsk {
            why_now: "The migration runs next.".into(),
            options: vec![option("Keep v1"), option("Move to v2")],
            links: vec!["https://example.com/plan".into()],
            draft: Some(OutgoingDraft {
                to: "ops@example.com".into(),
                text: "We move tonight.\nReply to stop it.".into(),
            }),
        }
    }

    #[test]
    fn a_question_offers_two_to_four_different_options() {
        assert_eq!(ask().checked(), Ok(ask()));
        for n in [0, 1, 5] {
            let mut bad = ask();
            bad.options = (0..n).map(|i| option(&format!("option {i}"))).collect();
            assert!(bad.checked().is_err(), "{n} options");
        }
        let mut twice = ask();
        twice.options[1].label = " keep V1 ".into();
        assert!(twice.checked().is_err());
    }

    #[test]
    fn a_label_and_a_recipient_are_one_visible_line() {
        for bad in [
            "",
            "  ",
            "two\nlines",
            "over\u{202e}ride",
            "zero\u{200b}width",
        ] {
            let mut label = ask();
            label.options[0].label = bad.into();
            assert!(label.checked().is_err(), "label {bad:?}");
            let mut to = ask();
            to.draft.as_mut().unwrap().to = bad.into();
            assert!(to.checked().is_err(), "recipient {bad:?}");
        }
        let mut long = ask();
        long.options[0].label = "é".repeat(QUESTION_LABEL_MAX_CHARS);
        assert!(long.clone().checked().is_ok());
        long.options[0].label.push('é');
        assert!(long.checked().is_err());
    }

    #[test]
    fn a_question_says_why_now_and_links_only_to_the_web() {
        let mut silent = ask();
        silent.why_now = " ".into();
        assert!(silent.checked().is_err());
        for bad in [
            "javascript:alert(1)",
            "https://",
            "/plan",
            "https://a.example/ b",
            "ftp://a.example",
        ] {
            let mut linked = ask();
            linked.links = vec![bad.into()];
            assert!(linked.checked().is_err(), "{bad}");
        }
        let mut many = ask();
        many.links = vec!["https://example.com/a".into(); QUESTION_LINKS_MAX + 1];
        assert!(many.checked().is_err());
    }

    #[test]
    fn a_question_goes_with_needs_input_and_a_confirmation_with_what_comes_next() {
        use DeclaredStatus::{Blocked, NeedsInput, Working};
        let id = QuestionId::new();
        let read = QuestionStep::read;
        assert_eq!(read(NeedsInput, None, None), Ok(None));
        assert_eq!(
            read(NeedsInput, Some(ask()), None),
            Ok(Some(QuestionStep::Ask(ask())))
        );
        assert_eq!(
            read(Working, None, Some(id)),
            Ok(Some(QuestionStep::Received(id)))
        );
        assert!(read(Blocked, Some(ask()), None).is_err());
        assert!(read(NeedsInput, Some(ask()), Some(id)).is_err());
        assert!(read(NeedsInput, None, Some(id)).is_err());
        let mut one = ask();
        one.options.truncate(1);
        assert!(read(NeedsInput, Some(one), None).is_err(), "still checked");
    }

    #[test]
    fn an_answer_is_an_option_or_words_and_reads_as_the_persons_message() {
        let answer = |option, text: Option<&str>| {
            NewQuestionAnswer {
                option,
                text: text.map(Into::into),
            }
            .checked(&ask())
        };
        assert_eq!(answer(Some(1), None), Ok((Some(1), "Move to v2".into())));
        assert_eq!(
            answer(Some(0), Some(" until Friday ")),
            Ok((Some(0), "Keep v1\n\nuntil Friday".into()))
        );
        assert_eq!(
            answer(None, Some("neither, ask Sam")),
            Ok((None, "neither, ask Sam".into()))
        );
        assert!(answer(None, None).is_err());
        assert!(answer(None, Some("  ")).is_err());
        assert!(answer(Some(2), None).is_err(), "no such option");
    }
}
