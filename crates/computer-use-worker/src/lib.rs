//! Private backend adapter. The MCP connection has no route to this host.
pub mod lane;
#[cfg(unix)]
pub mod native;
