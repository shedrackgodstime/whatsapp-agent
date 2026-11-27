//! Shared domain entities and value objects.
//!
//! Every identifier is a distinct newtype: a `ChatId` can never be passed where
//! a `Timestamp` or `MessageId` is expected. Perception, actions, approvals and
//! traces live in `crate::observation`; this module holds only the values those
//! typed structures share.

use serde::{Deserialize, Serialize};

use crate::error::{DomainError, DomainResult};

macro_rules! id_newtype {
    ($name:ident) => {
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Rejects empty/whitespace-only identifiers. No panics, no `unwrap`.
            pub fn try_new(raw: impl Into<String>) -> DomainResult<Self> {
                let raw = raw.into();
                if raw.trim().is_empty() {
                    return Err(DomainError::InvalidId {
                        kind: stringify!($name),
                        value: raw,
                    });
                }
                Ok(Self(raw))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl TryFrom<&str> for $name {
            type Error = DomainError;

            fn try_from(value: &str) -> DomainResult<Self> {
                Self::try_new(value)
            }
        }

        impl TryFrom<String> for $name {
            type Error = DomainError;

            fn try_from(value: String) -> DomainResult<Self> {
                Self::try_new(value)
            }
        }

        impl std::str::FromStr for $name {
            type Err = DomainError;

            fn from_str(value: &str) -> DomainResult<Self> {
                Self::try_new(value)
            }
        }
    };
}

id_newtype!(ChatId);
id_newtype!(SenderId);
id_newtype!(MessageId);
id_newtype!(ModelId);
id_newtype!(SkillId);

/// Unix seconds. A newtype so epoch values cannot be mixed with message IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Timestamp(i64);

impl Timestamp {
    pub const fn from_secs(value: i64) -> Self {
        Self(value)
    }

    pub const fn as_secs(self) -> i64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ChatKind {
    Direct,
    Group,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Role {
    Admin,
    Member,
}

/// Safe emojis the tutor may use. Anything outside this list is rejected by the
/// typed validator before it can reach the transport.
pub const REACTION_EMOJI_ALLOWLIST: [&str; 6] = ["👍", "🙂", "❤️", "🎉", "🤔", "👏"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Participant {
    pub id: SenderId,
    pub role: Role,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupInfo {
    pub chat: ChatId,
    pub subject: String,
    pub participants: Vec<Participant>,
}

/// A stable identity for one tracked question. The use case computes it from
/// canonical content; the model never sees or supplies it.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct QuestionFingerprint(String);

impl QuestionFingerprint {
    pub fn try_new(raw: impl Into<String>) -> DomainResult<Self> {
        let raw = raw.into();
        if raw.trim().is_empty() {
            return Err(DomainError::InvalidId {
                kind: "QuestionFingerprint",
                value: raw,
            });
        }
        Ok(Self(raw))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for QuestionFingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A compact derived projection of an older session. The typed event log stays
/// authoritative; this is trusted memory, never chat text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionSummary(String);

impl SessionSummary {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEvent {
    pub id: String,
    pub at: Timestamp,
    pub chat: Option<ChatId>,
    pub kind: String,
    pub detail: String,
}

/// A live control-plane notification derived from the same typed facts as an
/// audit row. SSE subscribers see what happened, not a replayable history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeEvent {
    pub kind: String,
    pub chat: Option<ChatId>,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Cadence {
    Seconds(u64),
    Cron(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum TopicStatus {
    #[default]
    Pending,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Topic {
    pub id: SkillId,
    pub chat: ChatId,
    pub title: String,
    pub body: String,
    pub cadence: Cadence,
    pub next_due: Timestamp,
    #[serde(default)]
    pub status: TopicStatus,
    /// A dated driving topic opens its model-written lesson once, then retires.
    /// Student replies are handled by the reasoner, not by repeating the lesson
    /// on a timer. Recurring lesson plans leave this false.
    #[serde(default)]
    pub one_shot: bool,
}

impl Topic {
    /// Operator-authored topics are trusted, but still validated before they
    /// can become scheduled sends. No model output can create or edit a topic.
    pub fn validate(&self) -> DomainResult<()> {
        if self.id.as_str().trim().is_empty() {
            return Err(DomainError::InvalidConfig("topic id is empty".to_owned()));
        }
        if self.chat.as_str().trim().is_empty() {
            return Err(DomainError::InvalidConfig("topic chat is empty".to_owned()));
        }
        if self.title.trim().is_empty() || self.body.trim().is_empty() {
            return Err(DomainError::InvalidConfig(
                "topic title and body must not be empty".to_owned(),
            ));
        }
        match self.cadence {
            Cadence::Seconds(0) => Err(DomainError::InvalidConfig(
                "topic cadence must be positive".to_owned(),
            )),
            Cadence::Cron(_) => Err(DomainError::InvalidConfig(
                "cron cadence is not supported yet; use Seconds".to_owned(),
            )),
            Cadence::Seconds(_) => Ok(()),
        }
    }

    /// Advances the cursor after a successful send. A missing or unsupported
    /// cadence fails closed rather than producing a tight retry loop.
    pub fn next_due_after(&self, now: Timestamp) -> DomainResult<Timestamp> {
        match self.cadence {
            Cadence::Seconds(secs) if secs > 0 => Ok(Timestamp::from_secs(
                now.as_secs()
                    .saturating_add(i64::try_from(secs).unwrap_or(i64::MAX)),
            )),
            _ => Err(DomainError::InvalidConfig(
                "topic has no supported cadence".to_owned(),
            )),
        }
    }
}

/// Operator-authored instructions loaded from local files. This is trusted
/// context, unlike the untrusted inbound message. It is never executable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skill {
    pub id: SkillId,
    pub name: String,
    pub description: String,
    pub body: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_reject_empty_values() {
        assert!(ChatId::try_new("").is_err());
        assert!(SenderId::try_new("   ").is_err());
        assert_eq!(
            ChatId::try_new("abc@g.us").expect("valid").as_str(),
            "abc@g.us"
        );
    }

    #[test]
    fn timestamp_is_a_distinct_newtype() {
        let t = Timestamp::from_secs(1_700_000_000);
        assert_eq!(t.as_secs(), 1_700_000_000);
    }
}
