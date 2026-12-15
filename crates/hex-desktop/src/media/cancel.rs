//! A selection owns one batch on a single authenticated Peer. No upload id crosses IPC.
use crate::{Desktop, Result, busy, denied, events, native};
use std::sync::Mutex;
use tauri::WebviewWindow;
use tokio::sync::watch;

#[derive(Default)]
pub struct Batches(Mutex<Option<Current>>);
struct Current {
    page: u64,
    id: String,
    cancelled: watch::Sender<bool>,
}
pub struct Ticket<'a> {
    owner: &'a Batches,
    pub id: String,
    pub(super) cancelled: watch::Receiver<bool>,
}

impl Batches {
    pub fn begin(&self, page: u64) -> Result<Ticket<'_>> {
        let mut active = self.0.lock().map_err(|_| denied())?;
        if active.is_some() {
            return Err(busy());
        }
        let id = uuid::Uuid::now_v7().to_string();
        let (cancelled, signal) = watch::channel(false);
        *active = Some(Current {
            page,
            id: id.clone(),
            cancelled,
        });
        Ok(Ticket {
            owner: self,
            id,
            cancelled: signal,
        })
    }
    pub fn cancel(&self, page: u64, id: &str) -> Result<()> {
        let mut active = self.0.lock().map_err(|_| denied())?;
        let batch = active
            .as_mut()
            .filter(|b| b.page == page && b.id == id && !*b.cancelled.borrow())
            .ok_or_else(denied)?;
        batch.cancelled.send_replace(true);
        Ok(())
    }
}
impl Ticket<'_> {
    pub(crate) fn announce(
        &self,
        state: &Desktop,
        view: &WebviewWindow,
        page: u64,
        hold: Option<events::Hold>,
    ) -> Result<()> {
        let audience = state.listeners.audience(page, events::MEDIA_START)?;
        state.listeners.emit_held(
            view,
            page,
            &audience,
            &serde_json::json!({"batch_id":self.id}),
            hold,
        )
    }
    pub fn active(&self) -> bool {
        !*self.cancelled.borrow()
    }
    // Cancellation and publication have a single ordering point.
    pub fn finish<T>(self, result: Result<T>) -> Result<T> {
        let batch = self
            .owner
            .0
            .lock()
            .map_err(|_| denied())?
            .take()
            .ok_or_else(denied)?;
        if *batch.cancelled.borrow() {
            Err(native::cancelled())
        } else {
            result
        }
    }
}
impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.owner.0.lock()
            && active.as_ref().is_some_and(|a| a.id == self.id)
        {
            *active = None;
        }
    }
}
