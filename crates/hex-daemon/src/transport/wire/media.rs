use super::*;
use crate::{
    assets,
    transport::{Reply, Request},
};

impl Kernel {
    pub(in crate::transport) fn media_owner(&self, s: &Session) -> Result<assets::Owner> {
        Ok(assets::Owner {
            app: self.gate.application(s)?,
            epoch: self.epoch,
        })
    }

    pub(in crate::transport) fn media_connection(&self, s: &Session) -> Result<assets::Connection> {
        Ok(assets::Connection {
            owner: self.media_owner(s)?,
            conn_id: s.subject(),
        })
    }

    pub(in crate::transport) fn media(&self, s: &Session, cmd: Request) -> Result<Reply> {
        let connection = self.media_connection(s)?;
        match cmd {
            Request::BeginMedia {
                purpose,
                session_id,
                asset_kind,
                display_name,
                mime_type,
                byte_len,
                sha256,
            } => {
                if let Some(id) = session_id.clone() {
                    self.store.db.call(move |db| {
                        let session = SessionSummary::get(db, &id)?;
                        if session.archived {
                            return Err(Error::Denied);
                        }
                        context::writable(db, &id)?;
                        workspace::check(db, &session)
                    })?;
                }
                let source = assets::BeginMedia {
                    purpose,
                    session_id,
                    asset_kind,
                    display_name,
                    mime_type,
                    byte_len,
                    sha256,
                };
                Ok(Reply::MediaStarted {
                    upload_id: self.assets.begin_media(connection, source)?,
                })
            }
            Request::AppendMedia {
                upload_id,
                offset,
                data_base64,
            } => Ok(Reply::MediaProgress {
                upload_id,
                next_offset: self.assets.append_media_base64(
                    connection,
                    upload_id,
                    offset,
                    &data_base64,
                )?,
            }),
            Request::FinishMedia { upload_id } => {
                let staged = self.assets.finish_media(connection, upload_id)?;
                Ok(Reply::MediaStaged {
                    attachment_token: staged.token,
                    purpose: staged.purpose,
                    asset_kind: staged.asset_kind,
                    sha256: staged.sha256,
                    byte_len: staged.byte_len,
                    ttl_secs: staged.ttl_secs,
                })
            }
            Request::AbortMedia { upload_id } => {
                self.assets.abort_media(connection, upload_id)?;
                Ok(Reply::Ok)
            }
            _ => Err(Error::Invalid),
        }
    }
}
