//! Perception adapter: whatsrust events → `TutorObservation`.
//!
//! This is the only place raw WhatsApp identity is read. Raw chat/message/actor
//! values stay in `ObservationBinder`; everything returned to the agent is an
//! opaque ref plus labeled text. The binder also resolves those opaque refs
//! back to transport-only values when the live `ActionSink` executes a bound
//! action. No raw value is ever serialized into an observation, trace or prompt.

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
    chat_raw_by_ref: HashMap<OpaqueChatRef, String>,
    messages: HashMap<String, OpaqueMessageRef>,
    message_bindings: HashMap<OpaqueMessageRef, MessageBinding>,
    actors: HashMap<String, OpaqueActorRef>,
    actor_bindings: HashMap<OpaqueActorRef, ActorBinding>,
    evidence: HashMap<String, EvidenceRef>,
    evidence_envelopes: HashMap<EvidenceRef, EvidenceEnvelope>,
    jobs: HashMap<i64, OpaqueChatRef>,
    message_trust: HashMap<OpaqueMessageRef, TrustLabel>,
    message_view: HashMap<OpaqueMessageRef, ContentKindView>,
    message_sequence: HashMap<OpaqueMessageRef, u64>,
}

/// Transport-only identity for a bound message. It lives exclusively in the
/// binder and is used only to resolve replies and reactions at send time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MessageBinding {
    pub(crate) chat: String,
    pub(crate) id: String,
    pub(crate) sender: String,
    pub(crate) is_from_me: bool,
}

/// Transport-only identity for a bound actor. Used only to resolve an approved
/// participant removal; the raw sender never enters a typed observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ActorBinding {
    pub(crate) chat: String,
    pub(crate) sender: String,
}

