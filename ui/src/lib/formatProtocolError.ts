// W2-QA-FIX-UI (Defect 4 · P1 UX): Translates ProtocolError payloads and backend diagnostics
// into clear, actionable, localized plain-language messages across all 7 locales.
// Never exposes raw Rust/wire enum names (e.g. ValidationFailed, Unauthorized, SharedCheckout,
// unknown_side_effect_in_flight) in user-facing Toast text.
import type {
  AgentBackendStatus,
  ErrorCode,
  ErrorRecoveryAction,
  ProtocolError,
  SessionPermissionMode,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { isInterruptedAssistant } from '@/lib/timelineEntryFlags'
import { findLastUserIndexInActiveEpoch } from '@/stores/sessionEpochSlice'

export type StructuredErrorCategory =
  | 'backend_blocked'
  | 'cli_unauthenticated'
  | 'workspace_required'
  | 'backend_transient'
  | 'generic'

export type StructuredErrorActionKind =
  | 'open_permissions_settings'
  | 'open_providers_settings'
  | 'open_engines_usage'
  | 'bind_workspace'
  | 'retry_last_turn'
  | 'continue_truncated_turn'
  | 'switch_backend'
  | 'inspect_unknown_side_effect'
  | 'open_turn_diff'

export interface StructuredErrorAction {
  kind: StructuredErrorActionKind
  label: string
  turnId?: string
}

export interface StructuredErrorModel {
  category: StructuredErrorCategory
  title: string
  reason: string
  noRetryReason?: string
  primaryAction: StructuredErrorAction | null
  secondaryAction: StructuredErrorAction | null
  rawCode: string | null
  rawDetails: string | null
}

const BARE_ENUM_RE =
  /^(?:BackendUnavailable|PolicyHardRefusal|AuthExpired|QuotaExhausted|RateLimited|ValidationFailed|Unauthorized|NotFound|Conflict|BackendBlocked|BackendAmbiguous|ContextOverflow|UnknownSideEffectInFlight|UnboundWorkspaceMemoryDenied|SecretRedactionBlocked|UserCancelled|Unsupported|InvalidFrame|MaxBotHopsReached|Internal|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|NativePermissionDenied|backend_unavailable|policy_hard_refusal|auth_expired|quota_exhausted|rate_limited|validation_failed|unauthorized|secret_redaction_blocked|user_cancelled|unsupported|invalid_frame|max_bot_hops_reached|protected_path_denied|schema_rejected|command_policy_denied|native_permission_denied)$/i

const BOT_PREFIX_RE = /^\[([^[\]\r\n]{1,64})\]\s+(.+)$/s

const NO_READY_HIRING_ENGINE_RE =
  /no\s+ready\s+(?:llm|ai)\s+engine(?:\s+route)?\s+(?:is\s+)?available/i

const OUTPUT_TRUNCATED_OVERFLOW_RE =
  /max\s+token\s+limit|output\s+reached\s+max\s+token|output\s+truncat|continuing\s+in\s+a\s+follow-up\s+turn/i

const REJECTED_ACTION_RE = /requested\s+action\s+was\s+rejected\.?/i
const NATIVE_HEXIGNORE_ACTIVE_RE = /\bnative_hexignore_active(?::([^\s:,;]+))?/i
const NATIVE_HEXIGNORE_ERROR_RE = /\bnative_hexignore_error(?::([^\s:,;]+))?/i
const STASH_DIRTY_PROTECTED_RE =
  /\bstash_dirty_protected_file\b|tracked\s+change\s+is\s+protected\s+or\s+has\s+an\s+unsafe\s+file\s+type/i
const GIT_STAGED_SECRET_REDACTION_RE =
  /staged\s+file\(s\)\s+blocked\s+by\s+privacyshield|sensitive\s+data\s+detected\s+in\s+the\s+index|(?:\bstash(?:ed|ing)?\b|\bindex\b|\bstaged\b).*(?:privacyshield|protected|sensitive)|(?:privacyshield|protected|sensitive).*(?:\bstash(?:ed|ing)?\b|\bindex\b|\bstaged\b)/i
const CURRENT_PERMISSIONS_DENIED_RE =
  /\bthe\s+current\s+permissions\s+do\s+not\s+allow\s+this\s+operation\.?/i
const TURN_NOT_COMPLETED_RE = /^the\s+turn\s+could\s+not\s+be\s+completed\.?$/i
const GROUP_OPERATION_DENIED_RE = /\bgroup\s+operation\s+denied\.?/i
const APPROVAL_CLOSED_WITHOUT_AUTH_RE = /\bapproval\s+closed\s+without\s+authorization\.?/i
const READ_ONLY_PLAN_DENIED_RE =
  /\bread[_\s-]?only[_\s-]?plan(?:[_\s-]?denied)?\b|blocked\s+in\s+read-only\s+plan\s+mode/i
const PROTECTED_PATH_DENIED_RE =
  /(?:protected[_\s-]?path[_\s-]?denied\s*[:：]\s*|protected\s+path\s+[`'"‘“]?)([^\s`'"’”,;()]+)?/i
const PROTECTED_PATH_FULL_TAIL_RE =
  /(?:protected[_\s-]?path[_\s-]?denied\s*[:：]\s*|protected\s+path\s+)(.+)/i
const COMMAND_POLICY_DENIED_RE =
  /(?:command[_\s-]?policy[_\s-]?denied\s*[:：]?\s*)(.*)/i
const NATIVE_PERMISSION_DENIED_RE = /\bnative[_\s-]?permission[_\s-]?denied\b/i
const NATIVE_PERMISSION_DENIED_PREFIX_RE = /^\s*native[_\s-]?permission[_\s-]?denied\s*[:：]\s*/i
const DENIED_BY_POLICY_RE = /^denied\s+by\s+policy\s*[:：]\s*(.*)$/i
const POLICY_DENIED_RE =
  /(?:\bpolicy[_\s-]?denied(?:\s*[:：]\s*|\s*$)|blocked\s+by\s+(?:workspace\s+|host\s+)?policy\s*[:：]?\s*)(.*)/i
const SCHEMA_REJECTED_RE =
  /(?:schema[_\s-]?rejected\s*[:：]\s*|tool\s+schema\s+rejected(?:\s+for)?\s*[:：]?\s*)([^\n]*)/i
const HOST_ROOT_PATH_RE =
  /(?:^|[\s:'"`=(])(?:\/Users\/|\/home\/|\/etc\/|\/var\/|\/tmp\/|\/private\/|\/root\/)/i
const ABS_OR_HOME_OR_WIN_PATH_RE = /^(?:\/|~(?:[\\/]|$)|[a-z]:[\\/])/i
const SENSITIVE_PATH_SEGMENT_RE =
  /(?:^|[\\/])(?:\.env(?:\.[^\\/\s]*)?|\.ssh|\.aws|\.gnupg|\.npmrc|\.netrc|id_rsa(?:\.[^\\/\s]*)?|id_ed25519(?:\.[^\\/\s]*)?)(?:$|[\\/])|\bcredentials\b|\.(?:pem|key)(?:$|[\\/])/i
const SECRET_PREFIX_RE =
  /(?:^|[\s:'"`=/])(?:sk-[A-Za-z0-9_-]*|gh[pousr]_[A-Za-z0-9_]*|glpat-[A-Za-z0-9_-]*|xox[baprs]-[A-Za-z0-9_-]*|AKIA[0-9A-Z]*|Bearer(?:\s+|$))/i
const GENERIC_SCHEMA_TARGET_RE =
  /^(?:native|tool|missing|unknown|invalid|error|failed|none|null|undefined|item|codex)$/i
const VALID_TOOL_IDENTIFIER_RE = /^[a-z][a-z0-9_.-]{1,63}$/i
const MISSING_CODEX_ITEM_RE = /missing\s+codex\s+item/i
const COMMAND_TIMED_OUT_RE = /^command\s+timed\s+out\s+after\s+(\d+)\s*ms\.?$/i
const EXITED_WITH_CODE_EXACT_RE = /^exited\s+with\s+code\s+(-?\d+)\.?$/i
const NATIVE_OBSERVATION_RE =
  /^native\s+observation\s*:\s*([a-z_ -]+?)\.\s*no\s+verified\s+effect\s+receipt\.?$/i
const TOOL_APPROVED_SESSION_RE = /^([a-z0-9_.-]+)\s+approved\s*\(session\)\.?$/i
const TOOL_APPROVED_RE = /^([a-z0-9_.-]+)\s+approved\.?$/i
const TOOL_DENIED_RE = /^([a-z0-9_.-]+)\s+(?:\(denied\)|denied)\.?$/i
const DENIED_READ_ONLY_AUTONOMY_RE =
  /^denied\s+by\s+read-only\s+autonomy\s+policy(?:\s*\(l0\))?(?:\s*[:：].*)?$/i
const DENIED_REQUIRES_SETTINGS_RE =
  /^denied\s*:\s*.+\s+requires?\s+human\s+confirmation\s+in\s+settings\s+ui\.?$/i
const GUARDIAN_TIMEOUT_DYNAMIC_RE = /^guardian\s+(?:exceeded\s+)?\d+\s*ms\s+timeout\b/i
const WORKSPACE_MODIFIED_FAILURE_RE = /Turn failed after modifying workspace files \((\d+)\):(?:\s*(.*))?/i
const MACHINE_DIAGNOSTIC_TOKEN_RE =
  /\[cause=[^\]]+\]|\b(?:native_blocked|backend_blocked|cli_unauthenticated|workspace_required|backend_transient|committed_tools):[^\s,;)\]]+|(?<![A-Za-z0-9_./\\-])StaleAttemptEpoch(?![A-Za-z0-9_./\\-])/gi
const STALE_ATTEMPT_BOILERPLATE_RE =
  /^this\s+turn\s+attempt\s+is\s+no\s+longer\s+current\.(?:\s*check\s+its\s+results\s+before\s+retrying\.?)?$/i
const FILE_URL_BLOCKED_RE =
  /(?:file:\/\/[\s\S]{0,80}(?:blocked|not\s+allowed|forbidden|unsupported|security|127\.0\.0\.1)|(?:blocked|not\s+allowed|forbidden|unsupported|built-in\s+browser)[\s\S]{0,80}file:\/\/)/i
const UNEXPECTED_PROTOCOL_FRAME_RE = /unexpected\s+protocol\s+frame/i
const STALE_ATTEMPT_EPOCH_RE = /\bstale[_\s-]?attempt[_\s-]?epoch\b/i
const JSON_RPC_ERROR_PREFIX_RE =
  /(?:json-?rpc\s+error|rpc\s+error|error\s+code|code)\s*[:=]?\s*\(?-32\d{3}\)?\s*[:：\-—]?\s*/gi
const JSON_RPC_CODE_TOKEN_RE = /(?:\(\s*-32\d{3}\s*\)|\[\s*-32\d{3}\s*\]|\b-32\d{3}\b\s*[:：\-—]?)/g
const BRANCH_ALREADY_IN_WORKTREE_RE =
  /branch\s+is\s+already\s+checked\s+out\s+in\s+another\s+worktree|already\s+used\s+by\s+worktree|already\s+checked\s+out\s+at/i
const BRANCH_NOT_FOUND_RE =
  /target\s+branch\s+does\s+not\s+exist|branch\s+[^\n]*does\s+not\s+exist|invalid\s+reference|pathspec\s+[^\n]*did\s+not\s+match/i
const EXIT_CODE_RE =
  /exit(?:ed)?(?:[\s_-]+with)?(?:[\s_-]+(?:status|code))?\s*[:=]?\s*(-?\d+)/i
const EXIT_CODE_GLOBAL_RE =
  /exit(?:ed)?(?:[\s_-]+with)?(?:[\s_-]+(?:status|code))?\s*[:=]?\s*-?\d+/gi
const NATIVE_CMD_FAILED_RE = /native\s+command\s+failed(?:\s*\([^)]*\))?\s*[:：\-—]?\s*/gi
const NATIVE_CMD_FAILED_WITH_TAIL_RE =
  /^\s*native\s+command\s+failed(?:\s*\([^)]*\))?\s*[:：\-—]\s*([\s\S]+)$/i
const LEADING_NATIVE_CMD_WRAPPER_RE =
  /^(?:native\s+command\s+failed(?:\s*\([^)]*\))?\s*[:：\-—]?\s*)+/i
const XCRUN_NOISE_MARKER_RE =
  /(?:DARWIN_USER_CACHE_DIR|NSPOSIXErrorDomain\b[^\n]*\bCode=5\b|com\.apple\.developer\.command-line-tools)/i
const XCRUN_NOISE_MARKER_GLOBAL_RE =
  /(?:DARWIN_USER_CACHE_DIR|NSPOSIXErrorDomain\b[\s\S]*?\bCode=5\b|com\.apple\.developer\.command-line-tools)/gi
const SUBSTANTIVE_STDERR_START_RE =
  /(?:^|[\s})'"\]])((?:(?:fatal|error|warning|git|sh|zsh|bash|node|python3?|cargo|rustc|SyntaxError|TypeError|ReferenceError|RangeError)\s*:|npm\s+(?:ERR!|error)\b|Traceback\s*\(|Permission\s+denied\b|Operation\s+not\s+permitted\b|Unable\s+to\s+|Cannot\s+))/i
const COMMAND_EXITED_WITH_RE = /\bcommand\b[^.\n]*?\bexited\s+with\b[^.\n]*\.?/gi
const NO_OUTPUT_FROM_RE = /\bno\s+output\s+from\b[^.\n]*\.?/gi
const ORPHAN_COMMAND_RE = /(?:^|[\s:：\-—])command\s*\.(?=\s|$)/gi
const WORKSPACE_ACTION_FAILED_RE = /workspace\s+action\s+denied\s+or\s+failed/i
const GROUP_DISPATCH_TO_RE = /^group\s+dispatch\s+to\s+(.+?)\.?$/i
const FYI_NOTICE_RE = /^\[FYI\]\s*(?:\[([^\]]+)\]\s*)?(.+)$/is
const RAW_UUID_PREFIX_RE = /^(?:[0-9a-f]{6,}(?:-[0-9a-f]{2,})+|[0-9a-f]{6,}-(?:\.{2,3}|…))$/i
const DAEMON_RESTART_NOTICE_RE = /^interrupted\s+during\s+daemon\s+restart\.?$/i
const ASK_WIZARD_ANSWERED_RE = /^ask\s+wizard\s+\S+\s+answered\.?$/i
const HUMAN_REVIEW_SEALED_RE =
  /^human\s+review\s+sealed\s+the\s+unknown\s+write\.\s*continue\s+with\s+fresh\s+input\.?$/i
const HUMAN_REVIEW_CANCELLED_RE =
  /^human\s+review\s+cancelled\s+the\s+turn\.\s*the\s+write\s+outcome\s+remains\s+unknown\.?$/i
const WORKSPACE_METADATA_REVIEW_RE =
  /^review\s+workspace\s+metadata\s+before\s+continuing\s*\((integrity\s+scan\s+incomplete|unexpected\s+file\s+changes)\)\.?(?:\s*check\s+\.hexagon\b.*)?$/i
