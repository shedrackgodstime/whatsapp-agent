//! Perception adapter: whatsrust events → `TutorObservation`.
//!
//! This is the only place raw WhatsApp identity is read. Raw chat/message/actor
//! values stay in `ObservationBinder`; everything returned to the agent is an
//! opaque ref plus labeled text. The legacy `to_inbound` path is untouched.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use wa_domain::config::Settings;
use wa_domain::model::{ChatKind, Timestamp};
use wa_domain::observation::capability::CapabilityRegistry;
use wa_domain::observation::control::{ExactCommand, parse_exact_command};
use wa_domain::observation::discourse::perceive_discourse;
use wa_domain::observation::*;
use wa_domain::policy::sender_matches_control;
use whatsrust::bridge::{
    InboundContent, InboundLinkPreview, PresenceEvent, ReplyContext, WhatsAppInbound,
};
use whatsrust::bridge_events::{
    DeliveryStatus as RawDeliveryStatus, OutboundJobState, OutboundStatusEvent,
};

const MAX_EXCERPT_CHARS: usize = 500;
const UNKNOWN_ACTOR_KEY: &str = "actor:unknown";
const UNBOUND_JOB_CHAT_KEY: &str = "chat:outbound-unbound";

/// Binder-only store. Raw values and byte payloads live here and are never
/// serialized into an observation, trace projection, or model input.
pub struct ObservationBinder {
    generation: u64,
    state: Mutex<BinderState>,
}

#[derive(Default)]
struct BinderState {
    ordinal: u64,
    synthetic_sequence: u64,
    chats: HashMap<String, OpaqueChatRef>,
    messages: HashMap<String, OpaqueMessageRef>,
    actors: HashMap<String, OpaqueActorRef>,
    evidence: HashMap<String, EvidenceRef>,
    jobs: HashMap<i64, OpaqueChatRef>,
    message_trust: HashMap<OpaqueMessageRef, TrustLabel>,
    message_view: HashMap<OpaqueMessageRef, ContentKindView>,
    message_sequence: HashMap<OpaqueMessageRef, u64>,
}

impl ObservationBinder {
    fn new(generation: u64) -> Self {
        Self {
            generation,
            state: Mutex::new(BinderState::default()),
        }
    }

    /// Resolve a transport-verified chat to its opaque ref. Raw values never
    /// leave this store.
    pub fn chat_ref(&self, raw: &str) -> OpaqueChatRef {
        let mut state = self.state.lock().expect("binder mutex");
        if let Some(found) = state.chats.get(raw) {
            return found.clone();
        }
        let reference = OpaqueChatRef::new(self.generation, next_ordinal(&mut state));
        state.chats.insert(raw.to_owned(), reference.clone());
        reference
    }

    fn message_key(chat: &str, id: &str) -> String {
        format!("{chat}\0{id}")
    }

    fn message(&self, chat: &str, id: &str) -> OpaqueMessageRef {
        self.message_by_key(Self::message_key(chat, id))
    }

    fn message_by_key(&self, key: String) -> OpaqueMessageRef {
        let mut state = self.state.lock().expect("binder mutex");
        if let Some(found) = state.messages.get(&key) {
            return found.clone();
        }
        let reference = OpaqueMessageRef::new(self.generation, next_ordinal(&mut state));
        state.messages.insert(key, reference.clone());
        reference
    }

    fn actor(&self, raw: &str) -> OpaqueActorRef {
        let key = if raw.trim().is_empty() {
            UNKNOWN_ACTOR_KEY
        } else {
            raw
        };
        let mut state = self.state.lock().expect("binder mutex");
        if let Some(found) = state.actors.get(key) {
            return found.clone();
        }
        let reference = OpaqueActorRef::new(self.generation, next_ordinal(&mut state));
        state.actors.insert(key.to_owned(), reference.clone());
        reference
    }

