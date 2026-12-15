use super::*;

#[derive(Default)]
pub(super) struct Lane {
    page: u64,
    revision: u64,
    wake: Option<u64>,
    notice: Option<(Target, Option<SessionId>)>,
}

impl Lane {
    fn advance(&mut self, page: u64) {
        if page > self.page {
            self.page = page;
            self.notice = None;
        }
    }
}

impl Notifications {
    pub fn retire(&self, page: u64) {
        self.reset();
        for lane in &self.pending {
            if let Ok(mut slot) = lane.lock() {
                slot.advance(page);
            }
        }
    }

    pub(crate) fn observe(
        &self,
        frame: &ServerFrame,
        page: u64,
        mut schedule: impl FnMut(bool) -> bool,
    ) {
        let entries = match frame {
            ServerFrame::QueryResult {
                result: QueryResponse::NeedsYouList { entries },
                ..
            } => Some(entries),
            ServerFrame::StreamEvent {
                payload:
                    StreamPayload::SessionDelta {
                        delta: StreamDeltaEvent::TurnCompleted { .. },
                    },
                ..
            } => None,
            _ => return,
        };
        let needs = entries.is_some();
        let lane = &self.pending[usize::from(needs)];
        // The count, deduplication and payload form one ordered snapshot.
        let Ok(mut slot) = lane.lock() else { return };
        if page < slot.page {
            return;
        }
        slot.advance(page);
        if let Some(entries) = entries {
            let count = entries
                .iter()
                .map(|e| &e.item_id)
                .collect::<std::collections::HashSet<_>>()
                .len();
            self.count.store(count, Ordering::Release);
            if count == 0 {
                slot.notice = None; // An already queued wake remains reusable.
                return;
            }
        }
        let Some((_, id, session)) = self.select(frame, page) else {
            return;
        };
        if !approval::v7(id) {
            return;
        }
        let target = if needs {
            Target::NeedsYou(id.into())
        } else {
            Target::Session(id.into())
        };
        slot.notice = Some((target, session.cloned()));
        slot.revision = slot.revision.wrapping_add(1);
        if slot.wake.is_some() {
            return;
        }
        let mut ticket = slot.revision;
        slot.wake = Some(ticket);
        drop(slot);

        // Scheduling may reenter inline. A failed attempt owns only its own revision.
        while !schedule(needs) {
            let Ok(mut slot) = lane.lock() else { return };
            if slot.wake != Some(ticket) {
                return;
            }
            if slot.revision == ticket || slot.notice.is_none() {
                slot.wake = None;
                slot.notice = None;
                return;
            }
            ticket = slot.revision;
            slot.wake = Some(ticket);
        }
    }

    pub(super) fn take(&self, needs: bool, page: u64) -> Option<(Target, bool, bool)> {
        let mut slot = self.pending[usize::from(needs)].lock().ok()?;
        slot.wake = None;
        let (target, session) = slot.notice.take()?;
        if slot.page != page || !self.enabled.load(Ordering::Acquire) || self.muted(page, needs) {
            return None;
        }
        Some((
            target,
            self.same(page, session.as_ref()),
            self.sound.load(Ordering::Acquire),
        ))
    }
}
