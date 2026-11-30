use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::broadcast;
use whatsapp_agent_core::{Attachment, QuotedMessage, ReactionEvent, RoomKind};

/// Errors returned by a messaging channel adapter.
#[derive(Debug, Error)]
pub enum ChannelError {
    #[error("channel '{0}' is not connected")]
    NotConnected(String),

    #[error("channel '{0}' not found")]
    NotFound(String),

    #[error("invalid request: {0}")]
    InvalidRequest(String),

    #[error("failed to send over channel: {0}")]
    SendFailed(String),

    #[error("unsupported channel operation: {0}")]
    Unsupported(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryConfirmation {
    AcceptedByTransport,
    ServerAccepted,
    ServerRejected,
    Unconfirmed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryReceipt {
    pub message_id: Option<String>,
    pub confirmation: DeliveryConfirmation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Runtime connection/pairing state of a channel adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ChannelStatus {
    Disconnected,
    Connecting,
    PairingQr { qr_code: String },
    PairingCode { code: String },
    Connected { account: Option<String> },
    Error { message: String },
}

/// Optional parameters for linking a channel (e.g. phone-number pairing code).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkOptions {
    #[serde(default)]
    pub phone_number: Option<String>,
    #[serde(default)]
    pub custom_code: Option<String>,
}

/// Group or broadcast channel discovered on a linked messaging account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredRoom {
    pub channel: String,
    pub external_id: String,
    pub kind: RoomKind,
    pub name: String,
}

/// Request to join a group (via invite code/link) or channel (via JID/invite).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinRoomRequest {
    pub kind: RoomKind,
    pub target: String,
}

/// Result of joining a group or channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinedRoom {
    pub channel: String,
    pub external_id: String,
    pub kind: RoomKind,
    pub name: Option<String>,
}

/// Transport-agnostic inbound message or reaction from a group or broadcast channel.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChannelInbound {
    pub channel: String,
    pub external_room_id: String,
    pub room_kind: RoomKind,
    pub external_message_id: Option<String>,
    pub sender_name: String,
    #[serde(default)]
    pub sender_id: Option<String>,
    #[serde(default)]
    pub sender_is_admin: bool,
    pub content: String,
    pub reply_to: Option<QuotedMessage>,
    pub reaction: Option<ReactionEvent>,
    pub is_bot_mentioned: bool,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    /// Convenience flag set by adapters/detectors when content contains a URL/link.
    #[serde(default)]
    pub has_link: bool,
    /// Original transport timestamp (epoch ms) when known (e.g. history sync).
    #[serde(default)]
    pub timestamp_epoch_ms: Option<i64>,
}

/// Narrow messaging port implemented by every transport (WhatsApp, Telegram, Web, etc.).
#[async_trait]
pub trait Channel: Send + Sync {
    /// Unique identifier for this channel (e.g. `"whatsapp"`).
    fn channel_id(&self) -> &str;

    /// Sends a text message and reports the strongest available delivery confirmation.
    async fn send_reply(
        &self,
        external_room_id: &str,
        text: &str,
        reply_to_message_id: Option<&str>,
    ) -> Result<DeliveryReceipt, ChannelError>;

    /// Sends an emoji reaction to a specific message ID.
    async fn send_reaction(
        &self,
        external_room_id: &str,
        target_message_id: &str,
        emoji: &str,
    ) -> Result<(), ChannelError>;

    /// Sets typing/composing indicator when supported by the transport.
    async fn set_typing(&self, external_room_id: &str, typing: bool) -> Result<(), ChannelError> {
        let _ = (external_room_id, typing);
        Ok(())
    }

    /// Revokes/deletes a previously sent or received message when supported.
    ///
    /// `sender_id` is the transport-specific sender identifier (e.g. WhatsApp JID)
    /// and may be required for admin/moderation deletes of another user's message.
    async fn revoke_message(
        &self,
        external_room_id: &str,
        message_id: &str,
        sender_id: Option<&str>,
    ) -> Result<(), ChannelError> {
        let _ = (external_room_id, message_id, sender_id);
        Err(ChannelError::Unsupported(
            "message revoke/delete is not supported by this channel".to_string(),
        ))
    }
}

/// Lifecycle & room-discovery port exposed to the Control Center API.
#[async_trait]
pub trait ChannelController: Send + Sync {
    fn channel_id(&self) -> &str;
    async fn status(&self) -> ChannelStatus;
    async fn subscribe_status(&self) -> broadcast::Receiver<ChannelStatus>;
    async fn link(&self) -> Result<ChannelStatus, ChannelError>;
    async fn link_with_options(
        &self,
        _options: LinkOptions,
    ) -> Result<ChannelStatus, ChannelError> {
        self.link().await
    }
    async fn unlink(&self) -> Result<(), ChannelError>;
    async fn discover_rooms(&self) -> Result<Vec<DiscoveredRoom>, ChannelError>;
    async fn join_room(&self, req: JoinRoomRequest) -> Result<JoinedRoom, ChannelError>;

    /// Requests older message history from the transport when supported.
    /// Returns a transport-specific request/session id when available.
    async fn request_room_history(
        &self,
        _external_room_id: &str,
        _oldest_msg_id: &str,
        _oldest_msg_from_me: bool,
        _oldest_msg_timestamp_ms: i64,
        _count: u32,
    ) -> Result<String, ChannelError> {
        Err(ChannelError::Unsupported(
            "room history fetch is not supported by this channel".to_string(),
        ))
    }
}
