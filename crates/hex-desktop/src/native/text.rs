//! Trusted native.* keys. Match the shell's system-language fallback without
//! consulting WebView storage. Substituted data is never parsed as another key.
use crate::{Result, denied};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Hans,
    Hant,
    En,
    Ja,
    Es,
    Pt,
    Fr,
}

fn select(tag: &str) -> Language {
    let tag = tag.to_ascii_lowercase();
    let mut parts = tag.split(['-', '_']);
    match parts.next() {
        Some("zh") if parts.any(|p| matches!(p, "hant" | "tw" | "hk" | "mo")) => Language::Hant,
        Some("zh") => Language::Hans,
        Some("ja") => Language::Ja,
        Some("es") => Language::Es,
        Some("pt") => Language::Pt,
        Some("fr") => Language::Fr,
        _ => Language::En,
    }
}

const LANGUAGES: [Language; 7] = [
    Language::Hans,
    Language::Hant,
    Language::En,
    Language::Ja,
    Language::Es,
    Language::Pt,
    Language::Fr,
];
static LOCALE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(u8::MAX);

fn requested(tag: Option<&str>) -> Option<Language> {
    tag.filter(|s| matches!(*s, "en" | "zh-CN" | "zh-TW" | "ja" | "es" | "fr" | "pt"))
        .map(select)
}
pub(crate) fn sync_locale(tag: Option<&str>) {
    LOCALE.store(
        requested(tag).map_or(u8::MAX, |l| l as u8),
        std::sync::atomic::Ordering::Relaxed,
    );
}
pub fn current() -> Language {
    if let Some(lang) = LANGUAGES.get(usize::from(
        LOCALE.load(std::sync::atomic::Ordering::Relaxed),
    )) {
        return *lang;
    }
    {
        #[cfg(target_os = "macos")]
        {
            let mut tag = [0; 4096];
            super::Native::language(&mut tag);
            if let Ok(value) = std::ffi::CStr::from_bytes_until_nul(&tag) {
                return select(&value.to_string_lossy());
            }
        }
        select("en")
    }
}

impl Language {
    pub(crate) fn patrol(self, s: &mut hex_protocol::LookAroundSuggestion) {
        let i = self as usize;
        for (titles, evidence) in [
            (
                [
                    "检查项目规则",
                    "檢查專案規則",
                    "Review project rules",
                    "プロジェクトルールを確認",
                    "Revisar las reglas del proyecto",
                    "Revisar as regras do projeto",
                    "Vérifier les règles du projet",
                ],
                [
                    "所选项目尚未保存规则。",
                    "所選專案尚未儲存規則。",
                    "The selected project has no saved rules.",
                    "選択したプロジェクトに保存済みのルールはありません。",
                    "El proyecto seleccionado no tiene reglas guardadas.",
                    "O projeto selecionado não tem regras salvas.",
                    "Le projet sélectionné n’a aucune règle enregistrée.",
                ],
            ),
            (
                [
                    "检查工作区选择",
                    "檢查工作區選擇",
                    "Review workspace selection",
                    "ワークスペースの選択を確認",
                    "Revisar el espacio de trabajo",
                    "Revisar o espaço de trabalho",
                    "Vérifier l’espace de travail",
                ],
                [
                    "这个机器人还没有默认工作区。",
                    "此機器人尚未設定預設工作區。",
                    "This bot has no default workspace.",
                    "このボットには既定のワークスペースがありません。",
                    "Este bot no tiene un espacio de trabajo predeterminado.",
                    "Este bot não tem um espaço de trabalho padrão.",
                    "Ce bot n’a pas d’espace de travail par défaut.",
                ],
            ),
        ] {
            if titles.contains(&s.title.as_str()) && evidence.contains(&s.evidence_summary.as_str())
            {
                s.title = titles[i].into();
                s.evidence_summary = evidence[i].into();
            }
        }
    }

