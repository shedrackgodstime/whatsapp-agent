use std::collections::{HashMap, HashSet};

use whatsapp_agent_core::{AgentConfig, MessageRole, Room, RoomMessage, RoomSession, Skill};

use crate::llm::LlmMessage;

/// Builds the system prompt and threaded, reaction-aggregated conversation view for a `Room`.
pub struct ContextBuilder;

impl ContextBuilder {
    pub fn build(
        room: &Room,
        config: &AgentConfig,
        skills: &[Skill],
        session: Option<&RoomSession>,
        history: &[RoomMessage],
    ) -> Vec<LlmMessage> {
        let mut system = String::new();
        if config.persona_instructions.trim().is_empty() {
            system.push_str(
                "You are a real, experienced Nigerian JAMB tutor chatting in a live study group.\n",
            );
        } else {
            system.push_str(config.persona_instructions.trim());
            system.push('\n');
        }

        system.push_str(&format!(
            "Style & Personality:\n\
            - Sound like a sharp, friendly human tutor—NOT a chatbot or AI assistant.\n\
            - NEVER use AI filler like 'Great question!', 'Certainly!', 'Here is the breakdown:', or 'Hope this helps!'. Jump straight into helping.\n\
            - Do NOT use markdown headings (#, ##) or heavy bullet lists. Write short, natural chat messages using *single asterisks* for emphasis when needed.\n\
            - Keep emojis minimal (0 or 1 per message).\n\n\
            Group & Burst Rules:\n\
            - The group thread below groups replies (`↳`) under their parent message and aggregates reactions onto each message.\n\
            - Read the whole thread like a human: ignore banter/noise, notice if another student already answered a question, and emit at most {} action(s) per turn.\n\
            - ALWAYS help when a student asks an unanswered subject/JAMB question, tags you ([MENTIONED]), sends a question image/attachment, or seems confused.\n\
            - ONLY call `stay_silent` when the recent messages are purely off-topic banter, greetings, or casual emoji reactions.\n\
            - In a busy group, call `reply_to_message` with the student's `[id:...]` so each student knows which message you are answering.\n\
            - Use `react_to_message` (e.g. ✅ or 👏) when a quick acknowledgment of a correct student answer is better than a full message.\n\
            - Use `lookup_topics` when you need the room's syllabus topics or notes. Never invent syllabus facts if unsure.\n\n",
            config.max_actions_per_turn
        ));

        let track = room.subject_track.as_deref().unwrap_or("general");
        system.push_str(&format!(
            "Room: '{}' (kind: {}, subject track: {})\n",
            room.name,
            room.kind.as_str(),
            track
        ));

        if let Some(sess) = session {
            let topic = sess.active_topic_id.as_deref().unwrap_or("none");
            system.push_str(&format!(
                "Session State: mode={}, active_topic={}, note='{}'\n",
                sess.mode.as_str(),
                topic,
                sess.state_note
            ));
        } else {
            system.push_str("Session State: mode=idle\n");
        }

        let enabled_skills = skills.iter().filter(|s| s.enabled).collect::<Vec<_>>();
        if !enabled_skills.is_empty() {
            system.push_str("\nEnabled Skills:\n");
            for skill in enabled_skills {
                system.push_str(&format!("- {}: {}\n", skill.name, skill.description));
                if !skill.instructions.trim().is_empty() {
                    system.push_str(&format!("  Instructions: {}\n", skill.instructions));
                }
            }
        }

        let mut messages = vec![LlmMessage::system(system)];
        let rendered_thread = render_threaded_history(history);
        if !rendered_thread.is_empty() {
            messages.push(LlmMessage::user(format!(
                "Recent group thread:\n{rendered_thread}"
            )));
        }
        messages
    }
}

/// Renders messages as a human-readable thread: reactions aggregated onto targets and replies indented.
pub fn render_threaded_history(history: &[RoomMessage]) -> String {
    let mut reactions_by_target: HashMap<&str, HashMap<&str, usize>> = HashMap::new();
    let mut reaction_msg_indices = HashSet::new();

    for (idx, msg) in history.iter().enumerate() {
        if let Some((emoji, target)) = parse_reaction_content(&msg.content) {
            *reactions_by_target
                .entry(target)
                .or_default()
                .entry(emoji)
                .or_insert(0) += 1;
            reaction_msg_indices.insert(idx);
        }
    }

    // Index non-reaction messages by external_message_id so replies can nest under parents.
    let mut non_reaction: Vec<&RoomMessage> = Vec::new();
    let mut id_to_sender: HashMap<&str, &str> = HashMap::new();
    for (idx, msg) in history.iter().enumerate() {
        if reaction_msg_indices.contains(&idx) {
            continue;
        }
        if let Some(ref ext_id) = msg.external_message_id {
            id_to_sender.insert(ext_id.as_str(), msg.sender_name.as_str());
        }
        non_reaction.push(msg);
    }

    let mut children_by_parent: HashMap<&str, Vec<&RoomMessage>> = HashMap::new();
    let mut roots: Vec<&RoomMessage> = Vec::new();

    for msg in &non_reaction {
        if let Some(ref parent_id) = msg.reply_to_message_id
            && id_to_sender.contains_key(parent_id.as_str())
        {
            children_by_parent
                .entry(parent_id.as_str())
                .or_default()
                .push(*msg);
        } else {
            roots.push(*msg);
        }
    }

    let mut lines = Vec::new();
    let mut visited = HashSet::new();

    for root in roots {
        append_thread_node(
            root,
            0,
            &children_by_parent,
            &reactions_by_target,
            &id_to_sender,
            &mut visited,
            &mut lines,
        );
    }

    lines.join("\n")
}

