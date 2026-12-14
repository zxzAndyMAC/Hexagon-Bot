//! Human-only operations have their own unrecorded binary frames. Never
//! accept a command line, PID, environment, keychain service or URL.
use super::*;
use crate::platform::{Host, RunRef, SecretHandle};
pub(super) enum Account {
    Live(SecretHandle),
    // Tombstone stays in the map while I/O runs. A competing save never
    // races a delayed delete. Reconnection may retry removal, never use.
    Retiring {
        owner: Option<Uuid>,
        pin: Pin,
        report: Revocation,
        groups: Vec<i32>,
    },
}
impl Account {
    pub(super) fn owned_by(&self, id: Uuid) -> bool {
        match self {
            Self::Live(h) => h.owned_by(id),
            Self::Retiring { owner, .. } => *owner == Some(id),
        }
    }
    pub(super) fn live(&self) -> Result<&SecretHandle> {
        match self {
            Self::Live(h) => Ok(h),
            _ => Err(Error::Denied),
        }
    }
    pub(super) fn disconnect(&mut self, id: Uuid) -> bool {
        match self {
            Self::Live(h) => !h.owned_by(id),
            Self::Retiring { owner, .. } => {
                if *owner == Some(id) {
                    *owner = None
                }
                true
            }
        }
    }
}

use zeroize::Zeroizing;

