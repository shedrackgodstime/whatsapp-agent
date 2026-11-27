//! Adapter conformance suite.
//!
//! Every adapter crate calls these functions from its own tests. A new adapter is
//! not "done" until it passes the same checks as the in-memory reference.

use wa_domain::model::{
    ApprovalRequest, ApprovalStatus, AuditEvent, ChatId, ConversationTurn, LessonResearchBundle,
    MessageId, QuestionFingerprint, QuestionRecord, ResearchFinding, RiskyAction, SendRequest,
    SessionEvent, SessionEventKind, SessionSummary, SkillId, Speaker, Timestamp, Topic,
    TopicStatus, TutorRequest, TutorSession,
};
use wa_domain::policy::approval_fingerprint;
use wa_domain::ports::{
    ConfigProvider, MessageSink, ScheduleSink, SkillSource, StateRepository, TopicSource,
    TutorDriver,
};

pub mod observation;

pub use observation::observation_store_contract;

/// The driver must return a usable outcome and must not invent empty text.
pub async fn driver_contract<D: TutorDriver>(driver: &D, request: &TutorRequest) {
    let outcome = driver
        .drive_turn(request)
        .await
        .expect("driver must not fail on the sample request");
    if let Some(text) = outcome.text {
        assert!(!text.trim().is_empty(), "reply text must not be empty");
    }
}

