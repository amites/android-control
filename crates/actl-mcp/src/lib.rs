//! The MCP server (stdio and HTTP). This crate never touches the device: everything goes through the daemon's control
//! interface (Unix socket).
//!
//! `ServerHandler` is written by hand (no macros): parameter schemas are plain JSON, without schemars; turning
//! arguments into a request ([`to_request`]) is a pure function, unit-tested.
//!
//! - `schema`: the server's instructions, the tool definitions (names, descriptions, parameter schemas, annotations)
//! - `args`: argument checks and the conversion to requests ([`to_request`], [`parse_then`], [`check_args`])
//! - `batch`: the steps of `android_batch` ([`batch_steps`])
//! - `result`: the daemon's answers as tool results, the delivery state of input
//! - `server`: [`McpServer`] (stdio and HTTP), running tool calls

use std::path::PathBuf;
use std::time::Duration;

use actl_protocol::{self as protocol, Delivery, FailureStage, MAX_TAP_COUNT, Request, Response};
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, InitializeResult, ListToolsResult,
        PaginatedRequestParams, ServerCapabilities, Tool, ToolAnnotations,
    },
    service::RequestContext,
};
use serde_json::{Map, Value, json};

pub mod task;

mod args;
mod batch;
mod result;
mod schema;
mod server;
pub use args::*;
pub use batch::*;
pub use result::*;
pub use schema::*;
pub use server::*;

#[cfg(test)]
mod tests;
