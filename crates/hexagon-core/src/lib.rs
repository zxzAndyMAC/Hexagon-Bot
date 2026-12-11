//! Hexagon-Bot 核。
//!
//! 全部业务逻辑所在：编排内核、回合内核、产物管道、权限管线、用量账本、
//! 轨迹、MCP 宿主、git 管道、凭据、远程发布、改进提案、自治档位。
//! Tauri/WebView 只是薄壳，经进程内 API 边界（本 crate 的公开面）与核交互。
//! 该边界同时是全项目唯一的测试主接缝（见 spec「Testing Decisions」）。

pub mod action_timing;
pub(crate) mod actions;
pub mod api;
pub mod approval_mode;
pub mod artifacts;
pub mod artist;
pub mod artist_prompt;
pub mod artist_proposal;
pub(crate) mod attach_fit;
pub mod autonomy;
pub mod avatars;
pub mod browser;
pub mod browser_elements;
pub mod capabilities;
pub mod cards;
pub mod commands;
pub mod composer_paths;
pub mod computer_approval;
pub mod credentials;
pub mod data_boundary;
pub mod db;
pub mod delegation;
pub mod design;
pub mod desktop;
pub mod diag;
pub mod errcode;
pub mod evaluation;
pub mod execute;
pub mod experience;
pub mod files;
pub mod git;
pub mod grants;
pub mod harnessgate;
pub mod hooks;
pub mod image_gen;
pub mod install;
pub mod intake;
pub mod invariant;
pub mod judge;
pub mod kernel;
pub mod mcp;
pub mod measure;
pub mod model_failure;
pub mod open_with;
pub mod orchestra;
pub mod outside_read;
pub mod owner_text;
pub mod packedit;
pub mod permission_suggestion;
pub mod permissions;
pub mod pm_route;
pub mod policydev;
pub mod presets;
pub mod prompts;
pub mod proposals;
pub mod provenance;
pub mod provider;
pub mod provider_admin;
pub mod provider_catalog;
pub mod provider_config;
pub mod provider_loopback;
pub mod provider_presets;
pub mod provider_probe;
pub mod provider_url;
pub mod push;
pub mod push_class;
pub mod push_resolve;
pub mod release;
pub mod release_chat;
pub mod release_secret;
pub mod release_targets;
pub mod replay;
pub mod request_timing;
pub mod reveal;
pub mod review;
pub mod reviewer;
pub mod roles;
pub mod rolesurf;
pub mod sandbox;
pub mod scenario;
pub mod search;
pub mod search_route;
pub mod semsearch;
pub mod session_host;
pub mod sessions;
pub mod setup;
pub mod skills;
pub mod stallwatch;
pub mod stampgate;
pub mod subagent;
pub mod team_removal;
pub mod templates;
#[cfg(test)]
pub(crate) mod test_support;
pub mod tools;
pub mod trace;
pub mod turn;
pub mod uilang;
pub mod usage;
pub mod websearch;

/// 单库单项目约定：每个项目目录一个 state.db，项目 id 恒为 "p1"。
/// 壳层旁路写入（send_message_side/pause/resume）与 core 共用此常量——
/// 两侧曾各自硬编码 "p1" 共 8 处（arch-review 票 01 / 诊断卡 D17）。
pub const PROJECT_ID: &str = "p1";

/// IPC 链路自检：核 → 壳 → WebView 的最小证明。
pub fn ping() -> String {
    format!("hexagon-core v{} ok", env!("CARGO_PKG_VERSION"))
}

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_proves_ipc_path() {
        assert!(ping().contains("ok"));
        assert!(ping().contains(version()));
    }
}