/// Both the SQLite and in-memory repositories must satisfy this sequence.
pub async fn state_contract<S: StateRepository>(state: &S, request: &TutorRequest) {
    state.ping().await.expect("state ping");
    let id = request.inbound.id.clone();
    assert!(!state.is_duplicate(&id).await.expect("lookup"));
    state.mark_seen(&request.inbound).await.expect("mark seen");
    assert!(state.is_duplicate(&id).await.expect("lookup after insert"));

    // Turns are bounded and returned oldest-first, regardless of write order.
    for index in 0..3 {
        state
            .append_turn(
                &request.inbound.chat,
                &ConversationTurn {
                    speaker: if index == 1 {
                        Speaker::Tutor
                    } else {
                        Speaker::Student
                    },
                    text: format!("turn-{index}"),
                    at: Timestamp::from_secs(1_700_000_000 + index),
                },
            )
            .await
            .expect("append turn");
    }
    let turns = state
        .recent_turns(&request.inbound.chat, 2)
        .await
        .expect("recent turns");
    assert_eq!(
        turns
            .iter()
            .map(|turn| turn.text.as_str())
            .collect::<Vec<_>>(),
        vec!["turn-1", "turn-2"],
        "recent turns are bounded and chronological"
    );
    assert_eq!(turns[0].speaker, Speaker::Tutor);

    let topic = Topic {
        id: SkillId::try_new("contract-topic").expect("valid"),
        chat: request.inbound.chat.clone(),
        title: "Contract topic".to_owned(),
        body: "Lesson body".to_owned(),
        cadence: wa_domain::model::Cadence::Seconds(3600),
        next_due: Timestamp::from_secs(1_700_000_000),
        status: TopicStatus::Pending,
        one_shot: false,
    };
    topic.validate().expect("valid contract topic");
    state.save_topic(&topic).await.expect("save topic");

    // The tutor session is explicit per-chat state and must round-trip exactly.
    assert!(
        state
            .load_session(&request.inbound.chat)
            .await
            .expect("load empty session")
            .is_none(),
        "a fresh chat must not claim an open session"
    );
    let now = request.now;
    let session = TutorSession {
        chat: request.inbound.chat.clone(),
        topic_id: Some(topic.id.clone()),
        summary: SessionSummary::new("Reviewed Newton's laws."),
        open_question: Some(QuestionRecord {
            text: "State Newton's second law.".to_owned(),
            fingerprint: QuestionFingerprint::try_new("state newtons second law")
                .expect("valid fingerprint"),
            asked_at: now,
        }),
        lesson_research: Some(LessonResearchBundle {
            topic_id: topic.id.clone(),
            digest: "[R1] JAMB syllabus — https://example.test/syllabus\nWater moves up xylem."
                .to_owned(),
            findings: vec![ResearchFinding {
                title: "JAMB syllabus".to_owned(),
                url: "https://example.test/syllabus".to_owned(),
                note: "Water moves up xylem.".to_owned(),
            }],
            prepared_at: now,
        }),
        updated_at: now,
    };
    state.save_session(&session).await.expect("save session");
    let loaded = state
        .load_session(&request.inbound.chat)
        .await
        .expect("load session")
        .expect("saved session must be readable");
    assert_eq!(loaded, session, "session must round-trip exactly");

    let replacement = TutorSession {
        topic_id: None,
        summary: SessionSummary::new("Moved to Newton's third law."),
        open_question: Some(QuestionRecord {
            text: "State Newton's third law.".to_owned(),
            fingerprint: QuestionFingerprint::try_new("state newtons third law")
                .expect("valid fingerprint"),
            asked_at: Timestamp::from_secs(now.as_secs() + 1),
        }),
        updated_at: Timestamp::from_secs(now.as_secs() + 1),
        ..session.clone()
    };
    state
        .save_session(&replacement)
        .await
        .expect("replace session");
    let replaced = state
        .load_session(&request.inbound.chat)
        .await
        .expect("load replaced session")
        .expect("replaced session must be readable");
    assert_eq!(replaced, replacement, "saving must update the existing row");
    assert!(replaced.topic_id.is_none(), "cleared topic must not return");
    assert_eq!(
        replaced.open_question.as_ref().expect("open question").text,
        "State Newton's third law.",
        "the open question must survive a round-trip"
    );

    // Events are bounded, oldest-first, and carry adapter-assigned identities.
    let incoming = [
        SessionEvent {
            id: "caller-id-1".to_owned(),
            chat: ChatId::try_new("forged@g.us").expect("valid"),
            seq: 999,
            at: now,
            kind: SessionEventKind::StudentMessage,
            text: "first".to_owned(),
        },
        SessionEvent {
            id: "caller-id-2".to_owned(),
            chat: ChatId::try_new("forged@g.us").expect("valid"),
            seq: 999,
            at: Timestamp::from_secs(now.as_secs() + 1),
            kind: SessionEventKind::TutorMessage,
            text: "second".to_owned(),
        },
    ];
    state
        .append_session_events(&request.inbound.chat, &incoming)
        .await
        .expect("append session events");
    let events = state
        .session_events(&request.inbound.chat, 10)
        .await
        .expect("session events");
    assert_eq!(events.len(), 2, "both events must be readable");
    assert_eq!(
        events
            .iter()
            .map(|event| event.text.as_str())
            .collect::<Vec<_>>(),
        vec!["first", "second"],
        "events must be returned oldest-first"
    );
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<_>>(),
        vec![1, 2],
        "the adapter must assign per-chat sequences"
    );
    for event in &events {
        assert_eq!(event.chat, request.inbound.chat, "caller chat is ignored");
        assert!(!event.id.trim().is_empty(), "event id must be assigned");
    }
    assert_ne!(events[0].id, events[1].id, "event ids must be distinct");
    assert_eq!(events[0].kind, SessionEventKind::StudentMessage);
    let bounded = state
        .session_events(&request.inbound.chat, 1)
        .await
        .expect("bounded session events");
    assert_eq!(bounded.len(), 1, "limit must be respected");
    assert!(
        events.contains(&bounded[0]),
        "a bounded read must return a stored event"
    );
    assert!(
        state
            .session_events(&request.inbound.chat, 0)
            .await
            .expect("zero limit")
            .is_empty(),
        "zero limit must return nothing"
    );

    state
        .append_session_events(
            &request.inbound.chat,
            &[SessionEvent {
                id: "caller-id-3".to_owned(),
                chat: ChatId::try_new("forged@g.us").expect("valid"),
                seq: 999,
                at: Timestamp::from_secs(now.as_secs() + 2),
                kind: SessionEventKind::QuestionAsked,
                text: "third".to_owned(),
            }],
        )
        .await
        .expect("append third event");
    let all_events = state
        .session_events(&request.inbound.chat, 10)
        .await
        .expect("all session events");
    assert_eq!(all_events.len(), 3, "appends must accumulate");
    assert_eq!(all_events[2].seq, 3, "sequences must remain monotonic");
    state
        .trim_session_events(&request.inbound.chat, 2)
        .await
        .expect("trim session events");
    let kept = state
        .session_events(&request.inbound.chat, 10)
        .await
        .expect("kept session events");
    assert_eq!(
        kept.iter()
            .map(|event| event.text.as_str())
            .collect::<Vec<_>>(),
        vec!["second", "third"],
        "trimming must keep only the newest events"
    );
    state
        .trim_session_events(&request.inbound.chat, 0)
        .await
        .expect("trim all session events");
    assert!(
        state
            .session_events(&request.inbound.chat, 10)
            .await
            .expect("empty session events")
            .is_empty(),
        "keeping zero events must clear the stream"
    );

    let topics = state
        .load_topics(&request.inbound.chat)
        .await
        .expect("load topics");
    assert!(
        topics.iter().any(|item| item.id == topic.id),
        "saved topic must be readable"
    );
    let all = state
        .list_topics(10)
        .await
        .expect("cross-chat topic listing");
    assert!(all.iter().any(|item| item.id == topic.id));
    assert!(
        state
            .list_topics(0)
            .await
            .expect("bounded listing")
            .is_empty()
    );
    let due = state
        .list_due_topics(topic.next_due, 10)
        .await
        .expect("due topics");
    assert!(due.iter().any(|item| item.id == topic.id));
    assert!(
        state
            .list_due_topics(Timestamp::from_secs(topic.next_due.as_secs() - 1), 10)
            .await
            .expect("not yet due")
            .iter()
            .all(|item| item.id != topic.id),
        "a future topic must not be due"
    );
    let advanced = topic
        .next_due_after(topic.next_due)
        .expect("advance contract topic");
    state
        .advance_topic(&topic.id, advanced, TopicStatus::Done)
        .await
        .expect("advance topic");
    assert!(
        state
            .list_due_topics(Timestamp::from_secs(advanced.as_secs() + 10_000), 10)
            .await
            .expect("done topics")
            .iter()
            .all(|item| item.id != topic.id),
        "a done topic must never be due again"
    );

    let event = AuditEvent {
        id: "contract-audit".to_owned(),
        at: request.now,
        chat: Some(request.inbound.chat.clone()),
        kind: "contract".to_owned(),
        detail: "state contract".to_owned(),
    };
    state.append_audit(&event).await.expect("append audit");
    let newer = AuditEvent {
        id: "contract-audit-newer".to_owned(),
        at: request.now,
        chat: Some(request.inbound.chat.clone()),
        kind: "contract.newer".to_owned(),
        detail: "newest first".to_owned(),
    };
    state
        .append_audit(&newer)
        .await
        .expect("append newer audit");
    let latest = state.list_audit(1).await.expect("list latest audit");
    assert_eq!(latest.len(), 1, "limit must be respected");
    assert_eq!(latest[0].id, newer.id, "audit read must be newest-first");
    assert!(
        state
            .list_audit(10)
            .await
            .expect("list audit")
            .iter()
            .any(|item| item.id == event.id),
        "older audit events must remain readable"
    );
    assert!(
        state.list_audit(0).await.expect("zero limit").is_empty(),
        "zero limit must return nothing"
    );

    let action = RiskyAction::Revoke {
        chat: request.inbound.chat.clone(),
        message: contract_message_id(),
    };
    let approval = ApprovalRequest {
        id: "contract-approval".to_owned(),
        fingerprint: approval_fingerprint(&action),
        action,
        status: ApprovalStatus::Pending,
        requested_at: request.now,
    };
    state.save_approval(&approval).await.expect("save approval");
    assert!(
        state
            .list_approvals()
            .await
            .expect("list approvals")
            .iter()
            .any(|item| item.id == approval.id),
        "saved approval must be readable"
    );
    assert!(
        state
            .consume_approval(&approval.id, "wrong-fingerprint")
            .await
            .expect("fingerprint guard")
            .is_none(),
        "wrong fingerprint must not consume"
    );
    let consumed = state
        .consume_approval(&approval.id, &approval.fingerprint)
        .await
        .expect("consume")
        .expect("pending approval");
    assert_eq!(consumed.status, ApprovalStatus::Approved);
    assert!(
        state
            .consume_approval(&approval.id, &approval.fingerprint)
            .await
            .expect("consume twice")
            .is_none(),
        "an approval must execute at most once"
    );
}

