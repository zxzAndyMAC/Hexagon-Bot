use super::*;
// W15-W2A: checking the reply alone used to allow an unreviewed write
// onto the socket and only then return "unconfirmed". Exhaust the request
// enums here: a missing route costs a review, a false positive a side effect.
pub fn renderer_command(command: &CommandRequest) -> Result<()> {
    use CommandRequest::*;
    match command {
        BeginCredentialEnrollment { .. }
        | TestService {
            mode: hex_protocol::ServiceTestMode::MinimalGeneration,
            ..
        }
        | CompleteConnectorAuth {
            credential_receipt_id: Some(_),
            ..
        }
        | ConfirmBackendUpdate { .. }
        | ExecuteApprovedScmHook { .. }
        | ResolveRecoveryCheckpoint { .. }
        | ResolveNeedsYou {
            host_approval_receipt_id: Some(_),
            ..
        }
        | ResolveToolApproval {
            host_approval_receipt_id: Some(_),
            ..
        }
        | AddMcpServer {
            host_approval_receipt_id: Some(_),
            ..
        }
        | CreateSkill {
            host_approval_receipt_id: Some(_),
            ..
        }
        | UpdateAppSettings {
            host_approval_receipt_id: Some(_),
            ..
        }
        | SetSessionPermissionMode {
            host_approval_receipt_id: Some(_),
            ..
        } => Err(crate::denied()),
        _ => wire_command(command),
    }
}

fn wire_command(command: &CommandRequest) -> Result<()> {
    use CommandRequest as C;
    match command {
        C::AckCuaShortcutReady { .. } | C::BindWorkspacePath { .. } => Err(crate::denied()),
        // Only a native owner can guarantee cleanup of this private guide.
        // The D18 managed PTY commands below have no access to that socket.
        C::GuideBackend {
            action: hex_protocol::GuideAction::StartPtyLogin,
            ..
        } => Err(crate::onboard::unsupported()),
        C::AnnotateBrowserElement {
            session_id,
            frame_id,
            ..
        } => (session_id == &frame_id.session_id)
            .then_some(())
            .ok_or_else(invalid),
        C::DispatchBrowserInput { session_id, action } => (session_id
            == &crate::pair::input_frame(action).session_id)
            .then_some(())
            .ok_or_else(invalid),
        C::UnbindWorkspace { .. }
        | C::CreateSession { .. }
        | C::BindWorkspace { .. }
        | C::SwitchWorkspace { .. }
        | C::DetachWorkspace { .. }
        | C::SendMessage { .. }
        | C::CancelTurn { .. }
        | C::SwitchTurnBackend { .. }
        | C::UpsertBot { .. }
        | C::DeleteBot { .. }
        | C::UpdateBotSoul { .. }
        | C::PolishBotSoul { .. }
        | C::UpsertGroup { .. }
        | C::DeleteGroup { .. }
        | C::UpsertFallbackChain { .. }
        | C::DeleteFallbackChain { .. }
        | C::StartComposeDraft { .. }
        | C::ConfirmComposeDraft { .. }
        | C::CancelComposerDraft { .. }
        | C::UpsertMemory { .. }
        | C::SetMemoryPinned { .. }
        | C::DeleteMemory { .. }
        | C::UndoDeleteMemory { .. }
        | C::ProbeAllBackends { .. }
        | C::GuideBackend { .. }
        | C::BindBackendCredential { .. }
        | C::EmergencyStopCua { .. }
        | C::ControlCuaRun { .. }
        | C::SetDebugLogging { .. }
        | C::ExportDebugBundle { .. }
        | C::ClearDebugLogs { .. }
        | C::OpenBrowserSession { .. }
        | C::CloseBrowserSession { .. }
        | C::NavigateBrowser { .. }
        | C::CaptureBrowserFrame { .. }
        | C::CreateManagedWorktree { .. }
        | C::SwitchWorktreeBranch { .. }
        | C::ReclaimManagedWorktree { .. }
        | C::PrepareScmHookPlan { .. }
        | C::ExecuteApprovedScmHook { .. }
        | C::ControlMcpServer { .. }
        | C::BindBotSkill { .. }
        | C::UnbindBotSkill { .. }
        | C::StartPtySession { .. }
        | C::WritePtyInput { .. }
        | C::ResizePtySession { .. }
        | C::TerminatePtySession { .. }
        | C::ResolveRecoveryCheckpoint { .. } => Ok(()),
        C::PrepareService { .. }
        | C::BeginCredentialEnrollment { .. }
        | C::CreateService { .. }
        | C::UpdateService { .. }
        | C::SetServiceEnabled { .. }
        | C::DeleteService { .. }
        | C::TestService { .. }
        | C::SetBackgroundUtilityRoute { .. }
        | C::SelectTurnModel { .. }
        | C::SetKeepAwakeMode { .. }
        | C::PrepareBackendUpdate { .. }
        | C::ConfirmBackendUpdate { .. }
        | C::AddProject { .. }
        | C::UpdateProject { .. }
        | C::RemoveProject { .. }
        | C::PrepareConnectorAuth { .. }
        | C::CompleteConnectorAuth { .. }
        | C::DisconnectConnector { .. }
        | C::UpdateLookAroundConfig { .. }
        | C::TriggerLookAround { .. }
        | C::DispatchLookAroundSuggestion { .. }
        | C::ResolveNeedsYou { .. }
        | C::ReviewProposedPlan { .. }
        | C::RevertTurnCheckpoint { .. }
        | C::CompactSessionContext { .. }
        | C::WriteWorkspaceFile { .. } => Ok(()),
        C::UpdateSessionMeta { .. }
        | C::SetSessionPermissionMode { .. }
        | C::HandoffSession { .. }
        | C::ResolveToolApproval { .. }
        | C::SetContextPolicy { .. }
        | C::UploadAvatar { .. }
        | C::DeleteAvatar { .. }
        | C::SetImageGenerationRoute { .. }
        | C::GenerateAvatar { .. }
        | C::UpdateAppSettings { .. }
        | C::AddMcpServer { .. }
        | C::RemoveMcpServer { .. }
        | C::CreateSkill { .. }
        | C::DedupeMemories { .. } => Ok(()),
    }
}

