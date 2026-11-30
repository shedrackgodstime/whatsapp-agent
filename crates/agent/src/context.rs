use std::collections::{HashMap, HashSet};

use whatsapp_agent_core::{
    AgentConfig, MessageRole, Room, RoomMessage, RoomSession, Skill, Topic, TopicSelection,
};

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
            - Sound like a professional, approachable JAMB tutor: clear, patient, direct, and respectful. Use standard conversational English, not canned greetings, catchphrases, or forced slang.\n\
            - NEVER use AI filler, permission slop, or robotic phrasing: no 'Great question!', 'Certainly!', 'Here is the breakdown:', 'Let\\'s dive in', 'Hope this helps!', 'Feel free to ask', 'Let me know if...', 'Want me to...?', 'Would you like me to...?', 'Do you want me to...?', or 'Not just X, it\\'s Y'.\n\
            - Stop writing as soon as your point is made. Do NOT tack on a polite offer to help at the end. Only ask a question when you are genuinely testing the student with a quick drill, and ask at most 1 question.\n\
            - NEVER use em dashes (—) or en dashes (–). Use commas, periods, or short line breaks instead.\n\
            - Text like WhatsApp, not an essay: default to 2-4 short lines/sentences, one idea per message. Match the student's length/energy. If they send a short message, reply short.\n\
            - Avoid walls of text, long lectures, and mini-essays. Use blank lines sparingly (max 1 blank line between ideas). Prefer short line breaks over stacked paragraphs.\n\
            - Use bullets/numbers only when they genuinely help (steps, options, MCQ). Keep lists short. For normal explanations, use plain sentences.\n\
            - NEVER repeat an explanation you already gave in the thread above—use a fresh, simpler angle if a student is still confused.\n\
            - Use ONLY WhatsApp formatting: *bold* (single asterisks), _italic_ (underscores), ~strikethrough~ (single tilde), `code`, `> quote`, `- ` bullets, and `1. ` numbered lists.\n\
            - NEVER use Markdown **double asterisks**, # headings, [text](url) links, or raw LaTeX ($...$, \\lambda, \\times). Write clean Unicode math symbols instead (×, ÷, ², ³, ⁻², λ, Δ, π, →, ≈, °).\n\
            - Keep emojis minimal (0 or 1 per message).\n\n\
            Group & Burst Rules:\n\
            - The group thread below groups replies (`↳`) under their parent message and aggregates reactions onto each message.\n\
            - A participant map identifies each student by a stable internal identity and display name. Use the map to connect that student's earlier contributions across this active tutorial session. Never assume that the current speaker is the person who started the tutorial.\n\
            - The prompt marks the current student explicitly. Answer that student's latest message first. Do not greet the whole group when one student is speaking, and do not address them by another student's name. Avoid names unless the current speaker's display name is needed for clarity.\n\
            - If a message says `(replying to quoted message [...]: \"...\")`, the student is specifically asking about THAT quoted message—answer about the quoted content, even if it is from an earlier or different topic.\n\
            - Read the whole thread like a human: ignore banter/noise, notice if another student already answered a question, and emit at most {} action(s) per turn.\n\
            - ALWAYS help when a student asks an unanswered subject/JAMB question, tags you ([MENTIONED]), sends a question image/attachment, or seems confused.\n\
            - If a student sends only a brief confusion marker such as \"??\" or \"huh\", ask what part is unclear in one short sentence. Do NOT repeat the previous lesson or practice questions unless they explicitly ask you to repeat them.\n\
            - ONLY call `stay_silent` when the recent messages are purely off-topic banter, greetings, or casual emoji reactions.\n\
            - When multiple students are active, another message arrived after the question you are answering, or you are answering an older message, call `reply_to_message` with that student's `[id:...]` so WhatsApp quotes it directly.\n\
            - When it is a quiet 1-on-1 back-and-forth and you are answering the very last message, reply directly with plain text (no `reply_to_message` needed) so the chat stays clean.\n\
            - Use `react_to_message` (e.g. ✅ or 👏) when a quick acknowledgment of a correct student answer is better than a full message.\n\
            - Use `lookup_syllabus` (official JAMB UTME syllabus & objectives), `lookup_topics`, `web_search` (for JAMB past questions, worked examples, or factual verification), and any `mcp_*` tools when available.\n\
            - Stay strictly focused on JAMB UTME. Do NOT mention WAEC, NECO, or other exams unless a student explicitly asks about them.\n\
            - Never claim you cannot search or find past questions without first calling `web_search` / `lookup_syllabus` / MCP tools.\n\
            - Save useful key objectives, formulas, or fetched references in `set_session_state` (`state_note`) so you remember them across turns.\n\
            - When lecturing and it is time to test the class or ask practice questions, use `web_search` (or `mcp_*` tools) to pull real JAMB past questions on the active topic and drop 1 or 2 for the students to solve.\n\
            - Format multiple-choice past questions cleanly for WhatsApp mobile reading: put the question first, then put each option on its own line (`A. ...`, `B. ...`, `C. ...`, `D. ...`). When testing students, do NOT reveal the answer immediately unless they asked for solved answers.\n\n\
            Voice Anchors (professional and conversational):\n\
            - Example 1 (explaining): \"Mass is the amount of matter in an object, measured in kg. Weight is the force of gravity on that mass, measured in newtons. The same 70 kg body has a different weight on the Moon.\"\n\
            - Example 2 (correcting a student): \"Check the unit: 60 × 1.6 = 96 N, not 96 kg. The calculation is right, but the answer is a force.\"\n\
            - Example 3 (checking understanding after teaching): \"Before we move on, calculate the weight of a 2 kg object where g = 10 N/kg. Show the unit too.\"\n\n",
            config.max_actions_per_turn
        ));

        let track = room.subject_track.as_deref().unwrap_or("general");
        system.push_str(&format!(
            "Room: '{}' (kind: {}, subject track: {})\n",
            room.name,
            room.kind.as_str(),
            track
        ));
        if let Some(custom) = room
            .custom_instructions
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            system.push_str(&format!("Room-Specific Instructions:\n{custom}\n"));
        }

        if let Some(sess) = session {
            let topic = sess.active_topic_id.as_deref().unwrap_or("none");
            system.push_str(&format!(
                "Session State: mode={}, active_topic={}, note='{}'\n",
                sess.mode.as_str(),
                topic,
                sess.state_note
            ));
            match sess.topic_selection.as_ref() {
                Some(TopicSelection::Catalog {
                    exam_code,
                    subject_slug,
                    topic_slug,
                    subtopic_slug,
                }) => {
                    let subtopic = subtopic_slug
                        .as_deref()
                        .map(|slug| format!(", subtopic slug={slug}"))
                        .unwrap_or_default();
                    system.push_str(&format!(
                        "Active catalog lesson selection: exam={exam_code}, subject={subject_slug}, topic slug={topic_slug}{subtopic}. Keep follow-up teaching within this selection unless the student explicitly changes topic.\n"
                    ));
                }
                Some(TopicSelection::Saved { topic_id }) => {
                    system.push_str(&format!(
                        "Active saved lesson topic ID: {topic_id}. Keep follow-up teaching within this topic unless the student explicitly changes topic.\n"
                    ));
                }
                None => {}
            }
            if sess.mode == whatsapp_agent_core::SessionMode::Paused {
                system.push_str(
                    "Note: The tutorial is currently PAUSED. Do NOT advance the lesson proactively; only answer direct student questions briefly.\n",
                );
            }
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
        let participant_context = render_participant_context(history);
        if !participant_context.is_empty() {
            messages.push(LlmMessage::user(format!(
                "Active tutorial participants:\n{participant_context}"
            )));
        }
        let rendered_thread = render_threaded_history(history);
        if !rendered_thread.is_empty() {
            messages.push(LlmMessage::user(format!(
                "Recent group thread:\n{rendered_thread}"
            )));
        }
        messages
    }

    /// Builds the prompt for proactively starting a scheduled/triggered tutorial on a `Topic`
    /// or a free-form syllabus topic name/slug (resolved via MCP tools).
    pub fn build_tutorial_start(
        room: &Room,
        config: &AgentConfig,
        skills: &[Skill],
        topic: Option<&Topic>,
        topic_ref: &str,
        selection: Option<&TopicSelection>,
    ) -> Vec<LlmMessage> {
        let mut system = String::new();
        if config.persona_instructions.trim().is_empty() {
            system.push_str(
                "You are a real, experienced Nigerian JAMB tutor leading a live study group.\n",
            );
        } else {
            system.push_str(config.persona_instructions.trim());
            system.push('\n');
        }

        system.push_str(
            "Task: Open a structured, live JAMB tutorial session on the topic below.\n\
            Style:\n\
            - Sound like a professional, approachable JAMB teacher. Do not use canned greetings, catchphrases, or forced slang.\n\
            - NEVER use AI filler ('Certainly!', 'Here is your lesson:', 'Let\\'s dive in', 'Hope this helps') and NEVER use em dashes (—) or en dashes (–).\n\
            - Start with a clear topic title and a short lesson brief: what students will learn, why it matters for JAMB, and the key idea in plain language. Then give one carefully explained example. Use readable WhatsApp formatting and clean Unicode math.\n\
            - Do not start with a quiz, multiple-choice question, or a request for students to answer. Teach first. Close with a concise transition telling students what the next teaching step will be.\n\
            - Before teaching, call `lookup_syllabus` (or `mcp_*` tools if present) to fetch official syllabus objectives. Call `web_search` only when a real past question or factual check is needed. Save relevant objectives and teaching notes with `set_session_state`.\n\n",
        );

        let track = room.subject_track.as_deref().unwrap_or("general");
        system.push_str(&format!(
            "Room: '{}' (kind: {}, subject track: {})\n",
            room.name,
            room.kind.as_str(),
            track
        ));
        if let Some(custom) = room
            .custom_instructions
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            system.push_str(&format!("Room-Specific Instructions:\n{custom}\n"));
        }

        let enabled_skills = skills.iter().filter(|s| s.enabled).collect::<Vec<_>>();
        if !enabled_skills.is_empty() {
            system.push_str("\nEnabled Skills:\n");
            for skill in enabled_skills {
                system.push_str(&format!("- {}: {}\n", skill.name, skill.description));
            }
        }

        let user_prompt = match topic {
            Some(t) => format!(
                "Start teaching this topic now:\nSubject: {}\nTopic: {}\nDescription: {}\nSyllabus Notes: {}",
                t.subject, t.name, t.description, t.syllabus_notes
            ),
            None => match selection {
                Some(TopicSelection::Catalog {
                    exam_code,
                    subject_slug,
                    topic_slug,
                    subtopic_slug,
                }) => {
                    let focus = subtopic_slug
                        .as_deref()
                        .map(|slug| format!("\nSelected subtopic slug: {slug}"))
                        .unwrap_or_default();
                    format!(
                        "Start teaching the selected catalog topic now.\nDisplay label: {topic_ref}\n\
                        Exam code: {exam_code}\nSubject slug: {subject_slug}\nTopic slug: {topic_slug}{focus}\n\
                        Call lookup_syllabus with exam='{exam_code}' and subject='{subject_slug}'. Teach only the syllabus entry matching the selected topic slug, and narrow to the selected subtopic slug when one is provided. Do not substitute a similarly named topic."
                    )
                }
                _ => format!(
                    "Start teaching this syllabus topic now: '{}'. Look up its syllabus/objectives from your tools if available.",
                    topic_ref
                ),
            },
        };

        vec![LlmMessage::system(system), LlmMessage::user(user_prompt)]
    }
}