    pub(crate) fn fact_value<'a>(self, key: &str, value: &'a str) -> &'a str {
        match (key, value) {
            ("kind", "git_repo") => [
                "Git 仓库",
                "Git 儲存庫",
                "Git repository",
                "Git リポジトリ",
                "Repositorio Git",
                "Repositório Git",
                "Dépôt Git",
            ][self as usize],
            ("kind", "directory") => [
                "文件夹",
                "資料夾",
                "Folder",
                "フォルダー",
                "Carpeta",
                "Pasta",
                "Dossier",
            ][self as usize],
            ("event", "pre_tool_use") => [
                "工具运行前",
                "工具執行前",
                "Before tool use",
                "ツール実行前",
                "Antes de usar la herramienta",
                "Antes de usar a ferramenta",
                "Avant l’exécution de l’outil",
            ][self as usize],
            ("event", "post_tool_use") => [
                "工具运行后",
                "工具執行後",
                "After tool use",
                "ツール実行後",
                "Después de usar la herramienta",
                "Depois de usar a ferramenta",
                "Après l’exécution de l’outil",
            ][self as usize],
            ("on_failure", "fail_closed") => [
                "失败时阻止操作",
                "失敗時阻止操作",
                "Block on failure",
                "失敗時に停止",
                "Bloquear en caso de error",
                "Bloquear em caso de falha",
                "Bloquer en cas d’échec",
            ][self as usize],
            ("on_failure", "fail_open") => [
                "失败时继续",
                "失敗時繼續",
                "Continue on failure",
                "失敗時も続行",
                "Continuar en caso de error",
                "Continuar em caso de falha",
                "Continuer en cas d’échec",
            ][self as usize],
            ("kind", "workspace") => [
                "当前工作区",
                "目前工作區",
                "Current workspace",
                "現在のワークスペース",
                "Espacio de trabajo actual",
                "Espaço de trabalho atual",
                "Espace de travail actuel",
            ][self as usize],
            ("kind", "user_global") => [
                "用户全局",
                "使用者全域",
                "All user workspaces",
                "全ワークスペース",
                "Todos los espacios del usuario",
                "Todos os espaços do usuário",
                "Tous les espaces de l’utilisateur",
            ][self as usize],
            _ => value,
        }
    }
    pub(crate) fn fact_label(self, key: &str) -> String {
        match key {
            "common_dir_hash" => [
                "共享目录校验值",
                "共用目錄校驗值",
                "Shared folder checksum",
                "共通フォルダーのチェックサム",
                "Suma de verificación de la carpeta compartida",
                "Soma de verificação da pasta compartilhada",
                "Somme de contrôle du dossier partagé",
            ][self as usize]
                .into(),
            "dir_hash" => [
                "目录校验值",
                "目錄校驗值",
                "Folder checksum",
                "フォルダーのチェックサム",
                "Suma de verificación de la carpeta",
                "Soma de verificação da pasta",
                "Somme de contrôle du dossier",
            ][self as usize]
                .into(),
            "dirty_count" => [
                "修改的文件数",
                "修改的檔案數",
                "Changed files",
                "変更されたファイル数",
                "Archivos modificados",
                "Arquivos alterados",
                "Fichiers modifiés",
            ][self as usize]
                .into(),
            "scope_id" => [
                "范围标识",
                "範圍識別碼",
                "Scope ID",
                "範囲 ID",
                "Identificador del ámbito",
                "Identificador do escopo",
                "Identifiant de portée",
            ][self as usize]
                .into(),
            "branch" => [
                "分支",
                "分支",
                "Branch",
                "ブランチ",
                "Rama",
                "Ramo",
                "Branche",
            ][self as usize]
                .into(),
            "display_name" => {
                ["名称", "名稱", "Name", "名前", "Nombre", "Nome", "Nom"][self as usize].into()
            }
            "command" => [
                "执行命令",
                "執行命令",
                "Command",
                "コマンド",
                "Comando",
                "Comando",
                "Commande",
            ][self as usize]
                .into(),
            "args" => [
                "参数",
                "參數",
                "Arguments",
                "引数",
                "Argumentos",
                "Argumentos",
                "Arguments",
            ][self as usize]
                .into(),
            "scope" => [
                "范围", "範圍", "Scope", "範囲", "Ámbito", "Escopo", "Portée",
            ][self as usize]
                .into(),
            "workspace_scope_id" => [
                "工作区",
                "工作區",
                "Workspace",
                "ワークスペース",
                "Espacio",
                "Espaço",
                "Espace",
            ][self as usize]
                .into(),
            "group_id" => [
                "群组",
                "群組",
                "Group",
                "グループ",
                "Grupo",
                "Grupo",
                "Groupe",
            ][self as usize]
                .into(),
            "bot_id" => {
                ["机器人", "機器人", "Bot", "ボット", "Bot", "Bot", "Bot"][self as usize].into()
            }
            "task_id" => {
                ["任务", "任務", "Task", "タスク", "Tarea", "Tarefa", "Tâche"][self as usize].into()
            }
            "expected_rev" => [
                "版本", "版本", "Revision", "版", "Versión", "Versão", "Version",
            ][self as usize]
                .into(),
            "status" => {
                ["状态", "狀態", "Status", "状態", "Estado", "Estado", "État"][self as usize].into()
            }
            "force_reason" => [
                "强制关闭原因",
                "強制關閉原因",
                "Reason to override",
                "強制終了の理由",
                "Motivo",
                "Motivo",
                "Motif",
            ][self as usize]
                .into(),
            "kind" => {
                ["类型", "類型", "Type", "種類", "Tipo", "Tipo", "Type"][self as usize].into()
            }
            "env_keys" => [
                "环境变量",
                "環境變數",
                "Environment keys",
                "環境変数",
                "Variables de entorno",
                "Variáveis de ambiente",
                "Variables d’environnement",
            ][self as usize]
                .into(),
            "secret_refs" => [
                "密钥引用",
                "密鑰參照",
                "Secret references",
                "秘密情報の参照",
                "Referencias secretas",
                "Referências secretas",
                "Références secrètes",
            ][self as usize]
                .into(),
            "shared_across_sessions" => [
                "跨会话共享",
                "跨工作階段共用",
                "Share across sessions",
                "会話間で共有",
                "Compartir entre sesiones",
                "Compartilhar entre sessões",
                "Partager entre sessions",
            ][self as usize]
                .into(),
            "endpoint_or_cmd" => [
                "端点或命令",
                "端點或命令",
                "Endpoint or command",
                "接続先またはコマンド",
                "Destino o comando",
                "Destino ou comando",
                "Adresse ou commande",
            ][self as usize]
                .into(),
            "timeout_ms" => [
                "超时 (ms)",
                "逾時 (ms)",
                "Timeout (ms)",
                "制限時間 (ms)",
                "Espera (ms)",
                "Espera (ms)",
                "Délai (ms)",
            ][self as usize]
                .into(),
            "description" => [
                "说明",
                "說明",
                "Description",
                "説明",
                "Descripción",
                "Descrição",
                "Description",
            ][self as usize]
                .into(),
            "expected_digest" => [
                "预期摘要",
                "預期摘要",
                "Expected digest",
                "想定ダイジェスト",
                "Resumen esperado",
                "Resumo esperado",
                "Empreinte attendue",
            ][self as usize]
                .into(),
            "hook_id" => {
                ["钩子", "掛鉤", "Hook", "フック", "Hook", "Hook", "Hook"][self as usize].into()
            }
            "on_failure" => [
                "失败处理",
                "失敗處理",
                "On failure",
                "失敗時",
                "En caso de error",
                "Em caso de falha",
                "En cas d’échec",
            ][self as usize]
                .into(),
            "tool_matcher_glob" => [
                "适用工具",
                "適用工具",
                "Matching tools",
                "対象ツール",
                "Herramientas",
                "Ferramentas",
                "Outils",
            ][self as usize]
                .into(),
            "path_matcher_glob" => [
                "适用路径",
                "適用路徑",
                "Matching paths",
                "対象パス",
                "Rutas",
                "Caminhos",
                "Chemins",
            ][self as usize]
                .into(),
            "run_async" => [
                "后台执行",
                "背景執行",
                "Run in background",
                "バックグラウンド実行",
                "Ejecutar en segundo plano",
                "Executar em segundo plano",
                "Exécuter en arrière-plan",
            ][self as usize]
                .into(),
            "enabled" => [
                "启用", "啟用", "Enabled", "有効", "Activado", "Ativado", "Activé",
            ][self as usize]
                .into(),
            "event" => [
                "触发条件",
                "觸發條件",
                "Trigger",
                "トリガー",
                "Activador",
                "Acionador",
                "Déclencheur",
            ][self as usize]
                .into(),
            "native_execution_mode" => [
                "本地引擎运行方式",
                "本機引擎執行方式",
                "Local engine mode",
                "実行モード",
                "Modo local",
                "Modo local",
                "Mode local",
            ][self as usize]
                .into(),
            "default_autonomy_tier" => [
                "默认自主权限",
                "預設自主權限",
                "Default permissions",
                "既定の権限",
                "Permisos iniciales",
                "Permissões iniciais",
                "Autorisations par défaut",
            ][self as usize]
                .into(),
            "spend_guardrails" => [
                "支出限制",
                "支出限制",
                "Spending limits",
                "費用上限",
                "Límites de gasto",
                "Limites de gastos",
                "Limites de dépenses",
            ][self as usize]
                .into(),
            "daily_warn_micro_usd" => [
                "每日支出提醒",
                "每日支出提醒",
                "Daily spending warning",
                "1 日の支出警告",
                "Aviso de gasto diario",
                "Aviso de gasto diário",
                "Alerte de dépenses journalières",
            ][self as usize]
                .into(),
            "daily_hard_cap_micro_usd" => [
                "每日支出上限",
                "每日支出上限",
                "Daily spending cap",
                "1 日の支出上限",
                "Límite de gasto diario",
                "Limite de gastos diários",
                "Plafond de dépenses journalier",
            ][self as usize]
                .into(),
            "monthly_hard_cap_micro_usd" => [
                "每月支出上限",
                "每月支出上限",
                "Monthly spending cap",
                "月間支出上限",
                "Límite de gasto mensual",
                "Limite de gastos mensais",
                "Plafond de dépenses mensuel",
            ][self as usize]
                .into(),
            "max_tool_steps_per_turn" => [
                "每回合工具步数上限",
                "每回合工具步數上限",
                "Tool step limit per turn",
                "ターンごとのツール実行上限",
                "Límite de pasos por turno",
                "Limite de passos por turno",
                "Limite d’étapes par tour",
            ][self as usize]
                .into(),
            "group_loop_breaker_enabled" => [
                "防止群聊循环",
                "防止群聊循環",
                "Prevent group loops",
                "グループのループ防止",
                "Evitar bucles de grupo",
                "Evitar ciclos no grupo",
                "Éviter les boucles de groupe",
            ][self as usize]
                .into(),
            "require_hook_sha256_verification" => [
                "校验钩子 SHA-256",
                "驗證掛鉤 SHA-256",
                "Verify hook SHA-256",
                "フックの SHA-256 を確認",
                "Verificar SHA-256 del hook",
                "Verificar SHA-256 do hook",
                "Vérifier le SHA-256 du hook",
            ][self as usize]
                .into(),
            "anti_poisoning_guard_enabled" => [
                "防止记忆污染",
                "防止記憶污染",
                "Protect memory",
                "メモリ保護",
                "Proteger memoria",
                "Proteger memória",
                "Protéger la mémoire",
            ][self as usize]
                .into(),
            other => other.replace('_', " "),
        }
    }
    pub fn flag(self, value: bool) -> &'static str {
        if value { self.yes() } else { self.no() }
    }

    pub fn tool_label(self, tool_name: &str) -> &str {
        match tool_name.strip_prefix("mcp__ade__").unwrap_or(tool_name) {
            "native" => [
                "原生引擎",
                "原生引擎",
                "Native engine",
                "ネイティブエンジン",
                "Motor nativo",
                "Motor nativo",
                "Moteur natif",
            ][self as usize],
            "native_write" => self.tool_native_write(),
            "native_command" | "run_shell" => self.tool_native_command(),
            "read_file" => [
                "读取文件",
                "讀取檔案",
                "Read file",
                "ファイルを読む",
                "Leer archivo",
                "Ler arquivo",
                "Lire le fichier",
            ][self as usize],
            "list_dir" => [
                "列出目录",
                "列出目錄",
                "List folder",
                "フォルダ一覧",
                "Listar carpeta",
                "Listar pasta",
                "Lister le dossier",
            ][self as usize],
            "find_files" => [
                "查找文件",
                "尋找檔案",
                "Find files",
                "ファイル検索",
                "Buscar archivos",
                "Buscar arquivos",
                "Rechercher des fichiers",
            ][self as usize],
            "grep_files" => [
                "搜索文件内容",
                "搜尋檔案內容",
                "Search file contents",
                "内容を検索",
                "Buscar en archivos",
                "Pesquisar nos arquivos",
                "Rechercher dans les fichiers",
            ][self as usize],
            "apply_patch" => [
                "应用补丁",
                "套用修補",
                "Apply patch",
                "パッチ適用",
                "Aplicar parche",
                "Aplicar patch",
                "Appliquer le correctif",
            ][self as usize],
            "proc_start" | "hex_proc_start" => [
                "启动进程",
                "啟動程序",
                "Start process",
                "プロセス開始",
                "Iniciar proceso",
                "Iniciar processo",
                "Démarrer le processus",
            ][self as usize],
            "proc_read_log" | "hex_proc_read_log" => [
                "读取日志",
                "讀取日誌",
                "Read log",
                "ログを読む",
                "Leer registro",
                "Ler registro",
                "Lire le journal",
            ][self as usize],
            "proc_list_ports" | "hex_proc_list_ports" => [
                "列出端口",
                "列出連接埠",
                "List ports",
                "ポート一覧",
                "Listar puertos",
                "Listar portas",
                "Lister les ports",
            ][self as usize],
            "proc_stop" | "hex_proc_stop" => [
                "停止进程",
                "停止程序",
                "Stop process",
                "プロセス停止",
                "Detener proceso",
                "Parar processo",
                "Arrêter le processus",
            ][self as usize],
            "plan_update_step" | "hex_plan_update_step" => [
                "更新计划步骤",
                "更新計畫步驟",
                "Update plan step",
                "計画の手順を更新",
                "Actualizar paso",
                "Atualizar etapa",
                "Mettre à jour l’étape",
            ][self as usize],
            "hex_browser_open" => [
                "打开浏览器",
                "開啟瀏覽器",
                "Open browser",
                "ブラウザを開く",
                "Abrir navegador",
                "Abrir navegador",
                "Ouvrir le navigateur",
            ][self as usize],
            "hex_browser_navigate" => [
                "访问网页",
                "前往網頁",
                "Visit page",
                "ページを開く",
                "Visitar página",
                "Visitar página",
                "Visiter la page",
            ][self as usize],
            "hex_browser_snapshot" => [
                "截取网页",
                "擷取網頁",
                "Capture page",
                "ページを撮影",
                "Capturar página",
                "Capturar página",
                "Capturer la page",
            ][self as usize],
            "hex_browser_diagnostics" => [
                "检查浏览器",
                "檢查瀏覽器",
                "Inspect browser",
                "ブラウザ診断",
                "Revisar navegador",
                "Verificar navegador",
                "Inspecter le navigateur",
            ][self as usize],
            "hex_browser_interact" => [
                "操作网页",
                "操作網頁",
                "Interact with page",
                "ページを操作",
                "Interactuar con la página",
                "Interagir com a página",
                "Agir sur la page",
            ][self as usize],
            "mcp_invoke" => [
                "调用 MCP 工具",
                "呼叫 MCP 工具",
                "Run MCP tool",
                "MCPツールを実行",
                "Ejecutar herramienta MCP",
                "Executar ferramenta MCP",
                "Exécuter l’outil MCP",
            ][self as usize],
            "tool_search" => [
                "查找工具",
                "尋找工具",
                "Find tools",
                "ツール検索",
                "Buscar herramientas",
                "Procurar ferramentas",
                "Chercher des outils",
            ][self as usize],
            "group_list_members" => [
                "查看群成员",
                "查看群組成員",
                "List members",
                "メンバー一覧",
                "Ver miembros",
                "Listar membros",
                "Lister les membres",
            ][self as usize],
            "group_list_tasks" => [
                "查看群任务",
                "查看群組任務",
                "List tasks",
                "タスク一覧",
                "Ver tareas",
                "Listar tarefas",
                "Lister les tâches",
            ][self as usize],
            "group_create_task" => [
                "创建群任务",
                "建立群組任務",
                "Create task",
                "タスクを作成",
                "Crear tarea",
                "Criar tarefa",
                "Créer une tâche",
            ][self as usize],
            "group_delegate_bot" => [
                "分派任务",
                "分派任務",
                "Delegate task",
                "タスクを割り当てる",
                "Delegar tarea",
                "Delegar tarefa",
                "Déléguer une tâche",
            ][self as usize],
            "group_update_task" => [
                "更新任务",
                "更新任務",
                "Update task",
                "タスクを更新",
                "Actualizar tarea",
                "Atualizar tarefa",
                "Modifier la tâche",
            ][self as usize],
            "hex_session_rotate" => [
                "切换会话上下文",
                "切換工作階段內容",
                "Rotate session context",
                "会話の文脈を更新",
                "Renovar contexto",
                "Renovar contexto",
                "Renouveler le contexte",
            ][self as usize],
            "hex_session_policy_set" => [
                "修改会话策略",
                "修改工作階段原則",
                "Change session policy",
                "会話ポリシーを変更",
                "Cambiar política",
                "Alterar política",
                "Changer la politique",
            ][self as usize],
            "ask_question" => [
                "请求确认",
                "請求確認",
                "Ask a question",
                "質問する",
                "Preguntar",
                "Perguntar",
                "Poser une question",
            ][self as usize],
            "list_question_bubbles" => [
                "查看待答问题",
                "查看待答問題",
                "List questions",
                "質問一覧",
                "Ver preguntas",
                "Ver perguntas",
                "Lister les questions",
            ][self as usize],
            "answer_question_bubble" => [
                "回答问题",
                "回答問題",
                "Answer question",
                "回答する",
                "Responder pregunta",
                "Responder pergunta",
                "Répondre à la question",
            ][self as usize],
            _ => tool_name,
        }
    }

    // D78-P1-2 (INV-D78-08): Map only fixed daemon-emitted recovery summaries
    // into localized static copy; arbitrary text is NEVER treated as a key.
    pub fn known_recovery_summary(self, raw: &str) -> Option<&'static str> {
        match raw.trim() {
            "External write requires reconciliation"
            | "Live external write requires reconciliation" => {
                Some(self.recovery_summary_external_write())
            }
            "Separate approval required" => Some(self.recovery_summary_separate_approval()),
            "Local projection" => Some(self.recovery_summary_local_projection()),
            "Unverified native turn completion — read-only reconciliation required" => {
                Some(self.recovery_summary_unverified_turn())
            }
            "Unverified native write/command outcome — read-only reconciliation required" => {
                Some(self.recovery_summary_unverified_write())
            }
            "Native process group cleanup unconfirmed — read-only reconciliation required" => {
                Some(self.recovery_summary_cleanup_unconfirmed())
            }
            "Read-only reconciliation required"
            | "Unverified effect — read-only reconciliation required" => {
                Some(self.recovery_summary_reconciliation_required())
            }
            _ => None,
        }
    }

    pub fn recovery_summary(self, raw: &str) -> &str {
        self.known_recovery_summary(raw).unwrap_or(raw)
    }
}

