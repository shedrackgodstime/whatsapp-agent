use async_trait::async_trait;

use crate::domain::{
    AgentConfig, ChannelAccount, ChannelConfig, ControlChangeEvent, ControlStatus,
    McpServerConfig, Model, NewRoomMessage, Provider, Room, RoomMessage, RoomSession, Schedule,
    Skill, Topic,
};
use crate::error::CoreError;

/// Persistence port for reading and mutating control-plane state.
#[async_trait]
pub trait ControlStore: Send + Sync {
    async fn status(&self) -> Result<ControlStatus, CoreError>;

    async fn list_providers(&self) -> Result<Vec<Provider>, CoreError>;
    async fn upsert_provider(&self, provider: Provider) -> Result<Provider, CoreError>;
    async fn delete_provider(&self, id: &str) -> Result<(), CoreError>;

    async fn list_models(&self) -> Result<Vec<Model>, CoreError>;
    async fn upsert_model(&self, model: Model) -> Result<Model, CoreError>;
    async fn delete_model(&self, id: &str) -> Result<(), CoreError>;

    async fn list_skills(&self) -> Result<Vec<Skill>, CoreError>;
    async fn upsert_skill(&self, skill: Skill) -> Result<Skill, CoreError>;
    async fn delete_skill(&self, id: &str) -> Result<(), CoreError>;

    async fn list_topics(&self) -> Result<Vec<Topic>, CoreError>;
    async fn upsert_topic(&self, topic: Topic) -> Result<Topic, CoreError>;
    async fn delete_topic(&self, id: &str) -> Result<(), CoreError>;

    async fn list_rooms(&self) -> Result<Vec<Room>, CoreError>;
    async fn upsert_room(&self, room: Room) -> Result<Room, CoreError>;
    async fn delete_room(&self, id: &str) -> Result<(), CoreError>;

    async fn get_agent_config(&self) -> Result<AgentConfig, CoreError>;
    async fn set_agent_config(&self, config: AgentConfig) -> Result<AgentConfig, CoreError>;

    async fn get_channel_config(&self, channel: &str) -> Result<ChannelConfig, CoreError>;
    async fn set_channel_config(&self, config: ChannelConfig) -> Result<ChannelConfig, CoreError>;

    async fn list_mcp_servers(&self) -> Result<Vec<McpServerConfig>, CoreError>;
    async fn upsert_mcp_server(&self, server: McpServerConfig) -> Result<McpServerConfig, CoreError>;
    async fn delete_mcp_server(&self, id: &str) -> Result<(), CoreError>;

    async fn list_schedules(&self) -> Result<Vec<Schedule>, CoreError>;
    async fn upsert_schedule(&self, schedule: Schedule) -> Result<Schedule, CoreError>;
    async fn delete_schedule(&self, id: &str) -> Result<(), CoreError>;

    async fn list_channel_accounts(&self) -> Result<Vec<ChannelAccount>, CoreError>;
    async fn upsert_channel_account(
        &self,
        account: ChannelAccount,
    ) -> Result<ChannelAccount, CoreError>;
    async fn delete_channel_account(&self, id: &str) -> Result<(), CoreError>;
}

/// Notification port for broadcasting control-plane updates to external consumers.
#[async_trait]
pub trait ChangeNotifier: Send + Sync {
    async fn notify(&self, event: ControlChangeEvent) -> Result<(), CoreError>;
}

/// Persistence port for room-scoped chat history and active tutoring session state.
#[async_trait]
pub trait RoomMemoryStore: Send + Sync {
    async fn append_room_message(&self, msg: NewRoomMessage) -> Result<RoomMessage, CoreError>;
    async fn recent_room_messages(
        &self,
        room_id: &str,
        limit: usize,
    ) -> Result<Vec<RoomMessage>, CoreError>;
    async fn room_messages_page(
        &self,
        room_id: &str,
        before_id: Option<i64>,
        limit: usize,
    ) -> Result<Vec<RoomMessage>, CoreError>;
    async fn room_messages_since(
        &self,
        room_id: &str,
        created_after_epoch_ms: i64,
    ) -> Result<Vec<RoomMessage>, CoreError>;
    async fn get_room_session(&self, room_id: &str) -> Result<Option<RoomSession>, CoreError>;
    async fn upsert_room_session(&self, session: RoomSession) -> Result<RoomSession, CoreError>;
}