/// Sinks must accept a send and a scheduled send without error.
pub async fn sink_contract<T: MessageSink + ScheduleSink>(sink: &T, context: &TutorRequest) {
    let request = SendRequest::try_new(context.inbound.chat.clone(), "contract message")
        .expect("valid request");
    let receipt = sink.send(&request).await.expect("send");
    assert!(
        !receipt.job.as_str().is_empty(),
        "receipt must carry a job id"
    );

    let scheduled = sink
        .send_at(&request, Timestamp::from_secs(1_700_000_100))
        .await
        .expect("schedule");
    assert!(
        !scheduled.job.as_str().is_empty(),
        "schedule must carry a job id"
    );
}

/// Schedule-only adapters (e.g. a cron driver) must satisfy this check.
pub async fn schedule_contract<T: ScheduleSink>(sink: &T, context: &TutorRequest) {
    let request = SendRequest::try_new(context.inbound.chat.clone(), "contract schedule")
        .expect("valid request");
    let scheduled = sink
        .send_at(&request, Timestamp::from_secs(1_700_000_100))
        .await
        .expect("schedule");
    assert!(
        !scheduled.job.as_str().is_empty(),
        "schedule must carry a job id"
    );
}

/// Trusted instruction sources must return usable, named skills.
pub async fn skill_source_contract<S: SkillSource>(source: &S) {
    let skills = source.load().expect("load skills");
    assert!(!skills.is_empty(), "at least one skill is expected");
    for skill in skills {
        assert!(
            !skill.id.as_str().trim().is_empty(),
            "skill id must not be blank"
        );
        assert!(
            !skill.body.trim().is_empty(),
            "skill body must not be blank"
        );
    }
}

/// Lesson plans must be valid and bound to a real destination chat.
pub async fn topic_source_contract<S: TopicSource>(source: &S) {
    let topics = source.load().expect("load topics");
    assert!(!topics.is_empty(), "at least one topic is expected");
    for topic in topics {
        topic.validate().expect("topic must be valid");
        assert!(
            !topic.chat.as_str().trim().is_empty(),
            "topic chat is required"
        );
    }
}

/// Config providers must produce a validated snapshot.
pub async fn config_contract<C: ConfigProvider>(provider: &C) {
    let settings = provider.snapshot();
    settings.validate().expect("config must validate");
    assert_eq!(
        settings.schema_version,
        wa_domain::config::CURRENT_SCHEMA_VERSION
    );
}

/// Small helper for adapters that need a canonical message id in assertions.
pub fn contract_message_id() -> MessageId {
    MessageId::try_new("contract-message").expect("valid")
}
