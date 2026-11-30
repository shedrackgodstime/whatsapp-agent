use std::sync::Arc;

use crate::domain::{
    AgentConfig, ChannelAccount, ChannelConfig, ControlChangeEvent, ControlStatus,
    McpServerConfig, McpTransportKind, Model, Provider, Room, Schedule, Skill, Topic,
    TopicSelection,
};
use crate::error::CoreError;
use crate::ports::{ChangeNotifier, ControlStore};

/// Transport-agnostic control-plane service orchestrating domain operations over ports.
#[derive(Clone)]
pub struct ControlService {
    store: Arc<dyn ControlStore>,
    notifier: Arc<dyn ChangeNotifier>,
}

impl ControlService {
    /// Creates a new `ControlService` backed by the provided store and notifier ports.
    pub fn new(store: Arc<dyn ControlStore>, notifier: Arc<dyn ChangeNotifier>) -> Self {
        Self { store, notifier }
    }

    /// Returns the current control-plane status summary.
    pub async fn status(&self) -> Result<ControlStatus, CoreError> {
        self.store.status().await
    }

    pub async fn list_providers(&self) -> Result<Vec<Provider>, CoreError> {
        self.store.list_providers().await
    }

    pub async fn upsert_provider(&self, provider: Provider) -> Result<Provider, CoreError> {
        require_non_empty("provider.id", &provider.id)?;
        require_non_empty("provider.name", &provider.name)?;
        require_non_empty("provider.kind", &provider.kind)?;

        let saved = self.store.upsert_provider(provider).await?;
        self.notifier.notify(ControlChangeEvent::ProvidersUpdated).await?;
        Ok(saved)
    }

    pub async fn delete_provider(&self, id: &str) -> Result<(), CoreError> {
        require_non_empty("provider.id", id)?;
        self.store.delete_provider(id).await?;
        self.notifier.notify(ControlChangeEvent::ProvidersUpdated).await
    }

    pub async fn list_models(&self) -> Result<Vec<Model>, CoreError> {
        self.store.list_models().await
    }

    pub async fn upsert_model(&self, model: Model) -> Result<Model, CoreError> {
        require_non_empty("model.id", &model.id)?;
        require_non_empty("model.provider_id", &model.provider_id)?;
        require_non_empty("model.model_name", &model.model_name)?;

        let saved = self.store.upsert_model(model).await?;
        self.notifier.notify(ControlChangeEvent::ModelsUpdated).await?;
        Ok(saved)
    }

    pub async fn delete_model(&self, id: &str) -> Result<(), CoreError> {
        require_non_empty("model.id", id)?;
        self.store.delete_model(id).await?;
        self.notifier.notify(ControlChangeEvent::ModelsUpdated).await
    }

    pub async fn list_skills(&self) -> Result<Vec<Skill>, CoreError> {
        self.store.list_skills().await
    }

    pub async fn upsert_skill(&self, skill: Skill) -> Result<Skill, CoreError> {
        require_non_empty("skill.id", &skill.id)?;
        require_non_empty("skill.name", &skill.name)?;

        let saved = self.store.upsert_skill(skill).await?;
        self.notifier.notify(ControlChangeEvent::SkillsUpdated).await?;
        Ok(saved)
    }

    pub async fn delete_skill(&self, id: &str) -> Result<(), CoreError> {
        require_non_empty("skill.id", id)?;
        self.store.delete_skill(id).await?;
        self.notifier.notify(ControlChangeEvent::SkillsUpdated).await
    }

    pub async fn list_topics(&self) -> Result<Vec<Topic>, CoreError> {
        self.store.list_topics().await
    }

    pub async fn upsert_topic(&self, topic: Topic) -> Result<Topic, CoreError> {
        require_non_empty("topic.id", &topic.id)?;
        require_non_empty("topic.name", &topic.name)?;
        require_non_empty("topic.subject", &topic.subject)?;

        let saved = self.store.upsert_topic(topic).await?;
        self.notifier.notify(ControlChangeEvent::TopicsUpdated).await?;
        Ok(saved)
    }

    pub async fn delete_topic(&self, id: &str) -> Result<(), CoreError> {
        require_non_empty("topic.id", id)?;
        self.store.delete_topic(id).await?;
        self.notifier.notify(ControlChangeEvent::TopicsUpdated).await
    }