    fn evidence(&self, namespace: &str, key: &str, _excerpt: &str) -> EvidenceRef {
        let key = format!("{namespace}\0{key}");
        let mut state = self.state.lock().expect("binder mutex");
        if let Some(found) = state.evidence.get(&key) {
            return found.clone();
        }
        let reference = EvidenceRef::new(self.generation, next_ordinal(&mut state));
        state.evidence.insert(key, reference.clone());
        reference
    }

    fn record_message(
        &self,
        reference: &OpaqueMessageRef,
        trust: TrustLabel,
        view: ContentKindView,
        sequence: u64,
    ) {
        let mut state = self.state.lock().expect("binder mutex");
        state.message_trust.insert(reference.clone(), trust);
        state.message_view.insert(reference.clone(), view);
        state.message_sequence.insert(reference.clone(), sequence);
    }

    /// Replay a prior typed log/evidence row for a quoted target. This is used
    /// by conformance fixtures; production evidence recording lands in Phase 2.
    pub fn record_typed_trust(
        &self,
        chat: &str,
        raw_id: &str,
        trust: TrustLabel,
        view: ContentKindView,
        sequence: u64,
    ) {
        let reference = self.message(chat, raw_id);
        self.record_message(&reference, trust, view, sequence);
    }

    fn lookup_message(
        &self,
        reference: &OpaqueMessageRef,
    ) -> Option<(TrustLabel, ContentKindView, u64)> {
        let state = self.state.lock().expect("binder mutex");
        Some((
            *state.message_trust.get(reference)?,
            *state.message_view.get(reference)?,
            *state.message_sequence.get(reference)?,
        ))
    }

    /// Bind a queue job to the verified chat at send time. Later outbound
    /// status events resolve through this map, never through raw ids.
    pub fn bind_job(&self, job_id: i64, chat: OpaqueChatRef) {
        self.state
            .lock()
            .expect("binder mutex")
            .jobs
            .insert(job_id, chat);
    }

    fn job_chat(&self, job_id: i64) -> OpaqueChatRef {
        let found = self
            .state
            .lock()
            .expect("binder mutex")
            .jobs
            .get(&job_id)
            .cloned();
        found.unwrap_or_else(|| self.chat_ref(UNBOUND_JOB_CHAT_KEY))
    }

    fn synthetic_sequence(&self) -> u64 {
        let mut state = self.state.lock().expect("binder mutex");
        state.synthetic_sequence = state.synthetic_sequence.wrapping_add(1);
        u64::MAX - state.synthetic_sequence
    }

    fn trace(&self, sequence: u64) -> TraceRef {
        TraceRef::new(self.generation, sequence)
    }
}

fn next_ordinal(state: &mut BinderState) -> u64 {
    state.ordinal = state.ordinal.wrapping_add(1);
    state.ordinal
}

/// Build typed observations from the embedded bridge's real event surface.
pub struct ObservationMapper {
    settings: Settings,
    generation: u64,
    binder: ObservationBinder,
    capability: CapabilityRegistry,
}