const PLAN_STEP_VERSION_RE = /^plan\s+(.+?)\s+step\s+(.+?)\s*->\s*v(\d+)\.?$/i
const HANDOFF_CAPSULE_CARRIED_RE = /^handoff\s+capsule\s+carried\s+forward\s*:\s*(.+)$/is
const UNVERIFIED_NATIVE_ACTION_RE =
  /^(?:unverified\s+native\s+action|offline\s+demo\s*·\s*simulated\s+unresolved\s+effect)\.?$/i
const GROUP_LOOP_STOPPED_RE = /^group\s+loop\s+detected\.\s*automatic\s+handoff\s+stopped\.?$/i
const GROUP_HANDOFF_UNAVAILABLE_RE = /^group\s+handoff\s+unavailable\.?$/i
const SPEND_LIMIT_STOPPED_RE =
  /^the\s+spend\s+limit\s+or\s+an\s+unknown\s+price\s+stopped\s+this\s+request\.?$/i
const SPEND_LIMIT_APPROACHING_RE = /^approaching\s+the\s+daily\s+spend\s+limit\.?$/i
const NATIVE_ENGINE_BLOCKED_RE =
  /this\s+native\s+engine\s+cannot\s+run(?:\s+with\s+the\s+current\s+local\s+login\s+or\s+permissions)?\.?/i
const SIGN_IN_ENGINE_AGAIN_RE = /^sign\s+in\s+to\s+the\s+engine\s+again\s+to\s+continue\.?$/i
const BIND_WORKSPACE_REQUIRED_RE = /bind\s+a\s+workspace\s+to\s+use\s+this\s+operation\.?/i
const ENGINE_TEMP_UNAVAILABLE_RE =
  /^the\s+engine\s+is\s+temporarily\s+unavailable\.(?:\s*try\s+again\s+or\s+switch\s+engines\.?)?$/i
const ENGINE_NO_QUOTA_RE = /^this\s+engine\s+has\s+no\s+remaining\s+quota\.?$/i
const MEMORY_ROLLBACK_CONFLICT_RE =
  /^memory\s+rollback\s+conflicts\s+for\s+turn\s+([^\s:]+)\s*:\s*preserved\s*\[([\s\S]*)\]\.?$/i
const NATIVE_WORKSPACE_EDIT_RE = /^native\s+workspace\s+edit(?:\s*[:：\-—]\s*(.*))?$/i
const NATIVE_WORKSPACE_COMMAND_RE = /^native\s+workspace\s+command(?:\s*[:：\-—]\s*(.*))?$/i
const REUSED_SESSION_GRANT_RE = /^reused\s+approved\s+session\s+grant(?:\s*[:：\-—]\s*(.*))?$/i
const WORKSPACE_CHANGES_SUMMARY_RE = /^workspace\s+changes\s*:\s*(.+)$/i
const CODEX_WORKSPACE_APPROVALS_UNVERIFIED_RE =
  /^cannot\s+verify\s+codex\s+workspace\s+approvals\.(?:\s*use\s+read-only\s+mode\s+or\s+a\s+supported\s+engine\.?)?$/i
const ASSIGNMENT_CHANGED_RE =
  /^assignment\s+changed\.\s*review\s+the\s+group\s+tasks\s+before\s+continuing\.?$/i
const SKILL_DIGEST_CHANGED_RE = /\bSkillDigestChanged\s*[:：]\s*([A-Za-z0-9_.-]{1,128})\b/i
const SKILL_WORKTREE_DIVERGENCE_RE =
  /\bSkillWorktreeDivergence\s*[:：]\s*([A-Za-z0-9_.-]{1,128})\b/i

const EXEC_VERIFY_NOT_FOUND_RE =
  /(?:executable(?:\s+file)?|binary|file|path)\s+(?:does\s+not\s+exist|not\s+found|missing)|no\s+such\s+file\s+or\s+directory|\benoent\b/i
const EXEC_VERIFY_SYMLINK_RE =
  /\bsymlink\b|symbolic\s+link|non-?canonical|canonical\s+path|\/private\/tmp/i
const EXEC_VERIFY_NOT_EXEC_RE =
  /not\s+(?:an?\s+)?executable|not\s+a\s+regular\s+file|lacks?\s+execute\s+permission|is\s+a\s+directory/i
const EXEC_VERIFY_PERMS_BROAD_RE =
  /(?:world|group)[-\s]?writable|permissions?\s+(?:are\s+)?(?:too\s+|overly\s+)?broad|unsafe\s+permissions/i
const EXEC_VERIFY_SHA_MISMATCH_RE =
  /(?:sha-?256|digest|checksum|hash)\s+(?:mismatch|does\s+not\s+match|verification\s+failed)/i

const TOOL_ACTION_NAME_KEYS: Readonly<Record<string, string>> = {
  native: 'toolCard.actionNativeOperation',
  native_permission_denied: 'toolCard.nativePermissionDeniedLabel',
  native_write: 'toolCard.actionWriteFile',
  write_file: 'toolCard.actionWriteFile',
  file_edit: 'toolCard.actionEditFile',
  native_command: 'toolCard.actionRunCommand',
  run_shell: 'toolCard.actionRunCommand',
  bash: 'toolCard.actionRunCommand',
  apply_patch: 'toolCard.actionApplyPatch',
  mcp: 'toolCard.actionExternalTool',
  mcp_invoke: 'toolCard.actionMcpInvoke',
}

const RECEIPT_BUILTIN_TOOL_LABEL_KEYS: Readonly<Record<string, string>> = {
  native: 'toolCard.actionNativeOperation',
  native_permission_denied: 'toolCard.nativePermissionDeniedLabel',
  native_write: 'toolCard.actionWriteFile',
  write_file: 'toolCard.actionWriteFile',
  file_edit: 'toolCard.actionEditFile',
  edit_file: 'toolCard.actionEditFile',
  replace_file_content: 'toolCard.actionEditFile',
  native_command: 'toolCard.actionRunCommand',
  run_shell: 'toolCard.actionRunCommand',
  run_command: 'toolCard.actionRunCommand',
  bash: 'toolCard.actionRunCommand',
  shell: 'toolCard.actionRunCommand',
  exec: 'toolCard.actionRunCommand',
  apply_patch: 'toolCard.actionApplyPatch',
  mcp: 'toolCard.actionExternalTool',
  mcp_invoke: 'toolCard.actionExternalTool',
  proc_start: 'toolCard.actionBackgroundProcess',
  read_file: 'toolCard.actionReadFile',
  list_files: 'toolCard.actionListFiles',
  glob: 'toolCard.actionListFiles',
  grep: 'toolCard.actionSearchFiles',
  grep_files: 'toolCard.actionSearchFiles',
  propose_plan: 'toolCard.actionProposePlan',
  run_look_around: 'toolCard.actionLookAround',
  native_unknown: 'toolCard.actionNativeOperation',
}

const POLICY_DENIED_DETAIL_KEYS: Readonly<Record<string, string>> = {
  'workspace permission boundary': 'errors.policyDeniedWorkspaceBoundary',
  'outside workspace root': 'errors.policyDeniedWorkspaceBoundary',
  'read-only linked workspace': 'errors.policyDeniedReadOnlyLinkedWorkspace',
  'read-only linked repo': 'errors.policyDeniedReadOnlyLinkedWorkspace',
  'linked repo is read-only': 'errors.policyDeniedReadOnlyLinkedWorkspace',
  'unverified native action': 'errors.policyDeniedUnverifiedNativeAction',
  'uncorrelated tool result': 'errors.policyDeniedUncorrelatedToolResult',
  'conflicting command scope': 'errors.policyDeniedConflictingCommandScope',
  'invalid action or read-only linked workspace':
    'errors.policyDeniedInvalidActionOrReadOnlyLinked',
  'invalid scope, escalation or read-only mode':
    'errors.policyDeniedInvalidScopeEscalationOrReadOnly',
  'only workspace reads can be granted': 'errors.policyDeniedOnlyWorkspaceReads',
  'hook denied the request': 'errors.policyDeniedHookDenied',
  'approval expired': 'errors.policyDeniedApprovalExpired',
}

const GUARDIAN_RISK_NOTE_KEYS: Readonly<Record<string, string>> = {
  'unknown native action': 'toolCard.guardianNoteUnknownNativeAction',
  'workspace file patch requires human approval': 'toolCard.guardianNoteFilePatchApproval',
  'managed background process requires approval': 'toolCard.guardianNoteBackgroundProcApproval',
  'mutations forbidden in readonlyplan': 'toolCard.guardianNotePlanModeMutation',
  'shell execution forbidden in readonlyplan': 'toolCard.guardianNotePlanModeShell',
  'readonlyplan denies exec': 'toolCard.guardianNotePlanModeExec',
  'reused approved session grant for workspace write':
    'toolCard.guardianNoteReusedSessionGrantWrite',
  'allowlisted read-only or full-autonomy workspace command':
    'toolCard.guardianNoteAllowedWorkspaceCommand',
  'mcp_invoke requires a bound workspace and sufficient permissions':
    'toolCard.guardianNoteMcpRequiresWorkspace',
  'mcp tool requires human host approval': 'toolCard.guardianNoteMcpHostApproval',
  'mcp tool requires scoped approval': 'toolCard.guardianNoteMcpScopedApproval',
  'requires host approval receipt': 'toolCard.guardianNoteRequiresHostReceipt',
  'target escapes authorized workspace': 'toolCard.guardianNoteTargetEscapesWorkspace',
  'read-only built-in tool in workspace': 'toolCard.guardianNoteReadOnlyBuiltin',
  'safe read-only or local test command': 'toolCard.guardianNoteSafeReadOrTest',
  'empty or invalid tool invocation': 'toolCard.guardianNoteInvalidInvocation',
  'full autonomy workspace': 'toolCard.guardianNoteFullAutonomyWorkspace',
  'credential path': 'toolCard.guardianNoteCredentialPath',
  'privilege command': 'toolCard.guardianNotePrivilegeCommand',
  'destructive command': 'toolCard.guardianNoteDestructiveCommand',
  'path traversal or system path': 'toolCard.guardianNotePathTraversalOrSystem',
  'parent turn cancelled before guardian review': 'toolCard.guardianNoteCancelledBeforeReview',
  'parent turn cancelled during guardian review': 'toolCard.guardianNoteCancelledDuringReview',
  'guardian unavailable or timed out': 'toolCard.guardianNoteUnavailableOrTimedOut',
  'guardian exceeded 400ms timeout': 'toolCard.guardianNoteTimeout',
  'guardian reply malformed or oversized': 'toolCard.guardianNoteMalformedReply',
  'approval review': 'toolCard.guardianNoteApprovalReview',
}

const OUTCOME_UNKNOWN_SUMMARY_KEYS: Readonly<Record<string, string>> = {
  'read-only reconciliation required': 'toolCard.summaryReconciliationRequired',
  'unverified effect - read-only reconciliation required': 'toolCard.summaryUnverifiedEffect',
  'unverified native turn completion - read-only reconciliation required':
    'toolCard.summaryUnverifiedTurnCompletion',
  'unverified native write/command outcome - read-only reconciliation required':
    'toolCard.summaryUnverifiedWriteOutcome',
  'native process group cleanup unconfirmed - read-only reconciliation required':
    'toolCard.summaryProcessCleanupUnconfirmed',
}

const OUTCOME_UNKNOWN_UNBOUND_SUMMARY_KEYS: Readonly<Record<string, string>> = {
  'read-only reconciliation required': 'toolCard.summaryReconciliationRequiredUnbound',
  'unverified effect - read-only reconciliation required': 'toolCard.summaryUnverifiedEffect',
  'unverified native turn completion - read-only reconciliation required':
    'toolCard.summaryProcessCleanupUnconfirmedUnbound',
  'unverified native write/command outcome - read-only reconciliation required':
    'toolCard.summaryProcessCleanupUnconfirmedUnbound',
  'native process group cleanup unconfirmed - read-only reconciliation required':
    'toolCard.summaryProcessCleanupUnconfirmedUnbound',
}

const STATIC_TOOL_RECEIPT_SUMMARY_KEYS: Readonly<Record<string, string>> = {
  'native action failed': 'toolCard.summaryNativeActionFailed',
  'invalid exit_code': 'toolCard.summaryInvalidExitCode',
  'execution failed': 'toolCard.summaryExecutionFailed',
  'read-only proposal not dispatched': 'toolCard.summaryReadOnlyProposalNotDispatched',
  'this turn already has a plan': 'toolCard.summaryTurnAlreadyHasPlan',
  'plan submitted for review': 'toolCard.summaryPlanSubmittedForReview',
  'local look-around completed': 'toolCard.summaryLocalLookAroundCompleted',
  'denied by read-only autonomy policy (l0)': 'toolCard.summaryDeniedReadOnlyAutonomy',
  'denied by read-only autonomy policy': 'toolCard.summaryDeniedReadOnlyAutonomy',
  'denied by workspace privacy/containment policy': 'toolCard.summaryDeniedWorkspacePrivacy',
  'command denied by workspace privacy policy': 'toolCard.summaryCommandDeniedWorkspacePrivacy',
  'replacement denied by privacyshield': 'toolCard.summaryReplacementDeniedPrivacy',
  'workspace privacy changed before execution': 'toolCard.summaryWorkspacePrivacyChanged',
  'denied: mcp_invoke requires a bound workspace': 'toolCard.summaryDeniedMcpRequiresWorkspace',
}

const OBSERVATION_PHASE_KEYS: Readonly<Record<string, string>> = {
  started: 'toolCard.observationPhaseStarted',
  updated: 'toolCard.observationPhaseUpdated',
  completed: 'toolCard.observationPhaseCompleted',
  failed: 'toolCard.observationPhaseFailed',
}