    pub async fn list_rooms(&self) -> Result<Vec<Room>, CoreError> {
        self.store.list_rooms().await
    }

    pub async fn upsert_room(&self, room: Room) -> Result<Room, CoreError> {
        require_non_empty("room.id", &room.id)?;
        require_non_empty("room.channel", &room.channel)?;
        require_non_empty("room.external_id", &room.external_id)?;
        require_non_empty("room.name", &room.name)?;

        let saved = self.store.upsert_room(room).await?;
        self.notifier.notify(ControlChangeEvent::RoomsUpdated).await?;
        Ok(saved)
    }

    pub async fn delete_room(&self, id: &str) -> Result<(), CoreError> {
        require_non_empty("room.id", id)?;
        self.store.delete_room(id).await?;
        self.notifier.notify(ControlChangeEvent::RoomsUpdated).await
    }

    pub async fn get_agent_config(&self) -> Result<AgentConfig, CoreError> {
        self.store.get_agent_config().await
    }

    pub async fn set_agent_config(&self, config: AgentConfig) -> Result<AgentConfig, CoreError> {
        if config.max_actions_per_turn == 0 {
            return Err(CoreError::InvalidInput(
                "agent_config.max_actions_per_turn must be at least 1".into(),
            ));
        }
        let saved = self.store.set_agent_config(config).await?;
        self.notifier
            .notify(ControlChangeEvent::AgentConfigUpdated)
            .await?;
        Ok(saved)
    }

    pub async fn get_channel_config(&self, channel: &str) -> Result<ChannelConfig, CoreError> {
        require_non_empty("channel", channel)?;
        self.store.get_channel_config(channel).await
    }

    pub async fn set_channel_config(&self, config: ChannelConfig) -> Result<ChannelConfig, CoreError> {
        require_non_empty("channel_config.channel", &config.channel)?;
        if config.debounce_ms > 60_000 {
            return Err(CoreError::InvalidInput(
                "channel_config.debounce_ms must be between 0 and 60000".into(),
            ));
        }
        let saved = self.store.set_channel_config(config).await?;
        self.notifier
            .notify(ControlChangeEvent::ChannelConfigUpdated)
            .await?;
        Ok(saved)
    }

    pub async fn list_mcp_servers(&self) -> Result<Vec<McpServerConfig>, CoreError> {
        self.store.list_mcp_servers().await
    }

    pub async fn upsert_mcp_server(
        &self,
        server: McpServerConfig,
    ) -> Result<McpServerConfig, CoreError> {
        require_non_empty("mcp.id", &server.id)?;
        require_non_empty("mcp.name", &server.name)?;
        match server.transport {
            McpTransportKind::Http => {
                let url = server.url.as_deref().unwrap_or("");
                require_non_empty("mcp.url", url)?;
            }
            McpTransportKind::Stdio => {
                let cmd = server.command.as_deref().unwrap_or("");
                require_non_empty("mcp.command", cmd)?;
            }
        }
        let saved = self.store.upsert_mcp_server(server).await?;
        self.notifier
            .notify(ControlChangeEvent::McpServersUpdated)
            .await?;
        Ok(saved)
    }

    pub async fn delete_mcp_server(&self, id: &str) -> Result<(), CoreError> {
        require_non_empty("mcp.id", id)?;
        self.store.delete_mcp_server(id).await?;
        self.notifier
            .notify(ControlChangeEvent::McpServersUpdated)
            .await
    }

    pub async fn list_schedules(&self) -> Result<Vec<Schedule>, CoreError> {
        self.store.list_schedules().await
    }