// Only the named interpolation subset of i18next is needed by native dialogs.
fn render(mut template: &str, fields: &[(&str, &dyn std::fmt::Display)]) -> Result<String> {
    use std::fmt::Write;
    let mut output = String::new();
    while let Some((prefix, tail)) = template.split_once("{{") {
        let (key, rest) = tail.split_once("}}").ok_or_else(denied)?;
        let (_, value) = fields
            .iter()
            .find(|(name, _)| *name == key)
            .ok_or_else(denied)?;
        write!(output, "{prefix}{value}").map_err(|_| denied())?;
        template = rest;
    }
    output.push_str(template);
    Ok(output)
}

macro_rules! messages {
    ($( $key:ident $(( $($field:ident),+ ))? => $texts:expr; )*) => {
        impl Language {
            $(messages!(@method $key $(( $($field),+ ))? => $texts);)*
        }
        #[cfg(test)]
        #[test]
        fn every_key_has_seven_translations_with_identical_parameters() -> std::result::Result<(), &'static str> {
            use Language::*;
            for lang in [Hans,Hant,En,Ja,Es,Pt,Fr] {
                $(
                    let row: [&str; 7] = $texts;
                    let template = row[lang as usize];
                    assert!(!template.trim().is_empty(), "native.{} {lang:?}", stringify!($key));
                    $(
                        let body = lang.$key(($(&concat!("<<", stringify!($field), ">>"),)+))
                            .map_err(|_|stringify!($key))?;
                        $(assert_eq!(body.matches(concat!("<<", stringify!($field), ">>")).count(),1);)+
                        assert!(!body.contains("{{") && !body.contains("}}"));
                    )?
                )*
            }
            Ok(())
        }
    };
    (@value $field:ident) => { &dyn std::fmt::Display };
    (@method $key:ident => $texts:expr) => {
        pub fn $key(self) -> &'static str { $texts[self as usize] }
    };
    (@method $key:ident ( $($field:ident),+ ) => $texts:expr) => {
        pub fn $key(self, ($($field,)+): ($(messages!(@value $field),)+)) -> Result<String> {
            render($texts[self as usize], &[$((stringify!($field), $field)),+])
        }
    };
}

