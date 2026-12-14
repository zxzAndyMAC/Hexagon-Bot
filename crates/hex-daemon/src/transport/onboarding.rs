//! Human-only operations have their own unrecorded binary frames. Never
//! accept a command line, PID, environment, keychain service or URL.
use super::*;
use crate::platform::Host;
use zeroize::Zeroizing;

impl Client {
    pub fn guide_read(&mut self) -> Result<Zeroizing<Vec<u8>>> {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self.request(&Request::ReadGuide)? {
                Reply::Pending if Instant::now() < deadline => continue,
                Reply::Pending => return Err(Error::Stopped),
                Reply::Ok => return Ok(Zeroizing::new(self.0.receive()?)),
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
    pub fn save_secret(&mut self, id: Uuid, bytes: &[u8]) -> Result<()> {
        self.input(Request::SaveSecret(id), bytes)
    }
}
impl Runtime<'_> {
    pub fn login(&mut self, id: Uuid) -> Result<Reply> {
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
        self.guide.take().ok_or(Error::Denied)?.stop();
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
            Err(Error::Stopped) => send(io, &Reply::Pending),
            _ => send(io, &Reply::Rejected),
        }
    }
    pub fn input(&mut self, io: &mut impl Transport, account: Option<Uuid>) -> Result<()> {
        let bytes = Zeroizing::new(io.receive()?);
        let result = match account {
            Some(id) => self.account(id, Some(&bytes)),
            None => self.guide.as_mut().ok_or(Error::Denied).and_then(|g| {
                if g.write(&bytes)? != bytes.len() {
                    return Err(Error::Stopped);
                }
                Ok(Reply::Ok)
            }),
        };
        send(io, &result.unwrap_or(Reply::Rejected))
    }
    pub fn delete_secret(&mut self, id: Uuid) -> Result<Reply> {
        self.account(id, None)
    }
    fn account(&mut self, id: Uuid, data: Option<&[u8]>) -> Result<Reply> {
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
        if let Some(bytes) = data {
            if accounts.contains_key(&id) {
                return Err(Error::Denied);
            }
            let handle = self
                .kernel
                .vault
                .save_at(&host, agent.id(), id, permit, bytes)?;
            accounts.insert(id, handle);
        } else {
            if !accounts
                .get(&id)
                .is_some_and(|h| h.owned_by(self.session.subject()))
            {
                return Err(Error::Denied);
            }
            let handle = accounts.remove(&id).ok_or(Error::Denied)?;
            drop(accounts);
            // Once bytes have been delivered they cannot be recalled. Stop
            // all attached consumers before removing the protected item.
            let consumers: Vec<_> = self
                .active
                .values()
                .filter(|(f, r)| Uuid::from(f.backend) == id && r.capabilities().credential_pipe)
                .map(|(f, _)| *f)
                .collect();
            for f in consumers {
                self.cancel(f)?;
            }
            self.kernel.vault.remove(&host, handle, permit)?;
        }
        Ok(Reply::Ok)
    }
}