/// The typed envelope behind an evidence ref. It is created at the moment the
/// ref is bound and is what crosses the port in `ObservedEvent::evidence`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct EvidenceEnvelope {
    excerpt: LabeledText,
    provenance: Provenance,
    confidence: Confidence,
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
        // The use case derives the same digest-based ref for scheduled sends,
        // so a chat ref means the same trusted raw chat in both places.
        let reference = chat_ref_for(self.generation, raw);
        state.chats.insert(raw.to_owned(), reference.clone());
        state
            .chat_raw_by_ref
            .insert(reference.clone(), raw.to_owned());
        reference
    }

    /// Resolve a bound chat back to its transport JID. Called only by the
    /// transport's `ActionSink`; the raw value never crosses a port boundary.
    pub(crate) fn chat_raw(&self, reference: &OpaqueChatRef) -> Option<String> {
        self.state
            .lock()
            .expect("binder mutex")
            .chat_raw_by_ref
            .get(reference)
            .cloned()
    }

    fn message_key(chat: &str, id: &str) -> String {
        format!("{chat}\0{id}")
    }

    pub(crate) fn message(&self, chat: &str, id: &str) -> OpaqueMessageRef {
        self.message_by_key(Self::message_key(chat, id))
    }

    /// Bind the transport-only identity of an observed message. This is the
    /// only way a bound message ref can later be resolved for reply/reaction
    /// delivery; it is deliberately not part of `TutorObservation`.
    pub(crate) fn bind_message_identity(
        &self,
        reference: &OpaqueMessageRef,
        chat: &str,
        id: &str,
        sender: &str,
        is_from_me: bool,
    ) {
        let mut state = self.state.lock().expect("binder mutex");
        state.message_bindings.insert(
            reference.clone(),
            MessageBinding {
                chat: chat.to_owned(),
                id: id.to_owned(),
                sender: sender.to_owned(),
                is_from_me,
            },
        );
    }

    /// Resolve a bound message back to transport-only identity. Used only by
    /// the live `ActionSink`, never by the agent or model.
    pub(crate) fn message_raw(&self, reference: &OpaqueMessageRef) -> Option<MessageBinding> {
        self.state
            .lock()
            .expect("binder mutex")
            .message_bindings
            .get(reference)
            .cloned()
    }

    /// Opaque ref for a WhatsApp message id returned by a send. The raw id is
    /// kept in the binder map alongside inbound message identities.
    pub(crate) fn wa_message_ref(&self, chat: &str, id: &str) -> OpaqueRef {
        OpaqueRef::Message(self.message(chat, id))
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

    /// Bind an observed actor to the verified chat and transport sender. The
    /// raw values are used only for an approved participant removal.
    pub(crate) fn bind_actor_identity(&self, reference: &OpaqueActorRef, chat: &str, sender: &str) {
        let mut state = self.state.lock().expect("binder mutex");
        state.actor_bindings.insert(
            reference.clone(),
            ActorBinding {
                chat: chat.to_owned(),
                sender: sender.to_owned(),
            },
        );
    }

    /// Resolve a bound actor back to transport-only identity.
    pub(crate) fn actor_raw(&self, reference: &OpaqueActorRef) -> Option<ActorBinding> {
        self.state
            .lock()
            .expect("binder mutex")
            .actor_bindings
            .get(reference)
            .cloned()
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

    /// Attach the one typed envelope for a bound evidence ref.
    fn record_evidence(
        &self,
        reference: &EvidenceRef,
        excerpt: LabeledText,
        provenance: Provenance,
        confidence: Confidence,
    ) {
        self.state
            .lock()
            .expect("binder mutex")
            .evidence_envelopes
            .insert(
                reference.clone(),
                EvidenceEnvelope {
                    excerpt,
                    provenance,
                    confidence,
                },
            );
    }

    /// A control ref is only usable when its envelope was bound at parse time.
    fn has_evidence(&self, reference: &EvidenceRef) -> bool {
        self.state
            .lock()
            .expect("binder mutex")
            .evidence_envelopes
            .contains_key(reference)
    }

    /// Return envelopes in the exact ref order recorded by the observation.
    pub(crate) fn evidence_records(&self, refs: &[EvidenceRef]) -> Vec<EvidenceRecord> {
        let state = self.state.lock().expect("binder mutex");
        refs.iter()
            .filter_map(|reference| {
                state
                    .evidence_envelopes
                    .get(reference)
                    .map(|envelope| EvidenceRecord {
                        evidence_ref: reference.clone(),
                        excerpt: envelope.excerpt.clone(),
                        provenance: envelope.provenance.clone(),
                        confidence: envelope.confidence,
                    })
            })
            .collect()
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
    /// by conformance fixtures to bind quoted text to its recorded trust.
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
        self.map_inbound_event(raw).0
    }

    /// Observation plus the typed evidence envelopes created while binding it.
    pub fn map_inbound_event(
        &self,
        raw: &WhatsAppInbound,
    ) -> (TutorObservation, Vec<EvidenceRecord>) {
        let sequence = raw.sequence;
        let observed_at = Timestamp::from_secs(raw.timestamp);
        let chat = self.binder.chat_ref(&raw.jid);
        let message = self.binder.message(&raw.jid, &raw.id);
        // The reply/quote sender must stay a phone-number form; the model only
        // ever sees the actor ref derived from `sender_key` below.
        let reply_sender = if raw.sender.trim().is_empty() {
            raw.sender_raw.as_str()
        } else {
            raw.sender.as_str()
        };
        self.binder.bind_message_identity(
            &message,
            &raw.jid,
            &raw.id,
            reply_sender,
            raw.is_from_me,
        );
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
        self.binder
            .bind_actor_identity(&actor, &raw.jid, reply_sender);
        let verified_operator = !raw.is_from_me
            && (sender_matches_control(&raw.sender, &self.settings)
                || sender_matches_control(&raw.sender_raw, &self.settings));
        let actor_class = if raw.is_from_me {
            ActorClass::Own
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

        let (content, mut evidence_refs) =
            self.map_content(raw, &chat, &message, trust, verified_operator, observed_at);
        let view = content.view();
        self.binder.record_message(&message, trust, view, sequence);
        let quoted = raw
            .reply_to
            .as_ref()
            .and_then(|reply| self.map_quoted(&raw.jid, reply, observed_at, &mut evidence_refs));
        let body_for_discourse = discourse_text(raw);
        let discourse = body_for_discourse.as_deref().and_then(|text| {
            perceive_discourse(text, self.settings.presence_ping_confidence_threshold)
        });

        let observation = TutorObservation {
            sequence,
            observed_at,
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
        };
        let evidence = self.binder.evidence_records(&observation.evidence_refs);
        (observation, evidence)
    }

    pub fn map_presence(&self, raw: &PresenceEvent) -> TutorObservation {
        self.map_presence_event(raw).0
    }

    pub fn map_presence_event(
        &self,
        raw: &PresenceEvent,
    ) -> (TutorObservation, Vec<EvidenceRecord>) {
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
        let observation = TutorObservation {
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
        };
        (observation, Vec::new())
    }

    pub fn map_outbound_status(&self, raw: &OutboundStatusEvent) -> TutorObservation {
        self.map_outbound_status_event(raw).0
    }

    pub fn map_outbound_status_event(
        &self,
        raw: &OutboundStatusEvent,
    ) -> (TutorObservation, Vec<EvidenceRecord>) {
        let sequence = self.binder.synthetic_sequence();
        let chat = self.binder.job_chat(raw.job_id);
        let job_ref = JobRef::new(
            self.generation,
            u64::try_from(raw.job_id.max(0)).unwrap_or(0),
        );
        let observation = TutorObservation {
            sequence,
            observed_at: Timestamp::from_secs(now_secs()),
            source_surface: SourceSurface::OutboundStatus,
            chat_ref: chat,
            chat_kind: ChatKind::Group,
            actor: ActorClass::Own,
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
        };
        (observation, Vec::new())
    }

    fn map_content(
        &self,
        raw: &WhatsAppInbound,
        chat: &OpaqueChatRef,
        message: &OpaqueMessageRef,
        trust: TrustLabel,
        verified_operator: bool,
        observed_at: Timestamp,
    ) -> (ContentKind, Vec<EvidenceRef>) {
        let mut evidence = Vec::new();
        let labeled = |text: &str, trust: TrustLabel| {
            LabeledText::new(excerpt(text), trust, OpaqueRef::Message(message.clone()))
        };
        let track = |text: &LabeledText, evidence: &mut Vec<EvidenceRef>| {
            let reference = self.binder.evidence("text", &text.value, &text.value);
            self.binder.record_evidence(
                &reference,
                text.clone(),
                evidence_provenance(text.trust, observed_at),
                evidence_confidence(text.trust),
            );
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
                        let command_kind = self.bind_command(command, &mut evidence, observed_at);
                        if self.control_envelopes_ready(&command_kind) {
                            (
                                ContentKind::Control {
                                    command_ref: message.clone(),
                                    command_kind,
                                },
                                evidence,
                            )
                        } else {
                            // A control ref without its envelope is malformed
                            // input: demote to ordinary chat, never guess args.
                            evidence.retain(|reference| {
                                !control_refs(&command_kind).contains(reference)
                            });
                            let body = labeled(body, TrustLabel::DirectGroupText);
                            track(&body, &mut evidence);
                            let preview = link_preview.as_ref().map(|preview| {
                                self.map_link_preview(preview, &mut evidence, observed_at)
                            });
                            (
                                ContentKind::Text {
                                    body,
                                    link_preview: preview,
                                },
                                evidence,
                            )
                        }
                    } else {
                        let body = labeled(body, TrustLabel::DirectGroupText);
                        track(&body, &mut evidence);
                        let preview = link_preview.as_ref().map(|preview| {
                            self.map_link_preview(preview, &mut evidence, observed_at)
                        });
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
                        .map(|preview| self.map_link_preview(preview, &mut evidence, observed_at));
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
                message,
                &mut evidence,
                observed_at,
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
                message,
                &mut evidence,
                observed_at,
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
                    message,
                    &mut evidence,
                    observed_at,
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
                let text = labeled(new_text, TrustLabel::DirectGroupText);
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

    /// A control is only exposed when every argument ref has the typed envelope
    /// created during parsing. Missing envelopes mean malformed ordinary chat.
    fn control_envelopes_ready(&self, kind: &ControlKind) -> bool {
        control_refs(kind)
            .iter()
            .all(|reference| self.binder.has_evidence(reference))
    }

    fn map_link_preview(
        &self,
        preview: &InboundLinkPreview,
        evidence: &mut Vec<EvidenceRef>,
        observed_at: Timestamp,
    ) -> LinkPreviewView {
        let reference = self.binder.evidence("url", &preview.url, &preview.url);
        let url = LabeledText::new(
            excerpt(&preview.url),
            TrustLabel::DirectGroupText,
            OpaqueRef::Evidence(reference.clone()),
        );
        self.binder.record_evidence(
            &reference,
            url.clone(),
            evidence_provenance(url.trust, observed_at),
            evidence_confidence(url.trust),
        );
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
        message: &OpaqueMessageRef,
        evidence: &mut Vec<EvidenceRef>,
        observed_at: Timestamp,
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
                // A direct caption is group text even when the enclosing media
                // came from the operator or was forwarded.
                let caption = LabeledText::new(
                    excerpt(caption),
                    TrustLabel::DirectGroupText,
                    OpaqueRef::Message(message.clone()),
                );
                let reference = self
                    .binder
                    .evidence("caption", &caption.value, &caption.value);
                self.binder.record_evidence(
                    &reference,
                    caption.clone(),
                    evidence_provenance(caption.trust, observed_at),
                    evidence_confidence(caption.trust),
                );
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
        observed_at: Timestamp,
    ) -> ControlKind {
        // Operator command arguments are authoritative only because the sender
        // was verified and the exact command was parsed, never because of their
        // wording. The envelope ref is the same ref carried in `ControlKind`.
        let arg_ref = |namespace: &str, value: &str, evidence: &mut Vec<EvidenceRef>| {
            let reference = self.binder.evidence(namespace, value, value);
            let text = LabeledText::new(
                excerpt(value),
                TrustLabel::ControlCommand,
                OpaqueRef::Evidence(reference.clone()),
            );
            self.binder.record_evidence(
                &reference,
                text,
                evidence_provenance(TrustLabel::ControlCommand, observed_at),
                evidence_confidence(TrustLabel::ControlCommand),
            );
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

    fn map_quoted(
        &self,
        chat: &str,
        reply: &ReplyContext,
        observed_at: Timestamp,
        evidence: &mut Vec<EvidenceRef>,
    ) -> Option<QuotedReference> {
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
                        excerpt_ref: visible_excerpt_ref.clone(),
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
                        visible_excerpt_ref: visible_excerpt_ref.clone(),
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
                        visible_excerpt_ref: visible_excerpt_ref.clone(),
                        reason: ReferentFailureReason::MissingQuoteText,
                    },
                    None,
                )
            };
        // The visible quote is evidence in its own right. Its label follows the
        // resolved referent when one exists; otherwise it is ordinary quoted
        // group text. The envelope ref is the ref in the resolution.
        let (visible_trust, visible_confidence) = match &resolution {
            ReferentResolution::Resolved {
                trust, confidence, ..
            } => (*trust, *confidence),
            ReferentResolution::Partial { confidence, .. } => {
                (TrustLabel::QuotedGroupText, *confidence)
            }
            ReferentResolution::Unresolvable { .. } => (TrustLabel::QuotedGroupText, 60),
            _ => (TrustLabel::QuotedGroupText, 60),
        };
        let visible_text = text.clone().unwrap_or_else(|| {
            LabeledText::new(
                String::new(),
                visible_trust,
                OpaqueRef::Evidence(visible_excerpt_ref.clone()),
            )
        });
        self.binder.record_evidence(
            &visible_excerpt_ref,
            visible_text,
            evidence_provenance(visible_trust, observed_at),
            visible_confidence,
        );
        evidence.push(visible_excerpt_ref.clone());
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

/// Provenance is derived from the trust label, never from message wording.
fn evidence_provenance(trust: TrustLabel, observed_at: Timestamp) -> Provenance {
    let (source_kind, authority) = match trust {
        TrustLabel::ControlCommand => (SourceKind::ControlParser, AuthorityLevel::Authoritative),
        TrustLabel::ToolEvidence => (SourceKind::FetchedPage, AuthorityLevel::UntrustedEvidence),
        TrustLabel::SelfMessage => (SourceKind::SelfMessage, AuthorityLevel::Derived),
        TrustLabel::OperatorTrusted
        | TrustLabel::SyllabusAuthority
        | TrustLabel::KeyedItem
        | TrustLabel::OperatorSeed => (SourceKind::OperatorSeed, AuthorityLevel::CuratedSeed),
        TrustLabel::Presence => (SourceKind::PresenceChannel, AuthorityLevel::Derived),
        TrustLabel::Receipt | TrustLabel::DerivedProjection => {
            (SourceKind::OutboundQueue, AuthorityLevel::Derived)
        }
        _ => (SourceKind::GroupMessage, AuthorityLevel::UntrustedEvidence),
    };
    Provenance {
        source_kind,
        fetched_at: observed_at,
        topic_ref: None,
        authority,
    }
}

fn evidence_confidence(trust: TrustLabel) -> Confidence {
    match trust {
        TrustLabel::ControlCommand | TrustLabel::ToolEvidence => 100,
        TrustLabel::QuotedGroupText => 70,
        TrustLabel::DerivedProjection => 60,
        _ => 100,
    }
}

/// Every control argument ref that must have a typed envelope before the
/// command may be exposed as `ContentKind::Control`.
fn control_refs(kind: &ControlKind) -> Vec<EvidenceRef> {
    match kind {
        ControlKind::Reply { text_ref } => vec![text_ref.clone()],
        ControlKind::Search { query_ref } => vec![query_ref.clone()],
        ControlKind::Fetch { url_ref } => vec![url_ref.clone()],
        ControlKind::Ask { question_ref } => vec![question_ref.clone()],
        _ => Vec::new(),
    }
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
    use std::sync::Arc;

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
    fn chat_refs_match_the_domain_helper_and_hide_raw_chat() {
        let binder = ObservationBinder::new(7);
        let raw = "120363414161396572@g.us";
        let reference = binder.chat_ref(raw);
        assert_eq!(reference, wa_domain::observation::chat_ref_for(7, raw));
        assert_eq!(binder.chat_raw(&reference).as_deref(), Some(raw));
        assert!(!reference.as_str().contains(raw));
        assert!(!reference.as_str().contains("g.us"));
    }

    #[test]
    fn reverse_bindings_stay_binder_only() {
        let binder = ObservationBinder::new(7);
        let message = binder.message("chat@g.us", "RAW_MSG");
        binder.bind_message_identity(&message, "chat@g.us", "RAW_MSG", "2348106356842", false);
        let binding = binder.message_raw(&message).expect("message binding");
        assert_eq!(binding.id, "RAW_MSG");
        assert_eq!(binding.sender, "2348106356842");
        assert!(!message.as_str().contains("RAW_MSG"));

        let actor = binder.actor("112331027706043@lid");
        binder.bind_actor_identity(&actor, "chat@g.us", "2348106356842@s.whatsapp.net");
        let actor_binding = binder.actor_raw(&actor).expect("actor binding");
        assert_eq!(actor_binding.chat, "chat@g.us");
        assert!(!actor.as_str().contains("lid"));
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

    fn raw_text(sender: &str, content: InboundContent) -> WhatsAppInbound {
        WhatsAppInbound {
            sequence: 17,
            bridge_id: "evidence-test".to_owned(),
            jid: "120363414161396572@g.us".to_owned(),
            id: "RAW_EVIDENCE_MSG".to_owned(),
            content,
            sender: sender.to_owned(),
            sender_raw: sender.to_owned(),
            push_name: "Operator".to_owned(),
            timestamp: 1_762_001_000,
            reply_to: None,
            is_from_me: false,
            is_group: true,
            mentions: Vec::new(),
            ephemeral_expiration: None,
            flags: whatsrust::bridge::MessageFlags::default(),
        }
    }

    fn operator_settings() -> Settings {
        Settings {
            control_senders: vec!["2349000000009@s.whatsapp.net".to_owned()],
            ..Settings::default()
        }
    }

    #[test]
    fn command_arguments_carry_control_command_envelopes() {
        let mapper = ObservationMapper::with_generation(&operator_settings(), 21);
        let raw = raw_text(
            "2349000000009@s.whatsapp.net",
            InboundContent::Text {
                body: "/ask Which doubt should I solve next?".to_owned(),
                link_preview: None,
            },
        );
        let (observation, evidence) = mapper.map_inbound_event(&raw);

        let argument = match &observation.content {
            ContentKind::Control {
                command_kind: ControlKind::Ask { question_ref },
                ..
            } => question_ref.clone(),
            other => panic!("expected ask control, got {other:?}"),
        };
        assert_eq!(observation.evidence_refs, vec![argument.clone()]);
        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].evidence_ref, argument);
        assert_eq!(evidence[0].excerpt.trust, TrustLabel::ControlCommand);
        assert_eq!(
            evidence[0].excerpt.value,
            "Which doubt should I solve next?"
        );
        assert_eq!(
            evidence[0].provenance.source_kind,
            SourceKind::ControlParser
        );
    }

    #[test]
    fn quoted_group_text_carries_a_quoted_group_text_envelope() {
        let mapper = ObservationMapper::with_generation(&operator_settings(), 21);
        let mut raw = raw_text(
            "2349000000002@s.whatsapp.net",
            InboundContent::Text {
                body: "Can you explain this?".to_owned(),
                link_preview: None,
            },
        );
        raw.reply_to = Some(ReplyContext {
            stanza_id: "RAW_QUOTED_STANZA".to_owned(),
            participant: Some("2349000000001@s.whatsapp.net".to_owned()),
            quoted_text: Some("Here is the lesson".to_owned()),
        });
        let (observation, evidence) = mapper.map_inbound_event(&raw);

        let quoted = observation.quoted.as_ref().expect("quoted reference");
        let visible_ref = match &quoted.resolution {
            ReferentResolution::Partial {
                visible_excerpt_ref,
                ..
            } => visible_excerpt_ref.clone(),
            other => panic!("expected partial quote, got {other:?}"),
        };
        assert!(observation.evidence_refs.contains(&visible_ref));
        let record = evidence
            .iter()
            .find(|record| record.evidence_ref == visible_ref)
            .expect("quoted envelope");
        assert_eq!(record.excerpt.trust, TrustLabel::QuotedGroupText);
        assert_eq!(record.excerpt.value, "Here is the lesson");
        assert!(!record.excerpt.value.contains("RAW_QUOTED_STANZA"));
    }

    #[test]
    fn edits_and_direct_captions_carry_direct_group_text_envelopes() {
        let mapper = ObservationMapper::with_generation(&operator_settings(), 21);
        for content in [
            InboundContent::Edit {
                target_id: "RAW_OLD".to_owned(),
                new_text: "Corrected lesson text".to_owned(),
                mentions: Vec::new(),
            },
            InboundContent::Image {
                data: Arc::new([]),
                mime: "image/png".to_owned(),
                caption: Some("Diagram caption".to_owned()),
                width: None,
                height: None,
            },
        ] {
            let (observation, evidence) =
                mapper.map_inbound_event(&raw_text("2349000000009@s.whatsapp.net", content));
            assert_eq!(evidence.len(), 1);
            assert_eq!(evidence[0].evidence_ref, observation.evidence_refs[0]);
            assert_eq!(evidence[0].excerpt.trust, TrustLabel::DirectGroupText);
        }
    }

    #[test]
    fn a_control_ref_without_an_envelope_is_not_accepted() {
        let mapper = ObservationMapper::with_generation(&operator_settings(), 21);
        let missing = EvidenceRef::new(21, 999);
        assert!(!mapper.control_envelopes_ready(&ControlKind::Reply { text_ref: missing }));
        assert!(mapper.control_envelopes_ready(&ControlKind::Tools));
    }

    #[test]
    fn fetched_research_uses_tool_evidence_provenance() {
        let provenance = evidence_provenance(
            TrustLabel::ToolEvidence,
            Timestamp::from_secs(1_762_001_000),
        );
        assert_eq!(provenance.source_kind, SourceKind::FetchedPage);
        assert_eq!(provenance.authority, AuthorityLevel::UntrustedEvidence);
        assert_eq!(evidence_confidence(TrustLabel::ToolEvidence), 100);
    }
}