impl Client {
    pub fn guide_read(&mut self) -> Result<Zeroizing<Vec<u8>>> {
        self.guide_read_min(1, Duration::from_secs(2))
    }
    /// PTY reads have no record boundaries. Collect only a bounded prefix
    /// for the current human interaction, without storing a transcript.
    pub fn guide_read_min(&mut self, min: usize, wait: Duration) -> Result<Zeroizing<Vec<u8>>> {
        if !(1..=4096).contains(&min) || wait > Duration::from_secs(30) {
            return Err(Error::Invalid);
        }
        let mut data = Zeroizing::new(Vec::new());
        let deadline = Instant::now() + wait;
        loop {
            if Instant::now() >= deadline {
                return Err(Error::Timeout);
            }
            match self.request(&Request::ReadGuide)? {
                Reply::Pending => continue,
                Reply::GuideEof => return Err(Error::Eof),
                Reply::GuideError => return Err(std::io::Error::other("guide I/O error").into()),
                Reply::Ok => {
                    let chunk = Zeroizing::new(self.0.receive()?);
                    if chunk.len() > 4096 {
                        return Err(Error::Invalid);
                    }
                    data.extend_from_slice(&chunk);
                    if data.len() >= min {
                        return Ok(data);
                    }
                }
                _ => return Err(Error::Denied),
            }
        }
    }
    fn input(&mut self, cmd: Request, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() || bytes.len() > 4096 {
            return Err(Error::Invalid);
        }
        send(&mut self.0, &cmd)?;
        self.0.transmit(bytes)?;
        if !matches!(self.response::<Reply>()?, Reply::Ok) {
            return Err(Error::Denied);
        }
        Ok(())
    }
    pub fn guide_write(&mut self, bytes: &[u8]) -> Result<()> {
        self.input(Request::WriteGuide, bytes)
    }
    pub fn save_secret(&mut self, id: BackendId, bytes: &[u8]) -> Result<()> {
        self.input(Request::SaveSecret(id), bytes)
    }
}
impl Runtime<'_> {
    pub fn enrollment(&self, id: BackendId) -> Result<Reply> {
        let agent = self.bindings.get(&id).ok_or(Error::Denied)?;
        let accounts = self.kernel.accounts.lock().map_err(|_| Error::Denied)?;
        let handle = accounts.get(&id).ok_or(Error::Denied)?.live()?;
        let reference = handle.reference(self.session.subject(), agent.id())?;
        // Fingerprint the opaque reference, never the underlying credential.
        let fingerprint = format!(
            "ref-{}",
            &hex_core::sha256(reference.as_bytes()).to_hex()[..12]
        );
        Ok(Reply::Enrollment(reference, fingerprint))
    }
    pub fn login(&mut self, id: BackendId) -> Result<Reply> {
        if self.guide.is_some() {
            return Err(Error::Denied);
        }
        let agent = self.bindings.get(&id).ok_or(Error::Denied)?;
        let gate = &self.kernel.gate;
        let permit = gate.issue(self.session, agent.id(), Op::Login, Duration::from_secs(3))?;
        self.guide = Some(Host::new(gate, self.session).login(agent, permit)?);
        Ok(Reply::Ok)
    }
    pub fn preview(&mut self) -> Result<Reply> {
        let install = self.kernel.installer.as_ref().ok_or(Error::Denied)?;
        let confirmation = Uuid::now_v7();
        self.preview = Some(confirmation);
        Ok(Reply::InstallDetails {
            confirmation,
            source: install.source(),
            version: install.version().into(),
            destination: install.destination().into(),
        })
    }
    pub fn install(&mut self, id: Uuid) -> Result<Reply> {
        if self.preview.take() != Some(id) || self.guide.is_some() {
            return Err(Error::Denied);
        }
        let install = self.kernel.installer.as_ref().ok_or(Error::Denied)?;
        let gate = &self.kernel.gate;
        let permit = gate.issue(
            self.session,
            install.id(),
            Op::Install,
            Duration::from_secs(5),
        )?;
        self.guide = Some(Host::new(gate, self.session).install(install, permit)?);
        Ok(Reply::Ok)
    }
    pub fn close_guide(&mut self) -> Result<Reply> {
        self.guide_stop = Some(self.guide.take().ok_or(Error::Denied)?.stop().into());
        Ok(Reply::Ok)
    }
    pub fn read_guide(&mut self, io: &mut impl Transport) -> Result<()> {
        let mut buf = Zeroizing::new([0; 4096]);
        let Some(guide) = self.guide.as_mut() else {
            return send(io, &Reply::Rejected);
        };
        match guide.read(&mut *buf, Duration::from_millis(250)) {
            Ok(n @ 1..) => {
                send(io, &Reply::Ok)?;
                io.transmit(&buf[..n])
            }
            Err(Error::Timeout) => send(io, &Reply::Pending),
            Err(Error::Eof) | Ok(0) => send(io, &Reply::GuideEof),
            _ => send(io, &Reply::GuideError),
        }
    }
    pub fn input(&mut self, io: &mut impl Transport, account: Option<BackendId>) -> Result<()> {
        let bytes = Zeroizing::new(io.receive()?);
        let result = match account {
            Some(id) => self.save(id, &bytes),
            None => self.guide.as_mut().ok_or(Error::Denied).and_then(|g| {
                if g.write(&bytes)? != bytes.len() {
                    return Err(Error::Stopped);
                }
                Ok(Reply::Ok)
            }),
        };
        send(io, &result.unwrap_or(Reply::Rejected))
    }
    fn save(&mut self, id: BackendId, bytes: &[u8]) -> Result<Reply> {
        let agent = self.bindings.get(&id).ok_or(Error::Denied)?;
        let gate = &self.kernel.gate;
        let host = Host::new(gate, self.session);
        let permit = gate.issue(
            self.session,
            agent.id(),
            Op::Keychain,
            Duration::from_secs(3),
        )?;
        let mut accounts = self.kernel.accounts.lock().map_err(|_| Error::Denied)?;
        if accounts.contains_key(&id) {
            return Err(Error::Denied);
        }
        let handle = self
            .kernel
            .vault
            .save_at(&host, agent.id(), id.into(), permit, bytes)?;
        self.revoked.remove(&id);
        accounts.insert(id, Account::Live(handle));
        Ok(Reply::Ok)
    }
    pub fn delete_secret(&mut self, id: BackendId, detailed: bool) -> Result<Reply> {
        let agent = self.bindings.get(&id).ok_or(Error::Denied)?;
        let purpose = agent.id();
        let pin = agent.pin();
        let subject = self.session.subject();
        let kernel = self.kernel;
        let gate = &kernel.gate;
        let host = Host::new(gate, self.session);
        let authorize = || gate.issue(self.session, purpose, Op::Keychain, Duration::from_secs(3));
        let mut accounts = kernel.accounts.lock().map_err(|_| Error::Denied)?;
        let Some(entry) = accounts.get_mut(&id) else {
            // A repeat may return only this connection's completed result.
            // An active replacement always takes precedence over the cache.
            gate.consume(self.session, purpose, Op::Keychain, authorize()?)?;
            let prior = self.revoked.get(&id).ok_or(Error::Denied)?;
            return Ok(if detailed {
                Reply::Revoked(prior.clone())
            } else {
                Reply::Ok
            });
        };
        let (mut report, mut groups) = match entry {
            Account::Live(handle) => {
                kernel.vault.revoke(&host, handle, authorize()?)?;
                (
                    Revocation {
                        deleted: false,
                        pending: true,
                        consumers: vec![],
                    },
                    vec![],
                )
            }
            Account::Retiring {
                owner,
                pin: old,
                report,
                groups,
            } if *old == pin && owner.is_none_or(|o| o == subject) => {
                gate.consume(self.session, purpose, Op::Keychain, authorize()?)?;
                (report.clone(), groups.clone())
            }
            _ => return Err(Error::Denied),
        };
        *entry = Account::Retiring {
            owner: Some(subject),
            pin,
            report: report.clone(),
            groups: groups.clone(),
        };
        drop(accounts);
        // A failed database cancellation must not leave the recipient
        // running. Retry only unresolved work, never send another signal
        // to a saved PID. All consumers are owned by this connection.
        for (consumer, group) in report.consumers.iter_mut().zip(&groups) {
            if !consumer.cancelled {
                consumer.cancelled = kernel.store.retry_cancellation(consumer.fence).is_ok()
            }
            if RunRef::group_absent(*group) {
                consumer.stop.group_cleanup = crate::platform::Cleanup::Confirmed
            }
        }
        let turns: Vec<_> = self
            .active
            .values()
            .filter(|(f, r)| {
                f.backend == id
                    && r.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .capabilities()
                        .credential_pipe
            })
            .map(|(f, _)| f.turn)
            .collect();
        for turn in turns {
            if let Some((f, run)) = self.active.remove(&turn) {
                let mut run = run.lock().unwrap_or_else(|e| e.into_inner());
                let cancelled = kernel.store.cancel(f).is_ok();
                groups.push(run.owned_group());
                report.consumers.push(ConsumerStop {
                    fence: f,
                    cancelled,
                    stop: run.stop().into(),
                });
                if let Ok(mut owners) = kernel.owners.lock() {
                    owners.remove(&turn);
                }
            }
        }
        if !report.deleted {
            report.deleted = authorize()
                .and_then(|p| kernel.vault.erase_revoked(&host, purpose, id, p))
                .is_ok();
        }
        report.pending = !report.deleted
            || report.consumers.iter().any(|c| {
                !c.cancelled || c.stop.group_cleanup != crate::platform::Cleanup::Confirmed
            });
        let mut accounts = kernel.accounts.lock().map_err(|_| Error::Denied)?;
        if report.pending {
            accounts.insert(
                id,
                Account::Retiring {
                    owner: Some(subject),
                    pin,
                    report: report.clone(),
                    groups,
                },
            );
        } else {
            self.revoked.insert(id, report.clone());
            accounts.remove(&id);
        }
        if detailed || report.pending {
            Ok(Reply::Revoked(report))
        } else {
            Ok(Reply::Ok)
        }
    }
}