function normalizeClosedSetPhrase(raw: string): string {
  return stripJsonRpcErrorCode(raw)
    .trim()
    .replace(/^[`'"‘“]+|[`'"’”]+$/g, '')
    .replace(/[.。!！;；:：]+$/g, '')
    .replace(/\s+/g, ' ')
    .toLowerCase()
}

function matchPolicyDeniedDetailKey(rawDetail: string): string | null {
  const norm = normalizeClosedSetPhrase(rawDetail)
  if (!norm) return null
  return POLICY_DENIED_DETAIL_KEYS[norm] ?? null
}

function matchGuardianRiskNoteKey(rawNote: string): string | null {
  const norm = normalizeClosedSetPhrase(rawNote)
  if (!norm) return null
  const direct = GUARDIAN_RISK_NOTE_KEYS[norm]
  if (direct) return direct
  if (GUARDIAN_TIMEOUT_DYNAMIC_RE.test(norm)) {
    return 'toolCard.guardianNoteTimeout'
  }
  return null
}

function matchOutcomeUnknownSummaryKey(
  rawSummary: string,
  workspaceBound?: boolean | null,
): string | null {
  const norm = normalizeClosedSetPhrase(rawSummary).replace(/\s*(?:—|–|\s-\s)\s*/g, ' - ')
  if (!norm) return null
  if (workspaceBound === false) {
    return OUTCOME_UNKNOWN_UNBOUND_SUMMARY_KEYS[norm] ?? OUTCOME_UNKNOWN_SUMMARY_KEYS[norm] ?? null
  }
  return OUTCOME_UNKNOWN_SUMMARY_KEYS[norm] ?? null
}

function localizeReceiptToolLabel(toolName: string): string {
  const norm = toolName.trim().toLowerCase()
  const key = RECEIPT_BUILTIN_TOOL_LABEL_KEYS[norm]
  return key ? i18n.t(key) : toolName.trim()
}

function shouldRedactProtectedPath(rawPath: string, fullTail = ''): boolean {
  const cleaned = rawPath.trim().replace(/^[`'"‘“]+|[`'"’”]+$/g, '')
  const tailCleaned = fullTail.trim()
  if (!cleaned) return true
  if (/^\[?redacted\]?$/i.test(cleaned)) return true
  if (ABS_OR_HOME_OR_WIN_PATH_RE.test(cleaned)) return true
  if (HOST_ROOT_PATH_RE.test(cleaned) || HOST_ROOT_PATH_RE.test(tailCleaned)) return true
  if (SENSITIVE_PATH_SEGMENT_RE.test(cleaned) || SENSITIVE_PATH_SEGMENT_RE.test(tailCleaned)) {
    return true
  }
  if (SECRET_PREFIX_RE.test(cleaned) || SECRET_PREFIX_RE.test(tailCleaned)) return true
  return false
}

function extractSafeSchemaToolName(rawTail: string): string {
  const cleaned = stripJsonRpcErrorCode(rawTail)
    .trim()
    .replace(/^[`'"‘“]+|[`'"’”]+$/g, '')
    .replace(/[.。!！;；:：]+$/g, '')
    .trim()
  if (!cleaned) return ''
  if (MISSING_CODEX_ITEM_RE.test(cleaned)) return ''
  if (/\s/.test(cleaned)) return ''
  if (!VALID_TOOL_IDENTIFIER_RE.test(cleaned)) return ''
  if (GENERIC_SCHEMA_TARGET_RE.test(cleaned)) return ''
  if (shouldRedactProtectedPath(cleaned, cleaned)) return ''
  return cleaned
}

export interface PermissionHintContext {
  effectivePermissionMode?: SessionPermissionMode | null
  workspaceBound?: boolean | null
}

const POLICY_BOUNDARY_CONTEXT_AWARE_KEYS = new Set<string>([
  'errors.policyDeniedWorkspaceBoundary',
  'errors.policyDeniedOnlyWorkspaceReads',
])

function resolvePolicyBoundaryHintKey(
  defaultKey: string,
  ctx?: PermissionHintContext,
): string {
  if (!ctx) return defaultKey
  if (ctx.workspaceBound === false) return 'errors.policyDeniedUnboundWorkspace'
  if (ctx.effectivePermissionMode === 'read_only_plan') {
    return 'errors.policyDeniedWorkspaceBoundaryReadOnly'
  }
  if (ctx.effectivePermissionMode === 'controlled_approval') {
    return 'errors.policyDeniedWorkspaceBoundaryControlled'
  }
  if (
    ctx.effectivePermissionMode === 'workspace_auto' ||
    ctx.effectivePermissionMode === 'full_autonomy'
  ) {
    return 'errors.policyDeniedWorkspaceBoundaryAuto'
  }
  return defaultKey
}

/**
 * Closed-set 7-locale translator for `AcpRejectionReason::PolicyDenied` details.
 * Fail-closed: any unknown or unmatched detail NEVER echoes `rawDetail`; returns `errors.policyDeniedHint`.
 */
export function localizePolicyDeniedDetail(
  rawDetail: string,
  ctx?: PermissionHintContext,
): string {
  const key = matchPolicyDeniedDetailKey(rawDetail)
  if (key && POLICY_BOUNDARY_CONTEXT_AWARE_KEYS.has(key)) {
    return i18n.t(resolvePolicyBoundaryHintKey(key, ctx))
  }
  if (!key && ctx?.workspaceBound === false) {
    return i18n.t('errors.policyDeniedUnboundWorkspace')
  }
  return i18n.t(key ?? 'errors.policyDeniedHint')
}

/** Strips trailing `[call_id/gen]` / `[sha256:.../gen]` metadata and leading `edit`/`write` verb from targets. */
export function cleanAffectedTargetSummary(raw: string): string {
  return raw
    .trim()
    .replace(/(?:\s*\[[^\]]*\])+\s*$/, '')
    .replace(/^(?:edit|write)\s+/i, '')
    .trim()
}

/** Maps raw tool identifiers (`native_write`, `native_command`, `apply_patch`, `run_shell`, `mcp_invoke`) to localized action verbs. */
export function localizeToolActionName(toolName: string): string {
  const key = TOOL_ACTION_NAME_KEYS[toolName.trim()]
  return key ? i18n.t(key) : toolName
}

function localizePatrolFragment(raw: string): string {
  switch (raw.trim().toLowerCase()) {
    case 'review project rules':
      return i18n.t('needsYou.patrolReviewProjectRulesTitle')
    case 'the selected project has no saved rules.':
    case 'the selected project has no saved rules':
      return i18n.t('needsYou.patrolReviewProjectRulesSummary')
    case 'review workspace selection':
      return i18n.t('needsYou.patrolReviewWorkspaceTitle')
    case 'this bot has no default workspace.':
    case 'this bot has no default workspace':
      return i18n.t('needsYou.patrolReviewWorkspaceSummary')
    default:
      return raw.trim()
  }
}

function localizeNoticeFragment(raw: string): string {
  const trimmed = raw.trim()
  if (!trimmed) return trimmed
  const patrol = localizePatrolFragment(trimmed)
  if (patrol !== trimmed) return patrol
  const daemon = localizeDaemonPromptText(trimmed)
  if (daemon !== trimmed) return daemon
  const recovery = localizeRecoverySummary(trimmed)
  if (recovery !== trimmed) return recovery
  return trimmed
}

/** Localizes non-error system notices (e.g. `"Group dispatch to <name>"`, `"[FYI] ..."`, restart/review/plan/patrol/inbox notices) across all 7 locales. */
export function localizeSystemNoticeMessage(
  rawMessage: string,
  resolveBotName?: (botId: string) => string | undefined,
): string {
  const trimmed = rawMessage.trim()
  if (!trimmed) return rawMessage

  if (DAEMON_RESTART_NOTICE_RE.test(trimmed)) {
    return i18n.t('chat.systemNoticeDaemonRestart')
  }
  if (ASSIGNMENT_CHANGED_RE.test(trimmed)) {
    return i18n.t('chat.systemNoticeAssignmentChanged')
  }
  const wsChangesNotice = WORKSPACE_CHANGES_SUMMARY_RE.exec(trimmed)
  if (wsChangesNotice) {
    const target = cleanAffectedTargetSummary(wsChangesNotice[1]) || wsChangesNotice[1].trim()
    return i18n.t('toolCard.summaryWorkspaceChanges', { target })
  }
  if (ASK_WIZARD_ANSWERED_RE.test(trimmed)) {
    return i18n.t('chat.systemNoticeAskWizardAnswered')
  }
  if (HUMAN_REVIEW_SEALED_RE.test(trimmed)) {
    return i18n.t('chat.systemNoticeHumanReviewSealed')
  }
  if (HUMAN_REVIEW_CANCELLED_RE.test(trimmed)) {
    return i18n.t('chat.systemNoticeHumanReviewCancelled')
  }
  const metaMatch = WORKSPACE_METADATA_REVIEW_RE.exec(trimmed)
  if (metaMatch) {
    const isIncomplete = /^integrity\s+scan\s+incomplete$/i.test(metaMatch[1].trim())
    return i18n.t(
      isIncomplete
        ? 'chat.systemNoticeMetadataReviewIncomplete'
        : 'chat.systemNoticeMetadataReviewUnexpected',
    )
  }
  const planMatch = PLAN_STEP_VERSION_RE.exec(trimmed)
  if (planMatch) {
    return i18n.t('chat.systemNoticePlanStepVersion', {
      planId: planMatch[1].trim(),
      stepId: planMatch[2].trim(),
      version: planMatch[3].trim(),
    })
  }
  const handoffMatch = HANDOFF_CAPSULE_CARRIED_RE.exec(trimmed)
  if (handoffMatch) {
    return i18n.t('chat.systemNoticeHandoffCarriedForward', {
      summary: handoffMatch[1].trim(),
    })
  }

  const dispatchMatch = GROUP_DISPATCH_TO_RE.exec(trimmed)
  if (dispatchMatch) {
    return i18n.t('chat.systemNoticeGroupDispatch', { name: dispatchMatch[1].trim() })
  }

  const fyiMatch = FYI_NOTICE_RE.exec(trimmed)
  if (fyiMatch) {
    const rawTag = fyiMatch[1]?.trim() ?? ''
    const rawBody = fyiMatch[2].trim()
    let botLabel = ''
    if (rawTag) {
      const resolved = resolveBotName?.(rawTag)?.trim()
      if (resolved && !RAW_UUID_PREFIX_RE.test(resolved)) {
        botLabel = resolved
      } else if (!RAW_UUID_PREFIX_RE.test(rawTag)) {
        botLabel = rawTag
      }
    }
    const colonIdx = rawBody.indexOf(':')
    const localizedBody =
      colonIdx > 0
        ? `${localizePatrolFragment(rawBody.slice(0, colonIdx))}：${localizePatrolFragment(rawBody.slice(colonIdx + 1))}`
        : localizePatrolFragment(rawBody)
    const prefix = i18n.t('chat.systemNoticeFyiPrefix')
    return botLabel ? `${prefix} · ${botLabel} · ${localizedBody}` : `${prefix} · ${localizedBody}`
  }

  const emDashIdx = trimmed.indexOf(' — ')
  if (emDashIdx > 0) {
    const leftRaw = trimmed.slice(0, emDashIdx).trim()
    const rightRaw = trimmed.slice(emDashIdx + 3).trim()
    const leftLoc = localizeNoticeFragment(leftRaw)
    let rightLoc = localizeNoticeFragment(rightRaw)
    if (rightLoc === rightRaw && rightRaw.includes(',')) {
      const parts = rightRaw.split(/\s*,\s*/)
      const mapped = parts.map((p) => localizeNoticeFragment(p))
      if (mapped.some((m, idx) => m !== parts[idx])) {
        rightLoc = mapped.join(', ')
      }
    }
    if (leftLoc !== leftRaw || rightLoc !== rightRaw) {
      return `${leftLoc} — ${rightLoc}`
    }
  }

  const fragmentMapped = localizeNoticeFragment(trimmed)
  return fragmentMapped !== trimmed ? fragmentMapped : rawMessage
}

function matchHistoricalStructuredNoticeMessage(
  raw: string,
  ctx?: PermissionHintContext,
): string | null {
  const trimmed = raw.trim()
  if (!trimmed) return null
  const outcomeKey = matchOutcomeUnknownSummaryKey(trimmed, ctx?.workspaceBound)
  if (outcomeKey) {
    return i18n.t(outcomeKey)
  }
  if (CODEX_WORKSPACE_APPROVALS_UNVERIFIED_RE.test(trimmed)) {
    return i18n.t('errors.codexWorkspaceApprovalsUnverified')
  }
  if (ASSIGNMENT_CHANGED_RE.test(trimmed)) {
    return i18n.t('chat.systemNoticeAssignmentChanged')
  }
  if (UNVERIFIED_NATIVE_ACTION_RE.test(trimmed)) {
    return i18n.t(
      ctx?.workspaceBound === false ? 'errors.unknownSideEffectUnbound' : 'errors.unknownSideEffect',
    )
  }
  if (GROUP_LOOP_STOPPED_RE.test(trimmed)) {
    return i18n.t('chat.systemNoticeGroupLoopStopped')
  }
  if (GROUP_HANDOFF_UNAVAILABLE_RE.test(trimmed)) {
    return i18n.t('chat.systemNoticeGroupHandoffUnavailable')
  }
  if (SPEND_LIMIT_STOPPED_RE.test(trimmed)) {
    return i18n.t('chat.systemNoticeSpendLimitStopped')
  }
  if (SPEND_LIMIT_APPROACHING_RE.test(trimmed)) {
    return i18n.t('quota.localSpendWarnDesc')
  }
  if (ENGINE_NO_QUOTA_RE.test(trimmed)) {
    return i18n.t('errors.quotaExhausted')
  }
  const rollbackMatch = MEMORY_ROLLBACK_CONFLICT_RE.exec(trimmed)
  if (rollbackMatch) {
    return i18n.t('chat.systemNoticeMemoryRollbackConflict', {
      turnId: rollbackMatch[1].trim(),
      details: rollbackMatch[2].trim(),
    })
  }
  return null
}

const COMPOSE_VALIDATION_MESSAGE_KEYS: Readonly<Record<string, string>> = {
  'draft id mismatch': 'errors.composeDraftIdMismatch',
  'draft is incomplete': 'errors.composeDraftIncomplete',
  'draft kind and group do not match': 'errors.composeDraftKindGroupMismatch',
  'draft must contain 1 to 16 bots': 'errors.composeBotCountOutOfRange',
  'bot draft must contain exactly one bot': 'errors.composeSingleBotExpected',
  'missing temporary bot id': 'errors.composeMissingTempBotId',
  'duplicate temporary bot id': 'errors.composeDuplicateTempBotId',
  'group members must match draft bots': 'errors.composeGroupMembersMismatch',
  'lead bot must be a group member': 'errors.composeLeadBotNotMember',
  'missing fallback slots': 'errors.composeMissingFallbackSlots',
  'invalid fallback slots': 'errors.composeInvalidFallbackSlots',
}

/** Returns true when `raw` is a bare wire/Rust enum name (e.g. `ValidationFailed`, `validation_failed`). */
export function isBareProtocolEnumMessage(raw: string): boolean {
  return BARE_ENUM_RE.test(raw.trim())
}

const BARE_ENUM_TO_CODE: Readonly<Record<string, ProtocolError['code']>> = {
  backendunavailable: 'backend_unavailable',
  backend_unavailable: 'backend_unavailable',
  policyhardrefusal: 'policy_hard_refusal',
  policy_hard_refusal: 'policy_hard_refusal',
  authexpired: 'auth_expired',
  auth_expired: 'auth_expired',
  quotaexhausted: 'quota_exhausted',
  quota_exhausted: 'quota_exhausted',
  ratelimited: 'rate_limited',
  rate_limited: 'rate_limited',
  validationfailed: 'validation_failed',
  validation_failed: 'validation_failed',
  unauthorized: 'unauthorized',
  notfound: 'not_found',
  conflict: 'conflict',
  backendblocked: 'backend_blocked',
  backendambiguous: 'backend_ambiguous',
  contextoverflow: 'context_overflow',
  unknownsideeffectinflight: 'unknown_side_effect_in_flight',
  unboundworkspacememorydenied: 'unbound_workspace_memory_denied',
  secretredactionblocked: 'secret_redaction_blocked',
  secret_redaction_blocked: 'secret_redaction_blocked',
  usercancelled: 'user_cancelled',
  user_cancelled: 'user_cancelled',
  unsupported: 'unsupported',
  invalidframe: 'invalid_frame',
  invalid_frame: 'invalid_frame',
  maxbothopsreached: 'max_bot_hops_reached',
  max_bot_hops_reached: 'max_bot_hops_reached',
  internal: 'internal',
}

/**
 * Formats a bare protocol enum string (e.g. `"ValidationFailed"`, `"validation_failed"`,
 * `"CommandPolicyDenied"`) using `formatProtocolErrorMessage`, inferring the matching
 * `ProtocolErrorCode` when `codeHint` is absent.
 */
export function formatBareProtocolEnumMessage(raw: string, codeHint?: string): string {
  const trimmed = raw.trim()
  const inferredCode =
    (codeHint as ProtocolError['code'] | undefined) ??
    BARE_ENUM_TO_CODE[trimmed.toLowerCase()] ??
    'internal'
  return formatProtocolErrorMessage({
    code: inferredCode,
    message: trimmed,
    retryable: false,
    recovery_action: { kind: 'none' },
  })
}

const SKILL_NAME_VALIDATION_RE =
  /(?:skill\s+name|name\s+must\s+match|\^\[a-z0-9_-\]\{1,128\}\$|\[a-z0-9_-\]|invalid\s+skill\s+name|skill\s+identifier|name.*(?:128|lowercase|alphanumeric|colon|':'|cannot\s+contain))/i
const SKILL_TRIGGER_VALIDATION_RE =
  /(?:trigger[_\s-]?description.*(?:512|byte|bytes|length|long|control|invalid|empty)|skill\s+trigger.*(?:512|byte|control|invalid))/i
const SKILL_BODY_VALIDATION_RE =
  /(?:body[_\s-]?markdown.*(?:empty|blank|nul|\\0|null\s+byte|invalid)|skill\s+body.*(?:empty|blank|nul|\\0|null\s+byte|invalid))/i

/** Maps structured backend `CreateSkill` validation field hints into localized messages across all 7 locales. */
export function matchSkillValidationMessage(error: ProtocolError): string | null {
  if (error.code !== 'validation_failed') return null
  const combined = `${stripJsonRpcErrorCode(error.message ?? '')} ${error.details ?? ''}`.trim()
  if (!combined) return null
  if (SKILL_NAME_VALIDATION_RE.test(combined)) {
    return i18n.t('skills.validationNameInvalid')
  }
  if (SKILL_TRIGGER_VALIDATION_RE.test(combined)) {
    return i18n.t('skills.validationTriggerInvalid')
  }
  if (SKILL_BODY_VALIDATION_RE.test(combined)) {
    return i18n.t('skills.validationBodyInvalid')
  }
  return null
}

function matchComposeValidationMessage(error: ProtocolError): string | null {
  if (error.code !== 'validation_failed') return null
  const normalized = stripJsonRpcErrorCode(error.message ?? '')
    .trim()
    .replace(/[.。!！]+$/, '')
    .replace(/\s+/g, ' ')
    .toLowerCase()
  const key = COMPOSE_VALIDATION_MESSAGE_KEYS[normalized]
  return key ? i18n.t(key) : null
}

/** Maps backend `ExecVerifyError` diagnostics into clear idiomatic 7-locale messages. */
export function matchExecVerifyErrorMessage(raw: string): string | null {
  const trimmed = raw.trim()
  if (!trimmed) return null
  if (EXEC_VERIFY_NOT_FOUND_RE.test(trimmed)) {
    return i18n.t('tier0Manifest.errors.execNotFound')
  }
  if (EXEC_VERIFY_SYMLINK_RE.test(trimmed)) {
    return i18n.t('tier0Manifest.errors.execSymlinkOrNonCanonical')
  }
  if (EXEC_VERIFY_PERMS_BROAD_RE.test(trimmed)) {
    return i18n.t('tier0Manifest.errors.execPermissionsTooBroad')
  }
  if (EXEC_VERIFY_NOT_EXEC_RE.test(trimmed)) {
    return i18n.t('tier0Manifest.errors.execNotExecutable')
  }
  if (EXEC_VERIFY_SHA_MISMATCH_RE.test(trimmed)) {
    return i18n.t('tier0Manifest.errors.execSha256Mismatch')
  }
  return null
}

/** Strips raw JSON-RPC `-32xxx` codes from user-facing error or tool receipt text (INV-V47-TAIL-06). */
export function stripJsonRpcErrorCode(raw: string): string {
  return raw
    .replace(JSON_RPC_ERROR_PREFIX_RE, '')
    .replace(JSON_RPC_CODE_TOKEN_RE, '')
    .replace(/\s{2,}/g, ' ')
    .replace(/^[:：\-—,\s]+/, '')
    .trim()
}

export function extractToolExitCode(raw?: string | null): number | null {
  if (!raw) return null
  const match = EXIT_CODE_RE.exec(raw)
  if (!match) return null
  const code = Number.parseInt(match[1], 10)
  return Number.isFinite(code) ? code : null
}

function scrubHistoricalHostPaths(text: string): string {
  return text
    .replace(/\/Volumes\/[^\s:'"`()[\]{}]+?\/(?=\.git(?:[/\s:'"`)\]}]|$))/g, '<workspace>/')
    .replace(/\/Volumes\/[^/\s:'"`()[\]{}]+(?:\/[^/\s:'"`()[\]{}]+)*\//g, '<workspace>/')
    .replace(/\/Volumes\/[^/\s:'"`()[\]{}]+/g, '<workspace>')
    .replace(
      /\/(?:private\/)?var\/folders\/[^/\s:'"`()[\]{}]+\/[^/\s:'"`()[\]{}]+\/[TC](?=\/|[\s:'"`)\]}]|$)/g,
      '<tmp>',
    )
    .replace(/\/(?:private\/)?var\/folders\/[^\s:'"`()[\]{}]+/g, '<tmp>')
    .replace(/\/(?:Users|home)\/[^/\s:'"`()[\]{}]+\//g, '<home>/')
    .replace(/\/(?:Users|home)\/[^/\s:'"`()[\]{}]+/g, '<home>')
}

function sanitizeHistoricalNativeCommandTail(rawTail: string): string {
  let result = rawTail.trim()
  if (!result) return ''
  // 1. Multi-line receipts: drop pure macOS xcrun/Seatbelt chatter lines only when substantive lines remain.
  if (/\r?\n/.test(result)) {
    const lines = result
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter(Boolean)
    const substantive = lines.filter((line) => !XCRUN_NOISE_MARKER_RE.test(line))
    if (substantive.length > 0) {
      result = substantive.join('\n')
    }
  }
  // 2. Space-collapsed single-line receipts: strip leading xcrun chatter only when substantive stderr follows.
  if (XCRUN_NOISE_MARKER_RE.test(result)) {
    XCRUN_NOISE_MARKER_GLOBAL_RE.lastIndex = 0
    let lastNoiseEnd = -1
    let m: RegExpExecArray | null
    while ((m = XCRUN_NOISE_MARKER_GLOBAL_RE.exec(result)) !== null) {
      lastNoiseEnd = m.index + m[0].length
    }
    if (lastNoiseEnd >= 0 && lastNoiseEnd < result.length) {
      const afterNoise = result.slice(lastNoiseEnd)
      const errMatch = SUBSTANTIVE_STDERR_START_RE.exec(afterNoise)
      if (errMatch) {
        const offset = errMatch.index + errMatch[0].indexOf(errMatch[1])
        const candidate = afterNoise.slice(offset).trim()
        if (candidate) result = candidate
      }
    }
  }
  return scrubHistoricalHostPaths(result).trim()
}

function extractPreservedNativeCommandTail(raw: string): string | null {
  const match = NATIVE_CMD_FAILED_WITH_TAIL_RE.exec(raw)
  if (!match) return null
  const rawTail = match[1].replace(LEADING_NATIVE_CMD_WRAPPER_RE, '').trim()
  if (!rawTail) return null
  const tail = sanitizeHistoricalNativeCommandTail(rawTail)
  if (!tail) return null
  // Only treat the tail as empty if it consists solely of empty-output / exit-code boilerplate.
  if (!stripCommandFailureBoilerplate(tail)) return null
  return tail
}

function stripCommandFailureBoilerplate(raw: string): string {
  return raw
    .replace(NATIVE_CMD_FAILED_RE, '')
    .replace(COMMAND_EXITED_WITH_RE, '')
    .replace(NO_OUTPUT_FROM_RE, '')
    .replace(EXIT_CODE_GLOBAL_RE, '')
    .replace(/\(\s*\)/g, '')
    .replace(ORPHAN_COMMAND_RE, ' ')
    .replace(/^\s*command\s*\.?\s*$/i, '')
    .replace(/\s{2,}/g, ' ')
    .replace(/^[:：\-—.,;\s]+|[:：\-—.,;\s]+$/g, '')
    .trim()
}

/** Returns true when a tool receipt or protocol error reports system closure of a pending approval on turn end. */
export function isApprovalClosedWithoutAuthMessage(raw?: string | null): boolean {
  if (!raw) return false
  const cleaned = stripJsonRpcErrorCode(raw).trim()
  return APPROVAL_CLOSED_WITHOUT_AUTH_RE.test(cleaned)
}

/** Localizes tool receipt summary text, stripping raw JSON-RPC `-32xxx` codes and system/rejection strings. */
export function localizeToolReceiptSummary(
  rawSummary: string,
  opts?: {
    toolName?: string
    failed?: boolean
    approved?: boolean
    omitExitCodePrefix?: boolean
    workspaceBound?: boolean
  },
): string {
  const cleaned = stripJsonRpcErrorCode(rawSummary)
  if (!cleaned) {
    return opts?.failed ? i18n.t('toolCard.commandExecutionFailed') : ''
  }
  if (isApprovalClosedWithoutAuthMessage(cleaned)) {
    return i18n.t('toolCard.approvalClosedWithTurn')
  }
  if (TURN_NOT_COMPLETED_RE.test(cleaned)) {
    return i18n.t('errors.turnNotCompletedTitle')
  }
  const wsChangesMatch = WORKSPACE_CHANGES_SUMMARY_RE.exec(cleaned)
  if (wsChangesMatch) {
    const target = cleanAffectedTargetSummary(wsChangesMatch[1]) || wsChangesMatch[1].trim()
    return i18n.t('toolCard.summaryWorkspaceChanges', { target })
  }
  const guardianKey = matchGuardianRiskNoteKey(cleaned)
  if (guardianKey) {
    return i18n.t(guardianKey)
  }
  const outcomeUnknownKey = matchOutcomeUnknownSummaryKey(cleaned, opts?.workspaceBound)
  if (outcomeUnknownKey) {
    return i18n.t(outcomeUnknownKey)
  }
  const nativeObsMatch = NATIVE_OBSERVATION_RE.exec(cleaned)
  if (nativeObsMatch) {
    const phaseNorm = nativeObsMatch[1].trim().toLowerCase()
    const phaseKey = OBSERVATION_PHASE_KEYS[phaseNorm] ?? 'toolCard.observationPhaseUnknown'
    return i18n.t('toolCard.summaryNativeObservation', { phase: i18n.t(phaseKey) })
  }
  const staticKey = STATIC_TOOL_RECEIPT_SUMMARY_KEYS[normalizeClosedSetPhrase(cleaned)]
  if (staticKey) {
    return i18n.t(staticKey)
  }
  if (DENIED_READ_ONLY_AUTONOMY_RE.test(cleaned)) {
    return i18n.t('toolCard.summaryDeniedReadOnlyAutonomy')
  }
  if (DENIED_REQUIRES_SETTINGS_RE.test(cleaned)) {
    return i18n.t('toolCard.summaryDeniedRequiresSettingsConfirmation')
  }
  const timeoutMatch = COMMAND_TIMED_OUT_RE.exec(cleaned)
  if (timeoutMatch) {
    return i18n.t('toolCard.summaryCommandTimedOut', { ms: Number(timeoutMatch[1]) })
  }
  const exactExitMatch = EXITED_WITH_CODE_EXACT_RE.exec(cleaned)
  if (exactExitMatch) {
    const code = Number.parseInt(exactExitMatch[1], 10)
    if (Number.isFinite(code)) {
      if (code === 0) return i18n.t('toolCard.summaryExitedZero')
      if (opts?.omitExitCodePrefix) return i18n.t('toolCard.noCommandOutput')
      return i18n.t('toolCard.summaryExitedCode', { code })
    }
  }
  const sys = matchSystemRejectionMessage(cleaned)
  if (sys) {
    return sys.reason ? `${sys.title} ${sys.reason}` : sys.title
  }
  if (cleaned === 'User denied tool execution') {
    return i18n.t('toolCard.rejectedByUser')
  }
  const approvedSessionMatch = TOOL_APPROVED_SESSION_RE.exec(cleaned)
  if (approvedSessionMatch) {
    return i18n.t('toolCard.summaryToolApprovedSession', {
      tool: localizeReceiptToolLabel(approvedSessionMatch[1]),
    })
  }
  const approvedMatch = TOOL_APPROVED_RE.exec(cleaned)
  if (approvedMatch) {
    return i18n.t('toolCard.summaryToolApproved', {
      tool: localizeReceiptToolLabel(approvedMatch[1]),
    })
  }
  const deniedToolMatch = TOOL_DENIED_RE.exec(cleaned)
  if (deniedToolMatch) {
    return i18n.t('toolCard.summaryToolDenied', {
      tool: localizeReceiptToolLabel(deniedToolMatch[1]),
    })
  }
  const nativeEditMatch = NATIVE_WORKSPACE_EDIT_RE.exec(cleaned)
  if (nativeEditMatch) {
    const suffix = nativeEditMatch[1] ? cleanAffectedTargetSummary(nativeEditMatch[1]) : ''
    const base = i18n.t('toolCard.summaryNativeWorkspaceEdit')
    return suffix ? `${base} · ${suffix}` : base
  }
  const nativeCmdMatch = NATIVE_WORKSPACE_COMMAND_RE.exec(cleaned)
  if (nativeCmdMatch) {
    const suffix = nativeCmdMatch[1] ? cleanAffectedTargetSummary(nativeCmdMatch[1]) : ''
    const base = i18n.t('toolCard.summaryNativeWorkspaceCommand')
    return suffix ? `${base} · ${suffix}` : base
  }
  const reusedGrantMatch = REUSED_SESSION_GRANT_RE.exec(cleaned)
  if (reusedGrantMatch) {
    const suffix = reusedGrantMatch[1] ? cleanAffectedTargetSummary(reusedGrantMatch[1]) : ''
    const base = i18n.t('toolCard.summaryReusedSessionGrant')
    return suffix ? `${base} · ${suffix}` : base
  }
  if (WORKSPACE_ACTION_FAILED_RE.test(cleaned)) {
    return i18n.t('toolCard.commandExecutionFailed')
  }
  if (opts?.failed) {
    const linePreservingRaw = rawSummary
      .replace(JSON_RPC_ERROR_PREFIX_RE, '')
      .replace(JSON_RPC_CODE_TOKEN_RE, '')
      .replace(/^[:：\-—,\s]+/, '')
      .trim()
    const preservedTail = extractPreservedNativeCommandTail(linePreservingRaw)
    const exitCode = extractToolExitCode(cleaned)
    if (exitCode !== null && exitCode !== 0) {
      const detail = preservedTail ?? sanitizeHistoricalNativeCommandTail(stripCommandFailureBoilerplate(cleaned))
      if (opts.omitExitCodePrefix) {
        return detail || i18n.t('toolCard.noCommandOutput')
      }
      const prefix = i18n.t('toolCard.executionFailedExitCode', { code: exitCode })
      return detail
        ? `${prefix} — ${detail}`
        : `${prefix} — ${i18n.t('toolCard.noCommandOutput')}`
    }
    if (/\bno\s+output\s+from\b/i.test(cleaned) || /\bnative\s+command\s+failed\b/i.test(cleaned)) {
      const detail = preservedTail ?? sanitizeHistoricalNativeCommandTail(stripCommandFailureBoilerplate(cleaned))
      return detail || i18n.t('toolCard.noCommandOutput')
    }
  }
  return cleaned
}

export function isBranchAlreadyInWorktreeError(error?: {
  code?: string | null
  message?: string | null
  details?: string | null
} | null): boolean {
  if (!error) return false
  const text = `${error.message ?? ''} ${error.details ?? ''}`
  return BRANCH_ALREADY_IN_WORKTREE_RE.test(text)
}

/** Formats branch-switch errors accurately across all 7 locales (INV-V47-TAIL-10). */
export function formatBranchSwitchError(
  error: ProtocolError,
  branchName?: string | null,
): string {
  const raw = `${error.message ?? ''} ${error.details ?? ''}`
  const branch = branchName?.trim() || ''
  if (BRANCH_ALREADY_IN_WORKTREE_RE.test(raw)) {
    return branch
      ? i18n.t('git.branchSwitchAlreadyInWorktreeNamed', { branch })
      : i18n.t('git.branchSwitchAlreadyInWorktree')
  }
  if (error.code === 'not_found' || BRANCH_NOT_FOUND_RE.test(raw)) {
    return branch
      ? i18n.t('git.branchSwitchNotFoundNamed', { branch })
      : i18n.t('git.branchSwitchNotFound')
  }
  if (error.code === 'unauthorized') {
    return i18n.t('git.branchSwitchUnauthorizedRebind')
  }
  return formatProtocolErrorMessage(error)
}

export function hasModifiedWorkspaceFailure(text?: string | null): boolean {
  return Boolean(text && WORKSPACE_MODIFIED_FAILURE_RE.test(text))
}

export function isFileUrlString(url?: string | null): boolean {
  return Boolean(url && /^\s*file:\/\//i.test(url))
}

export function isFileUrlBlockedError(
  error?: { message?: string | null; details?: string | null } | string | null,
): boolean {
  if (!error) return false
  const text = typeof error === 'string' ? error : `${error.message ?? ''} ${error.details ?? ''}`
  return FILE_URL_BLOCKED_RE.test(text)
}

const DAEMON_PROMPT_I18N_MAP: Readonly<Record<string, string>> = {
  'Bot question': 'needsYou.botQuestionTitle',
  'Coordinator budget reached. Review the remaining assignments.': 'needsYou.coordinatorBudgetReached',
  'Assignment changed. Review the group tasks before continuing.': 'chat.systemNoticeAssignmentChanged',
  'Keep stopped': 'needsYou.haltOptionKeepStopped',
  'Review limits before retrying': 'needsYou.haltOptionReviewLimits',
}

const LIVE_RECOVERY_SUMMARY = 'Live external write requires reconciliation'

const RECOVERY_SUMMARY_I18N_MAP: Readonly<Record<string, string>> = {
  [LIVE_RECOVERY_SUMMARY]: 'needsYou.liveExternalWriteReconciliationSummary',
  'External write requires reconciliation': 'needsYou.externalWriteReconciliationSummary',
  'Unverified effect — read-only reconciliation required': 'toolCard.summaryUnverifiedEffect',
  'Read-only reconciliation required': 'toolCard.summaryReconciliationRequired',
  'Separate approval required': 'needsYou.separateApprovalRequiredSummary',
  'Local projection': 'needsYou.localProjectionSummary',
}

/** Returns true when a recovery checkpoint summary denotes a live (non-restart) interruption. */
export function isLiveRecoverySummary(summary?: string | null): boolean {
  return (summary ?? '').trim() === LIVE_RECOVERY_SUMMARY
}

/** Localizes all backend `recovery.rs` summary strings across all 7 locales (single shared table). */
export function localizeRecoverySummary(
  raw: string,
  translate?: (key: string) => string,
  opts?: { workspaceBound?: boolean },
): string {
  const trimmed = raw.trim()
  if (opts?.workspaceBound === false) {
    if (
      trimmed === LIVE_RECOVERY_SUMMARY ||
      trimmed === 'External write requires reconciliation'
    ) {
      const unboundKey = 'needsYou.liveProcessCleanupReconciliationSummaryUnbound'
      return translate ? translate(unboundKey) : i18n.t(unboundKey)
    }
    const unboundOutcome = matchOutcomeUnknownSummaryKey(trimmed, false)
    if (unboundOutcome) {
      return translate ? translate(unboundOutcome) : i18n.t(unboundOutcome)
    }
  }
  const key = RECOVERY_SUMMARY_I18N_MAP[trimmed]
  if (!key) return raw
  return translate ? translate(key) : i18n.t(key)
}

/** Localizes exact hardcoded daemon prompt/option strings across all 7 locales without altering daemon wire literals. */
export function localizeDaemonPromptText(
  raw: string,
  translate?: (key: string) => string,
): string {
  const key = DAEMON_PROMPT_I18N_MAP[raw.trim()]
  if (!key) return raw
  return translate ? translate(key) : i18n.t(key)
}

const VISION_UNSUPPORTED_RE =
  /\b(?:image|images|vision|multimodal|attachment|attachments)\b|图片|图像|视觉|多模态|附件/i

const CONFLICT_FALLBACK_CHAIN_RE = /referenced\s+by\s+(?:an?\s+)?(?:agent\s+)?fallback\s+chain/i
const CONFLICT_BACKGROUND_ROUTE_RE =
  /(?:assigned\s+as\s+the|referenced\s+by(?:\s+the)?)\s+background\s+utility\s+route/i
const CONFLICT_IMAGE_ROUTE_RE =
  /(?:assigned\s+as\s+the|referenced\s+by(?:\s+the)?)\s+image\s+generation\s+route/i
const BARE_CONFLICT_PREFIX_RE = /^(?:(?:http\s*409|resource)\s+)?conflict(?:\s*[:：\-—]\s*|\.?$)/i
const BARE_CONFLICT_ONLY_RE = /^(?:(?:http\s*409|resource)\s+)?conflict\.?$/i

function matchServiceConflictKey(text: string): string | null {
  if (CONFLICT_FALLBACK_CHAIN_RE.test(text)) {
    return 'providers.deleteConflictFallbackChain'
  }
  if (CONFLICT_BACKGROUND_ROUTE_RE.test(text)) {
    return 'providers.deleteConflictBackgroundRoute'
  }
  if (CONFLICT_IMAGE_ROUTE_RE.test(text)) {
    return 'providers.deleteConflictImageRoute'
  }
  return null
}

/**
 * Formats service deletion/update conflict diagnostics into localized user-facing copy.
 */
export function formatServiceConflictMessage(rawMessage: string): string {
  const trimmed = rawMessage.trim()
  if (!trimmed) return i18n.t('providers.deleteInUseError')
  const matchedKey = matchServiceConflictKey(trimmed)
  if (matchedKey) return i18n.t(matchedKey)
  const cleaned = trimmed
    .replace(BARE_CONFLICT_PREFIX_RE, '')
    .replace(/\s*\(conflict\)\s*$/i, '')
    .trim()
  if (!cleaned || BARE_CONFLICT_ONLY_RE.test(cleaned)) {
    return i18n.t('providers.deleteInUseError')
  }
  return cleaned
}

export const NON_RETRYABLE_ERROR_CODES: ReadonlySet<string> = new Set([
  'unknown_side_effect_in_flight',
  'conflict',
  'secret_redaction_blocked',
  'policy_hard_refusal',
  'validation_failed',
])

export function isNonRetryableErrorCode(code?: string | null): boolean {
  return Boolean(code && NON_RETRYABLE_ERROR_CODES.has(code))
}

export function extractBotPrefixFromNotice(message: string): {
  botLabel: string | null
  cleanMessage: string
} {
  const trimmed = message.trimStart()
  const match = BOT_PREFIX_RE.exec(trimmed)
  if (!match) return { botLabel: null, cleanMessage: message }
  const label = match[1].trim()
  if (!label || label.toUpperCase() === 'FYI') {
    return { botLabel: null, cleanMessage: message }
  }
  return { botLabel: label, cleanMessage: match[2] }
}

export function isInlineSessionErrorVisibleInChat(params: {
  activeSessionError:
    | { turn_id?: string | null; bot_id?: string | null; error: { code?: string | null } }
    | null
    | undefined
  entries: readonly TimelineEntry[] | undefined
  snapshotTruncated?: boolean
  snapshotHeadSeq?: number | null
  isResolvedUnknownSideEffect?: boolean
}): boolean {
  const {
    activeSessionError,
    entries,
    snapshotTruncated = false,
    snapshotHeadSeq = null,
    isResolvedUnknownSideEffect = false,
  } = params
  if (!activeSessionError) return false
  const code = activeSessionError.error.code ?? null
  if (isResolvedUnknownSideEffect) return false
  if (code === 'unknown_side_effect_in_flight') return true
  if (!activeSessionError.turn_id) return true
  if (!entries || entries.length === 0) return false
  if (snapshotTruncated) return false
  if (snapshotHeadSeq != null && snapshotHeadSeq > entries[entries.length - 1].seq) {
    return false
  }
  const lastUserIdx = findLastUserIndexInActiveEpoch(entries)
  if (lastUserIdx < 0) return false
  return !entries
    .slice(lastUserIdx + 1)
    .some((e) => e.kind.kind === 'assistant_message' && !isInterruptedAssistant(e.kind))
}

export function shouldSuppressSystemNoticeEntry(params: {
  entry: TimelineEntry
  snapshotEntries: readonly TimelineEntry[] | undefined
  activeSessionError:
    | { turn_id?: string; bot_id?: string; error: { code?: string | null } }
    | null
    | undefined
  botDisplayName?: (botId: string) => string
  snapshotTruncated?: boolean
  snapshotHeadSeq?: number | null
  isResolvedUnknownSideEffect?: boolean
}): boolean {
  const {
    entry,
    snapshotEntries,
    activeSessionError,
    botDisplayName,
    snapshotTruncated = false,
    snapshotHeadSeq = null,
    isResolvedUnknownSideEffect = false,
  } = params
  if (entry.kind.kind !== 'system_notice') return false
  const code = entry.kind.code ?? null
  const parsed = extractBotPrefixFromNotice(entry.kind.message)

  const lastUserIdx = findLastUserIndexInActiveEpoch(snapshotEntries)
  const trailing = lastUserIdx >= 0 && snapshotEntries ? snapshotEntries.slice(lastUserIdx + 1) : []
  const isInTrailing = lastUserIdx >= 0 && trailing.some((e) => e.seq === entry.seq)

  if (isInTrailing) {
    const sameKey = trailing.filter((e) => {
      if (e.kind.kind !== 'system_notice') return false
      if ((e.kind.code ?? null) !== code) return false
      const p = extractBotPrefixFromNotice(e.kind.message)
      return p.botLabel === parsed.botLabel && p.cleanMessage.trim() === parsed.cleanMessage.trim()
    })
    if (sameKey.length > 1 && sameKey[sameKey.length - 1].seq !== entry.seq) {
      return true
    }
  }

  if (code && activeSessionError?.error.code === code) {
    const inlineVisible = isInlineSessionErrorVisibleInChat({
      activeSessionError,
      entries: snapshotEntries,
      snapshotTruncated,
      snapshotHeadSeq,
      isResolvedUnknownSideEffect,
    })
    if (!inlineVisible) {
      return false
    }
    const activeBotLabel = activeSessionError.bot_id
      ? (botDisplayName?.(activeSessionError.bot_id) ?? activeSessionError.bot_id)
      : null
    if (parsed.botLabel && activeBotLabel && parsed.botLabel !== activeBotLabel) {
      return false
    }
    if (!snapshotEntries || snapshotEntries.length === 0) {
      return true
    }
    const matchingTrailing = trailing.filter((e) => {
      if (e.kind.kind !== 'system_notice' || e.kind.code !== code) return false
      if (!activeBotLabel) return true
      const p = extractBotPrefixFromNotice(e.kind.message)
      return !p.botLabel || p.botLabel === activeBotLabel
    })
    const latestMatching = matchingTrailing[matchingTrailing.length - 1]
    if (isInTrailing && latestMatching?.seq === entry.seq) {
      if (code === 'unknown_side_effect_in_flight') {
        const hasCompletedUnrelatedAnswer = trailing.some(
          (e) =>
            e.kind.kind === 'assistant_message' &&
            e.kind.turn_id !== activeSessionError.turn_id &&
            (!activeSessionError.bot_id || e.kind.bot_id === activeSessionError.bot_id) &&
            !e.kind.tool_receipts.some((r) => r.status === 'outcome_unknown'),
        )
        if (hasCompletedUnrelatedAnswer) return false
      }
      return true
    }
  }

  return false
}

function lookupEngineLabel(
  rawId: string | null | undefined,
  backends?: AgentBackendStatus[],
): string {
  const cleaned = (rawId ?? '').trim()
  if (!cleaned || BARE_ENUM_RE.test(cleaned)) {
    return i18n.t('chat.structuredErrors.defaultEngine')
  }
  const matched = backends?.find(
    (b) =>
      b.backend_id.toLowerCase() === cleaned.toLowerCase() ||
      b.brand_key?.toLowerCase() === cleaned.toLowerCase() ||
      b.display_name.toLowerCase() === cleaned.toLowerCase(),
  )
  return matched?.display_name ?? cleaned
}

function lookupModelLabel(
  rawModel: string | null | undefined,
  rawEngine: string | null | undefined,
  backends?: AgentBackendStatus[],
): string {
  const modelClean = (rawModel ?? '').trim()
  if (modelClean && !BARE_ENUM_RE.test(modelClean)) {
    for (const b of backends ?? []) {
      const desc = b.model_descriptors?.find((m) => m.id === modelClean)
      if (desc?.display_name) return desc.display_name
    }
    return modelClean
  }
  if (rawEngine) return lookupEngineLabel(rawEngine, backends)
  return i18n.t('chat.structuredErrors.defaultModel')
}

export function isStructuredSystemNoticeError(
  code?: string | null,
  message?: string | null,
): boolean {
  if (code != null && String(code).trim().length > 0) return true
  const msg = (message ?? '').trim()
  if (!msg) return false
  if (
    /^(?:backend_blocked|cli_unauthenticated|workspace_required|backend_transient)\b/i.test(msg) ||
    NATIVE_HEXIGNORE_ACTIVE_RE.test(msg) ||
    NATIVE_HEXIGNORE_ERROR_RE.test(msg) ||
    READ_ONLY_PLAN_DENIED_RE.test(msg) ||
    /protected[_\s-]?path[_\s-]?denied|protected\s+path\b/i.test(msg) ||
    COMMAND_POLICY_DENIED_RE.test(msg) ||
    NATIVE_PERMISSION_DENIED_RE.test(msg) ||
    CURRENT_PERMISSIONS_DENIED_RE.test(msg) ||
    GROUP_OPERATION_DENIED_RE.test(msg) ||
    APPROVAL_CLOSED_WITHOUT_AUTH_RE.test(msg) ||
    TURN_NOT_COMPLETED_RE.test(msg) ||
    DENIED_BY_POLICY_RE.test(msg) ||
    POLICY_DENIED_RE.test(msg) ||
    SCHEMA_REJECTED_RE.test(msg) ||
    REJECTED_ACTION_RE.test(msg) ||
    WORKSPACE_MODIFIED_FAILURE_RE.test(msg) ||
    SKILL_DIGEST_CHANGED_RE.test(msg) ||
    SKILL_WORKTREE_DIVERGENCE_RE.test(msg) ||
    CODEX_WORKSPACE_APPROVALS_UNVERIFIED_RE.test(msg) ||
    matchOutcomeUnknownSummaryKey(msg) !== null
  ) {
    return true
  }
  return BARE_ENUM_RE.test(msg)
}

/**
 * Classifies structured non-user system/policy/protected-path/read-only-plan/schema denial text
 * so system denials NEVER misattribute fault to user cancellation (`permission_denied_by_user`).
 */
export function matchSystemRejectionMessage(
  rawText: string,
  ctx?: PermissionHintContext,
): { title: string; reason: string; rawCode: string } | null {
  const trimmed = rawText.trim()
  if (!trimmed) return null
  const normalized = stripJsonRpcErrorCode(trimmed) || trimmed
  const unprefixed = normalized.replace(NATIVE_PERMISSION_DENIED_PREFIX_RE, '').trim()
  const matchTarget = unprefixed || normalized

  const skillDigestMatch = SKILL_DIGEST_CHANGED_RE.exec(matchTarget)
  if (skillDigestMatch) {
    return {
      title: i18n.t('errors.skillDigestChangedTitle', { name: skillDigestMatch[1].trim() }),
      reason: i18n.t('errors.skillDigestChangedHint'),
      rawCode: 'policy_hard_refusal',
    }
  }
  const skillDivergenceMatch = SKILL_WORKTREE_DIVERGENCE_RE.exec(matchTarget)
  if (skillDivergenceMatch) {
    return {
      title: i18n.t('errors.skillWorktreeDivergenceTitle', {
        name: skillDivergenceMatch[1].trim(),
      }),
      reason: i18n.t('errors.skillWorktreeDivergenceHint'),
      rawCode: 'policy_hard_refusal',
    }
  }

  const deniedByPolicyMatch = DENIED_BY_POLICY_RE.exec(matchTarget)
  if (deniedByPolicyMatch) {
    const title = i18n.t('errors.policyDeniedTitle')
    const rawDetail = stripJsonRpcErrorCode(deniedByPolicyMatch[1] ?? '').trim()
    const guardianKey = matchGuardianRiskNoteKey(rawDetail)
    const reason = guardianKey ? i18n.t(guardianKey) : localizePolicyDeniedDetail(rawDetail, ctx)
    return {
      title,
      reason: reason === title ? '' : reason,
      rawCode: 'policy_hard_refusal',
    }
  }
  if (READ_ONLY_PLAN_DENIED_RE.test(matchTarget)) {
    return {
      title: i18n.t('errors.readOnlyPlanDeniedTitle'),
      reason: i18n.t('errors.readOnlyPlanDeniedHint'),
      rawCode: 'policy_hard_refusal',
    }
  }
  if (/protected[_\s-]?path[_\s-]?denied|protected\s+path\b/i.test(matchTarget)) {
    const m = PROTECTED_PATH_DENIED_RE.exec(matchTarget)
    const tailMatch = PROTECTED_PATH_FULL_TAIL_RE.exec(matchTarget)
    const relPath = m?.[1]?.replace(/[.。]+$/, '') ?? ''
    const fullTail = tailMatch?.[1] ?? relPath
    const safePath = shouldRedactProtectedPath(relPath, fullTail) ? '' : relPath
    return {
      title: safePath
        ? i18n.t('errors.protectedPathDeniedTitle', { path: safePath })
        : i18n.t('errors.protectedPathDeniedGenericTitle'),
      reason: i18n.t('errors.protectedPathDeniedHint'),
      rawCode: 'policy_hard_refusal',
    }
  }
  if (COMMAND_POLICY_DENIED_RE.test(matchTarget)) {
    return {
      title: i18n.t('errors.commandPolicyDeniedTitle'),
      reason: i18n.t('errors.commandPolicyDeniedHint'),
      rawCode: 'policy_hard_refusal',
    }
  }
  const schemaMatch = SCHEMA_REJECTED_RE.exec(matchTarget)
  if (schemaMatch) {
    const tool = extractSafeSchemaToolName(schemaMatch[1] ?? '')
    return {
      title: tool
        ? i18n.t('errors.schemaRejectedTitle', { tool })
        : i18n.t('errors.schemaRejectedGenericTitle'),
      reason: i18n.t('errors.schemaRejectedHint'),
      rawCode: 'validation_failed',
    }
  }
  const hexignoreActiveMatch = NATIVE_HEXIGNORE_ACTIVE_RE.exec(matchTarget)
  if (hexignoreActiveMatch) {
    const engine = lookupEngineLabel(hexignoreActiveMatch[1])
    return {
      title: i18n.t('chat.structuredErrors.nativeHexignoreActiveTitle', { engine }),
      reason: i18n.t('chat.structuredErrors.nativeHexignoreActiveDesc'),
      rawCode: 'policy_hard_refusal',
    }
  }
  const hexignoreErrorMatch = NATIVE_HEXIGNORE_ERROR_RE.exec(matchTarget)
  if (hexignoreErrorMatch) {
    const engine = lookupEngineLabel(hexignoreErrorMatch[1])
    return {
      title: i18n.t('chat.structuredErrors.nativeHexignoreErrorTitle', { engine }),
      reason: i18n.t('chat.structuredErrors.nativeHexignoreErrorDesc'),
      rawCode: 'policy_hard_refusal',
    }
  }
  if (CURRENT_PERMISSIONS_DENIED_RE.test(matchTarget)) {
    return {
      title: i18n.t('errors.currentPermissionsDeniedTitle'),
      reason: i18n.t(
        ctx?.workspaceBound === false
          ? 'errors.policyDeniedUnboundWorkspace'
          : 'errors.policyDeniedHint',
      ),
      rawCode: 'policy_hard_refusal',
    }
  }
  if (GROUP_OPERATION_DENIED_RE.test(matchTarget)) {
    return {
      title: i18n.t('errors.groupOperationDeniedTitle'),
      reason: i18n.t('errors.groupOperationDeniedHint'),
      rawCode: 'policy_hard_refusal',
    }
  }
  const policyMatch = POLICY_DENIED_RE.exec(matchTarget)
  if (policyMatch) {
    const title = i18n.t('errors.policyDeniedTitle')
    const rawDetail = stripJsonRpcErrorCode(policyMatch[1] ?? '').trim()
    const reason = localizePolicyDeniedDetail(rawDetail, ctx)
    return {
      title,
      reason: reason === title ? '' : reason,
      rawCode: 'policy_hard_refusal',
    }
  }
  if (NATIVE_PERMISSION_DENIED_RE.test(normalized)) {
    return {
      title: i18n.t('errors.nativePermissionDeniedTitle'),
      reason: i18n.t(
        ctx?.workspaceBound === false
          ? 'errors.policyDeniedUnboundWorkspace'
          : 'errors.nativePermissionDeniedHint',
      ),
      rawCode: 'policy_hard_refusal',
    }
  }
  return null
}

/** Localizes known assistant-message rejection sentinels without misattributing system denials to user decline. */
export function localizeAssistantRejectionText(
  text: string,
  ctx?: PermissionHintContext,
): string | null {
  const trimmed = text.trim()
  if (!trimmed) return null
  if (isApprovalClosedWithoutAuthMessage(trimmed)) {
    return i18n.t('errors.approvalClosedWithTurnTitle')
  }
  const systemMatch = matchSystemRejectionMessage(trimmed, ctx)
  if (systemMatch) {
    return systemMatch.reason ? `${systemMatch.title} ${systemMatch.reason}` : systemMatch.title
  }
  if (trimmed === 'Requested action was rejected.') {
    return i18n.t('chat.rejectedActionSettled')
  }
  return null
}

const RECOMMENDED_OPTION_SUFFIX_RE =
  /(?:\s*[([（【]\s*recommended\s*[)\]）】]|\s*(?:[-–—]|,|，)\s*recommended)\s*$/i
const RECOMMENDED_OPTION_PREFIX_RE =
  /^\s*(?:[([（【]\s*recommended\s*[)\]）】]|recommended\s*[:：\-–—])\s*/i

/** Strips English `(Recommended)` / dash / comma markers from option labels so UI renders a localized badge. */
export function parseOptionRecommendedLabel(
  rawLabel: string,
  recommended?: boolean,
): { cleanLabel: string; isRecommended: boolean } {
  let clean = rawLabel.trim()
  let isRecommended = Boolean(recommended)
  while (RECOMMENDED_OPTION_SUFFIX_RE.test(clean)) {
    clean = clean.replace(RECOMMENDED_OPTION_SUFFIX_RE, '').trim()
    isRecommended = true
  }
  while (RECOMMENDED_OPTION_PREFIX_RE.test(clean)) {
    clean = clean.replace(RECOMMENDED_OPTION_PREFIX_RE, '').trim()
    isRecommended = true
  }
  return { cleanLabel: clean || rawLabel, isRecommended }
}

export function enrichTurnFailedProtocolError(
  error: ProtocolError,
  ctx: {
    backendId?: string | null
    modelId?: string | null
    committedToolCount?: number
  },
): ProtocolError {
  if (error.code !== 'backend_unavailable') return error
  const baseDetails = error.details ?? ''
  const tokens: string[] = []
  if (!/backend_transient:/i.test(baseDetails) && (ctx.backendId || ctx.modelId)) {
    tokens.push(`backend_transient:${ctx.backendId ?? ''}:${ctx.modelId ?? ''}`)
  }
  const count = ctx.committedToolCount ?? 0
  if (count > 0 && !/committed_tools:\d+/i.test(baseDetails)) {
    tokens.push(`committed_tools:${count}`)
  }
  if (tokens.length === 0) return error
  return { ...error, details: [baseDetails, ...tokens].filter(Boolean).join(' ') }
}

function extractAndStripMachineDiagnosticTokens(text: string): {
  stripped: string
  tokens: string[]
} {
  const tokens: string[] = []
  const seen = new Set<string>()
  const stripped = text
    .replace(MACHINE_DIAGNOSTIC_TOKEN_RE, (match) => {
      const trimmed = match.trim()
      if (trimmed && !seen.has(trimmed)) {
        seen.add(trimmed)
        tokens.push(trimmed)
      }
      return ' '
    })
    .replace(/[ \t]{2,}/g, ' ')
    .replace(/\s+([,，;；.。])/g, '$1')
    .trim()
  return { stripped, tokens }
}

function parseWorkspaceModifiedFailure(
  message: string,
  details: string,
): { count: number; files: string; diagnosticTokens: string[] } | null {
  const msgClean = extractAndStripMachineDiagnosticTokens(message)
  const detailsClean = extractAndStripMachineDiagnosticTokens(details)
  const wsModifiedMatch =
    WORKSPACE_MODIFIED_FAILURE_RE.exec(msgClean.stripped) ??
    WORKSPACE_MODIFIED_FAILURE_RE.exec(detailsClean.stripped)
  if (!wsModifiedMatch) return null
  const parsedCount = Number.parseInt(wsModifiedMatch[1], 10)
  const count = Number.isFinite(parsedCount) ? parsedCount : 1
  const files = (wsModifiedMatch[2] ?? '')
    .trim()
    .replace(/^[,，;；\s]+|[,，;；\s]+$/g, '')
  const diagnosticTokens = [...msgClean.tokens]
  for (const token of detailsClean.tokens) {
    if (!diagnosticTokens.includes(token)) {
      diagnosticTokens.push(token)
    }
  }
  return { count, files, diagnosticTokens }
}

function formatWorkspaceModifiedDetailLines(parsed: {
  count: number
  files: string
  diagnosticTokens: string[]
}): string {
  const rawLocalized = i18n.t('errors.turnFailedModifiedWorkspaceDetail', {
    count: parsed.count,
    files: parsed.files,
  })
  const summaryLine = parsed.files
    ? rawLocalized
    : rawLocalized.replace(/\s*[:：]\s*$/, '').trim()
  return parsed.diagnosticTokens.length > 0
    ? `${summaryLine}\n${parsed.diagnosticTokens.join(' ')}`
    : summaryLine
}

const TECHNICAL_DETAILS_BOILERPLATE_PATTERNS: readonly RegExp[] = [
  /^this\s+native\s+engine\s+cannot\s+run(?:\s+with\s+the\s+current\s+local\s+login\s+or\s+permissions)?\.?$/i,
  SIGN_IN_ENGINE_AGAIN_RE,
  /^bind\s+a\s+workspace\s+to\s+use\s+this\s+operation\.?$/i,
  ENGINE_TEMP_UNAVAILABLE_RE,
  ENGINE_NO_QUOTA_RE,
  STALE_ATTEMPT_BOILERPLATE_RE,
  /^the\s+current\s+permissions\s+do\s+not\s+allow\s+this\s+operation\.?$/i,
  TURN_NOT_COMPLETED_RE,
  /^requested\s+action\s+was\s+rejected\.?$/i,
  /^approval\s+closed\s+without\s+authorization\.?$/i,
  /^group\s+operation\s+denied\.?$/i,
  /^no\s+ready\s+(?:llm|ai)\s+engine(?:\s+route)?\s+(?:is\s+)?available\.?$/i,
  /^keychain\s+storage\s+unavailable\.?$/i,
  /^unexpected\s+protocol\s+frame\.?$/i,
  UNVERIFIED_NATIVE_ACTION_RE,
  GROUP_LOOP_STOPPED_RE,
  GROUP_HANDOFF_UNAVAILABLE_RE,
  SPEND_LIMIT_STOPPED_RE,
  SPEND_LIMIT_APPROACHING_RE,
  CODEX_WORKSPACE_APPROVALS_UNVERIFIED_RE,
  ASSIGNMENT_CHANGED_RE,
  /^live\s+external\s+write\s+requires\s+reconciliation\.?$/i,
  /^external\s+write\s+requires\s+reconciliation\.?$/i,
]

function isTechnicalDetailsBoilerplateLine(line: string): boolean {
  const cleaned = stripJsonRpcErrorCode(line).trim()
  if (!cleaned) return true
  if (BARE_ENUM_RE.test(cleaned)) return true
  if (matchOutcomeUnknownSummaryKey(cleaned) !== null) return true
  if (TECHNICAL_DETAILS_BOILERPLATE_PATTERNS.some((re) => re.test(cleaned))) return true
  return matchSystemRejectionMessage(cleaned) !== null
}

/**
 * Strips known backend English boilerplate sentences (all 8 `TurnFailureDiagnostic::new`
 * messages in `handoff.rs` plus closed-set system sentinels) from technical details while
 * preserving all machine diagnostic tokens and non-boilerplate details verbatim.
 */
export function sanitizeTechnicalDetails(
  details: string | null | undefined,
  message: string | null | undefined,
): string | null {
  const sources = [details?.trim() ?? '', message?.trim() ?? ''].filter(Boolean)
  if (sources.length === 0) return null

  const keptLines: string[] = []
  const seenLines = new Set<string>()
  const preservedTokens: string[] = []
  const seenTokens = new Set<string>()
  const tokensInKeptLines = new Set<string>()

  for (const source of sources) {
    for (const rawLine of source.split(/\r?\n/)) {
      const line = rawLine.trim()
      if (!line) continue
      const { stripped, tokens } = extractAndStripMachineDiagnosticTokens(line)
      for (const token of tokens) {
        if (!seenTokens.has(token)) {
          seenTokens.add(token)
          preservedTokens.push(token)
        }
      }
      if (!stripped || isTechnicalDetailsBoilerplateLine(stripped)) continue
      if (!seenLines.has(line)) {
        seenLines.add(line)
        keptLines.push(line)
        for (const token of tokens) tokensInKeptLines.add(token)
      }
    }
  }

  const trailingTokens = preservedTokens.filter((token) => !tokensInKeptLines.has(token))
  if (trailingTokens.length > 0) keptLines.push(trailingTokens.join(' '))
  return keptLines.length > 0 ? keptLines.join('\n') : null
}

export function parseStructuredChatError(input: {
  code?: ErrorCode | string | null
  message?: string | null
  details?: string | null
  recovery_action?: ErrorRecoveryAction | null
  backends?: AgentBackendStatus[]
  model?: string | null
  committedToolCount?: number | null
  canRetry?: boolean
  hideSwitchBackend?: boolean
  effectivePermissionMode?: SessionPermissionMode | null
  workspaceBound?: boolean | null
}): StructuredErrorModel {
  const permCtx: PermissionHintContext | undefined =
    input.effectivePermissionMode !== undefined || input.workspaceBound !== undefined
      ? {
          effectivePermissionMode: input.effectivePermissionMode,
          workspaceBound: input.workspaceBound,
        }
      : undefined
  const code = input.code ? String(input.code) : null
  const message = (input.message ?? '').trim()
  const details = (input.details ?? '').trim()
  const combined =
    message && details && message !== details ? `${message}\n${details}` : message || details
  const action = input.recovery_action ?? null
  const rawDetails = sanitizeTechnicalDetails(details, message)

  // INV-V46-SEC3-05: Hoist post-write failure above stale_attempt_epoch / backend_unavailable and all
  // other retryable branches (only below unknown_side_effect_in_flight) so blind retry is never offered.
  const isUnknownSideEffect =
    code === 'unknown_side_effect_in_flight' || action?.kind === 'inspect_unknown_side_effect'
  if (!isUnknownSideEffect) {
    const wsModified = parseWorkspaceModifiedFailure(message, details)
    if (wsModified) {
      const rawReason = i18n.t('errors.turnFailedModifiedWorkspaceDesc', {
        paths: wsModified.files,
      })
      const reason = wsModified.files
        ? rawReason
        : rawReason.replace(/\s*[:：]\s*$/, '').trim()
      return {
        category: 'generic',
        title: i18n.t('errors.turnFailedModifiedWorkspaceTitle', {
          count: wsModified.count,
        }),
        reason,
        primaryAction: {
          kind: 'open_turn_diff',
          label: i18n.t('diff.viewChangesAction'),
        },
        secondaryAction: null,
        rawCode: code ?? 'internal',
        rawDetails: formatWorkspaceModifiedDetailLines(wsModified),
      }
    }
  }

  const blockedMatch = /(?:backend_blocked|native_blocked)(?::([^\s:,;]+))?/i.exec(combined)
  if (
    action?.kind === 'open_permissions_settings' ||
    code === 'backend_blocked' ||
    blockedMatch ||
    NATIVE_ENGINE_BLOCKED_RE.test(combined)
  ) {
    const engine = lookupEngineLabel(blockedMatch?.[1], input.backends)
    const preferPermissions =
      action?.kind === 'open_permissions_settings' || NATIVE_ENGINE_BLOCKED_RE.test(combined)
    const permAction: StructuredErrorAction = {
      kind: 'open_permissions_settings',
      label: i18n.t('chat.structuredErrors.actionOpenPermissions'),
    }
    const enginesAction: StructuredErrorAction = {
      kind: 'open_engines_usage',
      label: i18n.t('chat.structuredErrors.actionCheckEngines'),
    }
    return {
      category: 'backend_blocked',
      title: i18n.t('chat.structuredErrors.backendBlockedTitle', { engine }),
      reason: i18n.t('chat.structuredErrors.backendBlockedDesc'),
      primaryAction: preferPermissions ? permAction : enginesAction,
      secondaryAction: preferPermissions ? enginesAction : permAction,
      rawCode: code ?? 'backend_blocked',
      rawDetails,
    }
  }

  const unauthMatch = /cli_unauthenticated(?::([^\s:,;]+))?/i.exec(combined)
  if (
    action?.kind === 'reauthenticate' ||
    code === 'auth_expired' ||
    unauthMatch ||
    SIGN_IN_ENGINE_AGAIN_RE.test(message)
  ) {
    const engineId =
      action?.kind === 'reauthenticate' ? action.backend_id : unauthMatch?.[1]
    const engine = lookupEngineLabel(engineId, input.backends)
    return {
      category: 'cli_unauthenticated',
      title: i18n.t('chat.structuredErrors.unauthTitle', { engine }),
      reason: i18n.t('chat.structuredErrors.unauthDesc'),
      primaryAction: {
        kind: 'open_engines_usage',
        label: i18n.t('chat.structuredErrors.actionGoLogin'),
      },
      secondaryAction: null,
      rawCode: code ?? 'auth_expired',
      rawDetails,
    }
  }

  const wsMatch = /workspace_required(?::([^\s:,;]+))?/i.exec(combined)
  if (
    action?.kind === 'bind_workspace' ||
    code === 'unbound_workspace_memory_denied' ||
    wsMatch ||
    BIND_WORKSPACE_REQUIRED_RE.test(combined)
  ) {
    return {
      category: 'workspace_required',
      title: i18n.t('chat.structuredErrors.workspaceRequiredTitle'),
      reason: i18n.t('chat.structuredErrors.workspaceRequiredDesc'),
      primaryAction: {
        kind: 'bind_workspace',
        label: i18n.t('chat.structuredErrors.actionPickWorkspace'),
      },
      secondaryAction: null,
      rawCode: code ?? 'policy_hard_refusal',
      rawDetails,
    }
  }

  if (NO_READY_HIRING_ENGINE_RE.test(combined)) {
    return {
      category: 'generic',
      title: i18n.t('errors.noReadyHiringEngineTitle'),
      reason: i18n.t('errors.noReadyHiringEngineDesc'),
      primaryAction: {
        kind: 'open_engines_usage',
        label: i18n.t('chat.structuredErrors.actionCheckEngines'),
      },
      secondaryAction: {
        kind: 'open_providers_settings',
        label: i18n.t('chat.structuredErrors.actionOpenProviders'),
      },
      rawCode: code ?? 'backend_unavailable',
      rawDetails,
    }
  }

  if (/keychain\s+storage\s+unavailable/i.test(combined)) {
    return {
      category: 'generic',
      title: i18n.t('errors.keychainUnavailable'),
      reason: '',
      primaryAction: null,
      secondaryAction: null,
      rawCode: code ?? 'backend_unavailable',
      rawDetails,
    }
  }

  const hexignoreActiveMatch = NATIVE_HEXIGNORE_ACTIVE_RE.exec(combined)
  if (hexignoreActiveMatch) {
    const engine = lookupEngineLabel(hexignoreActiveMatch[1], input.backends)
    return {
      category: 'generic',
      title: i18n.t('chat.structuredErrors.nativeHexignoreActiveTitle', { engine }),
      reason: i18n.t('chat.structuredErrors.nativeHexignoreActiveDesc'),
      primaryAction: input.hideSwitchBackend
        ? null
        : {
            kind: 'switch_backend',
            label: i18n.t('chat.structuredErrors.actionSwitchToApiEngine'),
          },
      secondaryAction: null,
      rawCode: code ?? 'policy_hard_refusal',
      rawDetails,
    }
  }

  const hexignoreErrorMatch = NATIVE_HEXIGNORE_ERROR_RE.exec(combined)
  if (hexignoreErrorMatch) {
    const engine = lookupEngineLabel(hexignoreErrorMatch[1], input.backends)
    return {
      category: 'generic',
      title: i18n.t('chat.structuredErrors.nativeHexignoreErrorTitle', { engine }),
      reason: i18n.t('chat.structuredErrors.nativeHexignoreErrorDesc'),
      primaryAction: null,
      secondaryAction: null,
      rawCode: code ?? 'policy_hard_refusal',
      rawDetails,
    }
  }

  const transientMatch = /backend_transient(?::([^\s:,;]*))?(?::([^\s:,;]+))?/i.exec(combined)
  const committedToolsMatch = /committed_tools:(\d+)/i.exec(combined)
  const committedTools =
    input.committedToolCount ??
    (committedToolsMatch ? Number.parseInt(committedToolsMatch[1], 10) : 0)
  if (
    action?.kind === 'switch_backend' ||
    code === 'backend_unavailable' ||
    transientMatch ||
    /^BackendUnavailable$/i.test(message) ||
    ENGINE_TEMP_UNAVAILABLE_RE.test(message)
  ) {
    const model = lookupModelLabel(
      input.model ?? transientMatch?.[2],
      transientMatch?.[1],
      input.backends,
    )
    const reason =
      committedTools > 0
        ? i18n.t('chat.structuredErrors.transientDescWithTools', { count: committedTools })
        : i18n.t('chat.structuredErrors.transientDesc')
    return {
      category: 'backend_transient',
      title: i18n.t('chat.structuredErrors.transientTitle', { model }),
      reason,
      primaryAction: {
        kind: 'retry_last_turn',
        label: i18n.t('common.retry'),
      },
      secondaryAction: input.hideSwitchBackend
        ? null
        : {
            kind: 'switch_backend',
            label: i18n.t('chat.structuredErrors.actionSwitchEngine'),
          },
      rawCode: code ?? 'backend_unavailable',
      rawDetails,
    }
  }

  if (code === 'context_overflow' && OUTPUT_TRUNCATED_OVERFLOW_RE.test(combined)) {
    return {
      category: 'generic',
      title: i18n.t('chat.structuredErrors.outputTruncatedTitle'),
      reason: i18n.t('chat.structuredErrors.outputTruncatedDesc'),
      primaryAction: {
        kind: 'continue_truncated_turn',
        label: i18n.t('chat.structuredErrors.actionContinueTruncated'),
      },
      secondaryAction: null,
      rawCode: code,
      rawDetails,
    }
  }

  if (code === 'unsupported' && VISION_UNSUPPORTED_RE.test(combined)) {
    return {
      category: 'generic',
      title: i18n.t('chat.structuredErrors.visionUnsupportedTitle'),
      reason: i18n.t('chat.structuredErrors.visionUnsupportedDesc'),
      primaryAction: input.hideSwitchBackend
        ? null
        : {
            kind: 'switch_backend',
            label: i18n.t('chat.structuredErrors.actionSwitchEngine'),
          },
      secondaryAction: null,
      rawCode: code,
      rawDetails,
    }
  }

  if (code === 'stale_attempt_epoch' || STALE_ATTEMPT_EPOCH_RE.test(combined)) {
    const allowRetry = input.canRetry ?? true
    const hideSwitchBackend = Boolean(input.hideSwitchBackend)
    const noRetryReason = i18n.t('errors.staleAttemptNoRetryHint')
    return {
      category: 'backend_transient',
      title: i18n.t('errors.staleAttempt'),
      reason: allowRetry ? i18n.t('errors.staleAttemptHint') : noRetryReason,
      noRetryReason,
      primaryAction: allowRetry
        ? {
            kind: 'retry_last_turn',
            label: i18n.t('common.retry'),
          }
        : null,
      secondaryAction: hideSwitchBackend
        ? null
        : {
            kind: 'switch_backend',
            label: i18n.t('chat.structuredErrors.actionSwitchEngine'),
          },
      rawCode: code ?? 'stale_attempt_epoch',
      rawDetails,
    }
  }

  if (isFileUrlBlockedError(combined)) {
    return {
      category: 'generic',
      title: i18n.t('errors.browserFileUrlBlockedTitle'),
      reason: i18n.t('errors.browserFileUrlBlocked'),
      primaryAction: null,
      secondaryAction: null,
      rawCode: code ?? 'validation_failed',
      rawDetails,
    }
  }

  if (isApprovalClosedWithoutAuthMessage(combined)) {
    return {
      category: 'generic',
      title: i18n.t('errors.approvalClosedWithTurnTitle'),
      reason: i18n.t('errors.approvalClosedWithTurnHint'),
      primaryAction: null,
      secondaryAction: null,
      rawCode: code ?? 'user_cancelled',
      rawDetails,
    }
  }

  const systemRejection = matchSystemRejectionMessage(combined, permCtx)
  if (systemRejection) {
    return {
      category: 'generic',
      title: systemRejection.title,
      reason: systemRejection.reason,
      primaryAction: null,
      secondaryAction: null,
      rawCode:
        code && code !== 'permission_denied_by_user' ? code : systemRejection.rawCode,
      rawDetails,
    }
  }

  if (REJECTED_ACTION_RE.test(combined)) {
    return {
      category: 'generic',
      title: i18n.t('errors.actionRejectedTitle'),
      reason: i18n.t('errors.actionRejectedHint'),
      primaryAction: {
        kind: 'retry_last_turn',
        label: i18n.t('common.retry'),
      },
      secondaryAction: null,
      rawCode: code ?? 'permission_denied_by_user',
      rawDetails,
    }
  }

  if (code === 'invalid_frame' || UNEXPECTED_PROTOCOL_FRAME_RE.test(combined)) {
    return {
      category: 'generic',
      title: i18n.t('errors.invalidFrame'),
      reason: i18n.t('errors.invalidFrameHint'),
      primaryAction: {
        kind: 'retry_last_turn',
        label: i18n.t('common.retry'),
      },
      secondaryAction: null,
      rawCode: code ?? 'invalid_frame',
      rawDetails,
    }
  }

  const sanitizedMessage = stripJsonRpcErrorCode(message)
  const sanitizedDetails = stripJsonRpcErrorCode(details)
  const isTurnNotCompleted =
    TURN_NOT_COMPLETED_RE.test(sanitizedMessage) ||
    (!sanitizedMessage && TURN_NOT_COMPLETED_RE.test(sanitizedDetails))
  if (isTurnNotCompleted && (!code || code === 'internal')) {
    return {
      category: 'generic',
      title: i18n.t('errors.turnNotCompletedTitle'),
      reason: i18n.t('errors.turnNotCompletedHint'),
      primaryAction: null,
      secondaryAction: null,
      rawCode: code ?? 'internal',
      rawDetails,
    }
  }
  if (code === 'validation_failed') {
    const execVerifyMsg = matchExecVerifyErrorMessage(combined)
    if (execVerifyMsg) {
      return {
        category: 'generic',
        title: execVerifyMsg,
        reason: '',
        primaryAction: null,
        secondaryAction: null,
        rawCode: code,
        rawDetails,
      }
    }
    const localizedTitle = i18n.t('errors.validationFailed')
    const hasHumanDetail = Boolean(
      sanitizedMessage &&
        !BARE_ENUM_RE.test(sanitizedMessage) &&
        !TURN_NOT_COMPLETED_RE.test(sanitizedMessage) &&
        sanitizedMessage !== localizedTitle,
    )
    return {
      category: 'generic',
      title: localizedTitle,
      reason: hasHumanDetail ? sanitizedMessage : i18n.t('errors.validationFailedHint'),
      primaryAction: null,
      secondaryAction: null,
      rawCode: code,
      rawDetails,
    }
  }

  const historicalLocalized =
    matchHistoricalStructuredNoticeMessage(sanitizedMessage, permCtx) ??
    (!sanitizedMessage ? matchHistoricalStructuredNoticeMessage(sanitizedDetails, permCtx) : null)
  const normalizedMsg =
    historicalLocalized ??
    (code === 'unknown_side_effect_in_flight' && permCtx?.workspaceBound === false
      ? i18n.t('errors.unknownSideEffectUnbound')
      : sanitizedMessage &&
          !BARE_ENUM_RE.test(sanitizedMessage) &&
          !TURN_NOT_COMPLETED_RE.test(sanitizedMessage)
        ? sanitizedMessage
        : formatProtocolErrorMessage({
            code: (code as ErrorCode) ?? 'internal',
            message: sanitizedMessage,
            details: details || null,
            retryable: false,
            recovery_action: action ?? { kind: 'none' },
          }))

  let primaryAction: StructuredErrorAction | null = null
  if (action?.kind === 'inspect_unknown_side_effect') {
    primaryAction = {
      kind: 'inspect_unknown_side_effect',
      label: i18n.t('chat.errorInspectUnknown'),
      turnId: action.turn_id,
    }
  } else if (action?.kind === 'open_engine_center') {
    primaryAction = {
      kind: 'open_engines_usage',
      label: i18n.t('chat.errorOpenEngineCenter'),
    }
  } else if (action?.kind === 'request_os_permission') {
    primaryAction = {
      kind: 'open_permissions_settings',
      label: i18n.t('chat.errorRequestPermission'),
    }
  }

  if (!primaryAction && code === 'unknown_side_effect_in_flight') {
    primaryAction = {
      kind: 'inspect_unknown_side_effect',
      label: i18n.t('chat.errorInspectUnknown'),
      turnId: undefined,
    }
  }

  const policyFallbackReason = i18n.t('errors.policyHardRefusal')
  return {
    category: 'generic',
    title: normalizedMsg,
    reason: code === 'policy_hard_refusal' && normalizedMsg !== policyFallbackReason ? policyFallbackReason : '',
    primaryAction,
    secondaryAction: null,
    rawCode: code,
    rawDetails,
  }
}

/**
 * Maps a structured `ProtocolError` to a localized plain-language message suitable for Toasts.
 * Specific well-known backend error conditions are matched first (while strictly keeping
 * `unauthorized` distinct from `rejected_shared_checkout`), falling back to per-`ErrorCode`
 * localized messages.
 */
export function formatProtocolErrorMessage(error: ProtocolError): string {
  const msgPart = (error.message ?? '').trim()
  const detailsPart = (error.details ?? '').trim()
  const raw = `${error.message ?? ''} ${error.details ?? ''}`

  if (
    error.code !== 'unknown_side_effect_in_flight' &&
    error.recovery_action?.kind !== 'inspect_unknown_side_effect'
  ) {
    const wsModifiedToast = parseWorkspaceModifiedFailure(msgPart, detailsPart)
    if (wsModifiedToast) {
      return i18n.t('errors.turnFailedModifiedWorkspaceToast', {
        count: wsModifiedToast.count,
        paths: wsModifiedToast.files,
      })
    }
  }

  if (isFileUrlBlockedError(raw)) {
    return i18n.t('errors.browserFileUrlBlocked')
  }

  if (BRANCH_ALREADY_IN_WORKTREE_RE.test(raw)) {
    return i18n.t('git.branchSwitchAlreadyInWorktree')
  }

  if (BRANCH_NOT_FOUND_RE.test(raw)) {
    return i18n.t('git.branchSwitchNotFound')
  }

  const hexignoreActiveToast = NATIVE_HEXIGNORE_ACTIVE_RE.exec(raw)
  if (hexignoreActiveToast) {
    return i18n.t('chat.structuredErrors.nativeHexignoreActiveTitle', {
      engine: lookupEngineLabel(hexignoreActiveToast[1]),
    })
  }

  const hexignoreErrorToast = NATIVE_HEXIGNORE_ERROR_RE.exec(raw)
  if (hexignoreErrorToast) {
    return i18n.t('chat.structuredErrors.nativeHexignoreErrorTitle', {
      engine: lookupEngineLabel(hexignoreErrorToast[1]),
    })
  }

  if (/keychain\s+storage\s+unavailable/i.test(raw)) {
    return i18n.t('errors.keychainUnavailable')
  }

  if (
    /(?:backend_blocked|native_blocked)(?::[^\s:,;]+)?/i.test(raw) ||
    NATIVE_ENGINE_BLOCKED_RE.test(raw) ||
    error.recovery_action?.kind === 'open_permissions_settings'
  ) {
    const m = /(?:backend_blocked|native_blocked)(?::([^\s:,;]+))?/i.exec(raw)
    return i18n.t('chat.structuredErrors.backendBlockedTitle', {
      engine: lookupEngineLabel(m?.[1]),
    })
  }
  if (/cli_unauthenticated/i.test(raw) || SIGN_IN_ENGINE_AGAIN_RE.test(msgPart)) {
    const m = /cli_unauthenticated(?::([^\s:,;]+))?/i.exec(raw)
    return i18n.t('chat.structuredErrors.unauthTitle', {
      engine: lookupEngineLabel(m?.[1]),
    })
  }
  if (
    /workspace_required/i.test(raw) ||
    BIND_WORKSPACE_REQUIRED_RE.test(raw) ||
    error.recovery_action?.kind === 'bind_workspace'
  ) {
    return i18n.t('chat.structuredErrors.workspaceRequiredTitle')
  }
  if (/backend_transient/i.test(raw) || ENGINE_TEMP_UNAVAILABLE_RE.test(msgPart)) {
    const m = /backend_transient(?::([^\s:,;]+))?(?::([^\s:,;]+))?/i.exec(raw)
    return i18n.t('chat.structuredErrors.transientTitle', {
      model: lookupModelLabel(m?.[2], m?.[1]),
    })
  }
  const historicalToast = matchHistoricalStructuredNoticeMessage(msgPart)
  if (historicalToast) {
    return historicalToast
  }

  if (STALE_ATTEMPT_EPOCH_RE.test(raw)) {
    return i18n.t('errors.staleAttempt')
  }

  if (isApprovalClosedWithoutAuthMessage(raw)) {
    return i18n.t('errors.approvalClosedWithTurnTitle')
  }

  const systemRejectionToast = matchSystemRejectionMessage(raw)
  if (systemRejectionToast) {
    return systemRejectionToast.title
  }

  if (REJECTED_ACTION_RE.test(raw)) {
    return i18n.t('errors.actionRejectedTitle')
  }

  if (UNEXPECTED_PROTOCOL_FRAME_RE.test(raw)) {
    return i18n.t('errors.invalidFrame')
  }

  if (NO_READY_HIRING_ENGINE_RE.test(raw)) {
    return i18n.t('errors.noReadyHiringEngineTitle')
  }

  // Specific actionable patterns (checked before generic code fallbacks, while NEVER
  // misclassifying a genuine `unauthorized` error as a shared-checkout protection message).
  if (
    error.code !== 'unauthorized' &&
    /shared[_\s-]?checkout|primary\s+checkout.*reclaim|cannot\s+reclaim\s+shared/i.test(raw)
  ) {
    return i18n.t('errors.sharedCheckoutProtected')
  }

  if (
    /hook.*(digest|hash|approval|expired|mismatch)|native\s+approval|expected_combined_digest/i.test(raw)
  ) {
    return i18n.t('errors.hookApprovalInvalid')
  }

  if (/viewport.*(pixel|limit|4[_,]?000[_,]?000)|physical\s+pixel/i.test(raw)) {
    return i18n.t('errors.browserViewportLimit')
  }

  if (
    /browser\s+session.*(closed|not\s+ready|not\s+open|inactive)|session\s+is\s+closed/i.test(raw)
  ) {
    return i18n.t('errors.browserSessionClosed')
  }

  const execVerifyToast = matchExecVerifyErrorMessage(raw)
  if (execVerifyToast) {
    return execVerifyToast
  }

  const composeValidationMsg = matchComposeValidationMessage(error)
  if (composeValidationMsg) {
    return composeValidationMsg
  }

  const skillValidationMsg = matchSkillValidationMessage(error)
  if (skillValidationMsg) {
    return skillValidationMsg
  }

  switch (error.code) {
    case 'unauthorized':
      return i18n.t('errors.unauthorized')
    case 'validation_failed': {
      const trimmed = stripJsonRpcErrorCode(error.message ?? '')
      const looksLikeRawEnumOrJargon =
        !trimmed ||
        BARE_ENUM_RE.test(trimmed) ||
        /^[A-Za-z0-9_.-]+$/.test(trimmed) ||
        /\b(ValidationFailed|Unauthorized|SharedCheckout|QuotaExhausted|RateLimited|NotFound|BackendUnavailable|UnknownSideEffect|SecretRedactionBlocked|Unsupported|InvalidFrame|MaxBotHopsReached|unknown_side_effect_in_flight|validation_failed|unauthorized|secret_redaction_blocked|max_bot_hops_reached)\b/.test(
          trimmed,
        )
      return looksLikeRawEnumOrJargon ? i18n.t('errors.validationFailed') : trimmed
    }
    case 'conflict': {
      const conflictKey = matchServiceConflictKey(raw)
      return i18n.t(conflictKey ?? 'errors.conflict')
    }
    case 'not_found':
      return i18n.t('errors.notFound')
    case 'rate_limited':
      return i18n.t('errors.rateLimited')
    case 'quota_exhausted':
      return i18n.t('errors.quotaExhausted')
    case 'auth_expired':
      return i18n.t('errors.authExpired')
    case 'backend_unavailable':
      return i18n.t('errors.backendUnavailable')
    case 'backend_blocked':
      return i18n.t('errors.backendBlocked')
    case 'backend_ambiguous':
      return i18n.t('errors.backendAmbiguous')
    case 'context_overflow':
      return i18n.t('errors.contextOverflow')
    case 'unknown_side_effect_in_flight':
      return i18n.t('errors.unknownSideEffect')
    case 'policy_hard_refusal':
      return i18n.t('errors.policyHardRefusal')
    case 'permission_denied_by_user':
      return i18n.t('errors.permissionDenied')
    case 'user_cancelled': {
      const trimmed = stripJsonRpcErrorCode(error.message ?? '')
      if (
        trimmed &&
        !BARE_ENUM_RE.test(trimmed) &&
        !TURN_NOT_COMPLETED_RE.test(trimmed) &&
        !/^[A-Za-z0-9_.-]+$/.test(trimmed)
      ) {
        return trimmed
      }
      return i18n.t('errors.userCancelled')
    }
    case 'stale_attempt_epoch':
      return i18n.t('errors.staleAttempt')
    case 'unbound_workspace_memory_denied':
      return i18n.t('errors.unboundWorkspaceMemory')
    case 'secret_redaction_blocked':
      if (STASH_DIRTY_PROTECTED_RE.test(raw)) {
        return i18n.t('errors.stashProtectedTrackedBlocked')
      }
      return GIT_STAGED_SECRET_REDACTION_RE.test(raw)
        ? i18n.t('errors.secretRedactionStagedBlocked')
        : i18n.t('errors.secretRedactionBlocked')
    case 'max_bot_hops_reached':
      return i18n.t('errors.maxBotHops')
    case 'cua_unsupported':
      return i18n.t('errors.cuaUnsupported')
    case 'cua_permission_missing':
      return i18n.t('errors.cuaPermissionMissing')
    case 'cua_focus_lost':
      return i18n.t('errors.cuaFocusLost')
    case 'browser_unavailable':
      return i18n.t('errors.browserUnavailable')
    case 'protocol_version_mismatch':
      return i18n.t('errors.protocolVersionMismatch')
    case 'invalid_frame':
      return i18n.t('errors.invalidFrame')
    case 'unsupported':
      return VISION_UNSUPPORTED_RE.test(raw)
        ? i18n.t('chat.structuredErrors.visionUnsupportedTitle')
        : i18n.t('errors.unsupported')
    case 'safe_integer_overflow':
      return i18n.t('errors.validationFailed')
    case 'internal':
    default: {
      const trimmed = stripJsonRpcErrorCode(error.message ?? '')
      if (TURN_NOT_COMPLETED_RE.test(trimmed)) {
        return i18n.t('errors.turnNotCompletedTitle')
      }
      const looksLikeRawEnumOrJargon =
        !trimmed ||
        BARE_ENUM_RE.test(trimmed) ||
        /^[A-Za-z0-9_.-]+$/.test(trimmed) ||
        /\b(ValidationFailed|Unauthorized|SharedCheckout|QuotaExhausted|RateLimited|NotFound|BackendUnavailable|UnknownSideEffect|SecretRedactionBlocked|Unsupported|InvalidFrame|MaxBotHopsReached|unknown_side_effect_in_flight|validation_failed|unauthorized|secret_redaction_blocked|max_bot_hops_reached)\b/.test(
          trimmed,
        )
      return looksLikeRawEnumOrJargon ? i18n.t('errors.internal') : trimmed
    }
  }
}
