//! Placeholder for a native MCP server (rmcp).
//!
//! The skeleton intentionally has no MCP dependency: the existing `whatsrust mcp`
//! server can serve external agents until this adapter is implemented. Adding a
//! native MCP surface must not require changes outside this crate.

/// Tool names the future adapter will expose. Kept here so the control plane can
/// display capabilities without depending on an MCP SDK.
pub const TOOL_DESCRIPTORS: &[&str] = &[
    "wa_status",
    "wa_send",
    "wa_schedule",
    "wa_group_info",
    "wa_revoke",
];

pub fn tool_descriptors() -> &'static [&'static str] {
    TOOL_DESCRIPTORS
}