// zh-CN · zh-TW · en · ja · es · pt · fr
messages! {
    git_pr(repo,tree,from,to,draft,title,sig) => [
        "创建 GitHub 拉取请求？\n仓库  {{repo}}\n工作树  {{tree}} ({{from}} → {{to}})\n草稿  {{draft}}\n标题  {{title}}\n{{sig}}",
        "建立 GitHub 提取要求？\n儲存庫  {{repo}}\n工作樹  {{tree}} ({{from}} → {{to}})\n草稿  {{draft}}\n標題  {{title}}\n{{sig}}",
        "Create a GitHub pull request?\nRepository  {{repo}}\nWorktree  {{tree}} ({{from}} → {{to}})\nDraft  {{draft}}\nTitle  {{title}}\n{{sig}}",
        "GitHub プルリクエストを作成しますか？\nリポジトリ  {{repo}}\n作業ツリー  {{tree}} ({{from}} → {{to}})\n下書き  {{draft}}\nタイトル  {{title}}\n{{sig}}",
        "¿Crear una solicitud de cambios en GitHub?\nRepositorio  {{repo}}\nÁrbol de trabajo  {{tree}} ({{from}} → {{to}})\nBorrador  {{draft}}\nTítulo  {{title}}\n{{sig}}",
        "Criar uma solicitação de alteração no GitHub?\nRepositório  {{repo}}\nÁrvore de trabalho  {{tree}} ({{from}} → {{to}})\nRascunho  {{draft}}\nTítulo  {{title}}\n{{sig}}",
        "Créer une demande de fusion sur GitHub ?\nDépôt  {{repo}}\nArbre de travail  {{tree}} ({{from}} → {{to}})\nBrouillon  {{draft}}\nTitre  {{title}}\n{{sig}}",
    ];
    git_discard(workspace,count,paths,untracked,sig) => [
        "永久丢弃工作树中的更改？\n工作区  {{workspace}}\n路径  ({{count}}) {{paths}}\n包括未跟踪文件  {{untracked}}\n{{sig}}",
        "永久捨棄工作樹中的變更？\n工作區  {{workspace}}\n路徑  ({{count}}) {{paths}}\n包含未追蹤檔案  {{untracked}}\n{{sig}}",
        "Permanently discard working-tree changes?\nWorkspace  {{workspace}}\nPaths  ({{count}}) {{paths}}\nInclude untracked files  {{untracked}}\n{{sig}}",
        "作業ツリーの変更を完全に破棄しますか？\nワークスペース  {{workspace}}\nパス  ({{count}}) {{paths}}\n未追跡ファイルを含める  {{untracked}}\n{{sig}}",
        "¿Descartar permanentemente los cambios locales?\nEspacio de trabajo  {{workspace}}\nRutas  ({{count}}) {{paths}}\nIncluir archivos sin seguimiento  {{untracked}}\n{{sig}}",
        "Descartar definitivamente as alterações locais?\nEspaço de trabalho  {{workspace}}\nCaminhos  ({{count}}) {{paths}}\nIncluir arquivos não rastreados  {{untracked}}\n{{sig}}",
        "Supprimer définitivement les modifications locales ?\nEspace de travail  {{workspace}}\nChemins  ({{count}}) {{paths}}\nInclure les fichiers non suivis  {{untracked}}\n{{sig}}",
    ];
    git_drop(workspace,stash,sig) => [
        "永久删除这条 Git 储藏记录？\n工作区  {{workspace}}\n记录  {{stash}}\n{{sig}}",
        "永久刪除這筆 Git 儲藏記錄？\n工作區  {{workspace}}\n記錄  {{stash}}\n{{sig}}",
        "Permanently remove this Git stash?\nWorkspace  {{workspace}}\nEntry  {{stash}}\n{{sig}}",
        "この Git スタッシュを完全に削除しますか？\nワークスペース  {{workspace}}\n項目  {{stash}}\n{{sig}}",
        "¿Eliminar definitivamente esta entrada de Git stash?\nEspacio de trabajo  {{workspace}}\nEntrada  {{stash}}\n{{sig}}",
        "Excluir definitivamente esta entrada do Git stash?\nEspaço de trabalho  {{workspace}}\nEntrada  {{stash}}\n{{sig}}",
        "Supprimer définitivement cette entrée de remisage Git ?\nEspace de travail  {{workspace}}\nEntrée  {{stash}}\n{{sig}}",
    ];
    git_push(workspace,force,upstream,sig) => [
        "推送提交到远程仓库？\n工作区  {{workspace}}\n仅在远端未变时强制推送  {{force}}\n设置上游分支  {{upstream}}\n{{sig}}",
        "推送提交到遠端儲存庫？\n工作區  {{workspace}}\n僅在遠端未變時強制推送  {{force}}\n設定上游分支  {{upstream}}\n{{sig}}",
        "Push commits to the Git remote?\nWorkspace  {{workspace}}\nForce only if remote is unchanged  {{force}}\nSet upstream branch  {{upstream}}\n{{sig}}",
        "リモートにコミットをプッシュしますか？\nワークスペース  {{workspace}}\nリモートに変更がない場合のみ強制  {{force}}\n上流ブランチを設定  {{upstream}}\n{{sig}}",
        "¿Enviar los cambios al repositorio remoto?\nEspacio de trabajo  {{workspace}}\nForzar solo si el remoto no cambió  {{force}}\nConfigurar rama de seguimiento  {{upstream}}\n{{sig}}",
        "Enviar os commits ao repositório remoto?\nEspaço de trabalho  {{workspace}}\nForçar apenas se o remoto não mudou  {{force}}\nDefinir branch de acompanhamento  {{upstream}}\n{{sig}}",
        "Pousser les commits vers le dépôt distant ?\nEspace de travail  {{workspace}}\nForcer si la branche distante reste inchangée  {{force}}\nDéfinir la branche amont  {{upstream}}\n{{sig}}",
    ];
    git_commit(workspace,amend,skip,subject,sig) => [
        "确认提交并检查仓库钩子设置？\n工作区  {{workspace}}\n修改上次提交  {{amend}}\n跳过钩子  {{skip}}\n主题  {{subject}}\n{{sig}}",
        "確認提交並檢查儲存庫掛鉤設定？\n工作區  {{workspace}}\n修改上次提交  {{amend}}\n略過掛鉤  {{skip}}\n主旨  {{subject}}\n{{sig}}",
        "Confirm the Git commit and repository hook settings?\nWorkspace  {{workspace}}\nAmend last commit  {{amend}}\nSkip hooks  {{skip}}\nSubject  {{subject}}\n{{sig}}",
        "コミットとリポジトリフックの設定を確認しますか？\nワークスペース  {{workspace}}\n直前のコミットを修正  {{amend}}\nフックをスキップ  {{skip}}\n件名  {{subject}}\n{{sig}}",
        "¿Confirmar el commit y los hooks del repositorio?\nEspacio de trabajo  {{workspace}}\nModificar el último commit  {{amend}}\nOmitir hooks  {{skip}}\nAsunto  {{subject}}\n{{sig}}",
        "Confirmar o commit e os hooks do repositório?\nEspaço de trabalho  {{workspace}}\nAlterar o último commit  {{amend}}\nIgnorar hooks  {{skip}}\nAssunto  {{subject}}\n{{sig}}",
        "Confirmer le commit et les hooks du dépôt ?\nEspace de travail  {{workspace}}\nModifier le dernier commit  {{amend}}\nIgnorer les hooks  {{skip}}\nObjet  {{subject}}\n{{sig}}",
    ];
    access => ["辅助功能允许操作应用界面。","輔助使用可操作應用程式介面。","Accessibility lets Hexagon control app interfaces.","アクセシビリティでアプリを操作します。","Accesibilidad permite controlar aplicaciones.","Acessibilidade permite controlar apps.","L’accessibilité permet de contrôler les applications."];
    screen => ["屏幕录制允许读取屏幕。","螢幕錄製允許讀取螢幕。","Screen Recording lets Hexagon see your screen.","画面収録で画面を読み取ります。","La grabación permite ver la pantalla.","A gravação permite ver a tela.","L’enregistrement permet de lire l’écran."];
    mic => ["麦克风用于语音输入。","麥克風用於語音輸入。","Use the microphone for voice input.","音声入力にマイクを使います。","Usar el micrófono para dictar.","Usar o microfone para ditado.","Utiliser le micro pour la dictée."];
    camera => ["相机用于拍照。","相機用於拍照。","Use the camera to take photos.","カメラで撮影します。","Usar la cámara para hacer fotos.","Usar a câmera para tirar fotos.","Utiliser la caméra pour les photos."];
    automation => ["自动化仅用于控制访达。","自動化僅用於控制 Finder。","Automation controls Finder only.","オートメーションはFinderのみを操作します。","Automatización solo controla Finder.","Automação controla apenas o Finder.","L’automatisation contrôle uniquement le Finder."];
    permission(purpose) => ["{{purpose}} 要请求系统权限吗？","{{purpose}} 要請求系統權限嗎？","{{purpose}} Request system permission?","{{purpose}} システム権限をリクエストしますか？","{{purpose}} ¿Solicitar permiso?","{{purpose}} Solicitar permissão?","{{purpose}} Demander l’autorisation ?"];

    paste => ["读取剪贴板图片并添加到此会话？","讀取剪貼簿圖片並加入此對話？","Read the clipboard image and attach it to this session?","クリップボードの画像をこの会話に添付しますか？","¿Adjuntar la imagen del portapapeles?","Anexar a imagem da área de transferência?","Joindre l’image du presse-papiers ?"];
    too_large => ["文件过大","檔案過大","File too large","ファイルが大きすぎます","Archivo demasiado grande","Arquivo muito grande","Fichier trop volumineux"];
    unsupported_file => ["不支持或无法读取此项目","不支援或無法讀取此項目","Unsupported or unreadable item","非対応または読み取れない項目です","Elemento incompatible o ilegible","Item incompatível ou ilegível","Élément non pris en charge ou illisible"];
    duplicate => ["重复项目","重複項目","Duplicate item","重複項目","Elemento duplicado","Item duplicado","Doublon"];
    too_many => ["已达附件数量上限","已達附件數量上限","Attachment limit reached","添付数の上限に達しました","Límite de adjuntos alcanzado","Limite de anexos atingido","Limite de pièces jointes atteinte"];
    session_required => ["请先选择会话","請先選擇對話","Select a session first","先に会話を選択してください","Selecciona una sesión primero","Selecione uma sessão primeiro","Sélectionnez d’abord une session"];
    stage_failed => ["附件暂存失败","附件暫存失敗","Could not stage attachment","添付を準備できません","No se pudo preparar el adjunto","Não foi possível preparar o anexo","Préparation de la pièce jointe impossible"];

    hook_action => ["允许执行以下钩子？请核对命令和生效范围。","允許執行以下掛鉤？請核對命令和範圍。","Allow these hooks to run? Check the commands and scope.","フックの実行を許可しますか？コマンドと範囲を確認してください。","¿Permitir estos hooks? Revisa los comandos y el alcance.","Permitir estes hooks? Confira os comandos e o escopo.","Autoriser ces hooks ? Vérifiez les commandes et leur portée."];
    force_close => ["仍要强制关闭任务？阻塞项可能尚未解决。","仍要強制關閉任務？阻塞項可能尚未解決。","Force close this task? Blockers may remain unresolved.","タスクを強制終了しますか？未解決の問題が残る可能性があります。","¿Forzar el cierre de esta tarea? Puede haber bloqueos pendientes.","Forçar o encerramento da tarefa? Pode haver bloqueios pendentes.","Forcer la clôture de cette tâche ? Des obstacles peuvent subsister."];
    global_scope => ["所有工作区","所有工作區","All workspaces","すべてのワークスペース","Todos los espacios","Todos os espaços","Tous les espaces"];
    tool_action => ["授权工具调用。请核对目标与授权期限。","授權工具呼叫。請核對目標與授權期限。","Allow tool use. Check the target and duration.","ツール利用の対象と期間を確認してください。","Autorizar herramienta. Revisa destino y duración.","Autorizar ferramenta. Confira destino e duração.","Autoriser l’outil. Vérifiez la cible et la durée."];
    tool_native_write => ["写入文件","寫入檔案","Write file","ファイル書き込み","Escribir archivo","Escrever arquivo","Écrire un fichier"];
    tool_native_command => ["执行命令","執行命令","Run command","コマンド実行","Ejecutar comando","Executar comando","Exécuter une commande"];
    resolution_approved_once => ["仅本次允许","僅本次允許","Allow once","今回のみ許可","Permitir una vez","Permitir uma vez","Autoriser une fois"];
    resolution_approved_session => ["本会话允许","本工作階段允許","Allow for session","このセッションで許可","Permitir en esta sesión","Permitir nesta sessão","Autoriser pour la session"];
    tool_details(tool,target,workspace,decision) => ["操作 {{tool}}\n目标 {{target}}\n工作区 {{workspace}}\n授权 {{decision}}","操作 {{tool}}\n目標 {{target}}\n工作區 {{workspace}}\n授權 {{decision}}","Action {{tool}}\nTarget {{target}}\nWorkspace {{workspace}}\nDecision {{decision}}","操作 {{tool}}\n対象 {{target}}\nワークスペース {{workspace}}\n決定 {{decision}}","Acción {{tool}}\nDestino {{target}}\nEspacio de trabajo {{workspace}}\nDecisión {{decision}}","Ação {{tool}}\nDestino {{target}}\nEspaço de trabalho {{workspace}}\nDecisão {{decision}}","Action {{tool}}\nCible {{target}}\nEspace de travail {{workspace}}\nDécision {{decision}}"];
    tool_note(note) => ["备注 {{note}}","備註 {{note}}","Note {{note}}","メモ {{note}}","Nota {{note}}","Nota {{note}}","Note {{note}}"];
    session_action => ["提高会话自主权限，可能自动执行操作。","提高對話自主權限，可能自動執行操作。","Raise session permissions. Actions may run automatically.","会話の権限を上げます。操作が自動実行される場合があります。","Elevar permisos. Puede haber acciones automáticas.","Elevar permissões. Ações podem ser automáticas.","Élever les autorisations. Des actions pourront être automatiques."];
    permission_read_only => ["只读规划","唯讀規劃","Read-only Plan","読み取り専用プラン","Solo lectura","Plano somente leitura","Plan lecture seule"];
    permission_controlled => ["受控审批","受控審批","Controlled Approval","承認付き実行","Aprobación controlada","Aprovação controlada","Approbation contrôlée"];
    permission_workspace_auto => ["工作区自动","工作區自動","Workspace Auto","ワークスペース自動","Auto en workspace","Auto no workspace","Auto dans l’espace"];
    permission_full_autonomy => ["全自动执行","全自動執行","Full Autonomy","フル自律","Autonomía completa","Autonomia total","Autonomie complète"];
    session_details(session,workspace,from,to) => ["会话 {{session}}\n工作区 {{workspace}}\n权限 {{from}} → {{to}}","工作階段 {{session}}\n工作區 {{workspace}}\n權限 {{from}} → {{to}}","Session {{session}}\nWorkspace {{workspace}}\nPermission {{from}} → {{to}}","セッション {{session}}\nワークスペース {{workspace}}\n権限 {{from}} → {{to}}","Sesión {{session}}\nEspacio de trabajo {{workspace}}\nPermisos {{from}} → {{to}}","Sessão {{session}}\nEspaço de trabalho {{workspace}}\nPermissão {{from}} → {{to}}","Session {{session}}\nEspace de travail {{workspace}}\nAutorisation {{from}} → {{to}}"];
    settings_action => ["更改全局设置。请检查防护和限制。","變更全域設定。請檢查防護和限制。","Change global settings. Check safeguards and limits.","全体設定を変更します。保護と制限を確認してください。","Cambiar ajustes globales. Revisa protecciones y límites.","Alterar ajustes globais. Confira proteções e limites.","Modifier les réglages globaux. Vérifiez les protections et limites."];
    mcp_action => ["添加 MCP 服务，可能启动进程或连接远程主机。","新增 MCP 服務，可能啟動程序或連線遠端主機。","Add an MCP server. It may start a process or connect remotely.","MCPサーバーを追加します。プロセス起動や外部接続が可能です。","Añadir servidor MCP. Puede iniciar procesos o conectarse remotamente.","Adicionar servidor MCP. Pode iniciar processos ou conexões remotas.","Ajouter un serveur MCP. Il pourra lancer un processus ou se connecter à distance."];
    skill_details(scope,name,trigger,slash,hook,hash,preview) => ["范围 {{scope}}\n名称 {{name}}\n触发条件 {{trigger}}\n斜杠命令 {{slash}}\n生命周期钩子 {{hook}}\n正文 SHA-256 {{hash}}\n正文开头 {{preview}}","範圍 {{scope}}\n名稱 {{name}}\n觸發條件 {{trigger}}\n斜線命令 {{slash}}\n生命週期掛鉤 {{hook}}\n正文 SHA-256 {{hash}}\n正文開頭 {{preview}}","Scope {{scope}}\nName {{name}}\nTrigger {{trigger}}\nSlash command {{slash}}\nLifecycle hook {{hook}}\nBody SHA-256 {{hash}}\nStart of body {{preview}}","範囲 {{scope}}\n名前 {{name}}\nトリガー {{trigger}}\nスラッシュコマンド {{slash}}\nライフサイクルフック {{hook}}\n本文 SHA-256 {{hash}}\n本文の先頭 {{preview}}","Ámbito {{scope}}\nNombre {{name}}\nActivación {{trigger}}\nComando de barra {{slash}}\nHook de ciclo de vida {{hook}}\nSHA-256 del texto {{hash}}\nInicio del texto {{preview}}","Escopo {{scope}}\nNome {{name}}\nGatilho {{trigger}}\nComando de barra {{slash}}\nHook de ciclo de vida {{hook}}\nSHA-256 do texto {{hash}}\nInício do texto {{preview}}","Portée {{scope}}\nNom {{name}}\nDéclencheur {{trigger}}\nCommande slash {{slash}}\nHook du cycle de vie {{hook}}\nSHA-256 du texte {{hash}}\nDébut du texte {{preview}}"];
    decision_hash(hash) => ["决定 SHA-256 {{hash}}","決定 SHA-256 {{hash}}","Decision SHA-256 {{hash}}","決定 SHA-256 {{hash}}","Decisión SHA-256 {{hash}}","Decisão SHA-256 {{hash}}","Décision SHA-256 {{hash}}"];
    skill_action => ["创建技能。请核对正文、范围及钩子。","建立技能。請核對內容、範圍與掛鉤。","Create a skill. Check its contents, scope and hooks.","スキルの内容、範囲、フックを確認してください。","Crear habilidad. Revisa contenido, ámbito y ganchos.","Criar habilidade. Confira conteúdo, escopo e gatilhos.","Créer une compétence. Vérifiez le contenu, la portée et les hooks."];

    show => ["显示主窗口","顯示主視窗","Show window","ウィンドウを表示","Mostrar ventana","Mostrar janela","Afficher la fenêtre"];
    stop => ["紧急停止电脑操作","緊急停止電腦操作","Stop computer use now","コンピュータ操作を緊急停止","Detener el control del equipo","Parar o controle do computador","Arrêter le contrôle de l’ordinateur"];
    quit => ["退出 Hexagon","退出 Hexagon","Quit Hexagon","Hexagon を終了","Salir de Hexagon","Sair do Hexagon","Quitter Hexagon"];
    tray(active,needs) => ["运行中 {{active}} · 待处理 {{needs}}","執行中 {{active}} · 待處理 {{needs}}","Running {{active}} · Needs You {{needs}}","実行中 {{active}} · 要対応 {{needs}}","En curso {{active}} · Pendientes {{needs}}","Em andamento {{active}} · Pendentes {{needs}}","En cours {{active}} · En attente {{needs}}"];
    login(value) => ["登录时打开 Hexagon？ {{value}}","登入時打開 Hexagon？ {{value}}","Open Hexagon at login? {{value}}","ログイン時に開きますか？ {{value}}","¿Abrir Hexagon al iniciar sesión? {{value}}","Abrir Hexagon ao iniciar sessão? {{value}}","Ouvrir Hexagon à la connexion ? {{value}}"];

    login_failed => ["设置已保存，但登录项未生效。请检查系统设置。","設定已儲存，但登入項目未生效。請檢查系統設定。","Settings saved. The login item did not change as requested. Check System Settings.","設定を保存しましたがログイン項目に反映できませんでした。システム設定を確認してください。","Ajustes guardados. Revisa el ítem de inicio en Ajustes del Sistema.","Ajustes salvos. Verifique o item de início nos Ajustes do Sistema.","Réglages enregistrés. Vérifiez l’élément d’ouverture dans Réglages Système."];
    editor_file(app,path) => ["用 {{app}} 打开 {{path}}？","用 {{app}} 打開 {{path}}？","Open {{path}} with {{app}}?","{{app}} で {{path}} を開きますか？","¿Abrir {{path}} con {{app}}?","Abrir {{path}} com {{app}}?","Ouvrir {{path}} avec {{app}} ?"];
    cancel => ["取消", "取消", "Cancel", "キャンセル", "Cancelar", "Cancelar", "Annuler"];
    confirm => ["确认", "確認", "Confirm", "確認", "Confirmar", "Confirmar", "Confirmer"];
    cancelled => ["已取消", "已取消", "Cancelled", "キャンセルしました", "Se canceló", "Cancelado", "Opération annulée"];
    focus_lost_cancelled => [
        "窗口失去焦点，本次确认已取消。请保持 Hexagon 在前台后重试。",
        "視窗失去焦點，本次確認已取消。請保持 Hexagon 在前景後重試。",
        "Confirmation cancelled because Hexagon lost focus. Keep Hexagon active and retry.",
        "Hexagon がフォーカスを失ったため確認をキャンセルしました。Hexagon をアクティブな状態に保って再試行してください。",
        "Confirmación cancelada porque Hexagon perdió el foco. Mantén Hexagon activo e inténtalo de nuevo.",
        "Confirmação cancelada porque o Hexagon perdeu o foco. Mantenha o Hexagon ativo e tente novamente.",
        "Confirmation annulée car Hexagon a perdu le focus. Gardez Hexagon actif et réessayez."
    ];
    secret => ["API 密钥或令牌", "API 金鑰或權杖", "API key or token", "API キーまたはトークン", "Clave de API o token", "Chave de API ou token", "Clé d’API ou jeton"];
    yes => ["是", "是", "Yes", "はい", "Sí", "Sim", "Oui"];
    no => ["否", "否", "No", "いいえ", "No", "Não", "Non"];
    unbound => ["未绑定", "未綁定", "Unbound", "未接続", "Sin vincular", "Sem vínculo", "Non lié"];
    new_service => ["新服务", "新服務", "New service", "新規サービス", "Nuevo servicio", "Novo serviço", "Nouveau service"];
    probe_service(name,id) => [
        "服务 {{name}}（{{id}}）",
        "服務 {{name}}（{{id}}）",
        "Service {{name}} ({{id}})",
        "サービス {{name}}（{{id}}）",
        "Servicio {{name}} ({{id}})",
        "Serviço {{name}} ({{id}})",
        "Service {{name}} ({{id}})"
    ];
    probe_draft(id,service) => [
        "草稿 {{id}} · 服务 {{service}}",
        "草稿 {{id}} · 服務 {{service}}",
        "Draft {{id}} · Service {{service}}",
        "下書き {{id}} · サービス {{service}}",
        "Borrador {{id}} · Servicio {{service}}",
        "Rascunho {{id}} · Serviço {{service}}",
        "Brouillon {{id}} · Service {{service}}"
    ];
    probe(target,rev,endpoint,protocol,model) => [
        "允许发送一次真实生成请求吗？这可能产生少量 API 费用。\n{{target}} · 修订 {{rev}}\n端点 {{endpoint}}\n协议 {{protocol}}\n模型 {{model}}",
        "允許傳送一次實際生成請求嗎？這可能產生少量 API 費用。\n{{target}} · 修訂 {{rev}}\n端點 {{endpoint}}\n通訊協定 {{protocol}}\n模型 {{model}}",
        "Send one real generation request? This may incur a small API charge.\n{{target}} · revision {{rev}}\nEndpoint {{endpoint}}\nProtocol {{protocol}}\nModel {{model}}",
        "実際の生成リクエストを 1 回送信しますか？少額の API 利用料が発生する場合があります。\n{{target}} · リビジョン {{rev}}\n接続先 {{endpoint}}\nプロトコル {{protocol}}\nモデル {{model}}",
        "¿Enviar una única solicitud real de generación? La API podría cobrar una pequeña tarifa.\n{{target}} · revisión {{rev}}\nDestino {{endpoint}}\nProtocolo {{protocol}}\nModelo {{model}}",
        "Enviar uma única solicitação real de geração? O uso da API pode gerar uma pequena cobrança.\n{{target}} · revisão {{rev}}\nDestino {{endpoint}}\nProtocolo {{protocol}}\nModelo {{model}}",
        "Envoyer une seule requête de génération réelle ? L’API peut facturer un faible montant.\n{{target}} · révision {{rev}}\nPoint d’accès {{endpoint}}\nProtocole {{protocol}}\nModèle {{model}}"
    ];
    needs => ["有事项需要你处理", "有事項需要你處理", "Needs You", "対応が必要です", "Se requiere tu atención", "Sua atenção é necessária", "Votre intervention est requise"];
    done => ["任务已完成", "任務已完成", "Task complete", "タスクが完了しました", "Tarea completada", "Tarefa concluída", "Tâche terminée"];
    notify => [
        "允许在这台 Mac 上发送任务完成和待处理事项通知吗？",
        "允許在這台 Mac 上傳送任務完成和待處理事項通知嗎？",
        "Allow notifications on this Mac when tasks finish or need your attention?",
        "タスクの完了時や対応が必要なときに、この Mac で通知を許可しますか？",
        "¿Permitir notificaciones en este Mac cuando una tarea termine o requiera tu atención?",
        "Permitir notificações neste Mac quando uma tarefa terminar ou exigir sua atenção?",
        "Autoriser les notifications sur ce Mac lorsqu’une tâche se termine ou requiert votre intervention ?"
    ];
    install(path) => [
        "将随附的 hex CLI 安装到 {{path}} 吗？将创建缺少的目录，保留现有文件，无需管理员权限。",
        "要將隨附的 hex CLI 安裝到 {{path}} 嗎？將建立缺少的目錄，保留現有檔案，無需管理員權限。",
        "Install the bundled hex CLI at {{path}}? Missing directories will be created. Existing files will be left unchanged. No administrator privileges are required.",
        "付属の hex CLI を {{path}} にインストールしますか？不足するディレクトリを作成し、既存のファイルは変更しません。管理者権限は不要です。",
        "¿Instalar la CLI de hex incluida en {{path}}? Se crearán los directorios que falten sin modificar archivos existentes. No se requieren permisos de administrador.",
        "Instalar a CLI hex incluída em {{path}}? Os diretórios ausentes serão criados sem alterar arquivos existentes. Não é preciso ter privilégios de administrador.",
        "Installer la CLI hex fournie dans {{path}} ? Les dossiers manquants seront créés sans modifier les fichiers existants. Aucun droit d’administration n’est requis."
    ];
    approve => ["批准", "核准", "Approve", "承認", "Aprobar", "Aprovar", "Approuver"];
    deny => ["拒绝", "拒絕", "Deny", "拒否", "Rechazar", "Recusar", "Refuser"];
    resume => [
        "确认已核查并解锁",
        "確認已核查並解鎖",
        "Confirm reviewed & unlock",
        "確認完了してロック解除",
        "Confirmar revisión y desbloquear",
        "Confirmar revisão e desbloquear",
        "Confirmer la vérification et déverrouiller"
    ];
    abandon => ["放弃恢复", "放棄恢復", "Abandon recovery", "復旧を中止", "Abandonar recuperación", "Abandonar recuperação", "Abandonner la reprise"];
    recovery_summary_external_write => [
        "存在未确认的外部写入，需核查工作区状态",
        "存在未確認的外部寫入，需核查工作區狀態",
        "External write requires workspace reconciliation",
        "未確認の外部書き込みがあるため、ワークスペースの確認が必要です",
        "Una escritura externa requiere verificar el estado del espacio de trabajo",
        "Uma gravação externa requer verificar o estado do espaço de trabalho",
        "Une écriture externe nécessite de vérifier l’état de l’espace de travail"
    ];
    recovery_summary_separate_approval => [
        "需要单独的人工审批",
        "需要單獨的人工審批",
        "Separate human approval required",
        "別途の人手による承認が必要です",
        "Se requiere una aprobación manual separada",
        "É necessária uma aprovação manual separada",
        "Une approbation manuelle distincte est requise"
    ];
    recovery_summary_local_projection => [
        "本地状态投影待核对",
        "本機狀態投影待核對",
        "Local state projection awaiting review",
        "ローカル状態の投影を確認する必要があります",
        "Proyección de estado local pendiente de revisión",
        "Projeção de estado local aguardando revisão",
        "Projection d’état local en attente de vérification"
    ];
    recovery_summary_unverified_turn => [
        "原生执行轮次结束状态未确认，需只读核查工作区",
        "原生執行回合結束狀態未確認，需唯讀核查工作區",
        "Unverified native turn completion — read-only workspace check required",
        "ネイティブ実行ターンの完了状態が未確認のため、読み取り専用の確認が必要です",
        "Finalización de turno nativo sin verificar: se requiere revisión de solo lectura",
        "Conclusão de turno nativo não verificada — requer verificação somente leitura",
        "Fin de tour natif non vérifiée — vérification en lecture seule requise"
    ];
    recovery_summary_unverified_write => [
        "原生写入或命令执行结果未确认，需只读核查工作区",
        "原生寫入或命令執行結果未確認，需唯讀核查工作區",
        "Unverified native write or command outcome — read-only workspace check required",
        "ネイティブ書き込みまたはコマンド結果が未確認のため、読み取り専用の確認が必要です",
        "Resultado de escritura o comando nativo sin verificar: se requiere revisión de solo lectura",
        "Resultado de gravação ou comando nativo não verificado — requer verificação somente leitura",
        "Résultat d’écriture ou de commande native non vérifié — vérification en lecture seule requise"
    ];
    recovery_summary_cleanup_unconfirmed => [
        "原生进程组清理未确认，需只读核查工作区",
        "原生程序組清理未確認，需唯讀核查工作區",
        "Native process group cleanup unconfirmed — read-only workspace check required",
        "ネイティブプロセスグループの終了確認が未完了のため、読み取り専用の確認が必要です",
        "Limpieza del grupo de procesos nativos sin confirmar: se requiere revisión de solo lectura",
        "Limpeza do grupo de processos nativos não confirmada — requer verificação somente leitura",
        "Nettoyage du groupe de processus natifs non confirmé — vérification en lecture seule requise"
    ];
    recovery_summary_reconciliation_required => [
        "需进行只读状态核查",
        "需進行唯讀狀態核查",
        "Read-only workspace reconciliation required",
        "読み取り専用の整合性確認が必要です",
        "Se requiere verificación de solo lectura",
        "Requer verificação somente leitura",
        "Vérification en lecture seule requise"
    ];
    push(remote) => ["推送至 {{remote}}","推送至 {{remote}}","Push to {{remote}}","{{remote}} にプッシュ","Enviar a {{remote}}","Enviar para {{remote}}","Pousser vers {{remote}}"];
    setup(label) => ["设置工作树 {{label}}","設定工作樹 {{label}}","Set up worktree {{label}}","作業ツリー {{label}} を設定","Configurar árbol de trabajo {{label}}","Configurar árvore de trabalho {{label}}","Configurer l’arbre de travail {{label}}"];
    hook(action, tree, plan, hash, enabled) => [
        "钩子操作 {{action}}\n工作树 {{tree}}\n计划 {{plan}}\nSHA-256 {{hash}}\n已启用 {{enabled}}\n批准后可能运行本地代码并修改仓库。",
        "掛鉤操作 {{action}}\n工作樹 {{tree}}\n計畫 {{plan}}\nSHA-256 {{hash}}\n已啟用 {{enabled}}\n核准後可能執行本機程式碼並修改儲存庫。",
        "Hook action {{action}}\nWorktree {{tree}}\nPlan {{plan}}\nSHA-256 {{hash}}\nEnabled {{enabled}}\nApproval can run local code and change the repository.",
        "フックの操作 {{action}}\n作業ツリー {{tree}}\n計画 {{plan}}\nSHA-256 {{hash}}\n有効 {{enabled}}\n承認するとローカルコードが実行され、リポジトリが変更される場合があります。",
        "Acción del hook {{action}}\nÁrbol de trabajo {{tree}}\nPlan {{plan}}\nSHA-256 {{hash}}\nActivado {{enabled}}\nLa aprobación puede ejecutar código local y cambiar el repositorio.",
        "Ação do hook {{action}}\nÁrvore de trabalho {{tree}}\nPlano {{plan}}\nSHA-256 {{hash}}\nAtivado {{enabled}}\nA aprovação pode executar código local e alterar o repositório.",
        "Action du hook {{action}}\nArbre de travail {{tree}}\nPlan {{plan}}\nSHA-256 {{hash}}\nActivé {{enabled}}\nL’approbation peut exécuter du code local et modifier le dépôt."
    ];
    review(action, scope, item, rev, decision, note) => [
        "{{action}}\n工作区 {{scope}}\n条目 {{item}} · 修订 {{rev}}\n决定 {{decision}}\n备注 {{note}}",
        "{{action}}\n工作區 {{scope}}\n項目 {{item}} · 修訂 {{rev}}\n決定 {{decision}}\n備註 {{note}}",
        "{{action}}\nWorkspace {{scope}}\nItem {{item}} · revision {{rev}}\nDecision {{decision}}\nNote {{note}}",
        "{{action}}\nワークスペース {{scope}}\n項目 {{item}} · リビジョン {{rev}}\n決定 {{decision}}\nメモ {{note}}",
        "{{action}}\nEspacio de trabajo {{scope}}\nElemento {{item}} · revisión {{rev}}\nDecisión {{decision}}\nNota {{note}}",
        "{{action}}\nEspaço de trabalho {{scope}}\nItem {{item}} · revisão {{rev}}\nDecisão {{decision}}\nNota {{note}}",
        "{{action}}\nEspace de travail {{scope}}\nÉlément {{item}} · révision {{rev}}\nDécision {{decision}}\nNote {{note}}"
    ];
    process_review(action, item, rev, decision, note) => [
        "{{action}}\n条目 {{item}} · 修订 {{rev}}\n决定 {{decision}}\n备注 {{note}}",
        "{{action}}\n項目 {{item}} · 修訂 {{rev}}\n決定 {{decision}}\n備註 {{note}}",
        "{{action}}\nItem {{item}} · revision {{rev}}\nDecision {{decision}}\nNote {{note}}",
        "{{action}}\n項目 {{item}} · リビジョン {{rev}}\n決定 {{decision}}\nメモ {{note}}",
        "{{action}}\nElemento {{item}} · revisión {{rev}}\nDecisión {{decision}}\nNota {{note}}",
        "{{action}}\nItem {{item}} · revisão {{rev}}\nDecisão {{decision}}\nNota {{note}}",
        "{{action}}\nÉlément {{item}} · révision {{rev}}\nDécision {{decision}}\nNote {{note}}"
    ];
    process_cleanup(session,turn,command,action,attempt) => [
        "会话 {{session}} · 轮次 {{turn}}\n命令 {{command}} · 操作 {{action}}\n尝试次数 {{attempt}}\n尚未确认原生引擎进程组已清理。请确认没有残留进程后再解锁。放弃将关闭此检查点。",
        "工作階段 {{session}} · 回合 {{turn}}\n命令 {{command}} · 操作 {{action}}\n嘗試次數 {{attempt}}\n尚未確認原生引擎程序群組已清理。請確認沒有殘留程序後再解鎖。放棄會關閉此檢查點。",
        "Session {{session}} · Turn {{turn}}\nCommand {{command}} · Action {{action}}\nAttempt {{attempt}}\nNative process group cleanup is unconfirmed. Check for remaining processes before unlocking. Abandoning closes this checkpoint.",
        "セッション {{session}} · ターン {{turn}}\nコマンド {{command}} · 操作 {{action}}\n試行回数 {{attempt}}\nネイティブプロセスの終了を確認できません。残っていないことを確認してからロックを解除してください。中止するとチェックポイントを閉じます。",
        "Sesión {{session}} · Turno {{turn}}\nComando {{command}} · Acción {{action}}\nIntento {{attempt}}\nNo se pudo confirmar el cierre del grupo de procesos nativos. Comprueba que no queden procesos antes de desbloquear. Abandonar cierra este punto de control.",
        "Sessão {{session}} · Turno {{turn}}\nComando {{command}} · Ação {{action}}\nTentativa {{attempt}}\nO encerramento dos processos nativos não foi confirmado. Verifique se ainda há processos antes de desbloquear. Abandonar fecha este ponto de controle.",
        "Session {{session}} · Tour {{turn}}\nCommande {{command}} · Action {{action}}\nTentative {{attempt}}\nLa fin des processus natifs n’a pas été confirmée. Vérifiez qu’il ne reste aucun processus avant de déverrouiller. Abandonner ferme ce point de contrôle.",
    ];
    recovery(summary, session, turn, command, action, attempt, unknown) => [
        "恢复 · {{summary}}\n会话 {{session}} · 轮次 {{turn}}\n命令 {{command}} · 操作 {{action}}\n尝试次数 {{attempt}} · 外部写入结果未知 {{unknown}}\n确认后将标记核查完成并解除工作区隔离，不会自动重放历史写入；放弃会关闭此检查点。",
        "恢復 · {{summary}}\n工作階段 {{session}} · 回合 {{turn}}\n命令 {{command}} · 操作 {{action}}\n嘗試次數 {{attempt}} · 外部寫入結果未知 {{unknown}}\n確認後將標記核查完成並解除工作區隔離，不會自動重放歷史寫入；放棄會關閉此檢查點。",
        "Recovery · {{summary}}\nSession {{session}} · Turn {{turn}}\nCommand {{command}} · Action {{action}}\nAttempt {{attempt}} · Unknown external write {{unknown}}\nConfirming marks the review complete and unlocks workspace isolation without automatically replaying historical writes. Abandoning closes this checkpoint.",
        "復旧 · {{summary}}\nセッション {{session}} · ターン {{turn}}\nコマンド {{command}} · 操作 {{action}}\n試行回数 {{attempt}} · 外部書き込みの結果が不明 {{unknown}}\n確認すると確認完了として記録し、過去の書き込みを自動再実行せずにワークスペースの隔離を解除します。中止するとこのチェックポイントを閉じます。",
        "Recuperación · {{summary}}\nSesión {{session}} · Turno {{turn}}\nComando {{command}} · Acción {{action}}\nIntento {{attempt}} · Escritura externa sin confirmar {{unknown}}\nConfirmar marca la revisión como completada y desbloquea el aislamiento del espacio de trabajo sin volver a reproducir automáticamente escrituras anteriores. Abandonar cierra este punto de control.",
        "Recuperação · {{summary}}\nSessão {{session}} · Turno {{turn}}\nComando {{command}} · Ação {{action}}\nTentativa {{attempt}} · Gravação externa sem confirmação {{unknown}}\nConfirmar marca a revisão como concluída e desbloqueia o isolamento do espaço de trabalho sem reproduzir automaticamente gravações anteriores. Abandonar fecha este ponto de verificação.",
        "Reprise · {{summary}}\nSession {{session}} · Tour {{turn}}\nCommande {{command}} · Action {{action}}\nTentative {{attempt}} · Écriture externe non confirmée {{unknown}}\nConfirmer marque la vérification comme terminée et lève l’isolement de l’espace de travail sans rejouer automatiquement les écritures précédentes. L’abandon ferme ce point de contrôle."
    ];
    update(backend, versions, channel, kind, plan, hash, command, rollback) => [
        "更新后端 {{backend}}\n版本 {{versions}} · 渠道 {{channel}} · 安装类型 {{kind}}\n计划 {{plan}}\nSHA-256 {{hash}}\n命令（仅展示）{{command}}\n将更改已安装的可执行文件。回滚说明 {{rollback}}",
        "更新後端 {{backend}}\n版本 {{versions}} · 管道 {{channel}} · 安裝類型 {{kind}}\n計畫 {{plan}}\nSHA-256 {{hash}}\n命令（僅顯示）{{command}}\n將變更已安裝的執行檔。復原說明 {{rollback}}",
        "Update backend {{backend}}\nVersion {{versions}} · Channel {{channel}} · Installation {{kind}}\nPlan {{plan}}\nSHA-256 {{hash}}\nCommand (display only) {{command}}\nThis changes the installed executable. Rollback instructions {{rollback}}",
        "バックエンドを更新 {{backend}}\nバージョン {{versions}} · チャンネル {{channel}} · インストール形式 {{kind}}\n計画 {{plan}}\nSHA-256 {{hash}}\nコマンド（表示のみ）{{command}}\nインストール済みの実行ファイルを変更します。復元手順 {{rollback}}",
        "Actualizar motor {{backend}}\nVersión {{versions}} · Canal {{channel}} · Instalación {{kind}}\nPlan {{plan}}\nSHA-256 {{hash}}\nComando (solo informativo) {{command}}\nSe cambiará el ejecutable instalado. Instrucciones de reversión {{rollback}}",
        "Atualizar mecanismo {{backend}}\nVersão {{versions}} · Canal {{channel}} · Instalação {{kind}}\nPlano {{plan}}\nSHA-256 {{hash}}\nComando (apenas para exibição) {{command}}\nO executável instalado será alterado. Instruções de reversão {{rollback}}",
        "Mettre à jour le moteur {{backend}}\nVersion {{versions}} · Canal {{channel}} · Installation {{kind}}\nPlan {{plan}}\nSHA-256 {{hash}}\nCommande (affichage uniquement) {{command}}\nLe fichier exécutable installé sera modifié. Instructions de restauration {{rollback}}"
    ];
    service(endpoint, protocol, service, rev, draft) => [
        "允许 Hexagon 后台服务将模型服务凭据存入钥匙串吗？\n端点 {{endpoint}}\n协议 {{protocol}}\n服务 {{service}} · 修订 {{rev}}\n草稿 {{draft}}",
        "允許 Hexagon 背景服務將模型服務憑證儲存至鑰匙圈嗎？\n端點 {{endpoint}}\n通訊協定 {{protocol}}\n服務 {{service}} · 修訂 {{rev}}\n草稿 {{draft}}",
        "Allow the Hexagon daemon to store a model service credential in Keychain?\nEndpoint {{endpoint}}\nProtocol {{protocol}}\nService {{service}} · revision {{rev}}\nDraft {{draft}}",
        "Hexagon のバックグラウンドサービスがモデルサービスの認証情報をキーチェーンに保存することを許可しますか？\n接続先 {{endpoint}}\nプロトコル {{protocol}}\nサービス {{service}} · リビジョン {{rev}}\n下書き {{draft}}",
        "¿Permitir que el servicio de Hexagon guarde una credencial del servicio de modelos en el llavero?\nDestino {{endpoint}}\nProtocolo {{protocol}}\nServicio {{service}} · revisión {{rev}}\nBorrador {{draft}}",
        "Permitir que o serviço do Hexagon salve uma credencial do serviço de modelos nas Chaves?\nDestino {{endpoint}}\nProtocolo {{protocol}}\nServiço {{service}} · revisão {{rev}}\nRascunho {{draft}}",
        "Autoriser le service Hexagon à enregistrer un identifiant du service de modèles dans le trousseau ?\nPoint d’accès {{endpoint}}\nProtocole {{protocol}}\nService {{service}} · révision {{rev}}\nBrouillon {{draft}}"
    ];
    connector(kind, id, scopes) => [
        "允许 Hexagon 后台服务将连接器令牌存入钥匙串吗？\n连接器 {{kind}} · {{id}}\n请求权限 {{scopes}}",
        "允許 Hexagon 背景服務將連接器權杖儲存至鑰匙圈嗎？\n連接器 {{kind}} · {{id}}\n要求的權限 {{scopes}}",
        "Allow the Hexagon daemon to store a connector token in Keychain?\nConnector {{kind}} · {{id}}\nRequested scopes {{scopes}}",
        "Hexagon のバックグラウンドサービスがコネクタのトークンをキーチェーンに保存することを許可しますか？\nコネクタ {{kind}} · {{id}}\n要求された権限 {{scopes}}",
        "¿Permitir que el servicio de Hexagon guarde un token del conector en el llavero?\nConector {{kind}} · {{id}}\nPermisos solicitados {{scopes}}",
        "Permitir que o serviço do Hexagon salve um token do conector nas Chaves?\nConector {{kind}} · {{id}}\nPermissões solicitadas {{scopes}}",
        "Autoriser le service Hexagon à enregistrer un jeton du connecteur dans le trousseau ?\nConnecteur {{kind}} · {{id}}\nAutorisations demandées {{scopes}}"
    ];
}

