use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use whatsapp_agent_core::paths::{DEFAULT_CONTROL_DB, DEFAULT_WHATSAPP_SESSION_DB};
use whatsapp_agent_core::{
    ControlService, CoreError, InteractionMode, McpServerConfig, McpTransportKind, Model, Provider,
    QuotedMessage, ReactionEvent, Room, RoomKind, Schedule, Skill, Topic,
};

/// Thin CLI adapter for the whatsapp-agent control plane.
#[derive(Debug, Parser)]
#[command(
    name = "whatsapp-agent",
    version,
    about = "WhatsApp Agent control plane"
)]
pub struct Cli {
    /// Path to the embedded SQLite database file.
    #[arg(long, global = true, default_value = DEFAULT_CONTROL_DB)]
    pub db: String,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Display current control-plane status.
    Status {
        /// Output status as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Manage LLM/service providers.
    Provider {
        #[command(subcommand)]
        action: ProviderAction,
    },
    /// Manage models bound to providers.
    Model {
        #[command(subcommand)]
        action: ModelAction,
    },
    /// Manage agent skills.
    Skill {
        #[command(subcommand)]
        action: SkillAction,
    },
    /// Manage curriculum/tutorial topics.
    Topic {
        #[command(subcommand)]
        action: TopicAction,
    },
    /// Manage registered groups and channels (DMs are not supported).
    Room {
        #[command(subcommand)]
        action: RoomAction,
    },
    /// Manage agent rules, persona, and reply footer.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Manage external MCP servers (e.g. Exa web search, JAMB syllabus).
    Mcp {
        #[command(subcommand)]
        action: McpAction,
    },
    /// Manage recurring or delayed tutorial schedules.
    Schedule {
        #[command(subcommand)]
        action: ScheduleAction,
    },
    /// Simulate a student message or reaction through the tutor agent.
    Simulate {
        /// Registered room ID.
        #[arg(long)]
        room: String,
        /// Student display name.
        #[arg(long, default_value = "Student")]
        sender: String,
        /// Optional external message ID for quote-reply testing.
        #[arg(long)]
        message_id: Option<String>,
        /// Optional message ID being replied to.
        #[arg(long)]
        reply_to: Option<String>,
        /// Optional sender name of the quoted message.
        #[arg(long)]
        reply_to_sender: Option<String>,
        /// Optional excerpt of the quoted message.
        #[arg(long)]
        reply_to_excerpt: Option<String>,
        /// Simulate an emoji reaction to a target message ID instead of text.
        #[arg(long)]
        react_to: Option<String>,
        /// Emoji used with `--react-to`.
        #[arg(long)]
        emoji: Option<String>,
        /// Message text (optional if `--react-to` is set).
        #[arg(default_value = "")]
        message: String,
    },
    /// Start the HTTP control-plane API server.
    Serve {
        /// Address to bind the HTTP server to.
        #[arg(long, default_value = "127.0.0.1:8080")]
        bind: SocketAddr,
        /// Path to the WhatsApp session SQLite database.
        #[arg(long, default_value = DEFAULT_WHATSAPP_SESSION_DB)]
        whatsapp_db: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum ProviderAction {
    List(ListArgs),
    Add {
        #[arg(long)]
        id: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        kind: String,
        #[arg(long)]
        base_url: Option<String>,
        #[arg(long)]
        api_key_env: Option<String>,
        #[arg(long, default_value_t = true)]
        enabled: bool,
    },
    Remove {
        id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum ModelAction {
    List(ListArgs),
    Add {
        #[arg(long)]
        id: String,
        #[arg(long)]
        provider_id: String,
        #[arg(long)]
        model_name: String,
        #[arg(long)]
        display_name: Option<String>,
        #[arg(long, default_value_t = false)]
        default: bool,
        #[arg(long, default_value_t = true)]
        enabled: bool,
    },
    Remove {
        id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum SkillAction {
    List(ListArgs),
    Add {
        #[arg(long)]
        id: String,
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "")]
        description: String,
        #[arg(long, default_value = "")]
        instructions: String,
        #[arg(long, default_value_t = true)]
        enabled: bool,
    },
    Remove {
        id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum TopicAction {
    List(ListArgs),
    Add {
        #[arg(long)]
        id: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        subject: String,
        #[arg(long, default_value = "")]
        description: String,
        #[arg(long, default_value = "")]
        syllabus_notes: String,
        #[arg(long, default_value_t = true)]
        enabled: bool,
    },
    Remove {
        id: String,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliRoomKind {
    Group,
    Channel,
}

impl From<CliRoomKind> for RoomKind {
    fn from(kind: CliRoomKind) -> Self {
        match kind {
            CliRoomKind::Group => Self::Group,
            CliRoomKind::Channel => Self::Channel,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum RoomAction {
    List(ListArgs),
    Add {
        #[arg(long)]
        id: String,
        #[arg(long, default_value = "whatsapp")]
        channel: String,
        #[arg(long)]
        external_id: String,
        #[arg(long, value_enum)]
        kind: CliRoomKind,
        #[arg(long)]
        name: String,
        #[arg(long)]
        track: Option<String>,
        #[arg(long, default_value_t = true)]
        enabled: bool,
    },
    Remove {
        id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum ConfigAction {
    Get {
        #[arg(long)]
        json: bool,
    },
    Set {
        #[arg(long)]
        persona: Option<String>,
        #[arg(long)]
        footer: Option<String>,
        #[arg(long)]
        clear_footer: bool,
        #[arg(long)]
        max_actions: Option<usize>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliMcpTransport {
    Http,
    Stdio,
}

impl From<CliMcpTransport> for McpTransportKind {
    fn from(t: CliMcpTransport) -> Self {
        match t {
            CliMcpTransport::Http => Self::Http,
            CliMcpTransport::Stdio => Self::Stdio,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum McpAction {
    List(ListArgs),
    Add {
        #[arg(long)]
        id: String,
        #[arg(long)]
        name: String,
        #[arg(long, value_enum)]
        transport: CliMcpTransport,
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        api_key_env: Option<String>,
        #[arg(long)]
        api_key_header: Option<String>,
        #[arg(long)]
        command: Option<String>,
        #[arg(long = "arg")]
        args: Vec<String>,
        #[arg(long, default_value_t = true)]
        enabled: bool,
    },
    Remove {
        id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum ScheduleAction {
    List(ListArgs),
    Add {
        #[arg(long)]
        id: String,
        #[arg(long)]
        room_id: String,
        #[arg(long)]
        topic: String,
        /// Start first tutorial in N minutes from now (default: 0 = next tick).
        #[arg(long, default_value_t = 0)]
        in_minutes: u64,
        /// Repeat interval in minutes (e.g. 1440 for daily).
        #[arg(long, default_value_t = 1440)]
        every_minutes: u64,
        #[arg(long, default_value_t = true)]
        enabled: bool,
    },
    Remove {
        id: String,
    },
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// Output results as JSON.
    #[arg(long)]
    pub json: bool,
}

/// Errors produced by the CLI adapter boundary.
#[derive(Debug)]
pub enum CliError {
    Core(CoreError),
    Serve(String),
    Format(String),
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Core(err) => write!(f, "{err}"),
            Self::Serve(msg) => write!(f, "server error: {msg}"),
            Self::Format(msg) => write!(f, "formatting error: {msg}"),
        }
    }
}

impl std::error::Error for CliError {}

impl From<CoreError> for CliError {
    fn from(err: CoreError) -> Self {
        Self::Core(err)
    }
}

/// Structured input passed from CLI `simulate` to the runner callback.
#[derive(Debug, Clone)]
pub struct SimulateInput {
    pub room_id: String,
    pub sender_name: String,
    pub content: String,
    pub external_message_id: Option<String>,
    pub reply_to: Option<QuotedMessage>,
    pub reaction: Option<ReactionEvent>,
}

/// Options passed to the `serve` callback from CLI.
#[derive(Debug, Clone)]
pub struct ServeOptions {
    pub bind: SocketAddr,
    pub whatsapp_db: String,
}

/// Executes a parsed CLI command against `ControlService`, delegating `serve` and `simulate`.
pub async fn run<FServe, FutServe, FSim, FutSim>(
    cli: Cli,
    service: Arc<ControlService>,
    on_serve: FServe,
    on_simulate: FSim,
) -> Result<(), CliError>
where
    FServe: FnOnce(ServeOptions, Arc<ControlService>) -> FutServe,
    FutServe: Future<Output = Result<(), String>>,
    FSim: FnOnce(SimulateInput) -> FutSim,
    FutSim: Future<Output = Result<String, String>>,
{
    match cli.command {
        Command::Status { json } => {
            let status = service.status().await?;
            if json {
                print_json(&status)?;
            } else {
                println!(
                    "Control Status: providers={}, models={}, skills={}, topics={}, rooms={}",
                    status.providers, status.models, status.skills, status.topics, status.rooms
                );
            }
            Ok(())
        }
        Command::Provider { action } => run_provider(action, &service).await,
        Command::Model { action } => run_model(action, &service).await,
        Command::Skill { action } => run_skill(action, &service).await,
        Command::Topic { action } => run_topic(action, &service).await,
        Command::Room { action } => run_room(action, &service).await,
        Command::Config { action } => run_config(action, &service).await,
        Command::Mcp { action } => run_mcp(action, &service).await,
        Command::Schedule { action } => run_schedule(action, &service).await,
        Command::Simulate {
            room,
            sender,
            message_id,
            reply_to,
            reply_to_sender,
            reply_to_excerpt,
            react_to,
            emoji,
            message,
        } => {
            let quoted = reply_to.map(|id| QuotedMessage {
                message_id: id,
                sender_name: reply_to_sender.unwrap_or_else(|| "Someone".into()),
                excerpt: reply_to_excerpt.unwrap_or_default(),
            });
            let reaction = react_to.map(|target| ReactionEvent {
                target_message_id: target,
                emoji: emoji.unwrap_or_else(|| "👍".into()),
            });
            let rendered = on_simulate(SimulateInput {
                room_id: room,
                sender_name: sender,
                content: message,
                external_message_id: message_id,
                reply_to: quoted,
                reaction,
            })
            .await
            .map_err(CliError::Serve)?;
            println!("{rendered}");
            Ok(())
        }
        Command::Serve { bind, whatsapp_db } => {
            on_serve(ServeOptions { bind, whatsapp_db }, service)
                .await
                .map_err(CliError::Serve)
        }
    }
}

async fn run_provider(action: ProviderAction, service: &ControlService) -> Result<(), CliError> {
    match action {
        ProviderAction::List(args) => {
            let items = service.list_providers().await?;
            if args.json {
                print_json(&items)?;
            } else if items.is_empty() {
                println!("No providers configured.");
            } else {
                for p in items {
                    println!("{}  {} ({}) enabled={}", p.id, p.name, p.kind, p.enabled);
                }
            }
            Ok(())
        }
        ProviderAction::Add {
            id,
            name,
            kind,
            base_url,
            api_key_env,
            enabled,
        } => {
            let saved = service
                .upsert_provider(Provider {
                    id,
                    name,
                    kind,
                    base_url,
                    api_key_env,
                    api_key: None,
                    enabled,
                })
                .await?;
            println!("Saved provider '{}'", saved.id);
            Ok(())
        }
        ProviderAction::Remove { id } => {
            service.delete_provider(&id).await?;
            println!("Removed provider '{id}'");
            Ok(())
        }
    }
}

async fn run_model(action: ModelAction, service: &ControlService) -> Result<(), CliError> {
    match action {
        ModelAction::List(args) => {
            let items = service.list_models().await?;
            if args.json {
                print_json(&items)?;
            } else if items.is_empty() {
                println!("No models configured.");
            } else {
                for m in items {
                    let def = if m.is_default { " [default]" } else { "" };
                    println!(
                        "{}  provider={} model={}{} enabled={}",
                        m.id, m.provider_id, m.model_name, def, m.enabled
                    );
                }
            }
            Ok(())
        }
        ModelAction::Add {
            id,
            provider_id,
            model_name,
            display_name,
            default,
            enabled,
        } => {
            let saved = service
                .upsert_model(Model {
                    id,
                    provider_id,
                    model_name,
                    display_name,
                    is_default: default,
                    enabled,
                })
                .await?;
            println!("Saved model '{}'", saved.id);
            Ok(())
        }
        ModelAction::Remove { id } => {
            service.delete_model(&id).await?;
            println!("Removed model '{id}'");
            Ok(())
        }
    }
}

async fn run_skill(action: SkillAction, service: &ControlService) -> Result<(), CliError> {
    match action {
        SkillAction::List(args) => {
            let items = service.list_skills().await?;
            if args.json {
                print_json(&items)?;
            } else if items.is_empty() {
                println!("No skills configured.");
            } else {
                for s in items {
                    println!("{}  {} enabled={}", s.id, s.name, s.enabled);
                }
            }
            Ok(())
        }
        SkillAction::Add {
            id,
            name,
            description,
            instructions,
            enabled,
        } => {
            let saved = service
                .upsert_skill(Skill {
                    id,
                    name,
                    description,
                    instructions,
                    enabled,
                })
                .await?;
            println!("Saved skill '{}'", saved.id);
            Ok(())
        }
        SkillAction::Remove { id } => {
            service.delete_skill(&id).await?;
            println!("Removed skill '{id}'");
            Ok(())
        }
    }
}

async fn run_topic(action: TopicAction, service: &ControlService) -> Result<(), CliError> {
    match action {
        TopicAction::List(args) => {
            let items = service.list_topics().await?;
            if args.json {
                print_json(&items)?;
            } else if items.is_empty() {
                println!("No topics configured.");
            } else {
                for t in items {
                    println!("{}  [{}] {} enabled={}", t.id, t.subject, t.name, t.enabled);
                }
            }
            Ok(())
        }
        TopicAction::Add {
            id,
            name,
            subject,
            description,
            syllabus_notes,
            enabled,
        } => {
            let saved = service
                .upsert_topic(Topic {
                    id,
                    name,
                    subject,
                    description,
                    syllabus_notes,
                    enabled,
                })
                .await?;
            println!("Saved topic '{}'", saved.id);
            Ok(())
        }
        TopicAction::Remove { id } => {
            service.delete_topic(&id).await?;
            println!("Removed topic '{id}'");
            Ok(())
        }
    }
}

async fn run_room(action: RoomAction, service: &ControlService) -> Result<(), CliError> {
    match action {
        RoomAction::List(args) => {
            let items = service.list_rooms().await?;
            if args.json {
                print_json(&items)?;
            } else if items.is_empty() {
                println!("No registered rooms.");
            } else {
                for r in items {
                    let track = r.subject_track.as_deref().unwrap_or("-");
                    println!(
                        "{}  [{}:{}] {} ({}) track={} enabled={}",
                        r.id,
                        r.channel,
                        r.kind.as_str(),
                        r.name,
                        r.external_id,
                        track,
                        r.enabled
                    );
                }
            }
            Ok(())
        }
        RoomAction::Add {
            id,
            channel,
            external_id,
            kind,
            name,
            track,
            enabled,
        } => {
            let saved = service
                .upsert_room(Room {
                    id,
                    channel,
                    external_id,
                    kind: kind.into(),
                    name,
                    subject_track: track,
                    interaction_mode: InteractionMode::Interactive,
                    model_id: None,
                    custom_instructions: None,
                    enabled,
                })
                .await?;
            println!("Saved room '{}'", saved.id);
            Ok(())
        }
        RoomAction::Remove { id } => {
            service.delete_room(&id).await?;
            println!("Removed room '{id}'");
            Ok(())
        }
    }
}

async fn run_config(action: ConfigAction, service: &ControlService) -> Result<(), CliError> {
    match action {
        ConfigAction::Get { json } => {
            let cfg = service.get_agent_config().await?;
            if json {
                print_json(&cfg)?;
            } else {
                println!(
                    "AgentConfig: max_actions={}, footer={:?}, persona={:?}",
                    cfg.max_actions_per_turn, cfg.reply_footer, cfg.persona_instructions
                );
            }
            Ok(())
        }
        ConfigAction::Set {
            persona,
            footer,
            clear_footer,
            max_actions,
        } => {
            let mut cfg = service.get_agent_config().await?;
            if let Some(p) = persona {
                cfg.persona_instructions = p;
            }
            if clear_footer {
                cfg.reply_footer = None;
            } else if let Some(f) = footer {
                cfg.reply_footer = Some(f);
            }
            if let Some(m) = max_actions {
                cfg.max_actions_per_turn = m;
            }
            let saved = service.set_agent_config(cfg).await?;
            print_json(&saved)?;
            Ok(())
        }
    }
}

async fn run_mcp(action: McpAction, service: &ControlService) -> Result<(), CliError> {
    match action {
        McpAction::List(args) => {
            let items = service.list_mcp_servers().await?;
            if args.json {
                print_json(&items)?;
            } else if items.is_empty() {
                println!("No MCP servers configured.");
            } else {
                for m in items {
                    let target = m.url.as_deref().or(m.command.as_deref()).unwrap_or("-");
                    println!(
                        "{}  {} [{}] {} enabled={}",
                        m.id,
                        m.name,
                        m.transport.as_str(),
                        target,
                        m.enabled
                    );
                }
            }
            Ok(())
        }
        McpAction::Add {
            id,
            name,
            transport,
            url,
            api_key_env,
            api_key_header,
            command,
            args,
            enabled,
        } => {
            let saved = service
                .upsert_mcp_server(McpServerConfig {
                    id,
                    name,
                    transport: transport.into(),
                    url,
                    api_key_env,
                    api_key_header,
                    command,
                    args,
                    enabled,
                })
                .await?;
            println!("Saved MCP server '{}'", saved.id);
            Ok(())
        }
        McpAction::Remove { id } => {
            service.delete_mcp_server(&id).await?;
            println!("Removed MCP server '{id}'");
            Ok(())
        }
    }
}

async fn run_schedule(action: ScheduleAction, service: &ControlService) -> Result<(), CliError> {
    match action {
        ScheduleAction::List(args) => {
            let items = service.list_schedules().await?;
            if args.json {
                print_json(&items)?;
            } else if items.is_empty() {
                println!("No tutorial schedules configured.");
            } else {
                for s in items {
                    println!(
                        "{}  room={} topic='{}' every={}m enabled={}",
                        s.id, s.room_id, s.topic_ref, s.interval_minutes, s.enabled
                    );
                }
            }
            Ok(())
        }
        ScheduleAction::Add {
            id,
            room_id,
            topic,
            in_minutes,
            every_minutes,
            enabled,
        } => {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let next_run_epoch_ms = now_ms + (in_minutes as i64) * 60_000;
            let saved = service
                .upsert_schedule(Schedule {
                    id,
                    room_id,
                    topic_ref: topic,
                    interval_minutes: every_minutes,
                    next_run_epoch_ms,
                    model_id: None,
                    max_runs: None,
                    runs_completed: 0,
                    last_attempt_epoch_ms: None,
                    last_delivery_status: None,
                    last_delivery_detail: None,
                    attempt_history: vec![],
                    topic_selection: None,
                    enabled,
                })
                .await?;
            println!("Saved schedule '{}'", saved.id);
            Ok(())
        }
        ScheduleAction::Remove { id } => {
            service.delete_schedule(&id).await?;
            println!("Removed schedule '{id}'");
            Ok(())
        }
    }
}

fn print_json<T: Serialize>(value: &T) -> Result<(), CliError> {
    let rendered =
        serde_json::to_string_pretty(value).map_err(|e| CliError::Format(e.to_string()))?;
    println!("{rendered}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status_json_flag() {
        let cli = Cli::try_parse_from(["whatsapp-agent", "status", "--json"])
            .expect("status --json should parse");
        assert!(matches!(cli.command, Command::Status { json: true }));
    }

    #[test]
    fn parses_serve_default_bind() {
        let cli = Cli::try_parse_from(["whatsapp-agent", "serve"])
            .expect("serve should parse with default bind");
        match cli.command {
            Command::Serve { bind, whatsapp_db } => {
                assert_eq!(bind, "127.0.0.1:8080".parse().unwrap());
                assert_eq!(whatsapp_db, DEFAULT_WHATSAPP_SESSION_DB);
            }
            _ => panic!("expected Serve command"),
        }
    }

    #[test]
    fn parses_room_add_group() {
        let cli = Cli::try_parse_from([
            "whatsapp-agent",
            "--db",
            "/tmp/test.db",
            "room",
            "add",
            "--id",
            "jamb-sci",
            "--external-id",
            "123@g.us",
            "--kind",
            "group",
            "--name",
            "JAMB Sciences",
            "--track",
            "sciences",
        ])
        .expect("room add should parse");
        assert_eq!(cli.db, "/tmp/test.db");
        assert!(matches!(cli.command, Command::Room { .. }));
    }
}
