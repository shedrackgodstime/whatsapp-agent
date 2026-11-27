//! Exact, deterministic chat control grammar from contract 08 §9.
//!
//! This parser is deliberately separate from the legacy command parser: legacy
//! behavior stays live until a later phase flips the gate. A malformed or
//! unauthorized command is `None`, which means ordinary chat — never a partial
//! control action and never a model instruction.

use super::{Emoji, ModerationAction};
use crate::policy::CHAT_TOOL_ARG_MAX_CHARS;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExactCommand<'a> {
    Audit { limit: Option<u8> },
    Tools,
    Reply(&'a str),
    Search(&'a str),
    Fetch(&'a str),
    React(Emoji),
    Ask(&'a str),
    Complete,
    Moderate(ModerationAction),
}

/// Parse one exact command. The sender must already be verified as the operator
/// by the transport-bound identity check; sender text inside a message is never
/// consulted.
pub fn parse_exact_command<'a>(
    text: &'a str,
    verified_operator: bool,
    allowlist: &[String],
) -> Option<ExactCommand<'a>> {
    if !verified_operator {
        return None;
    }
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let (head, rest) = match text.split_once(char::is_whitespace) {
        Some((head, rest)) => (head, rest.trim()),
        None => (text, ""),
    };
    match head {
        "/audit" => Some(ExactCommand::Audit {
            limit: audit_limit(rest)?,
        }),
        "/tools" | "/capabilities" => no_args(rest).then_some(ExactCommand::Tools),
        "/complete" | "/done" => no_args(rest).then_some(ExactCommand::Complete),
        "/reply" | "/say" => bounded_arg(rest).map(ExactCommand::Reply),
        "/search" | "/web" => bounded_arg(rest).map(ExactCommand::Search),
        "/fetch" | "/read" => bounded_arg(rest).map(ExactCommand::Fetch),
        "/ask" | "/question" => bounded_arg(rest).map(ExactCommand::Ask),
        "/react" | "/reaction" => {
            let mut parts = rest.split_whitespace();
            let emoji = parts.next()?;
            if parts.next().is_some() {
                return None;
            }
            Emoji::try_new(emoji, allowlist).map(ExactCommand::React)
        }
        "/moderate" => {
            let mut parts = rest.split_whitespace();
            let action = match parts.next()? {
                "warn" => ModerationAction::Warn,
                "revoke" => ModerationAction::Revoke,
                "remove" => ModerationAction::Remove,
                _ => return None,
            };
            if parts.next().is_some() {
                return None;
            }
            Some(ExactCommand::Moderate(action))
        }
        _ => None,
    }
}

fn no_args(rest: &str) -> bool {
    rest.is_empty()
}

fn bounded_arg(rest: &str) -> Option<&str> {
    if rest.is_empty() || rest.chars().count() > CHAT_TOOL_ARG_MAX_CHARS {
        return None;
    }
    Some(rest)
}

fn audit_limit(rest: &str) -> Option<Option<u8>> {
    if rest.is_empty() {
        return Some(None);
    }
    if rest.split_whitespace().count() != 1 {
        return None;
    }
    if !rest.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let limit: u8 = rest.parse().ok()?;
    (1..=12).contains(&limit).then_some(Some(limit))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowlist() -> Vec<String> {
        vec!["👍".to_owned(), "🙂".to_owned()]
    }

    #[test]
    fn react_requires_exactly_one_allowlisted_token() {
        assert_eq!(
            parse_exact_command("/react 👍", true, &allowlist()),
            Some(ExactCommand::React(
                Emoji::try_new("👍", &allowlist()).unwrap()
            ))
        );
        assert_eq!(
            parse_exact_command("/react to this", true, &allowlist()),
            None
        );
        assert_eq!(
            parse_exact_command("/react 👍 please", true, &allowlist()),
            None
        );
        assert_eq!(parse_exact_command("/react 🚀", true, &allowlist()), None);
    }

    #[test]
    fn unauthorized_and_unknown_text_are_chat() {
        assert_eq!(parse_exact_command("/tools", false, &allowlist()), None);
        assert_eq!(
            parse_exact_command("/tutor explain mitosis", true, &allowlist()),
            None
        );
        assert_eq!(
            parse_exact_command("/classify this", true, &allowlist()),
            None
        );
        assert_eq!(
            parse_exact_command("/capabilities now", true, &allowlist()),
            None
        );
    }

    #[test]
    fn no_argument_commands_reject_trailing_words() {
        assert_eq!(
            parse_exact_command("/complete", true, &allowlist()),
            Some(ExactCommand::Complete)
        );
        assert_eq!(parse_exact_command("/done now", true, &allowlist()), None);
        assert_eq!(
            parse_exact_command("/tools", true, &allowlist()),
            Some(ExactCommand::Tools)
        );
    }

    #[test]
    fn audit_limit_is_bounded() {
        assert_eq!(
            parse_exact_command("/audit", true, &allowlist()),
            Some(ExactCommand::Audit { limit: None })
        );
        assert_eq!(
            parse_exact_command("/audit 12", true, &allowlist()),
            Some(ExactCommand::Audit { limit: Some(12) })
        );
        assert_eq!(parse_exact_command("/audit 13", true, &allowlist()), None);
        assert_eq!(
            parse_exact_command("/audit 2 extra", true, &allowlist()),
            None
        );
    }

    #[test]
    fn payloads_are_bounded_and_arity_checked() {
        assert_eq!(
            parse_exact_command("/reply hi there", true, &allowlist()),
            Some(ExactCommand::Reply("hi there"))
        );
        assert_eq!(parse_exact_command("/reply", true, &allowlist()), None);
        let too_long = format!("/search {}", "x".repeat(CHAT_TOOL_ARG_MAX_CHARS + 1));
        assert_eq!(parse_exact_command(&too_long, true, &allowlist()), None);
        assert_eq!(
            parse_exact_command("/moderate revoke", true, &allowlist()),
            Some(ExactCommand::Moderate(ModerationAction::Revoke))
        );
        assert_eq!(
            parse_exact_command("/moderate revoke now", true, &allowlist()),
            None
        );
    }
}
