//! Bounded perception grammar for bare presence pings (contract 08 §10).
//!
//! This is intentionally not a prompt wordlist. It normalizes once, matches an
//! exact canonical form set, and attaches an explicit confidence value. Prose
//! containing `?` never becomes a presence ping.

use unicode_normalization::UnicodeNormalization;

use super::{DiscourseSignal, PresencePingKind};

/// Return a typed signal only when the whole normalized message matches a
/// canonical form and meets the configured confidence threshold.
pub fn perceive_discourse(text: &str, threshold: u8) -> Option<DiscourseSignal> {
    let normalized: String = text.nfc().collect();
    let normalized = normalized.trim().to_lowercase();
    let normalized = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    let (kind, confidence) = if is_bare_question_mark(&normalized) {
        (PresencePingKind::BareQuestionMark, 100)
    } else if is_short_presence_query(&normalized) {
        (PresencePingKind::ShortPresenceQuery, 90)
    } else {
        return None;
    };
    if confidence < threshold {
        return None;
    }
    Some(DiscourseSignal::PresencePing {
        ping_kind: kind,
        confidence,
    })
}

/// Recognize only whole-message canonical capability questions. This is not a
/// paraphrase matcher and never parses group text as a command.
pub fn perceive_capability_probe(text: &str) -> Option<DiscourseSignal> {
    let normalized: String = text.nfc().collect();
    let normalized = normalized.trim().to_lowercase();
    let normalized = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    if matches!(
        normalized.as_str(),
        "what can you do"
            | "what can you do?"
            | "can you react"
            | "can you react?"
            | "can you reply"
            | "can you reply?"
            | "can you quote"
            | "can you quote?"
    ) {
        Some(DiscourseSignal::CapabilityProbe { confidence: 100 })
    } else {
        None
    }
}

fn is_bare_question_mark(normalized: &str) -> bool {
    let len = normalized.chars().count();
    (1..=3).contains(&len) && normalized.chars().all(|ch| ch == '?')
}

fn is_short_presence_query(normalized: &str) -> bool {
    matches!(
        normalized,
        "hi" | "hi?" | "hey" | "hey?" | "hello" | "hello?" | "are you there" | "are you there?"
    )
}

#[cfg(test)]
mod tests {
    use super::{DiscourseSignal, PresencePingKind, perceive_discourse};
    use crate::observation::Confidence;

    #[test]
    fn bare_marks_are_full_match_only() {
        for text in ["?", "??", "???"] {
            assert_eq!(
                perceive_discourse(text, 80),
                Some(DiscourseSignal::PresencePing {
                    ping_kind: PresencePingKind::BareQuestionMark,
                    confidence: 100,
                })
            );
        }
        assert_eq!(perceive_discourse("????", 80), None);
        assert_eq!(perceive_discourse("can you explain this?", 80), None);
        assert_eq!(perceive_discourse("why?", 80), None);
    }

    #[test]
    fn short_queries_are_exact_canonical_forms() {
        for text in ["hi", "Hey?", " HELLO ", "are you there?", "are   you there"] {
            assert_eq!(
                perceive_discourse(text, 80).map(|signal| signal.confidence()),
                Some(90)
            );
        }
        assert_eq!(perceive_discourse("hi there", 80), None);
        assert_eq!(perceive_discourse("are you okay?", 80), None);
    }

    #[test]
    fn capability_probes_are_exact_whole_messages() {
        assert_eq!(
            super::perceive_capability_probe(" What can you do? "),
            Some(DiscourseSignal::CapabilityProbe { confidence: 100 })
        );
        assert_eq!(
            super::perceive_capability_probe("what can you do to help me?"),
            None
        );
        assert_eq!(
            super::perceive_capability_probe("can you help with biology?"),
            None
        );
    }

    #[test]
    fn threshold_can_disable_pings_without_changing_text() {
        assert_eq!(perceive_discourse("?", 101), None);
        assert_eq!(
            perceive_discourse("?", 100).map(|signal| signal.confidence()),
            Some(100)
        );
    }

    impl DiscourseSignal {
        fn confidence(self) -> Confidence {
            match self {
                Self::PresencePing { confidence, .. }
                | Self::CapabilityProbe { confidence }
                | Self::ReferentialQuestion { confidence } => confidence,
                Self::None => 0,
            }
        }
    }
}
