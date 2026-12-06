//! Shared authenticated transport, wire contracts, MCP metadata and loopback owner UI.
pub mod client_link;
pub mod client_pairing;
pub mod client_tls;
pub mod client_store;
pub mod client_connection;

pub mod mcp;
pub mod orchestrator_skill;
pub mod owner_http;
pub mod workspace_manifest;
pub mod workspace_wire;

pub mod work_activity;

pub mod generation;

pub mod generation_pipeline;
