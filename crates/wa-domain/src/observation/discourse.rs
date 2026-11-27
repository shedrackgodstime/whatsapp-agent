//! Bounded perception grammar for bare presence pings (contract 08 §10).
//!
//! This is intentionally not a prompt wordlist. It normalizes once, matches an
//! exact canonical form set, and attaches an explicit confidence value. Prose
//! containing `?` never becomes a presence ping.

use unicode_normalization::UnicodeNormalization;

use super::{DiscourseSignal, PresencePingKind};
use crate::config::RedesignSettings;

/// Return a typed signal only when the whole normalized message matches a
/// canonical form and meets the configured confidence threshold.
pub fn perceive_discourse(text: &str, settings: &RedesignSettings) -> Option<DiscourseSignal> {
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
    if confidence < settings.presence_ping_confidence_threshold {
        return None;
    }
    Some(DiscourseSignal::PresencePing {
        ping_kind: kind,
        confidence,
    })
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
    use crate::config::RedesignSettings;
    use crate::observation::Confidence;

    fn settings(threshold: u8) -> RedesignSettings {
        RedesignSettings {
            presence_ping_confidence_threshold: threshold,
            ..Default::default()
        }
    }

    #[test]
    fn bare_marks_are_full_match_only() {
        for text in ["?", "??", "???"] {
            assert_eq!(
                perceive_discourse(text, &settings(80)),
                Some(DiscourseSignal::PresencePing {
                    ping_kind: PresencePingKind::BareQuestionMark,
                    confidence: 100,
                })
            );
        }
        assert_eq!(perceive_discourse("????", &settings(80)), None);
        assert_eq!(
            perceive_discourse("can you explain this?", &settings(80)),
            None
        );
        assert_eq!(perceive_discourse("why?", &settings(80)), None);
    }

    #[test]
    fn short_queries_are_exact_canonical_forms() {
        for text in ["hi", "Hey?", " HELLO ", "are you there?", "are   you there"] {
            assert_eq!(
                perceive_discourse(text, &settings(80)).map(|signal| signal.confidence()),
                Some(90)
            );
        }
        assert_eq!(perceive_discourse("hi there", &settings(80)), None);
        assert_eq!(perceive_discourse("are you okay?", &settings(80)), None);
    }

    #[test]
    fn threshold_can_disable_pings_without_changing_text() {
        assert_eq!(perceive_discourse("?", &settings(101)), None);
        assert_eq!(
            perceive_discourse("?", &settings(100)).map(|signal| signal.confidence()),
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