#[cfg(test)]
#[test]
fn preferred_language_and_literal_parameters() {
    use Language::*;
    for (tag, expected) in [
        ("zh-Hans", Hans),
        ("zh-Hant", Hant),
        ("zh_HK", Hant),
        ("zh-MO", Hant),
        ("zh-TW", Hant),
        ("en-US", En),
        ("JA", Ja),
        ("es-MX", Es),
        ("pt-BR", Pt),
        ("fr-CA", Fr),
        ("fringe", En),
        ("", En),
        ("de", En),
    ] {
        assert_eq!(select(tag), expected);
    }
    let hash = "a".repeat(64);
    for language in [Hans, Hant, En, Ja, Es, Pt, Fr] {
        let body = language.hook((
            &"{{hash}}",
            &"tree-世界",
            &"plan-001",
            &hash,
            &language.flag(true),
        ));
        assert!(body.is_ok_and(|s| s.contains("{{hash}}")
            && s.contains("tree-世界")
            && s.contains("plan-001")
            && s.contains(&hash)));
    }
}

#[cfg(test)]
#[test]
fn probe_names_the_charge_and_never_interprets_model_placeholders() -> Result<()> {
    use Language::*;
    for (lang, cost) in [
        (Hans, "少量 API 费用"),
        (Hant, "少量 API 費用"),
        (En, "small API charge"),
        (Ja, "少額の API 利用料"),
        (Es, "pequeña tarifa"),
        (Pt, "pequena cobrança"),
        (Fr, "faible montant"),
    ] {
        let saved = lang.probe_service((&"example", &"saved-id"))?;
        let draft = lang.probe_draft((&"draft-id", &"saved-id"))?;
        for target in [saved, draft] {
            let body = lang.probe((&target, &7, &"real-url", &"open_ai_chat", &"{{endpoint}}"))?;
            assert!(body.contains(cost) && body.contains(&target));
            assert_eq!(body.matches("real-url").count(), 1);
            assert_eq!(body.matches("{{endpoint}}").count(), 1);
        }
    }
    for invalid in ["{{model", "{{unknown}}", "{{model}} {{fee}}"] {
        assert_eq!(render(invalid, &[("model", &"m")]), Err(denied()));
    }
    Ok(())
}

#[test]
fn locale_header_is_exact_and_labels_cover_seven_languages() {
    for (tag, lang) in ["zh-CN", "zh-TW", "en", "ja", "es", "pt", "fr"]
        .into_iter()
        .zip(LANGUAGES)
    {
        assert_eq!(requested(Some(tag)), Some(lang));
        for name in [
            "native",
            "read_file",
            "list_dir",
            "find_files",
            "grep_files",
            "apply_patch",
            "proc_start",
            "proc_read_log",
            "proc_list_ports",
            "proc_stop",
            "plan_update_step",
            "hex_browser_open",
            "hex_browser_navigate",
            "hex_browser_snapshot",
            "hex_browser_diagnostics",
            "hex_browser_interact",
            "mcp_invoke",
            "tool_search",
            "group_list_members",
            "group_list_tasks",
            "group_create_task",
            "group_delegate_bot",
            "group_update_task",
            "hex_session_rotate",
            "hex_session_policy_set",
            "ask_question",
            "list_question_bubbles",
            "answer_question_bubble",
        ] {
            assert_ne!(lang.tool_label(name), name);
        }
    }
    for tag in [None, Some("zh"), Some("zh-CN\n"), Some("fr-FR")] {
        assert_eq!(requested(tag), None);
    }
}
