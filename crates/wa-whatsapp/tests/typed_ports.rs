#![cfg(feature = "dry-run")]

use wa_domain::model::{ChatId, MessageId, SenderId};
use wa_domain::observation::{
    BoundAction, ModelText, ModerationAction, ModerationRef, OpaqueActorRef, OpaqueMessageRef,
    OpaqueRef, QuestionRef, QueueStatus, SilenceReason, SourceKind, SourceSurface, StateMutation,
    TopicRef, chat_ref_for,
};
use wa_domain::ports::{ActionSink, ObservationStream, ObservedEvent, RawContext};
use wa_domain::{PortError, fakes};
use wa_whatsapp::DryRunTransport;

fn event() -> ObservedEvent {
    let observation = fakes::sample_observation(SourceSurface::WhatsAppInbound, 11);
    ObservedEvent {
        observation,
        evidence: Vec::new(),
        raw: RawContext {
            chat: ChatId::try_new("local:dry-run").expect("chat"),
            message: MessageId::try_new("local:dry-run:11").expect("message"),
            sender: SenderId::try_new("local:dry-run:system").expect("sender"),
        },
    }
}

#[test]
fn dry_run_chat_refs_use_the_shared_generation() {
    let transport = DryRunTransport::with_generation(42);
    let raw_chat = "120363414161396572@g.us";
    assert_eq!(transport.generation(), 42);
    assert_eq!(transport.chat_ref(raw_chat), chat_ref_for(42, raw_chat));
    assert!(!transport.chat_ref(raw_chat).as_str().contains(raw_chat));
}

#[tokio::test]
async fn dry_run_stream_delivers_typed_observations_without_raw_transport_ids() {
    let transport = DryRunTransport::default();
    transport.inject_observation(event());

    let delivered = transport.next().await.expect("typed event");
    let encoded = serde_json::to_string(&delivered.observation).expect("observation serializes");
    for raw in [
        "120363414161396572@g.us",
        "2349122627494@s.whatsapp.net",
        "A5E3B99AD3DF0FBAE8D474873C820EC6",
    ] {
        assert!(!encoded.contains(raw), "typed observation leaked {raw}");
    }
    assert_eq!(delivered.raw.chat.as_str(), "local:dry-run");
    assert_eq!(
        transport.next().await,
        Err(PortError::Unavailable(
            "no queued typed observation".to_owned()
        ))
    );
}

#[tokio::test]
async fn dry_run_action_sink_records_transport_and_moderation_actions() {
    let transport = DryRunTransport::default();
    let chat = fakes::sample_observation(SourceSurface::WhatsAppInbound, 1).chat_ref;
    let message = OpaqueMessageRef::new(1, 3);
    let actor = OpaqueActorRef::new(1, 2);
    let moderation_ref = ModerationRef::new(1, 9);

    let actions = vec![
        BoundAction::SendBound {
            chat: chat.clone(),
            reply_to_current: None,
            text: ModelText::new("typed answer"),
            presentation_done: true,
        },
        BoundAction::QuestionBound {
            chat: chat.clone(),
            question_ref: QuestionRef::new(1, 4),
            text: ModelText::new("typed question"),
        },
        BoundAction::StateBound {
            mutation: StateMutation::RecordModeration {
                moderation_ref: moderation_ref.clone(),
                action: ModerationAction::Warn,
                target_ref: OpaqueRef::Message(message.clone()),
            },
        },
        BoundAction::StateBound {
            mutation: StateMutation::RecordModeration {
                moderation_ref: moderation_ref.clone(),
                action: ModerationAction::Revoke,
                target_ref: OpaqueRef::Message(message),
            },
        },
        BoundAction::StateBound {
            mutation: StateMutation::RecordModeration {
                moderation_ref,
                action: ModerationAction::Remove,
                target_ref: OpaqueRef::Actor(actor),
            },
        },
    ];

    for action in &actions {
        let delivery = transport.execute(action).await.expect("accepted action");
        assert!(delivery.job_ref.is_some());
        assert!(delivery.wa_message_id_ref.is_none());
        assert_eq!(delivery.status, QueueStatus::Queued);
    }
    assert_eq!(transport.actions(), actions);
}

#[tokio::test]
async fn dry_run_action_sink_rejects_non_transport_actions() {
    let transport = DryRunTransport::default();
    let topic = TopicRef::new(1, 5);
    let rejected = [
        BoundAction::ResearchBound {
            query: ModelText::new("query"),
            allowed_sources: vec![SourceKind::WebSearch],
            topic_ref: topic.clone(),
        },
        BoundAction::StateBound {
            mutation: StateMutation::CompleteTopic { topic_ref: topic },
        },
        BoundAction::NoopBound {
            reason: SilenceReason::NothingToAdd,
        },
    ];
    for action in &rejected {
        let error = transport.execute(action).await.expect_err("rejected");
        assert!(
            matches!(error, PortError::Invalid(_)),
            "non-transport action must fail closed"
        );
    }
    assert!(transport.actions().is_empty());
}