    pub async fn upsert_schedule(&self, schedule: Schedule) -> Result<Schedule, CoreError> {
        require_non_empty("schedule.id", &schedule.id)?;
        require_non_empty("schedule.room_id", &schedule.room_id)?;
        require_non_empty("schedule.topic_ref", &schedule.topic_ref)?;
        match &schedule.topic_selection {
            Some(TopicSelection::Catalog {
                exam_code,
                subject_slug,
                topic_slug,
                subtopic_slug,
            }) => {
                require_non_empty("schedule.topic_selection.exam_code", exam_code)?;
                require_non_empty("schedule.topic_selection.subject_slug", subject_slug)?;
                require_non_empty("schedule.topic_selection.topic_slug", topic_slug)?;
                if let Some(subtopic_slug) = subtopic_slug {
                    require_non_empty(
                        "schedule.topic_selection.subtopic_slug",
                        subtopic_slug,
                    )?;
                }
            }
            Some(TopicSelection::Saved { topic_id }) => {
                require_non_empty("schedule.topic_selection.topic_id", topic_id)?;
            }
            None => {}
        }
        if schedule.interval_minutes == 0 {
            return Err(CoreError::InvalidInput(
                "schedule.interval_minutes must be at least 1".into(),
            ));
        }
        let saved = self.store.upsert_schedule(schedule).await?;
        self.notifier
            .notify(ControlChangeEvent::SchedulesUpdated)
            .await?;
        Ok(saved)
    }

    pub async fn delete_schedule(&self, id: &str) -> Result<(), CoreError> {
        require_non_empty("schedule.id", id)?;
        self.store.delete_schedule(id).await?;
        self.notifier
            .notify(ControlChangeEvent::SchedulesUpdated)
            .await
    }

    pub async fn list_channel_accounts(&self) -> Result<Vec<ChannelAccount>, CoreError> {
        self.store.list_channel_accounts().await
    }

    pub async fn upsert_channel_account(
        &self,
        account: ChannelAccount,
    ) -> Result<ChannelAccount, CoreError> {
        require_non_empty("account.id", &account.id)?;
        require_non_empty("account.channel_type", &account.channel_type)?;
        require_non_empty("account.label", &account.label)?;
        require_non_empty("account.session_db", &account.session_db)?;
        let saved = self.store.upsert_channel_account(account).await?;
        self.notifier
            .notify(ControlChangeEvent::ChannelAccountsUpdated)
            .await?;
        Ok(saved)
    }

    pub async fn delete_channel_account(&self, id: &str) -> Result<(), CoreError> {
        require_non_empty("account.id", id)?;
        self.store.delete_channel_account(id).await?;
        self.notifier
            .notify(ControlChangeEvent::ChannelAccountsUpdated)
            .await
    }
}