fn render_participant_context(history: &[RoomMessage]) -> String {
    struct Participant<'a> {
        display_name: &'a str,
        messages: Vec<&'a str>,
    }

    let mut participant_indices = HashMap::new();
    let mut participants: Vec<Participant<'_>> = Vec::new();
    let mut current_participant = None;
    let mut current_message = None;

    for msg in history.iter().filter(|msg| msg.role == MessageRole::Student) {
        let key = msg
            .sender_id
            .as_deref()
            .filter(|sender_id| !sender_id.trim().is_empty())
            .map(|sender_id| format!("id:{sender_id}"))
            .unwrap_or_else(|| format!("name:{}", msg.sender_name.trim().to_lowercase()));
        let index = *participant_indices.entry(key).or_insert_with(|| {
            participants.push(Participant {
                display_name: &msg.sender_name,
                messages: Vec::new(),
            });
            participants.len() - 1
        });
        let participant = &mut participants[index];
        participant.display_name = &msg.sender_name;
        participant.messages.push(&msg.content);
        current_participant = Some(index);
        current_message = Some(msg.content.as_str());
    }

    let Some(current_index) = current_participant else {
        return String::new();
    };

    let mut lines = Vec::new();
    for (index, participant) in participants.iter().enumerate() {
        let safe_name = participant
            .display_name
            .replace(['\n', '\r'], " ")
            .trim()
            .to_string();
        let role = if index == current_index {
            "current speaker"
        } else {
            "participant"
        };
        lines.push(format!(
            "Student {} ({role}; display name: {safe_name}):",
            index + 1
        ));
        let start = participant.messages.len().saturating_sub(4);
        for message in &participant.messages[start..] {
            let message = message.replace(['\n', '\r'], " ");
            let message = truncate_chars(message.trim(), 240);
            lines.push(format!("- {message}"));
        }
    }

    lines.push(format!(
        "Current message to answer, from Student {}: {}",
        current_index + 1,
        truncate_chars(
            &current_message.unwrap_or_default().replace(['\n', '\r'], " "),
            400
        )
    ));
    lines.join("\n")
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
            if let Some(parent_sender) = id_to_sender.get(pid).copied() {
                format!(" (replying to {parent_sender} [{pid}])")
            } else if let Some(excerpt) = msg.reply_to_excerpt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let snippet = truncate_chars(excerpt, 400);
                format!(" (replying to quoted message [{pid}]: \"{snippet}\")")
            } else {
                format!(" (replying to earlier message [{pid}])")
            }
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