impl Lane {
    pub fn validate(self, frame: &ClientFrame) -> Result<&RequestId> {
        use QueryRequest as Q;
        let (lane, id) = match frame {
            ClientFrame::Command {
                command,
                request_id,
            } => {
                wire_command(command)?;
                (Self::Command, request_id)
            }
            ClientFrame::Query { query, request_id } => match query {
                Q::ReadBrowserFrameChunk {
                    session_id,
                    max_bytes,
                    offset,
                    ..
                } => {
                    if session_id.as_str().is_empty()
                        || !(1..=hex_protocol::MAX_BROWSER_FRAME_CHUNK_BYTES)
                            .contains(&max_bytes.get())
                        || offset.checked_add(1).is_none()
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::ProtocolInfo
                | Q::ListBoundWorkspaces
                | Q::ListSessions { .. }
                | Q::LoadSession { .. }
                | Q::ListBots
                | Q::GetBot { .. }
                | Q::ListGroups
                | Q::GetGroup { .. }
                | Q::ListFallbackChains
                | Q::QueryMemories { .. }
                | Q::ListBackends { .. }
                | Q::GetUsageReport { .. }
                | Q::ExportUsageReport { .. }
                | Q::GetCuaRun { .. }
                | Q::CuaGlobalSnapshot
                | Q::DebugLogStatus
                | Q::GetBrowserFrameSummary { .. }
                | Q::GetBrowserDiagnostics { .. }
                | Q::ListWorktrees { .. }
                | Q::FetchGitHubSummary { .. }
                | Q::ListMcpServers { .. }
                | Q::ListSkills { .. }
                | Q::GetUpgradeStatus
                | Q::ListRecoveryCheckpoints { .. } => (Self::Query, request_id),
                Q::ListProviderPresets
                | Q::ListServices
                | Q::GetService { .. }
                | Q::FetchServiceModels { .. }
                | Q::ListAgentOptions { .. }
                | Q::GetQuotaWindows { .. }
                | Q::GetKeepAwake
                | Q::CheckBackendUpdate { .. }
                | Q::ListProjects { .. }
                | Q::ListConnectors
                | Q::ListLookAroundSuggestions { .. }
                | Q::ListNeedsYou { .. }
                | Q::GetTurnDiff { .. }
                | Q::ListWorkspaceFiles { .. }
                | Q::ReadAttachmentPreview { .. }
                | Q::ReadAvatar { .. }
                | Q::GetAppSettings
                | Q::ReadWorkspaceFile { .. } => (Self::Query, request_id),
            },
            _ => return Err(invalid()),
        };
        let valid = match frame {
            ClientFrame::Command { command, .. } => {
                crate::v3::valid_command(command) && crate::rpc::valid(command)
            }
            ClientFrame::Query { query, .. } => {
                crate::v3::valid_query(query) && crate::rpc::valid_query(query)
            }
            _ => false,
        };
        (lane == self && !id.as_str().trim().is_empty() && valid)
            .then_some(id)
            .ok_or_else(invalid)
    }
}