fn require_non_empty(field: &str, value: &str) -> Result<(), CoreError> {
    if value.trim().is_empty() {
        return Err(CoreError::InvalidInput(format!("{field} cannot be empty")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use crate::domain::InteractionMode;
    use super::*;
    use crate::domain::RoomKind;

    #[derive(Default)]
    struct StubStore {
        status: ControlStatus,
        providers: Mutex<Vec<Provider>>,
    }

    #[async_trait::async_trait]
    impl ControlStore for StubStore {
        async fn status(&self) -> Result<ControlStatus, CoreError> {
            Ok(self.status.clone())
        }

        async fn list_providers(&self) -> Result<Vec<Provider>, CoreError> {
            Ok(self.providers.lock().unwrap().clone())
        }

        async fn upsert_provider(&self, provider: Provider) -> Result<Provider, CoreError> {
            let mut guard = self.providers.lock().unwrap();
            guard.retain(|p| p.id != provider.id);
            guard.push(provider.clone());
            Ok(provider)
        }

        async fn delete_provider(&self, id: &str) -> Result<(), CoreError> {
            let mut guard = self.providers.lock().unwrap();
            let before = guard.len();
            guard.retain(|p| p.id != id);
            if guard.len() == before {
                return Err(CoreError::NotFound(format!("provider {id}")));
            }
            Ok(())
        }

        async fn list_models(&self) -> Result<Vec<Model>, CoreError> {
            Ok(vec![])
        }
        async fn upsert_model(&self, model: Model) -> Result<Model, CoreError> {
            Ok(model)
        }
        async fn delete_model(&self, _id: &str) -> Result<(), CoreError> {
            Ok(())
        }
        async fn list_skills(&self) -> Result<Vec<Skill>, CoreError> {
            Ok(vec![])
        }
        async fn upsert_skill(&self, skill: Skill) -> Result<Skill, CoreError> {
            Ok(skill)
        }
        async fn delete_skill(&self, _id: &str) -> Result<(), CoreError> {
            Ok(())
        }
        async fn list_topics(&self) -> Result<Vec<Topic>, CoreError> {
            Ok(vec![])
        }
        async fn upsert_topic(&self, topic: Topic) -> Result<Topic, CoreError> {
            Ok(topic)
        }
        async fn delete_topic(&self, _id: &str) -> Result<(), CoreError> {
            Ok(())
        }
        async fn list_rooms(&self) -> Result<Vec<Room>, CoreError> {
            Ok(vec![])
        }
        async fn upsert_room(&self, room: Room) -> Result<Room, CoreError> {
            Ok(room)
        }
        async fn delete_room(&self, _id: &str) -> Result<(), CoreError> {
            Ok(())
        }
        async fn get_agent_config(&self) -> Result<AgentConfig, CoreError> {
            Ok(AgentConfig::default())
        }
        async fn set_agent_config(&self, config: AgentConfig) -> Result<AgentConfig, CoreError> {
            Ok(config)
        }
        async fn get_channel_config(&self, channel: &str) -> Result<ChannelConfig, CoreError> {
            Ok(ChannelConfig::default_for(channel))
        }
        async fn set_channel_config(
            &self,
            config: ChannelConfig,
        ) -> Result<ChannelConfig, CoreError> {
            Ok(config)
        }
        async fn list_mcp_servers(&self) -> Result<Vec<McpServerConfig>, CoreError> {
            Ok(vec![])
        }
        async fn upsert_mcp_server(
            &self,
            server: McpServerConfig,
        ) -> Result<McpServerConfig, CoreError> {
            Ok(server)
        }
        async fn delete_mcp_server(&self, _id: &str) -> Result<(), CoreError> {
            Ok(())
        }
        async fn list_schedules(&self) -> Result<Vec<Schedule>, CoreError> {
            Ok(vec![])
        }
        async fn upsert_schedule(&self, schedule: Schedule) -> Result<Schedule, CoreError> {
            Ok(schedule)
        }
        async fn delete_schedule(&self, _id: &str) -> Result<(), CoreError> {
            Ok(())
        }
        async fn list_channel_accounts(&self) -> Result<Vec<ChannelAccount>, CoreError> {
            Ok(vec![])
        }
        async fn upsert_channel_account(
            &self,
            account: ChannelAccount,
        ) -> Result<ChannelAccount, CoreError> {
            Ok(account)
        }
        async fn delete_channel_account(&self, _id: &str) -> Result<(), CoreError> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct RecordingNotifier {
        events: Mutex<Vec<ControlChangeEvent>>,
    }

    #[async_trait::async_trait]
    impl ChangeNotifier for RecordingNotifier {
        async fn notify(&self, event: ControlChangeEvent) -> Result<(), CoreError> {
            self.events.lock().unwrap().push(event);
            Ok(())
        }
    }

    #[tokio::test]
    async fn rejects_empty_provider_id() {
        let service = ControlService::new(
            Arc::new(StubStore::default()),
            Arc::new(RecordingNotifier::default()),
        );
        let err = service
            .upsert_provider(Provider {
                id: "   ".into(),
                name: "OpenAI".into(),
                kind: "openai".into(),
                base_url: None,
                api_key_env: None,
                api_key: None,
                enabled: true,
            })
            .await
            .unwrap_err();

        assert!(matches!(err, CoreError::InvalidInput(_)));
    }

    #[tokio::test]
    async fn emits_event_on_room_upsert() {
        let notifier = Arc::new(RecordingNotifier::default());
        let service = ControlService::new(Arc::new(StubStore::default()), notifier.clone());

        service
            .upsert_room(Room {
                id: "sci-1".into(),
                channel: "whatsapp".into(),
                external_id: "123@g.us".into(),
                kind: RoomKind::Group,
                name: "JAMB Sciences".into(),
                subject_track: Some("sciences".into()),
                interaction_mode: InteractionMode::Interactive,
                model_id: None,
                custom_instructions: None,
                enabled: true,
            })
            .await
            .expect("room upsert should succeed");

        let events = notifier.events.lock().unwrap();
        assert_eq!(events.as_slice(), &[ControlChangeEvent::RoomsUpdated]);
    }
}
