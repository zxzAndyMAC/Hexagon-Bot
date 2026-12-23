//! In-memory sandboxed HTML preview staging & `hex-artifact://` responder (`INV-D70-08`).
//! Pure safe Rust, zero disk writes, bounded LRU ring (cap 8), 2 MiB UTF-8 hard cap.

use crate::{Result, approval};
use hex_protocol::{ErrorCode, ProtocolError};
use serde::Serialize;
use std::{
    collections::VecDeque,
    sync::{Mutex, MutexGuard},
};
use tauri::http::{Method, Response, StatusCode, Uri, header};

pub(crate) const SCHEME: &str = "hex-artifact";
pub(crate) const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const MAX_ENTRIES: usize = 8;
pub(crate) const CONTENT_TYPE: &str = "text/html; charset=utf-8";
pub(crate) const CACHE_CONTROL: &str = "no-store";
pub(crate) const X_CONTENT_TYPE_OPTIONS: &str = "nosniff";
pub(crate) const SANDBOX_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; media-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none';";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct StagedArtifactPreview {
    pub url: String,
    pub token: String,
}

#[derive(Default)]
pub(crate) struct ArtifactPreviewStore {
    entries: Mutex<VecDeque<(String, Vec<u8>)>>,
}

impl ArtifactPreviewStore {
    fn lock_entries(&self) -> MutexGuard<'_, VecDeque<(String, Vec<u8>)>> {
        match self.entries.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    pub(crate) fn stage(&self, html: String) -> Result<StagedArtifactPreview> {
        if html.len() > MAX_HTML_BYTES {
            return Err(ProtocolError::new(
                ErrorCode::ValidationFailed,
                "Artifact HTML exceeds 2 MiB preview limit",
            ));
        }
        let token = uuid::Uuid::now_v7().to_string();
        let url = format!("{SCHEME}://localhost/{token}");
        let mut entries = self.lock_entries();
        while entries.len() >= MAX_ENTRIES {
            entries.pop_front();
        }
        entries.push_back((token.clone(), html.into_bytes()));
        Ok(StagedArtifactPreview { url, token })
    }

    pub(crate) fn get(&self, token: &str) -> Option<Vec<u8>> {
        if !approval::v7(token) {
            return None;
        }
        let mut entries = self.lock_entries();
        let pos = entries.iter().position(|(t, _)| t == token)?;
        let item = entries.remove(pos)?;
        let bytes = item.1.clone();
        entries.push_back(item);
        Some(bytes)
    }

    pub(crate) fn revoke(&self, token: &str) {
        self.lock_entries().retain(|(t, _)| t != token);
    }

    pub(crate) fn clear(&self) {
        self.lock_entries().clear();
    }

    pub(crate) fn contains_token(&self, token: &str) -> bool {
        approval::v7(token) && self.lock_entries().iter().any(|(t, _)| t == token)
    }

    pub(crate) fn build_response(
        &self,
        method: &Method,
        uri: &Uri,
        sec_fetch_dest: Option<&str>,
    ) -> Response<Vec<u8>> {
        if method != Method::GET {
            return status_response(StatusCode::METHOD_NOT_ALLOWED);
        }
        if sec_fetch_dest.is_some_and(|dest| dest != "iframe") {
            return status_response(StatusCode::FORBIDDEN);
        }
        let Ok(url) = tauri::Url::parse(&uri.to_string()) else {
            return status_response(StatusCode::NOT_FOUND);
        };
        let Some(token) = extract_token(&url) else {
            return status_response(StatusCode::NOT_FOUND);
        };
        let Some(html) = self.get(token) else {
            return status_response(StatusCode::NOT_FOUND);
        };
        match Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, CONTENT_TYPE)
            .header(header::CONTENT_SECURITY_POLICY, SANDBOX_CSP)
            .header(header::CACHE_CONTROL, CACHE_CONTROL)
            .header(header::X_CONTENT_TYPE_OPTIONS, X_CONTENT_TYPE_OPTIONS)
            .body(html)
        {
            Ok(resp) => resp,
            Err(_) => status_response(StatusCode::INTERNAL_SERVER_ERROR),
        }
    }
}

pub(crate) fn extract_token(url: &tauri::Url) -> Option<&str> {
    if url.scheme() != SCHEME
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str() != Some("localhost")
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let token = url.path().strip_prefix('/')?;
    (!token.contains('/') && approval::v7(token)).then_some(token)
}

pub(crate) fn status_response(status: StatusCode) -> Response<Vec<u8>> {
    match Response::builder()
        .status(status)
        .header(header::CACHE_CONTROL, CACHE_CONTROL)
        .header(header::X_CONTENT_TYPE_OPTIONS, X_CONTENT_TYPE_OPTIONS)
        .body(Vec::new())
    {
        Ok(resp) => resp,
        Err(_) => {
            let mut resp = Response::new(Vec::new());
            *resp.status_mut() = status;
            resp
        }
    }
}