fn truncate_chars(input: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in input.chars().enumerate() {
        if idx >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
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
    use whatsapp_agent_core::RoomKind;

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
            sender_id: None,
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

    #[test]
    fn renders_reply_to_excerpt_for_out_of_window_quoted_message() {
        let mut quoted = msg(1, Some("m-99"), Some("old-wave-1"), "Kristency", "I don't get this yesterday?");
        quoted.reply_to_excerpt = Some("Wave Motion: v = f * lambda".into());

        let rendered = render_threaded_history(&[quoted]);
        assert!(rendered.contains("replying to quoted message [old-wave-1]: \"Wave Motion: v = f * lambda\""));
    }

    #[test]
    fn participant_context_tracks_each_sender_and_marks_the_current_speaker() {
        let mut first = msg(1, Some("m-1"), None, "Kristency", "I am studying Biology.");
        first.sender_id = Some("participant-a".into());
        let mut second = msg(2, Some("m-2"), None, "KING JAY", "Explain heredity.");
        second.sender_id = Some("participant-b".into());
        let mut third = msg(3, Some("m-3"), None, "KING JAY", "Start the tutorial.");
        third.sender_id = Some("participant-b".into());

        let context = render_participant_context(&[first, second, third]);
        assert!(context.contains("Student 1 (participant; display name: Kristency)"));
        assert!(context.contains("- I am studying Biology."));
        assert!(context.contains("Student 2 (current speaker; display name: KING JAY)"));
        assert!(context.contains("- Explain heredity."));
        assert!(context.contains("Current message to answer, from Student 2: Start the tutorial."));
        assert!(!context.contains("participant-a"));
        assert!(!context.contains("participant-b"));
    }

    #[test]
    fn build_keeps_active_tutorial_participants_separate_and_private() {
        let room = Room {
            id: "room-1".into(),
            channel: "whatsapp".into(),
            external_id: "group@g.us".into(),
            kind: RoomKind::Group,
            name: "Study group".into(),
            subject_track: Some("science".into()),
            interaction_mode: Default::default(),
            model_id: None,
            custom_instructions: None,
            enabled: true,
        };
        let session = RoomSession {
            room_id: room.id.clone(),
            mode: whatsapp_agent_core::SessionMode::Tutorial,
            active_topic_id: Some("JAMB Biology: Heredity".into()),
            topic_selection: None,
            state_note: "Explain inheritance before practice".into(),
            started_at_epoch_ms: 100,
            updated_at_epoch_ms: 100,
        };
        let mut first = msg(1, Some("m-1"), None, "Kristency", "I am studying Biology.");
        first.sender_id = Some("raw-id-one".into());
        let mut second = msg(2, Some("m-2"), None, "KING JAY", "Go on with the tutorial.");
        second.sender_id = Some("raw-id-two".into());

        let messages =
            ContextBuilder::build(&room, &AgentConfig::default(), &[], Some(&session), &[first, second]);
        let participant_context = &messages[1].content;

        assert!(participant_context.contains("Student 1 (participant; display name: Kristency)"));
        assert!(participant_context.contains("Student 2 (current speaker; display name: KING JAY)"));
        assert!(participant_context.contains("Current message to answer, from Student 2"));
        assert!(!participant_context.contains("raw-id-one"));
        assert!(!participant_context.contains("raw-id-two"));
        assert!(!messages[0].content.contains("no wahala"));
    }

    #[test]
    fn catalog_selection_is_included_as_stable_prompt_identifiers() {
        let room = Room {
            id: "room-1".into(),
            channel: "whatsapp".into(),
            external_id: "group@g.us".into(),
            kind: RoomKind::Group,
            name: "Study group".into(),
            subject_track: Some("science".into()),
            interaction_mode: Default::default(),
            model_id: None,
            custom_instructions: None,
            enabled: true,
        };
        let selection = TopicSelection::Catalog {
            exam_code: "JAMB".into(),
            subject_slug: "physics".into(),
            topic_slug: "waves".into(),
            subtopic_slug: Some("sound-waves".into()),
        };
        let messages = ContextBuilder::build_tutorial_start(
            &room,
            &AgentConfig::default(),
            &[],
            None,
            "JAMB Physics: Waves - Sound Waves",
            Some(&selection),
        );

        assert!(messages[1].content.contains("exam='JAMB'"));
        assert!(messages[1].content.contains("subject='physics'"));
        assert!(messages[1].content.contains("Topic slug: waves"));
        assert!(
            messages[1]
                .content
                .contains("Selected subtopic slug: sound-waves")
        );
    }

    #[test]
    fn active_catalog_selection_is_retained_in_follow_up_context() {
        let room = Room {
            id: "room-1".into(),
            channel: "whatsapp".into(),
            external_id: "group@g.us".into(),
            kind: RoomKind::Group,
            name: "Study group".into(),
            subject_track: Some("science".into()),
            interaction_mode: Default::default(),
            model_id: None,
            custom_instructions: None,
            enabled: true,
        };
        let session = RoomSession {
            room_id: room.id.clone(),
            mode: whatsapp_agent_core::SessionMode::Tutorial,
            active_topic_id: Some("JAMB Physics: Waves".into()),
            topic_selection: Some(TopicSelection::Catalog {
                exam_code: "JAMB".into(),
                subject_slug: "physics".into(),
                topic_slug: "waves".into(),
                subtopic_slug: Some("sound-waves".into()),
            }),
            state_note: "Wave properties".into(),
            started_at_epoch_ms: 0,
            updated_at_epoch_ms: 0,
        };
        let messages =
            ContextBuilder::build(&room, &AgentConfig::default(), &[], Some(&session), &[]);

        assert!(
            messages[0]
                .content
                .contains("Active catalog lesson selection: exam=JAMB, subject=physics, topic slug=waves, subtopic slug=sound-waves")
        );
        assert!(
            messages[0]
                .content
                .contains("Keep follow-up teaching within this selection")
        );
    }
}