impl ObservationMapper {
    pub fn new(settings: &Settings) -> Self {
        let generation = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos() as u64)
            .unwrap_or(1);
        Self::with_generation(settings, generation)
    }

    pub fn with_generation(settings: &Settings, generation: u64) -> Self {
        Self {
            settings: settings.clone(),
            generation,
            binder: ObservationBinder::new(generation),
            capability: CapabilityRegistry::new(settings, generation),
        }
    }

    pub fn binder(&self) -> &ObservationBinder {
        &self.binder
    }

    pub fn capability(&self) -> &CapabilityView {
        self.capability.view()
    }

    pub fn map_inbound(&self, raw: &WhatsAppInbound) -> TutorObservation {
        let sequence = raw.sequence;
        let chat = self.binder.chat_ref(&raw.jid);
        let message = self.binder.message(&raw.jid, &raw.id);
        let trust = if raw.is_from_me {
            TrustLabel::SelfMessage
        } else if raw.flags.is_forwarded {
            TrustLabel::ForwardedText
        } else {
            TrustLabel::DirectGroupText
        };
        let sender_key = if raw.sender_raw.trim().is_empty() {
            raw.sender.as_str()
        } else {
            raw.sender_raw.as_str()
        };
        let actor = if raw.is_from_me {
            self.binder.actor(UNKNOWN_ACTOR_KEY)
        } else {
            self.binder.actor(sender_key)
        };
        let verified_operator = !raw.is_from_me
            && (sender_matches_control(&raw.sender, &self.settings)
                || sender_matches_control(&raw.sender_raw, &self.settings));
        let actor_class = if raw.is_from_me {
            ActorClass::SelfMessage
        } else if verified_operator {
            ActorClass::VerifiedOperator
        } else if !raw.sender.trim().is_empty() || !raw.sender_raw.trim().is_empty() {
            ActorClass::KnownStudent
        } else {
            ActorClass::Unknown
        };
        let sender_form = classify_sender_form(sender_key);
        let push_name = if raw.push_name.trim().is_empty() {
            None
        } else {
            Some(LabeledText::new(
                excerpt(&raw.push_name),
                TrustLabel::DirectGroupText,
                OpaqueRef::Actor(actor.clone()),
            ))
        };
        let flags = MessageFlagsView {
            is_forwarded: raw.flags.is_forwarded,
            forwarding_score: u8::try_from(raw.flags.forwarding_score).unwrap_or(u8::MAX),
            is_view_once: raw.flags.is_view_once,
        };

        let (content, evidence_refs) =
            self.map_content(raw, &chat, &message, trust, verified_operator);
        let view = content.view();
        self.binder.record_message(&message, trust, view, sequence);
        let quoted = raw
            .reply_to
            .as_ref()
            .and_then(|reply| self.map_quoted(&raw.jid, reply));
        let body_for_discourse = discourse_text(raw);
        let discourse = body_for_discourse
            .as_deref()
            .and_then(|text| perceive_discourse(text, &self.settings.redesign));

        TutorObservation {
            sequence,
            observed_at: Timestamp::from_secs(raw.timestamp),
            source_surface: SourceSurface::WhatsAppInbound,
            chat_ref: chat,
            chat_kind: chat_kind(&raw.jid, raw.is_group),
            actor: actor_class,
            actor_ref: actor,
            sender_form,
            push_name,
            is_from_me: raw.is_from_me,
            content,
            quoted,
            mentions: raw
                .mentions
                .iter()
                .map(|mention| self.binder.actor(mention))
                .collect(),
            flags,
            ephemeral_expiration: raw.ephemeral_expiration,
            capability: self.capability.view().clone(),
            discourse,
            evidence_refs,
            trace_ref: self.binder.trace(sequence),
        }
    }

    pub fn map_presence(&self, raw: &PresenceEvent) -> TutorObservation {
        let sequence = self.binder.synthetic_sequence();
        let (chat_raw, sender_raw, state) = match raw {
            PresenceEvent::Composing { chat_jid, sender } => {
                (chat_jid.as_str(), sender.as_str(), PresenceState::Composing)
            }
            PresenceEvent::Recording { chat_jid, sender } => {
                (chat_jid.as_str(), sender.as_str(), PresenceState::Recording)
            }
            PresenceEvent::Paused { chat_jid, sender } => {
                (chat_jid.as_str(), sender.as_str(), PresenceState::Paused)
            }
            PresenceEvent::Online { jid, .. } => (jid.as_str(), "", PresenceState::Online),
            PresenceEvent::Offline { jid, .. } => (jid.as_str(), "", PresenceState::Offline),
        };
        let chat = self.binder.chat_ref(chat_raw);
        let actor = self.binder.actor(sender_raw);
        TutorObservation {
            sequence,
            observed_at: Timestamp::from_secs(now_secs()),
            source_surface: SourceSurface::PresenceChannel,
            chat_ref: chat.clone(),
            chat_kind: chat_kind(chat_raw, chat_raw.ends_with("@g.us")),
            actor: ActorClass::Unknown,
            actor_ref: actor,
            sender_form: classify_sender_form(sender_raw),
            push_name: None,
            is_from_me: false,
            content: ContentKind::Presence { state },
            quoted: None,
            mentions: Vec::new(),
            flags: MessageFlagsView::default(),
            ephemeral_expiration: None,
            capability: self.capability.view().clone(),
            discourse: None,
            evidence_refs: Vec::new(),
            trace_ref: self.binder.trace(sequence),
        }
    }

    pub fn map_outbound_status(&self, raw: &OutboundStatusEvent) -> TutorObservation {
        let sequence = self.binder.synthetic_sequence();
        let chat = self.binder.job_chat(raw.job_id);
        let job_ref = JobRef::new(
            self.generation,
            u64::try_from(raw.job_id.max(0)).unwrap_or(0),
        );
        TutorObservation {
            sequence,
            observed_at: Timestamp::from_secs(now_secs()),
            source_surface: SourceSurface::OutboundStatus,
            chat_ref: chat,
            chat_kind: ChatKind::Group,
            actor: ActorClass::SelfMessage,
            actor_ref: self.binder.actor(UNKNOWN_ACTOR_KEY),
            sender_form: SenderForm::Unknown,
            push_name: None,
            is_from_me: true,
            content: ContentKind::OutboundStatus {
                job_ref,
                status: queue_status(raw.state),
            },
            quoted: None,
            mentions: Vec::new(),
            flags: MessageFlagsView::default(),
            ephemeral_expiration: None,
            capability: self.capability.view().clone(),
            discourse: None,
            evidence_refs: Vec::new(),
            trace_ref: self.binder.trace(sequence),
        }
    }

    fn map_content(
        &self,
        raw: &WhatsAppInbound,
        chat: &OpaqueChatRef,
        message: &OpaqueMessageRef,
        trust: TrustLabel,
        verified_operator: bool,
    ) -> (ContentKind, Vec<EvidenceRef>) {
        let mut evidence = Vec::new();
        let labeled = |text: &str, trust: TrustLabel| {
            LabeledText::new(excerpt(text), trust, OpaqueRef::Message(message.clone()))
        };
        let track = |text: &LabeledText, evidence: &mut Vec<EvidenceRef>| {
            let reference = self.binder.evidence("text", &text.value, &text.value);
            evidence.push(reference);
        };

        let (content, evidence) = match &raw.content {
            InboundContent::Text { body, link_preview } => {
                if verified_operator {
                    let allowlist: Vec<String> = self
                        .capability
                        .view()
                        .allowed_emojis
                        .iter()
                        .map(|emoji| emoji.as_str().to_owned())
                        .collect();
                    if let Some(command) = parse_exact_command(body, verified_operator, &allowlist)
                    {
                        let command_kind = self.bind_command(command, &mut evidence);
                        (
                            ContentKind::Control {
                                command_ref: message.clone(),
                                command_kind,
                            },
                            evidence,
                        )
                    } else {
                        let body = labeled(body, TrustLabel::DirectGroupText);
                        track(&body, &mut evidence);
                        let preview = link_preview
                            .as_ref()
                            .map(|preview| self.map_link_preview(preview, &mut evidence));
                        (
                            ContentKind::Text {
                                body,
                                link_preview: preview,
                            },
                            evidence,
                        )
                    }
                } else {
                    let body = labeled(body, trust);
                    track(&body, &mut evidence);
                    let preview = link_preview
                        .as_ref()
                        .map(|preview| self.map_link_preview(preview, &mut evidence));
                    (
                        ContentKind::Text {
                            body,
                            link_preview: preview,
                        },
                        evidence,
                    )
                }
            }
            InboundContent::Image {
                mime,
                caption,
                width,
                height,
                data,
            } => self.map_caption(
                MediaKindView::Image,
                mime,
                caption.as_deref(),
                None,
                *width,
                *height,
                None,
                None,
                !data.is_empty(),
                trust,
                message,
                &mut evidence,
            ),
            InboundContent::Audio {
                mime,
                seconds,
                is_voice,
                data,
                ..
            } => (
                ContentKind::MediaOnly {
                    media_kind: if *is_voice {
                        MediaKindView::VoiceNote
                    } else {
                        MediaKindView::Audio
                    },
                    metadata: media_metadata(
                        Some(mime),
                        None,
                        None,
                        None,
                        *seconds,
                        None,
                        !data.is_empty(),
                    ),
                },
                evidence,
            ),
            InboundContent::Video {
                mime,
                caption,
                seconds,
                width,
                height,
                is_gif,
                data,
            } => self.map_caption(
                if *is_gif {
                    MediaKindView::Gif
                } else {
                    MediaKindView::Video
                },
                mime,
                caption.as_deref(),
                None,
                *width,
                *height,
                *seconds,
                None,
                !data.is_empty(),
                trust,
                message,
                &mut evidence,
            ),
            InboundContent::Document {
                mime,
                filename,
                caption,
                page_count,
                data,
            } => {
                let file = labeled(filename, TrustLabel::DirectGroupText);
                track(&file, &mut evidence);
                self.map_caption(
                    MediaKindView::Document,
                    mime,
                    caption.as_deref(),
                    Some(file),
                    None,
                    None,
                    None,
                    *page_count,
                    !data.is_empty(),
                    trust,
                    message,
                    &mut evidence,
                )
            }
            InboundContent::Sticker { mime, data, .. } => (
                ContentKind::MediaOnly {
                    media_kind: MediaKindView::Sticker,
                    metadata: media_metadata(
                        Some(mime),
                        None,
                        None,
                        None,
                        None,
                        None,
                        !data.is_empty(),
                    ),
                },
                evidence,
            ),
            InboundContent::Location {
                name,
                address,
                lat,
                lon,
                ..
            } => {
                let name = name
                    .as_deref()
                    .map(|value| labeled(value, TrustLabel::DirectGroupText));
                let address = address
                    .as_deref()
                    .map(|value| labeled(value, TrustLabel::DirectGroupText));
                for text in [&name, &address].into_iter().flatten() {
                    track(text, &mut evidence);
                }
                (
                    ContentKind::LocationView {
                        name,
                        address,
                        has_coordinates: lat.is_finite() && lon.is_finite(),
                    },
                    evidence,
                )
            }
            InboundContent::Contact {
                display_name,
                additional_contacts,
                ..
            } => {
                let name = labeled(display_name, TrustLabel::DirectGroupText);
                track(&name, &mut evidence);
                (
                    ContentKind::ContactView {
                        display_name: name,
                        additional_count: u8::try_from(additional_contacts.len())
                            .unwrap_or(u8::MAX),
                    },
                    evidence,
                )
            }
            InboundContent::ReactionAdded {
                target_id,
                emoji,
                target_sender,
            } => {
                let target = self.binder.message(chat.as_str(), target_id);
                let target_actor = self.binder.actor(target_sender.as_deref().unwrap_or(""));
                match self.capability.emoji(emoji) {
                    Some(parsed) => (
                        ContentKind::ReactionAdded {
                            target_ref: target,
                            target_actor_ref: target_actor,
                            emoji: parsed,
                        },
                        evidence,
                    ),
                    None => (
                        unknown_reason("reaction emoji outside allowlist", message),
                        evidence,
                    ),
                }
            }
            InboundContent::ReactionRemoved {
                target_id,
                target_sender,
            } => (
                ContentKind::ReactionRemoved {
                    target_ref: self.binder.message(chat.as_str(), target_id),
                    target_actor_ref: self.binder.actor(target_sender.as_deref().unwrap_or("")),
                },
                evidence,
            ),
            InboundContent::Edit {
                target_id,
                new_text,
                ..
            } => {
                let text = labeled(new_text, trust);
                track(&text, &mut evidence);
                (
                    ContentKind::Edit {
                        target_ref: self.binder.message(chat.as_str(), target_id),
                        new_text: text,
                    },
                    evidence,
                )
            }
            InboundContent::Revoke { target_id } => (
                ContentKind::Revoke {
                    target_ref: self.binder.message(chat.as_str(), target_id),
                },
                evidence,
            ),
            InboundContent::PollCreated {
                question,
                options,
                selectable_count,
            } => {
                let question = labeled(question, trust);
                track(&question, &mut evidence);
                let options: Vec<LabeledText> = options
                    .iter()
                    .map(|option| labeled(option, TrustLabel::DirectGroupText))
                    .collect();
                for option in &options {
                    track(option, &mut evidence);
                }
                (
                    ContentKind::PollCreated {
                        question,
                        options,
                        selectable_count: u8::try_from(*selectable_count).unwrap_or(u8::MAX),
                    },
                    evidence,
                )
            }
            InboundContent::PollVote {
                poll_id,
                selected_options,
            } => (
                ContentKind::PollVote {
                    poll_ref: self.binder.message(chat.as_str(), poll_id),
                    selected_options: selected_options
                        .iter()
                        .filter_map(|option| option.parse::<u8>().ok())
                        .collect(),
                },
                evidence,
            ),
            InboundContent::DeliveryReceipt { status, .. } => (
                ContentKind::DeliveryReceipt {
                    status: delivery_status(*status),
                    // Receipts may carry a placeholder id; correlate through the
                    // typed job map, never through a raw message id.
                    job_ref: None,
                },
                evidence,
            ),
        };
        (content, evidence)
    }

    fn map_link_preview(
        &self,
        preview: &InboundLinkPreview,
        evidence: &mut Vec<EvidenceRef>,
    ) -> LinkPreviewView {
        let reference = self.binder.evidence("url", &preview.url, &preview.url);
        evidence.push(reference.clone());
        let source = OpaqueRef::Evidence(reference);
        let labeled = |value: &str| {
            LabeledText::new(excerpt(value), TrustLabel::DirectGroupText, source.clone())
        };
        LinkPreviewView {
            url: labeled(&preview.url),
            title: preview.title.as_deref().map(labeled),
            description: preview.description.as_deref().map(labeled),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn map_caption(
        &self,
        media_kind: MediaKindView,
        mime: &str,
        caption: Option<&str>,
        filename: Option<LabeledText>,
        width: Option<u32>,
        height: Option<u32>,
        duration_secs: Option<u32>,
        page_count: Option<u32>,
        has_bytes: bool,
        trust: TrustLabel,
        message: &OpaqueMessageRef,
        evidence: &mut Vec<EvidenceRef>,
    ) -> (ContentKind, Vec<EvidenceRef>) {
        let metadata = media_metadata(
            Some(mime),
            filename,
            width,
            height,
            duration_secs,
            page_count,
            has_bytes,
        );
        let content = match caption {
            Some(caption) if !caption.trim().is_empty() => {
                let caption =
                    LabeledText::new(excerpt(caption), trust, OpaqueRef::Message(message.clone()));
                let reference = self
                    .binder
                    .evidence("caption", &caption.value, &caption.value);
                evidence.push(reference);
                ContentKind::Caption {
                    media_kind,
                    caption,
                    metadata,
                }
            }
            _ => ContentKind::MediaOnly {
                media_kind,
                metadata,
            },
        };
        (content, std::mem::take(evidence))
    }

    fn bind_command(
        &self,
        command: ExactCommand<'_>,
        evidence: &mut Vec<EvidenceRef>,
    ) -> ControlKind {
        let arg_ref = |namespace: &str, value: &str, evidence: &mut Vec<EvidenceRef>| {
            let reference = self.binder.evidence(namespace, value, value);
            evidence.push(reference.clone());
            reference
        };
        match command {
            ExactCommand::Audit { limit } => ControlKind::Audit { limit },
            ExactCommand::Tools => ControlKind::Tools,
            ExactCommand::Complete => ControlKind::Complete,
            ExactCommand::React(emoji) => ControlKind::React { emoji },
            ExactCommand::Moderate(action) => ControlKind::Moderate { action },
            ExactCommand::Reply(text) => ControlKind::Reply {
                text_ref: arg_ref("command_reply", text, evidence),
            },
            ExactCommand::Search(query) => ControlKind::Search {
                query_ref: arg_ref("command_search", query, evidence),
            },
            ExactCommand::Fetch(url) => ControlKind::Fetch {
                url_ref: arg_ref("command_fetch", url, evidence),
            },
            ExactCommand::Ask(question) => ControlKind::Ask {
                question_ref: arg_ref("command_ask", question, evidence),
            },
        }
    }

    fn map_quoted(&self, chat: &str, reply: &ReplyContext) -> Option<QuotedReference> {
        let has_text = reply
            .quoted_text
            .as_deref()
            .map(|text| !text.trim().is_empty())
            .unwrap_or(false);
        if reply.stanza_id.trim().is_empty() && !has_text {
            return None;
        }
        let key = if reply.stanza_id.trim().is_empty() {
            format!(
                "quoted-text\0{}",
                reply.quoted_text.as_deref().unwrap_or("")
            )
        } else {
            ObservationBinder::message_key(chat, &reply.stanza_id)
        };
        let message_ref = self.binder.message_by_key(key.clone());
        let sender_ref = self
            .binder
            .actor(reply.participant.as_deref().unwrap_or(""));
        let known = self.binder.lookup_message(&message_ref);
        let visible_excerpt_ref = self.binder.evidence(
            "quoted-excerpt",
            &key,
            reply.quoted_text.as_deref().unwrap_or(""),
        );
        let (content_kind, text, resolution, sequence_hint) =
            if let Some((trust, view, sequence_hint)) = known {
                let text = reply.quoted_text.as_deref().map(|value| {
                    LabeledText::new(
                        excerpt(value),
                        trust,
                        OpaqueRef::Message(message_ref.clone()),
                    )
                });
                (
                    view,
                    text,
                    ReferentResolution::Resolved {
                        to_ref: OpaqueRef::Message(message_ref.clone()),
                        trust,
                        excerpt_ref: visible_excerpt_ref,
                        confidence: 100,
                    },
                    Some(sequence_hint),
                )
            } else if let Some(value) = reply
                .quoted_text
                .as_deref()
                .filter(|text| !text.trim().is_empty())
            {
                let text = LabeledText::new(
                    excerpt(value),
                    TrustLabel::QuotedGroupText,
                    OpaqueRef::Message(message_ref.clone()),
                );
                let reason = if looks_truncated_or_raw(value) {
                    ReferentFailureReason::TruncatedOrRawJson
                } else {
                    ReferentFailureReason::QuotedTextOnly
                };
                let confidence = if reason == ReferentFailureReason::TruncatedOrRawJson {
                    60
                } else {
                    70
                };
                (
                    ContentKindView::Text,
                    Some(text),
                    ReferentResolution::Partial {
                        to_ref: Some(OpaqueRef::Message(message_ref.clone())),
                        visible_excerpt_ref,
                        reason,
                        confidence,
                    },
                    None,
                )
            } else {
                (
                    ContentKindView::Unknown,
                    None,
                    ReferentResolution::Unresolvable {
                        visible_excerpt_ref,
                        reason: ReferentFailureReason::MissingQuoteText,
                    },
                    None,
                )
            };
        Some(QuotedReference {
            message_ref,
            content_kind,
            text,
            sender_ref,
            sequence_hint,
            resolution,
        })
    }
}

fn excerpt(text: &str) -> String {
    text.trim().chars().take(MAX_EXCERPT_CHARS).collect()
}

fn looks_truncated_or_raw(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with('{')
        || trimmed.starts_with('[')
        || text.ends_with("...")
        || text.ends_with('…')
}

fn chat_kind(jid: &str, is_group: bool) -> ChatKind {
    if is_group || jid.ends_with("@g.us") {
        ChatKind::Group
    } else {
        ChatKind::Direct
    }
}

fn classify_sender_form(sender: &str) -> SenderForm {
    match sender.rsplit_once('@') {
        Some((_, "lid")) => SenderForm::Lid,
        Some((_, "s.whatsapp.net")) => SenderForm::Pn,
        _ => SenderForm::Unknown,
    }
}

fn discourse_text(raw: &WhatsAppInbound) -> Option<String> {
    match &raw.content {
        InboundContent::Text { body, .. } => Some(body.clone()),
        InboundContent::Edit { new_text, .. } => Some(new_text.clone()),
        InboundContent::Image {
            caption: Some(caption),
            ..
        }
        | InboundContent::Video {
            caption: Some(caption),
            ..
        }
        | InboundContent::Document {
            caption: Some(caption),
            ..
        } => Some(caption.clone()),
        _ => None,
    }
}

fn media_metadata(
    mime: Option<&str>,
    filename: Option<LabeledText>,
    width: Option<u32>,
    height: Option<u32>,
    duration_secs: Option<u32>,
    page_count: Option<u32>,
    has_bytes: bool,
) -> MediaMetadataView {
    MediaMetadataView {
        mime: mime.filter(|mime| !mime.is_empty()).map(str::to_owned),
        filename,
        width,
        height,
        duration_secs,
        page_count,
        has_bytes,
    }
}

fn unknown_reason(reason: &str, message: &OpaqueMessageRef) -> ContentKind {
    ContentKind::Unknown {
        reason: LabeledText::new(
            reason,
            TrustLabel::DerivedProjection,
            OpaqueRef::Message(message.clone()),
        ),
    }
}

fn delivery_status(status: RawDeliveryStatus) -> DeliveryStatus {
    match status {
        RawDeliveryStatus::Sent => DeliveryStatus::Sent,
        RawDeliveryStatus::Delivered => DeliveryStatus::Delivered,
        RawDeliveryStatus::Read => DeliveryStatus::Read,
        RawDeliveryStatus::Played => DeliveryStatus::Played,
        RawDeliveryStatus::Failed => DeliveryStatus::Failed,
        RawDeliveryStatus::Unknown => DeliveryStatus::UnknownStatus,
    }
}

fn queue_status(state: OutboundJobState) -> QueueStatus {
    match state {
        OutboundJobState::Queued => QueueStatus::Queued,
        OutboundJobState::Sending => QueueStatus::Sending,
        OutboundJobState::Sent => QueueStatus::Sent,
        OutboundJobState::Delivered => QueueStatus::Delivered,
        OutboundJobState::Read => QueueStatus::Read,
        OutboundJobState::Played => QueueStatus::Played,
        OutboundJobState::Failed | OutboundJobState::Expired => QueueStatus::Failed,
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binder_never_returns_the_same_ref_for_different_raw_ids() {
        let binder = ObservationBinder::new(9);
        let first = binder.message("chat-a@g.us", "id-1");
        let second = binder.message("chat-a@g.us", "id-2");
        assert_ne!(first, second);
        assert_eq!(binder.message("chat-a@g.us", "id-1"), first);
        assert!(!first.as_str().contains("id-1"));
        assert!(!first.as_str().contains("chat-a"));
    }

    #[test]
    fn sender_form_is_normalized() {
        assert_eq!(
            classify_sender_form("2348106356842@s.whatsapp.net"),
            SenderForm::Pn
        );
        assert_eq!(classify_sender_form("123@lid"), SenderForm::Lid);
        assert_eq!(classify_sender_form(""), SenderForm::Unknown);
    }
}
