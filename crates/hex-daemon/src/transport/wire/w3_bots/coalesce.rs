//! Group chat `2s FYI Coalesce` burst folder (0 timer threads; injectable `now_ms: u64`).
pub const FYI_COALESCE_WINDOW_MS: u64 = 2_000;
pub const MAX_FYI_BATCH_ITEMS: usize = 16;
pub const MAX_FYI_MERGED_BYTES: usize = 4 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupNoticeKind {
    LookAroundSuggestion,
    BackgroundProgress,
    BotStatusFyi,
    UserMessage,
    BotQuestion,
    ToolApproval,
    NeedsYou,
    Error,
    CancelTurn,
    SteerTurn,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CoalesceClass {
    CoalesceableFyi,
    UrgentBreak,
}
impl GroupNoticeKind {
    pub const fn class(self) -> CoalesceClass {
        match self {
            Self::LookAroundSuggestion | Self::BackgroundProgress | Self::BotStatusFyi => {
                CoalesceClass::CoalesceableFyi
            }
            _ => CoalesceClass::UrgentBreak,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FyiNotice {
    pub bot_id: String,
    pub bot_display_name: String,
    pub title: String,
    pub detail: String,
    pub kind: GroupNoticeKind,
    pub timestamp_ms: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoalescedFyiItem {
    pub bot_id: String,
    pub bot_display_name: String,
    pub display_title: String,
    pub normalized_title: String,
    pub detail: String,
    pub occurrences: u32,
    pub latest_timestamp_ms: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlushReason {
    WindowExpired,
    ItemCapReached,
    ByteCapReached,
    UrgentBreakPiggyback,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlushedFyiBatch {
    pub items: Vec<CoalescedFyiItem>,
    pub merged_summary: String,
    pub reason: FlushReason,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CoalesceOutcome {
    Buffered {
        deadline_ms: u64,
        pending_items: usize,
    },
    Flushed(FlushedFyiBatch),
    UrgentImmediate {
        piggybacked_fyi: Option<FlushedFyiBatch>,
        urgent_kind: GroupNoticeKind,
    },
}
#[derive(Default, Debug)]
pub struct FyiCoalescer {
    deadline_ms: Option<u64>,
    items: Vec<CoalescedFyiItem>,
    ingested_count: usize,
}
impl FyiCoalescer {
    pub fn next_deadline_ms(&self) -> Option<u64> {
        self.deadline_ms
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn push(&mut self, notice: FyiNotice, now_ms: u64) -> CoalesceOutcome {
        if notice.kind.class() == CoalesceClass::UrgentBreak {
            let fyi =
                (!self.items.is_empty()).then(|| self.drain(FlushReason::UrgentBreakPiggyback));
            return CoalesceOutcome::UrgentImmediate {
                piggybacked_fyi: fyi,
                urgent_kind: notice.kind,
            };
        }
        let deadline = *self
            .deadline_ms
            .get_or_insert_with(|| now_ms.saturating_add(FYI_COALESCE_WINDOW_MS));
        let title = normalize_title(&notice.title);
        if let Some(it) = self
            .items
            .iter_mut()
            .find(|i| i.bot_id == notice.bot_id && i.normalized_title == title)
        {
            it.occurrences = it.occurrences.saturating_add(1);
            it.latest_timestamp_ms = it.latest_timestamp_ms.max(notice.timestamp_ms);
            if !notice.detail.is_empty() {
                it.detail = notice.detail;
            }
        } else {
            self.items.push(CoalescedFyiItem {
                bot_id: notice.bot_id,
                bot_display_name: notice.bot_display_name,
                display_title: notice
                    .title
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
                normalized_title: title,
                detail: notice.detail,
                occurrences: 1,
                latest_timestamp_ms: notice.timestamp_ms,
            });
        }
        self.ingested_count = self.ingested_count.saturating_add(1);
        let reason = if now_ms >= deadline {
            Some(FlushReason::WindowExpired)
        } else if self.items.len() >= MAX_FYI_BATCH_ITEMS
            || self.ingested_count >= MAX_FYI_BATCH_ITEMS
        {
            Some(FlushReason::ItemCapReached)
        } else if render_summary(&self.items).len() >= MAX_FYI_MERGED_BYTES {
            Some(FlushReason::ByteCapReached)
        } else {
            None
        };
        match reason {
            Some(r) => CoalesceOutcome::Flushed(self.drain(r)),
            None => CoalesceOutcome::Buffered {
                deadline_ms: deadline,
                pending_items: self.items.len(),
            },
        }
    }
    pub fn poll_due(&mut self, now_ms: u64) -> Option<FlushedFyiBatch> {
        (!self.items.is_empty() && self.deadline_ms.is_some_and(|d| now_ms >= d))
            .then(|| self.drain(FlushReason::WindowExpired))
    }
    fn drain(&mut self, reason: FlushReason) -> FlushedFyiBatch {
        self.deadline_ms = None;
        self.ingested_count = 0;
        let items = std::mem::take(&mut self.items);
        let raw = render_summary(&items);
        let mut end = raw.len().min(MAX_FYI_MERGED_BYTES);
        while end > 0 && !raw.is_char_boundary(end) {
            end -= 1;
        }
        FlushedFyiBatch {
            items,
            merged_summary: raw[..end].to_owned(),
            reason,
        }
    }
}
pub fn normalize_title(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
fn render_summary(items: &[CoalescedFyiItem]) -> String {
    let mut out = String::new();
    for i in items {
        if !out.is_empty() {
            out.push('\n');
        }
        let (b, t, d) = (&i.bot_display_name, &i.display_title, &i.detail);
        let sep = if d.is_empty() { "" } else { ": " };
        let c = (i.occurrences > 1).then(|| format!(" (x{})", i.occurrences));
        out.push_str(&format!("[{b}] {t}{}{sep}{d}", c.as_deref().unwrap_or("")));
    }
    out
}