fn append_thread_node<'a>(
    msg: &'a RoomMessage,
    depth: usize,
    children_by_parent: &HashMap<&'a str, Vec<&'a RoomMessage>>,
    reactions_by_target: &HashMap<&'a str, HashMap<&'a str, usize>>,
    id_to_sender: &HashMap<&'a str, &'a str>,
    visited: &mut HashSet<i64>,
    lines: &mut Vec<String>,
) {
    if !visited.insert(msg.id) {
        return;
    }

    let indent = "  ".repeat(depth);
    let prefix = if depth > 0 { "↳ " } else { "" };
    let id_tag = msg
        .external_message_id
        .as_deref()
        .map(|id| format!("[id:{id}] "))
        .unwrap_or_default();

    let reply_tag = match msg.reply_to_message_id.as_deref() {
        Some(pid) => {
            let parent_sender = id_to_sender.get(pid).copied().unwrap_or("earlier message");
            format!(" (replying to {parent_sender} [{pid}])")
        }
        None => String::new(),
    };

    let reaction_tag = msg
        .external_message_id
        .as_deref()
        .and_then(|id| reactions_by_target.get(id))
        .map(format_reactions)
        .unwrap_or_default();

    let speaker = match msg.role {
        MessageRole::Assistant => "Tutor (you)",
        MessageRole::System => "System",
        MessageRole::Student => msg.sender_name.as_str(),
    };

    lines.push(format!(
        "{indent}{prefix}{id_tag}{speaker}{reply_tag}: {}{reaction_tag}",
        msg.content
    ));

    if let Some(ext_id) = msg.external_message_id.as_deref()
        && let Some(children) = children_by_parent.get(ext_id)
    {
        for child in children {
            append_thread_node(
                child,
                depth + 1,
                children_by_parent,
                reactions_by_target,
                id_to_sender,
                visited,
                lines,
            );
        }
    }
}

fn parse_reaction_content(content: &str) -> Option<(&str, &str)> {
    let inner = content.strip_prefix("[reacted ")?.strip_suffix(']')?;
    let (emoji, target) = inner.split_once(" to ")?;
    Some((emoji.trim(), target.trim()))
}

fn format_reactions(counts: &HashMap<&str, usize>) -> String {
    let mut pairs: Vec<(&&str, &usize)> = counts.iter().collect();
    pairs.sort_by_key(|(emoji, _)| **emoji);
    let formatted = pairs
        .into_iter()
        .map(|(emoji, count)| format!("{emoji}×{count}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("  (reactions: {formatted})")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(
        id: i64,
        ext_id: Option<&str>,
        reply_to: Option<&str>,
        sender: &str,
        content: &str,
    ) -> RoomMessage {
        RoomMessage {
            id,
            room_id: "r1".into(),
            external_message_id: ext_id.map(str::to_string),
            reply_to_message_id: reply_to.map(str::to_string),
            reply_to_excerpt: None,
            sender_name: sender.into(),
            role: MessageRole::Student,
            content: content.into(),
            created_at_epoch_ms: id * 100,
        }
    }

    #[test]
    fn aggregates_reactions_and_nests_replies() {
        let history = vec![
            msg(1, Some("m-1"), None, "Ada", "What is v = u + at?"),
            msg(2, Some("m-2"), None, "Tunde", "Arsenal won!"),
            msg(3, None, Some("m-2"), "Chidi", "[reacted 😂 to m-2]"),
            msg(4, Some("m-3"), Some("m-1"), "Bola", "First equation of motion."),
        ];

        let rendered = render_threaded_history(&history);
        assert!(rendered.contains("[id:m-1] Ada: What is v = u + at?"));
        assert!(rendered.contains("  ↳ [id:m-3] Bola (replying to Ada [m-1]): First equation of motion."));
        assert!(rendered.contains("[id:m-2] Tunde: Arsenal won!  (reactions: 😂×1)"));
        assert!(!rendered.contains("[reacted 😂 to m-2]"));
    }
}
