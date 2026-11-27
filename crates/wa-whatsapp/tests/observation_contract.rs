#![cfg(feature = "live")]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};
use wa_domain::config::Settings;
use wa_domain::observation::{ContentKindView, TrustLabel};
use wa_whatsapp::ObservationMapper;
use whatsrust::bridge::{InboundContent, PresenceEvent, ReplyContext, WhatsAppInbound};
use whatsrust::bridge_events::{
    DeliveryStatus as RawDeliveryStatus, OutboundJobState, OutboundStatusEvent,
};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures")
}

#[derive(Clone, Deserialize)]
struct RawFlags {
    #[serde(default)]
    forwarded: bool,
    #[serde(default)]
    forwarding_score: u32,
    #[serde(default)]
    view_once: bool,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum RawContent {
    Text {
        body: String,
    },
    Image {
        mime: String,
        caption: Option<String>,
        width: Option<u32>,
        height: Option<u32>,
    },
    ReactionAdded {
        target_id: String,
        target_sender: Option<String>,
        emoji: String,
    },
    Edit {
        target_id: String,
        new_text: String,
        #[serde(default)]
        mentions: Vec<String>,
    },
    Revoke {
        target_id: String,
    },
    DeliveryReceipt {
        status: String,
        #[serde(default)]
        message_ids: Vec<String>,
    },
}

#[derive(Clone, Deserialize)]
struct RawReply {
    stanza_id: String,
    participant: Option<String>,
    quoted_text: Option<String>,
}

#[derive(Clone, Deserialize)]
struct RawInbound {
    sequence: u64,
    jid: String,
    id: String,
    content: RawContent,
    #[serde(default)]
    sender: String,
    #[serde(default)]
    sender_raw: String,
    #[serde(default)]
    push_name: String,
    timestamp: i64,
    #[serde(default)]
    reply_to: Option<RawReply>,
    #[serde(default)]
    is_from_me: bool,
    #[serde(default)]
    is_group: bool,
    #[serde(default)]
    mentions: Vec<String>,
    #[serde(default)]
    ephemeral_expiration: Option<u32>,
    #[serde(default)]
    flags: Option<RawFlags>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum EventFixture {
    Inbound(Box<RawInbound>),
    Presence {
        chat_jid: String,
        sender: String,
        state: String,
    },
    OutboundStatus {
        job_id: i64,
        state: String,
        chat_jid: String,
    },
}

#[derive(Deserialize)]
struct Case {
    name: String,
    event: EventFixture,
    #[serde(default)]
    prior_tool_evidence: bool,
    #[serde(default)]
    bind_job: bool,
}

#[derive(Deserialize)]
struct CaseFile {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Expected {
    name: String,
    sequence: Option<u64>,
    source_surface: String,
    actor: String,
    kind: String,
    body_trust: Option<String>,
    referent_status: Option<String>,
    referent_trust: Option<String>,
    discourse_kind: Option<String>,
    command_kind: Option<String>,
}

#[derive(Deserialize)]
struct ExpectedFile {
    cases: Vec<Expected>,
}

fn settings() -> Settings {
    Settings {
        control_senders: vec!["2349000000009".to_owned()],
        ..Default::default()
    }
}

fn test_mapper() -> ObservationMapper {
    ObservationMapper::with_generation(&settings(), 7)
}

fn raw_inbound(raw: &RawInbound) -> WhatsAppInbound {
    let content = match &raw.content {
        RawContent::Text { body } => InboundContent::Text {
            body: body.clone(),
            link_preview: None,
        },
        RawContent::Image {
            mime,
            caption,
            width,
            height,
        } => InboundContent::Image {
            data: Arc::from(vec![1u8, 2, 3]),
            mime: mime.clone(),
            caption: caption.clone(),
            width: *width,
            height: *height,
        },
        RawContent::ReactionAdded {
            target_id,
            target_sender,
            emoji,
        } => InboundContent::ReactionAdded {
            target_id: target_id.clone(),
            target_sender: target_sender.clone(),
            emoji: emoji.clone(),
        },
        RawContent::Edit {
            target_id,
            new_text,
            mentions,
        } => InboundContent::Edit {
            target_id: target_id.clone(),
            new_text: new_text.clone(),
            mentions: mentions.clone(),
        },
        RawContent::Revoke { target_id } => InboundContent::Revoke {
            target_id: target_id.clone(),
        },
        RawContent::DeliveryReceipt {
            status,
            message_ids,
        } => InboundContent::DeliveryReceipt {
            message_ids: message_ids.clone(),
            status: match status.as_str() {
                "sent" => RawDeliveryStatus::Sent,
                "delivered" => RawDeliveryStatus::Delivered,
                "read" => RawDeliveryStatus::Read,
                "played" => RawDeliveryStatus::Played,
                "failed" => RawDeliveryStatus::Failed,
                _ => RawDeliveryStatus::Unknown,
            },
            chat_jid: raw.jid.clone(),
            sender: raw.sender.clone(),
        },
    };
    let flags = raw.flags.clone().unwrap_or(RawFlags {
        forwarded: false,
        forwarding_score: 0,
        view_once: false,
    });
    WhatsAppInbound {
        sequence: raw.sequence,
        bridge_id: "fixture-bridge".to_owned(),
        jid: raw.jid.clone(),
        id: raw.id.clone(),
        content,
        sender: raw.sender.clone(),
        sender_raw: raw.sender_raw.clone(),
        push_name: raw.push_name.clone(),
        timestamp: raw.timestamp,
        reply_to: raw.reply_to.as_ref().map(|reply| ReplyContext {
            stanza_id: reply.stanza_id.clone(),
            participant: reply.participant.clone(),
            quoted_text: reply.quoted_text.clone(),
        }),
        is_from_me: raw.is_from_me,
        is_group: raw.is_group,
        mentions: raw.mentions.clone(),
        ephemeral_expiration: raw.ephemeral_expiration,
        flags: whatsrust::bridge::MessageFlags {
            is_forwarded: flags.forwarded,
            forwarding_score: flags.forwarding_score,
            is_view_once: flags.view_once,
        },
    }
}

fn delivery_status(text: &str) -> Value {
    json!(match text {
        "queued" => "queued",
        "sending" => "sending",
        "sent" => "sent",
        "delivered" => "delivered",
        "read" => "read",
        "played" => "played",
        _ => "failed",
    })
}

fn map_case(mapper: &ObservationMapper, case: &Case) -> (Value, Vec<String>) {
    match &case.event {
        EventFixture::Inbound(raw) => {
            let observation = mapper.map_inbound(&raw_inbound(raw));
            if case.prior_tool_evidence {
                mapper.binder().record_typed_trust(
                    &raw.jid,
                    &raw.id,
                    TrustLabel::ToolEvidence,
                    ContentKindView::Text,
                    raw.sequence,
                );
            }
            let forbidden = vec![
                raw.jid.clone(),
                raw.id.clone(),
                raw.sender.clone(),
                raw.sender_raw.clone(),
                raw.reply_to
                    .as_ref()
                    .map(|reply| reply.stanza_id.clone())
                    .unwrap_or_default(),
                raw.reply_to
                    .as_ref()
                    .and_then(|reply| reply.participant.clone())
                    .unwrap_or_default(),
            ];
            (
                serde_json::to_value(observation).expect("observation is serializable"),
                forbidden,
            )
        }
        EventFixture::Presence {
            chat_jid,
            sender,
            state,
        } => {
            let event = match state.as_str() {
                "recording" => PresenceEvent::Recording {
                    chat_jid: chat_jid.clone(),
                    sender: sender.clone(),
                },
                "paused" => PresenceEvent::Paused {
                    chat_jid: chat_jid.clone(),
                    sender: sender.clone(),
                },
                _ => PresenceEvent::Composing {
                    chat_jid: chat_jid.clone(),
                    sender: sender.clone(),
                },
            };
            let observation = mapper.map_presence(&event);
            (
                serde_json::to_value(observation).expect("observation is serializable"),
                vec![chat_jid.clone(), sender.clone()],
            )
        }
        EventFixture::OutboundStatus {
            job_id,
            state,
            chat_jid,
        } => {
            if case.bind_job {
                let chat_ref = mapper.binder().chat_ref(chat_jid);
                mapper.binder().bind_job(*job_id, chat_ref);
            }
            let event = OutboundStatusEvent {
                job_id: *job_id,
                state: match state.as_str() {
                    "queued" => OutboundJobState::Queued,
                    "sending" => OutboundJobState::Sending,
                    "delivered" => OutboundJobState::Delivered,
                    "read" => OutboundJobState::Read,
                    "played" => OutboundJobState::Played,
                    "failed" => OutboundJobState::Failed,
                    _ => OutboundJobState::Sent,
                },
                wa_message_id: None,
                error: None,
            };
            let observation = mapper.map_outbound_status(&event);
            (
                serde_json::to_value(observation).expect("observation is serializable"),
                vec![chat_jid.clone()],
            )
        }
    }
}

fn value_at<'a>(value: &'a Value, pointer: &str) -> Option<&'a Value> {
    value.pointer(pointer)
}

fn assert_expected(case: &Case, expected: &Expected, observation: &Value) {
    assert_eq!(expected.name, case.name);
    if let Some(sequence) = expected.sequence {
        assert_eq!(
            observation["sequence"],
            json!(sequence),
            "{} sequence",
            case.name
        );
    }
    assert_eq!(
        observation["source_surface"],
        json!(expected.source_surface),
        "{} source surface",
        case.name
    );
    // The fixture predates the canonical ActorClass wire name for own
    // messages. Keep the fixture untouched and normalize only in this test.
    let expected_actor = match expected.actor.as_str() {
        "self_message" => "self",
        other => other,
    };
    assert_eq!(
        observation["actor"],
        json!(expected_actor),
        "{} actor",
        case.name
    );
    assert_eq!(
        observation["content"]["kind"],
        json!(expected.kind),
        "{} content kind",
        case.name
    );
    assert!(
        observation["trace_ref"]
            .as_str()
            .expect("trace ref")
            .starts_with("trace:g7:"),
        "{} trace ref",
        case.name
    );

    let trust_pointer = match expected.kind.as_str() {
        "text" => "/content/body/trust",
        "caption" => "/content/caption/trust",
        "edit" => "/content/new_text/trust",
        _ => "",
    };
    if let Some(trust) = &expected.body_trust {
        assert_eq!(
            value_at(observation, trust_pointer),
            Some(&json!(trust)),
            "{} text trust",
            case.name
        );
    }

    if let Some(status) = &expected.referent_status {
        assert_eq!(
            value_at(observation, "/quoted/resolution/status"),
            Some(&json!(status)),
            "{} referent status",
            case.name
        );
    } else {
        assert!(
            !matches!(value_at(observation, "/quoted"), Some(Value::Object(_))),
            "{} must have no quote",
            case.name
        );
    }
    if let Some(trust) = &expected.referent_trust {
        assert_eq!(
            value_at(observation, "/quoted/resolution/trust"),
            Some(&json!(trust)),
            "{} referent trust",
            case.name
        );
    }
    if let Some(kind) = &expected.discourse_kind {
        assert_eq!(
            value_at(observation, "/discourse/kind"),
            Some(&json!(kind)),
            "{} discourse",
            case.name
        );
        assert_eq!(
            value_at(observation, "/discourse/ping_kind"),
            Some(&json!("bare_question_mark")),
            "{} ping kind",
            case.name
        );
    } else {
        assert!(
            !matches!(value_at(observation, "/discourse"), Some(Value::Object(_))),
            "{} must have no signal",
            case.name
        );
    }
    if let Some(command) = &expected.command_kind {
        assert_eq!(
            value_at(observation, "/content/command_kind/kind"),
            Some(&json!(command)),
            "{} command",
            case.name
        );
        if command == "react" {
            assert_eq!(
                value_at(observation, "/content/command_kind/emoji"),
                Some(&json!("👍")),
                "{} emoji",
                case.name
            );
        }
    }

    match expected.kind.as_str() {
        "reaction_added" => assert_eq!(
            value_at(observation, "/content/emoji"),
            Some(&json!("👍")),
            "{} reaction emoji",
            case.name
        ),
        "delivery_receipt" => assert_eq!(
            value_at(observation, "/content/status"),
            Some(&json!("read")),
            "{} receipt status",
            case.name
        ),
        "outbound_status" => {
            assert_eq!(
                value_at(observation, "/content/status"),
                Some(&delivery_status("sent")),
                "{} queue status",
                case.name
            );
        }
        "presence" => assert_eq!(
            value_at(observation, "/content/state"),
            Some(&json!("composing")),
            "{} presence state",
            case.name
        ),
        _ => {}
    }
}

fn read_json<T: for<'de> Deserialize<'de>>(name: &str) -> T {
    let path = fixtures_dir().join(name);
    let text = fs::read_to_string(&path).expect("fixture is readable");
    serde_json::from_str(&text).expect("fixture parses")
}

#[test]
fn transport_fixtures_produce_deterministic_typed_observations() {
    let file: CaseFile = read_json("transport-only/typed-cases.json");
    let expected_file: ExpectedFile = read_json("observation-action/typed-expectations.json");
    assert_eq!(file.cases.len(), expected_file.cases.len());

    let mapper = test_mapper();
    let replay = test_mapper();
    let mut all_forbidden = Vec::new();
    for (index, case) in file.cases.iter().enumerate() {
        let (observation, forbidden) = map_case(&mapper, case);
        let (replayed, _) = map_case(&replay, case);
        let mut observation = observation;
        let mut replayed = replayed;
        observation
            .as_object_mut()
            .expect("object")
            .remove("observed_at");
        replayed
            .as_object_mut()
            .expect("object")
            .remove("observed_at");
        assert_eq!(
            observation, replayed,
            "{} replay is deterministic",
            case.name
        );
        assert_expected(case, &expected_file.cases[index], &observation);

        let serialized = serde_json::to_string(&observation).expect("serializable");
        for raw in &forbidden {
            if raw.is_empty() {
                continue;
            }
            assert!(
                !serialized.contains(raw),
                "{} leaked raw transport value into observation",
                case.name
            );
            all_forbidden.push(raw.clone());
        }
    }

    let model_fixture =
        fs::read_to_string(fixtures_dir().join("observation-action/typed-expectations.json"))
            .expect("model-facing fixture is readable");
    for raw in all_forbidden {
        assert!(
            !model_fixture.contains(&raw),
            "raw transport value leaked into model-facing fixture"
        );
    }
}

#[test]
fn capability_refs_contain_no_raw_tool_payload() {
    let mapper = test_mapper();
    let capability =
        serde_json::to_string(mapper.capability()).expect("capability is serializable");
    assert!(!capability.contains("s.whatsapp.net"));
    assert!(!capability.contains("RAW_MSG"));
    assert!(!capability.contains("tool_evidence"));
}
