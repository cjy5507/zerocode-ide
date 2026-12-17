//! What the phone link remembers: whether a person turned it on, which
//! phones were paired, and the one pairing code standing right now.
//!
//! A device token is shown once — to the phone that paired — and never kept:
//! the book holds its SHA-256, so a copy of this file opens nothing. Revoking
//! a phone removes its row, and the next request it makes is a 401. A phone
//! that waits to be allowed again keeps its row and its token, and each
//! request it makes is a 403 until the person at the PC allows it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

pub(crate) const BOOK_FILE: &str = "phone-link.json";
/// A pairing code stands this long (the brief's ten minutes).
pub(crate) const CODE_LIFETIME_MS: i64 = 10 * 60 * 1000;
/// Wrong guesses before the standing code is thrown away. With a 40-bit code
/// five guesses are a 2^-37 chance; the person makes a new code.
pub(crate) const CODE_ATTEMPTS: u32 = 5;
/// How many phones one window holds. A person has one or two; a list that
/// grows without bound is a list nobody reads.
pub(crate) const MAX_DEVICES: usize = 8;
/// The longest device name kept, in characters.
const MAX_NAME_CHARS: usize = 40;
/// No 0/O or 1/I/L: a code can be typed off the screen without a QR.
pub(crate) const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
pub(crate) const CODE_LEN: usize = 8;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Book {
    /// Whether the person turned the phone link on. Off by default; while off
    /// no port is open.
    #[serde(default)]
    pub(crate) enabled: bool,
    /// The loopback port the listener held last, so the Serve mapping made
    /// for it still points at it after a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) port: Option<u16>,
    /// The tailnet HTTPS port the window's own Serve mapping uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) https_port: Option<u16>,
    /// The relay the person turned the phone app's road on with, held to
    /// that road's seal (`app.rs`); no other road writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) relay: Option<String>,
    #[serde(default)]
    pub(crate) devices: Vec<Device>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Device {
    pub(crate) id: String,
    pub(crate) name: String,
    /// SHA-256 of the bearer token, lowercase hex.
    pub(crate) token_hash: String,
    pub(crate) paired_ms: i64,
    #[serde(default)]
    pub(crate) last_seen_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) push: Option<PushTarget>,
    #[serde(default)]
    pub(crate) can_answer: bool,
    /// Whether this phone may resolve a bot's tool approval, once at a time.
    /// Its own grant, never implied by `can_answer`: a book written before
    /// it existed approves nothing.
    #[serde(default)]
    pub(crate) can_approve_bots: bool,
    /// The phone app's road brought this phone back without the window's
    /// close on its book — after a crash, or a change in trust the PC could
    /// not write down — so it waits for the person at the PC to allow it
    /// again ([`Book::reapprove`]): its token opens nothing meanwhile, and
    /// it takes no grant. Written only while it stands, so a book from
    /// before it reads and seals as it did.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) needs_reapproval: bool,
    /// Session access lives only in memory. A mobile grant is explicit,
    /// never inferred from a collection of older, narrower permissions.
    #[serde(skip)]
    grants: HashMap<Access, Grant>,
    // Only a device migrating old persistent permissions waits on disk.
    #[serde(skip)]
    pending_access: Option<uuid::Uuid>,
    #[serde(skip)]
    parents: Vec<PathBuf>,
}

/// A run-only grant: the token it was given under, and a value
/// drawn for this grant alone, so what was made under a grant taken back
/// opens nothing once the grant is given again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Grant {
    token_hash: String,
    drawn: String,
    assistant: Option<std::sync::Arc<super::assistant::Slot>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Access {
    Mobile,
    Instruct,
    Start,
    Review,
    Assistant,
    Call,
}

impl Device {
    /// A phone paired at `now_ms` under `token`, kept by the token's hash
    /// alone: read-only, granted nothing.
    pub(crate) fn fresh(name: &str, token: &str, id: String, now_ms: i64) -> Self {
        Self {
            id,
            name: clean_name(name),
            token_hash: token_hash(token),
            paired_ms: now_ms,
            last_seen_ms: now_ms,
            push: None,
            can_answer: false,
            can_approve_bots: false,
            needs_reapproval: false,
            grants: HashMap::new(),
            pending_access: None,
            parents: Vec::new(),
        }
    }

    fn grant(&self, access: Access) -> Option<&Grant> {
        if self.needs_reapproval || access == Access::Call {
            return None;
        }
        if access == Access::Start {
            self.grant(Access::Instruct)?;
        }
        self.grants
            .get(&Access::Mobile)
            .or_else(|| self.grants.get(&access))
            .filter(|grant| grant.token_hash == self.token_hash)
    }

    fn mobile_access(&self) -> bool {
        self.grant(Access::Mobile).is_some()
    }

    fn answers(&self) -> bool {
        self.mobile_access() || (!self.needs_reapproval && self.can_answer)
    }

    fn approves(&self) -> bool {
        self.mobile_access() || (!self.needs_reapproval && self.can_answer && self.can_approve_bots)
    }

    /// Keys stay scoped to their operation even under a shared grant.
    fn binding(&self, access: Access) -> Option<String> {
        let grant = self.grant(access)?;
        Some(format!("{}.{}.{access:?}", grant.token_hash, grant.drawn))
    }

    fn forget_runtime_grants(&mut self) {
        self.grants.clear();
        self.pending_access = None;
        self.parents.clear();
    }
}

pub(super) const ACCESS_UNAVAILABLE: &str = "phone_link_access_unavailable";

/// Only a change from a pre-existing saved policy needs a write. Pending
/// permission is tied to this press and this token. A later off, a close
/// or a replacement pairing supersedes it even if the save finishes late.
pub(super) struct Migration {
    id: String,
    token_hash: String,
    pending: Option<uuid::Uuid>,
}

impl Migration {
    pub fn retire(&self, book: &mut Book) {
        if book
            .devices
            .iter()
            .any(|d| d.id == self.id && d.token_hash == self.token_hash)
        {
            book.set_grants(&self.id, false, None);
        }
    }

    pub fn finish(self, book: &mut Book) -> bool {
        let Some(pending) = self.pending else {
            return true;
        };
        let Some(device) = book.devices.iter_mut().find(|d| {
            d.id == self.id && d.token_hash == self.token_hash && d.pending_access == Some(pending)
        }) else {
            return false;
        };
        device.pending_access = None;
        !device.can_answer
            && !device.can_approve_bots
            && book.set_access(&self.id, Access::Mobile, true)
    }
}

/// A browser's push subscription, as `PushSubscription.toJSON()` gives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PushTarget {
    pub(crate) endpoint: String,
    pub(crate) p256dh: String,
    pub(crate) auth: String,
}

/// The row the settings pane draws for one phone: never the hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeviceView {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) paired_ms: i64,
    pub(crate) last_seen_ms: i64,
    pub(crate) push: bool,
    pub(crate) mobile_access: bool,
    pub(crate) can_answer: bool,
    pub(crate) can_approve_bots: bool,
    pub(crate) can_instruct: bool,
    pub(crate) can_start: bool,
    pub(crate) parents: Vec<PathBuf>,
    pub(crate) can_review: bool,
    pub(crate) can_assist: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) can_call: Option<bool>,
    /// The phone waits for the person at the PC to allow it again, and so
    /// holds none of the grants above.
    pub(crate) needs_reapproval: bool,
}

/// What a person's change in trust gave one phone that its book did not,
/// held back from the phone until a book that gives it is written
/// ([`Book::hold_back`], [`Book::give`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Given {
    id: String,
    /// The token the phone held when it was given this.
    token_hash: String,
    answers: bool,
    approves: bool,
}

pub(crate) fn token_hash(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Byte equality whose time does not depend on where the inputs differ.
pub(crate) fn same(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0u8, |acc, (one, other)| acc | (one ^ other))
        == 0
}

impl Book {
    pub(crate) fn device_of_token(&self, token: &str) -> Option<usize> {
        let hash = token_hash(token);
        self.devices
            .iter()
            .position(|device| same(device.token_hash.as_bytes(), hash.as_bytes()))
    }

    /// Add a phone under a fresh token; the token is returned once and the
    /// book keeps only its hash. The oldest phone gives way past the cap.
    pub(crate) fn pair(&mut self, name: &str, token: &str, id: String, now_ms: i64) -> &Device {
        self.admit(Device::fresh(name, token, id, now_ms))
    }

    /// Add `device`. The least recently seen phone gives way past the cap.
    pub(crate) fn admit(&mut self, device: Device) -> &Device {
        while self.devices.len() >= MAX_DEVICES {
            let oldest = self
                .devices
                .iter()
                .enumerate()
                .min_by_key(|(_, device)| device.last_seen_ms.max(device.paired_ms))
                .map(|(at, _)| at)
                .unwrap_or(0);
            self.devices.remove(oldest);
        }
        self.devices.push(device);
        self.devices.last().expect("just pushed")
    }

    /// Bot approval rides on answering: it does not outlive a phone made
    /// read-only, and answers turned back on do not bring it back. A phone
    /// that waits to be allowed again is refused answers.
    pub(crate) fn set_can_answer(&mut self, id: &str, can_answer: bool) -> bool {
        let Some(device) = self.devices.iter_mut().find(|device| device.id == id) else {
            return false;
        };
        if can_answer && device.needs_reapproval {
            return false;
        }
        if !(device.can_answer && can_answer) {
            device.can_approve_bots = false;
        }
        device.can_answer = can_answer;
        true
    }

    pub(crate) fn can_answer(&self, id: &str) -> bool {
        self.devices
            .iter()
            .find(|device| device.id == id)
            .is_some_and(Device::answers)
    }

    /// Grant or take back bot approval. A phone that may not answer, or that
    /// waits to be allowed again, is refused the grant, and `false` says
    /// nothing changed.
    pub(crate) fn set_can_approve_bots(&mut self, id: &str, allowed: bool) -> bool {
        let Some(device) = self.devices.iter_mut().find(|device| device.id == id) else {
            return false;
        };
        if allowed && (!device.can_answer || device.needs_reapproval) {
            return false;
        }
        device.can_approve_bots = allowed;
        true
    }

    pub(crate) fn can_approve_bots(&self, id: &str) -> bool {
        self.devices
            .iter()
            .find(|device| device.id == id)
            .is_some_and(Device::approves)
    }

    /// One press on a phone's row. Bot approval changes only when the press
    /// names it, and it is set before answers: a phone that could not answer
    /// yet is refused it, so the press that turns answers on never grants it.
    pub(crate) fn set_grants(
        &mut self,
        id: &str,
        can_answer: bool,
        can_approve_bots: Option<bool>,
    ) {
        if let Some(allowed) = can_approve_bots {
            self.set_can_approve_bots(id, allowed);
        }
        self.set_can_answer(id, can_answer);
    }

    /// A person's `change` made to a copy of this book. This book takes at
    /// once what the change takes away — each phone it no longer holds,
    /// answers or bot approval it no longer gives — and none of what it
    /// gives. Answers the copy, and what the copy gives that this book does
    /// not, phone by phone, for [`Self::give`] once the copy is written.
    pub(crate) fn hold_back(&mut self, change: impl FnOnce(&mut Book)) -> (Book, Vec<Given>) {
        let mut changed = self.clone();
        change(&mut changed);
        let given = changed
            .devices
            .iter()
            .filter_map(|now| {
                let was = self.devices.iter().find(|was| was.id == now.id)?;
                let answers = now.can_answer && !was.can_answer;
                let approves = now.can_answer
                    && now.can_approve_bots
                    && !(was.can_answer && was.can_approve_bots);
                (answers || approves).then(|| Given {
                    id: now.id.clone(),
                    token_hash: now.token_hash.clone(),
                    answers,
                    approves,
                })
            })
            .collect();
        self.devices
            .retain(|device| changed.devices.iter().any(|kept| kept.id == device.id));
        for device in &mut self.devices {
            if let Some(kept) = changed.devices.iter().find(|kept| kept.id == device.id) {
                device.can_answer &= kept.can_answer;
                device.can_approve_bots &= kept.can_approve_bots;
            }
        }
        (changed, given)
    }

    /// Give what [`Self::hold_back`] held back, once a book that gives it is
    /// written: answers, then bot approval, each to the phone it was given
    /// to while this book still holds that phone under the same token. A
    /// phone revoked meanwhile takes nothing, bot approval needs answers the
    /// phone still holds, and a phone that waits to be allowed again takes
    /// nothing.
    pub(crate) fn give(&mut self, given: &[Given]) {
        for one in given {
            let holds = self
                .devices
                .iter()
                .any(|device| device.id == one.id && device.token_hash == one.token_hash);
            if !holds {
                continue;
            }
            if one.answers {
                self.set_can_answer(&one.id, true);
            }
            if one.approves {
                self.set_can_approve_bots(&one.id, true);
            }
        }
    }

    /// The PC controls a single device-scoped grant. Reject old per-tool
    /// messages rather than interpreting them as a request for full access.
    pub(super) fn mobile_press(
        &mut self,
        id: &str,
        access: Access,
        allowed: bool,
    ) -> Result<Option<Migration>, &'static str> {
        let device = self
            .devices
            .iter_mut()
            .find(|d| d.id == id && !d.needs_reapproval)
            .ok_or(ACCESS_UNAVAILABLE)?;
        match access {
            Access::Mobile => {
                device.pending_access = None;
                if device.can_answer || device.can_approve_bots {
                    if !allowed {
                        device.forget_runtime_grants();
                    }
                    device.pending_access = allowed.then(uuid::Uuid::new_v4);
                    return Ok(Some(Migration {
                        id: id.to_owned(),
                        token_hash: device.token_hash.clone(),
                        pending: device.pending_access,
                    }));
                }
            }
            Access::Call if allowed => {}
            _ => return Err(ACCESS_UNAVAILABLE),
        }
        self.set_access(id, access, allowed)
            .then_some(None)
            .ok_or(ACCESS_UNAVAILABLE)
    }

    /// Grant or take back sending work to an agent, for this phone under the
    /// token it holds now. A grant of its own: answers and bot approval
    /// neither give it nor take it. `false` when no such phone is paired, or
    /// when the grant is asked for a phone that waits to be allowed again.
    #[cfg(test)]
    pub(crate) fn set_can_instruct(&mut self, id: &str, allowed: bool) -> bool {
        self.set_access(id, Access::Instruct, allowed)
    }

    pub(crate) fn set_access(&mut self, id: &str, access: Access, allowed: bool) -> bool {
        let Some(device) = self.devices.iter_mut().find(|device| device.id == id) else {
            return false;
        };
        if allowed && device.needs_reapproval {
            return false;
        }
        if access == Access::Mobile {
            // A repeated on never rotates a live key, loses a folder, or
            // silently buys another call. Off clears every session grant.
            if !allowed {
                device.forget_runtime_grants();
                return true;
            }
            if device.mobile_access() {
                return true;
            }
        } else if access == Access::Call {
            return allowed
                && device
                    .grant(Access::Mobile)
                    .and_then(|g| g.assistant.as_deref())
                    .is_some_and(|slot| slot.renew_call());
        } else if device.mobile_access() {
            return false;
        }
        if access == Access::Start && allowed && device.grant(Access::Instruct).is_none() {
            return false;
        }
        // Prepare first. A failed draw cannot leave a partially changed row.
        let grant = if allowed {
            let Some(drawn) = super::random_bytes::<16>() else {
                return false;
            };
            let assistant = match access {
                Access::Mobile => Some(std::sync::Arc::new(super::assistant::Slot::mobile(
                    super::voice::provider(),
                ))),
                Access::Assistant => Some(Default::default()),
                _ => None,
            };
            Some(Grant {
                token_hash: device.token_hash.clone(),
                drawn: drawn.iter().map(|byte| format!("{byte:02x}")).collect(),
                assistant,
            })
        } else {
            None
        };
        if access == Access::Mobile {
            device.forget_runtime_grants();
        } else if matches!(access, Access::Instruct | Access::Start) {
            device.grants.remove(&Access::Start);
            device.parents.clear();
        }
        if let Some(grant) = grant {
            device.grants.insert(access, grant);
        } else {
            device.grants.remove(&access);
        }
        true
    }

    /// What a phone's standing grant to send work is bound to: its token and
    /// this grant.
    pub(crate) fn instruct_grant(&self, id: &str) -> Option<String> {
        self.grant(id, Access::Instruct)
    }

    pub(crate) fn grant(&self, id: &str, access: Access) -> Option<String> {
        self.devices
            .iter()
            .find(|device| device.id == id)
            .and_then(|device| device.binding(access))
    }

    pub(super) fn assistant(&self, id: &str) -> Option<std::sync::Arc<super::assistant::Slot>> {
        let device = self
            .devices
            .iter()
            .find(|d| d.id == id && !d.needs_reapproval)?;
        device.grant(Access::Assistant)?.assistant.clone()
    }

    #[cfg(test)]
    pub(crate) fn can_instruct(&self, id: &str) -> bool {
        self.instruct_grant(id).is_some()
    }

    pub(super) fn workspaces(&self, id: &str) -> Option<(String, Vec<PathBuf>)> {
        let device = self.devices.iter().find(|d| d.id == id)?;
        Some((device.binding(Access::Start)?, device.parents.clone()))
    }

    // The native folder panel may outlive the link or the person's grant.
    pub(super) fn change_parent(&mut self, id: &str, grant: &str, path: Option<PathBuf>) -> bool {
        let Some(device) = self.devices.iter_mut().find(|d| d.id == id) else {
            return false;
        };
        if device.binding(Access::Start).as_deref() != Some(grant) {
            return false;
        }
        match path {
            Some(path) if !device.parents.contains(&path) => device.parents.push(path),
            Some(_) => {}
            None => device.parents.clear(),
        }
        true
    }

    /// Turning the link off ends every grant held only for this run.
    pub(crate) fn forget_runtime_grants(&mut self) {
        for device in &mut self.devices {
            device.forget_runtime_grants();
        }
    }

    /// Hold every phone until the person at the PC allows it again: each
    /// loses every grant, and its token opens nothing meanwhile. The phone
    /// app's road does this to a book the window did not close on.
    pub(crate) fn hold_for_reapproval(&mut self) {
        for device in &mut self.devices {
            device.needs_reapproval = true;
            device.can_answer = false;
            device.can_approve_bots = false;
            device.forget_runtime_grants();
        }
    }

    /// The person at the PC allows a waiting phone again: it reads under the
    /// token it holds, granted nothing more. `false` when no phone of that
    /// id waits.
    pub(crate) fn reapprove(&mut self, id: &str) -> bool {
        let Some(device) = self
            .devices
            .iter_mut()
            .find(|device| device.id == id && device.needs_reapproval)
        else {
            return false;
        };
        device.needs_reapproval = false;
        device.can_answer = false;
        device.can_approve_bots = false;
        device.forget_runtime_grants();
        true
    }

    pub(crate) fn revoke(&mut self, id: &str) -> bool {
        let before = self.devices.len();
        self.devices.retain(|device| device.id != id);
        self.devices.len() != before
    }

    /// Forget a push target the push service called gone (404/410).
    pub(crate) fn forget_push(&mut self, endpoint: &str) -> bool {
        let mut changed = false;
        for device in &mut self.devices {
            if device
                .push
                .as_ref()
                .is_some_and(|push| push.endpoint == endpoint)
            {
                device.push = None;
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn views(&self) -> Vec<DeviceView> {
        self.devices
            .iter()
            .map(|device| {
                let waits = device.needs_reapproval;
                DeviceView {
                    id: device.id.clone(),
                    name: device.name.clone(),
                    paired_ms: device.paired_ms,
                    last_seen_ms: device.last_seen_ms,
                    push: device.push.is_some(),
                    mobile_access: device.mobile_access(),
                    can_answer: device.answers(),
                    can_approve_bots: device.approves(),
                    can_instruct: device.grant(Access::Instruct).is_some(),
                    can_start: device.grant(Access::Start).is_some(),
                    parents: self
                        .workspaces(&device.id)
                        .map(|(_, paths)| paths)
                        .unwrap_or_default(),
                    can_review: device.grant(Access::Review).is_some(),
                    can_assist: device.grant(Access::Assistant).is_some(),
                    can_call: self
                        .assistant(&device.id)
                        .and_then(|slot| slot.call_permission()),
                    needs_reapproval: waits,
                }
            })
            .collect()
    }

    pub(crate) fn push_targets(&self) -> Vec<PushTarget> {
        self.devices
            .iter()
            .filter_map(|device| device.push.clone())
            .collect()
    }
}

/// The Unicode direction controls (embeddings, overrides, isolates, marks):
/// in a phone's name they would reorder what the device list shows.
fn turns_direction(one: char) -> bool {
    matches!(
        one,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// A name a phone gave itself, made safe to keep and to draw: printable
/// characters only, no direction controls, trimmed, bounded, never empty.
pub(crate) fn clean_name(name: &str) -> String {
    let kept: String = name
        .chars()
        .filter(|one| !one.is_control() && !turns_direction(*one))
        .take(MAX_NAME_CHARS)
        .collect();
    let kept = kept.trim();
    if kept.is_empty() {
        "Phone".to_string()
    } else {
        kept.to_string()
    }
}

pub(crate) fn book_path(local_data_root: &Path) -> PathBuf {
    local_data_root.join(BOOK_FILE)
}

/// Read the book; a missing or unreadable file is an empty, switched-off book
/// — the link fails closed.
pub(crate) fn load(path: &Path) -> Book {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Write the book beside itself and rename it into place, readable by this
/// user alone. A staging file left by a write that died is removed first:
/// `mode` applies only to a file being created, and one left behind keeps
/// whatever rights it had.
pub(crate) fn save(path: &Path, book: &Book) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(book).map_err(std::io::Error::other)?;
    let staged = path.with_extension("json.tmp");
    if let Err(error) = std::fs::remove_file(&staged)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(error);
    }
    {
        use std::io::Write as _;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&staged)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&staged, path)
}

/// The one pairing code standing, in memory only: a restart forgets it.
#[derive(Debug, Default)]
pub(crate) struct Pairing {
    code: Option<StandingCode>,
}

#[derive(Debug)]
struct StandingCode {
    code: String,
    expires_ms: i64,
    misses: u32,
    /// The relay's wrong guesses, counted apart ([`Route::Relay`]).
    relay_misses: u32,
}

/// The way a pairing request reached this PC. The phone app's relay, which
/// anyone on the internet reaches, spends wrong guesses of its own: its
/// last one closes the code to the relay alone, never to a phone on the LAN.
/// A right code is spent once, whichever way it came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    /// A listener of this PC's own: the Tailscale road's, a TLS road's seat.
    Seat,
    /// The phone app's relay.
    Relay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Redeem {
    Accepted,
    /// No code is standing — never made, already used, expired or burned —
    /// or none for the relay any more.
    NoCode,
    Expired,
    Wrong,
    /// That wrong guess was the last one its way had: the code is gone, or
    /// through the relay, gone for the relay.
    Burned,
}

impl Pairing {
    /// A new code replaces any code standing.
    pub(crate) fn issue(&mut self, now_ms: i64) -> Option<(String, i64)> {
        let bytes = super::random_bytes::<CODE_LEN>()?;
        let code: String = bytes
            .iter()
            .map(|byte| CODE_ALPHABET[usize::from(*byte) % CODE_ALPHABET.len()] as char)
            .collect();
        let expires_ms = now_ms + CODE_LIFETIME_MS;
        self.code = Some(StandingCode {
            code: code.clone(),
            expires_ms,
            misses: 0,
            relay_misses: 0,
        });
        Some((code, expires_ms))
    }

    #[cfg(test)]
    pub(crate) fn issue_exact(&mut self, code: &str, now_ms: i64) {
        self.code = Some(StandingCode {
            code: code.to_string(),
            expires_ms: now_ms + CODE_LIFETIME_MS,
            misses: 0,
            relay_misses: 0,
        });
    }

    pub(crate) fn standing_until(&self, now_ms: i64) -> Option<i64> {
        self.code
            .as_ref()
            .filter(|code| code.expires_ms > now_ms)
            .map(|code| code.expires_ms)
    }

    pub(crate) fn redeem(&mut self, offered: &str, now_ms: i64) -> Redeem {
        self.redeem_via(offered, now_ms, Route::Seat)
    }

    /// [`Self::redeem`] for a request that came by `route`.
    pub(crate) fn redeem_via(&mut self, offered: &str, now_ms: i64, route: Route) -> Redeem {
        let Some(standing) = self.code.as_mut() else {
            return Redeem::NoCode;
        };
        if standing.expires_ms <= now_ms {
            self.code = None;
            return Redeem::Expired;
        }
        let misses = match route {
            Route::Seat => &mut standing.misses,
            Route::Relay => &mut standing.relay_misses,
        };
        if *misses >= CODE_ATTEMPTS {
            return Redeem::NoCode;
        }
        let offered = offered.trim().to_ascii_uppercase();
        if same(offered.as_bytes(), standing.code.as_bytes()) {
            self.code = None;
            return Redeem::Accepted;
        }
        *misses += 1;
        if *misses < CODE_ATTEMPTS {
            return Redeem::Wrong;
        }
        if route == Route::Seat {
            self.code = None;
        }
        Redeem::Burned
    }

    pub(crate) fn clear(&mut self) {
        self.code = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_and_private_chat_are_distinct_run_only_grants_bound_to_one_token() {
        let mut book = Book::default();
        book.pair("phone", "device-token", "phone".into(), 10);
        for access in [Access::Review, Access::Assistant] {
            assert!(book.set_access("phone", access, true));
            assert!(book.grant("phone", access).is_some());
            assert!(!book.can_instruct("phone"));
            assert!(!book.can_answer("phone"));
        }
        assert!(book.assistant("phone").is_some());
        let saved = serde_json::to_string(&book).unwrap();
        let again: Book = serde_json::from_str(&saved).unwrap();
        assert_eq!(again.assistant("phone"), None);
        assert!(!again.views()[0].can_review);
        let mut edited = book.clone();
        edited.devices[0].token_hash = token_hash("different");
        assert!(edited.assistant("phone").is_none());
        assert!(edited.grant("phone", Access::Review).is_none());
        book.hold_for_reapproval();
        assert!(!book.set_access("phone", Access::Review, true));
        assert!(!book.set_access("phone", Access::Assistant, true));
        assert!(book.reapprove("phone"));
        assert!(book.assistant("phone").is_none());
        assert!(!book.views()[0].can_review);
    }

    #[test]
    fn a_paired_phone_is_found_by_its_token_and_the_book_keeps_only_the_hash() {
        let mut book = Book::default();
        let token = "fixture-token-one";
        book.pair("My phone", token, "d1".into(), 10);
        let text = serde_json::to_string(&book).expect("json");
        assert!(!text.contains(token), "the token itself is never stored");
        assert!(text.contains(&token_hash(token)));
        assert_eq!(book.device_of_token(token), Some(0));
        assert_eq!(book.device_of_token("fixture-token-two"), None);
        assert_eq!(token_hash(token).len(), 64);
    }

    #[test]
    fn revoking_a_phone_makes_its_token_open_nothing_at_once() {
        let mut book = Book::default();
        book.pair("a", "fixture-a", "d1".into(), 10);
        book.pair("b", "fixture-b", "d2".into(), 11);
        assert!(book.revoke("d1"));
        assert_eq!(book.device_of_token("fixture-a"), None);
        assert_eq!(book.device_of_token("fixture-b"), Some(0));
        assert!(!book.revoke("d1"), "a second revoke changes nothing");
    }

    #[test]
    fn the_device_list_is_capped_and_the_least_recently_seen_phone_leaves() {
        let mut book = Book::default();
        for at in 0..MAX_DEVICES {
            book.pair(
                "p",
                &format!("fixture-{at}"),
                format!("d{at}"),
                at as i64 + 100,
            );
        }
        book.devices[0].last_seen_ms = 10_000;
        book.pair("new", "fixture-new", "dn".into(), 20_000);
        assert_eq!(book.devices.len(), MAX_DEVICES);
        assert!(book.devices.iter().any(|device| device.id == "d0"));
        assert!(!book.devices.iter().any(|device| device.id == "d1"));
    }

    #[test]
    fn device_views_never_carry_the_hash_or_the_push_secret() {
        let mut book = Book::default();
        book.pair("p", "fixture-x", "d1".into(), 5);
        book.devices[0].push = Some(PushTarget {
            endpoint: "https://push.example.test/abc".into(),
            p256dh: "fixture-p256dh".into(),
            auth: "fixture-auth".into(),
        });
        let views = serde_json::to_string(&book.views()).expect("json");
        assert!(!views.contains(&book.devices[0].token_hash));
        assert!(!views.contains("fixture-auth"));
        assert!(!views.contains("push.example.test"));
        assert!(views.contains("\"push\":true"));
    }

    #[test]
    fn a_gone_push_target_is_forgotten_and_the_phone_stays_paired() {
        let mut book = Book::default();
        book.pair("p", "fixture-x", "d1".into(), 5);
        book.devices[0].push = Some(PushTarget {
            endpoint: "https://push.example.test/abc".into(),
            p256dh: "k".into(),
            auth: "a".into(),
        });
        assert!(book.forget_push("https://push.example.test/abc"));
        assert_eq!(book.devices.len(), 1);
        assert!(book.devices[0].push.is_none());
        assert!(!book.forget_push("https://push.example.test/abc"));
    }

    #[test]
    fn names_are_cleaned_bounded_and_never_empty() {
        assert_eq!(clean_name("  \u{7}\n "), "Phone");
        assert_eq!(clean_name("iPhone\u{0}"), "iPhone");
        assert_eq!(clean_name(&"x".repeat(100)).chars().count(), 40);
        assert_eq!(
            clean_name("\u{202E}enohPi\u{2066}x\u{2069}\u{200F}"),
            "enohPix",
            "a name cannot turn the device list's text around"
        );
    }

    #[test]
    fn a_pairing_code_works_once() {
        let mut pairing = Pairing::default();
        pairing.issue_exact("ABCD2345", 0);
        assert_eq!(pairing.redeem("abcd2345", 1), Redeem::Accepted);
        assert_eq!(pairing.redeem("ABCD2345", 2), Redeem::NoCode);
    }

    #[test]
    fn a_pairing_code_expires_after_ten_minutes() {
        let mut pairing = Pairing::default();
        pairing.issue_exact("ABCD2345", 0);
        assert_eq!(
            pairing.standing_until(CODE_LIFETIME_MS - 1),
            Some(CODE_LIFETIME_MS)
        );
        assert_eq!(
            pairing.redeem("ABCD2345", CODE_LIFETIME_MS),
            Redeem::Expired
        );
        assert_eq!(
            pairing.redeem("ABCD2345", CODE_LIFETIME_MS + 1),
            Redeem::NoCode
        );
    }

    #[test]
    fn wrong_guesses_burn_the_code_after_the_limit() {
        let mut pairing = Pairing::default();
        pairing.issue_exact("ABCD2345", 0);
        for _ in 1..CODE_ATTEMPTS {
            assert_eq!(pairing.redeem("ZZZZZZZZ", 1), Redeem::Wrong);
        }
        assert_eq!(pairing.redeem("ZZZZZZZZ", 1), Redeem::Burned);
        assert_eq!(
            pairing.redeem("ABCD2345", 1),
            Redeem::NoCode,
            "even the right code is gone after the limit"
        );
    }

    #[test]
    fn guesses_through_the_relay_never_burn_the_code_a_phone_on_the_lan_holds() {
        let mut pairing = Pairing::default();
        pairing.issue_exact("ABCD2345", 0);
        for _ in 1..CODE_ATTEMPTS {
            assert_eq!(
                pairing.redeem_via("ZZZZZZZZ", 1, Route::Relay),
                Redeem::Wrong
            );
        }
        assert_eq!(
            pairing.redeem_via("ZZZZZZZZ", 1, Route::Relay),
            Redeem::Burned
        );
        assert_eq!(
            pairing.redeem_via("ABCD2345", 1, Route::Relay),
            Redeem::NoCode,
            "the relay is closed to the code after its limit"
        );
        assert_eq!(
            pairing.standing_until(1),
            Some(CODE_LIFETIME_MS),
            "the code stands for the LAN"
        );
        assert_eq!(
            pairing.redeem_via("ZZZZZZZZ", 1, Route::Seat),
            Redeem::Wrong,
            "the relay spent the LAN's guesses"
        );
        assert_eq!(pairing.redeem("ABCD2345", 1), Redeem::Accepted);
        assert_eq!(pairing.redeem("ABCD2345", 2), Redeem::NoCode);
    }

    #[test]
    fn a_code_is_spent_once_whichever_way_and_a_burn_on_the_lan_ends_it_everywhere() {
        let mut pairing = Pairing::default();
        pairing.issue_exact("ABCD2345", 0);
        assert_eq!(
            pairing.redeem_via("ABCD2345", 1, Route::Relay),
            Redeem::Accepted
        );
        assert_eq!(pairing.redeem("ABCD2345", 1), Redeem::NoCode);

        pairing.issue_exact("ABCD2345", 0);
        for _ in 1..CODE_ATTEMPTS {
            assert_eq!(pairing.redeem("ZZZZZZZZ", 1), Redeem::Wrong);
        }
        assert_eq!(pairing.redeem("ZZZZZZZZ", 1), Redeem::Burned);
        assert_eq!(
            pairing.redeem_via("ABCD2345", 1, Route::Relay),
            Redeem::NoCode
        );
        assert_eq!(pairing.standing_until(1), None);
    }

    #[test]
    fn issued_codes_use_the_unambiguous_alphabet_and_replace_the_last() {
        let mut pairing = Pairing::default();
        let (first, until) = pairing.issue(0).expect("random");
        assert_eq!(until, CODE_LIFETIME_MS);
        assert_eq!(pairing.standing_until(0), Some(until));
        assert_eq!(first.len(), CODE_LEN);
        assert!(first.bytes().all(|byte| CODE_ALPHABET.contains(&byte)));
        let (second, _) = pairing.issue(1).expect("random");
        if first != second {
            assert_eq!(pairing.redeem(&first, 2), Redeem::Wrong);
        }
        assert_eq!(pairing.redeem(&second, 3), Redeem::Accepted);
    }

    #[test]
    fn the_book_round_trips_through_its_file_and_a_bad_file_is_an_empty_book() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = book_path(dir.path());
        assert_eq!(load(&path), Book::default());
        let mut book = Book {
            enabled: true,
            port: Some(4321),
            https_port: Some(10443),
            relay: None,
            devices: Vec::new(),
        };
        book.pair("p", "fixture-x", "d1".into(), 5);
        // A staging file a dead write left, readable by everyone.
        let staged = path.with_extension("json.tmp");
        std::fs::write(&staged, b"left").expect("staged");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o644))
                .expect("chmod");
        }
        save(&path, &book).expect("save");
        assert!(!staged.exists(), "the staging file is renamed into place");
        assert_eq!(load(&path), book);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(&path, b"{ not json").expect("write");
        assert_eq!(load(&path), Book::default());
    }

    #[test]
    fn replacing_old_rights_waits_for_a_save_and_never_revives_a_withdrawn_grant() {
        let id = "older";
        let mut book = Book::default();
        book.pair("Phone", "token", id.into(), 1);
        book.set_grants(id, true, None);
        book.set_grants(id, true, Some(true));
        assert!(book.mobile_press(id, Access::Review, true).is_err());
        let pending = |book: &mut Book| {
            book.mobile_press(id, Access::Mobile, true)
                .unwrap()
                .unwrap()
        };
        let change = pending(&mut book);
        assert!(book.can_answer(id) && !book.can_instruct(id));
        let mut failed = book.clone();
        assert!(!change.finish(&mut failed));
        assert!(!failed.can_instruct(id));

        let change = pending(&mut book);
        let (saved, given) = book.hold_back(|b| change.retire(b));
        assert!(given.is_empty());
        assert!(!book.can_answer(id) && !book.can_approve_bots(id));
        assert!(!saved.can_answer(id) && !saved.can_instruct(id));
        assert!(!book.can_instruct(id));
        let mut revoked = book.clone();
        assert!(change.finish(&mut book));
        assert!(book.can_answer(id) && book.can_approve_bots(id) && book.can_instruct(id));
        assert!(
            book.mobile_press(id, Access::Mobile, false)
                .unwrap()
                .is_none()
        );
        assert!(!book.can_answer(id) && !book.can_approve_bots(id) && !book.can_instruct(id));

        revoked.set_grants(id, true, None);
        let late = pending(&mut revoked);
        let _ = revoked.hold_back(|b| late.retire(b));
        assert!(
            revoked
                .mobile_press(id, Access::Mobile, false)
                .unwrap()
                .is_none()
        );
        assert!(!late.finish(&mut revoked));
        assert!(!revoked.can_instruct(id));
    }

    #[test]
    fn mobile_access_is_explicit_atomic_scoped_and_never_written() {
        let mut book = Book::default();
        let id = "one";
        book.pair("Phone", "first", id.into(), 1);
        book.pair("Phone", "second", "other".into(), 2);
        let mobile = |book: &Book| book.views()[0].mobile_access;
        assert!(!book.set_access("absent", Access::Mobile, true));
        book.set_grants(id, true, None);
        book.set_grants(id, true, Some(true));
        assert!(!mobile(&book));
        assert!(!book.can_instruct(id));
        book.set_grants(id, false, None);
        assert!(book.set_access(id, Access::Mobile, true));
        let view = &book.views()[0];
        assert!(view.mobile_access && view.can_answer && view.can_approve_bots);
        assert!(view.can_review && view.can_assist && view.can_start && view.can_instruct);
        assert!(book.can_answer(id) && book.can_approve_bots(id));
        assert!(!book.can_answer("other") && !book.can_instruct("other"));
        let grant = book.grant(id, Access::Start).unwrap();
        assert_ne!(grant, book.grant(id, Access::Review).unwrap());
        assert!(book.change_parent(id, &grant, Some("project".into())));
        let slot = book.assistant(id).unwrap();
        assert!(book.set_access(id, Access::Mobile, true));
        assert_eq!(slot, book.assistant(id).unwrap());
        assert_eq!(book.workspaces(id).unwrap().1.len(), 1);
        assert!(!book.set_access(id, Access::Call, true));

        let saved: Book = serde_json::from_str(&serde_json::to_string(&book).unwrap()).unwrap();
        assert!(!mobile(&saved));
        assert!(!saved.can_answer(id) && !saved.can_approve_bots(id));
        assert!(saved.assistant(id).is_none() && saved.workspaces(id).is_none());
        let mut replaced = book.clone();
        replaced.devices[0].token_hash = token_hash("rotated");
        assert!(!mobile(&replaced) && !replaced.can_answer(id));
        assert!(replaced.assistant(id).is_none() && !replaced.can_instruct(id));

        assert!(book.set_access(id, Access::Mobile, false));
        assert!(!mobile(&book));
        assert!(!book.can_answer(id) && !book.can_approve_bots(id));
        assert!(book.assistant(id).is_none() && book.workspaces(id).is_none());
        assert!(book.set_access(id, Access::Mobile, true));
        assert!(!book.change_parent(id, &grant, Some("stale".into())));
        assert!(book.workspaces(id).unwrap().1.is_empty());
        assert_ne!(slot, book.assistant(id).unwrap());
        book.hold_for_reapproval();
        assert!(!book.set_access(id, Access::Mobile, true));
        assert!(book.reapprove(id));
        assert!(!mobile(&book) && !book.can_answer(id));
        assert!(book.set_access(id, Access::Mobile, true));
        book.forget_runtime_grants();
        assert!(!mobile(&book) && !book.can_approve_bots(id));
    }

    #[test]
    fn newly_paired_device_is_read_only_and_can_answer_toggles() {
        let mut book = Book::default();
        let device = book.pair("Phone", "fixture-token", "d1".into(), 10);
        assert!(!device.can_answer);
        assert!(!book.can_answer("d1"));
        assert!(!book.can_answer("missing"));
        assert!(!book.views()[0].can_answer);

        assert!(book.set_can_answer("d1", true));
        assert!(book.can_answer("d1"));
        assert!(book.views()[0].can_answer);

        assert!(book.set_can_answer("d1", false));
        assert!(!book.can_answer("d1"));
        assert!(!book.views()[0].can_answer);

        assert!(!book.set_can_answer("missing", true));
    }

    #[test]
    fn legacy_device_json_without_can_answer_defaults_to_false() {
        let legacy = r#"{
            "enabled": true,
            "devices": [
                {
                    "id": "d1",
                    "name": "Legacy phone",
                    "tokenHash": "abc",
                    "pairedMs": 10,
                    "lastSeenMs": 20
                }
            ]
        }"#;
        let book: Book = serde_json::from_str(legacy).expect("legacy json");
        assert_eq!(book.devices.len(), 1);
        assert!(!book.devices[0].can_answer);
        assert!(!book.can_answer("d1"));
    }

    #[test]
    fn bot_approval_is_its_own_grant_that_needs_answers_and_never_outlives_them() {
        let mut book = Book::default();
        book.pair("Phone", "fixture-token", "d1".into(), 10);
        assert!(!book.can_approve_bots("d1"));
        assert!(!book.views()[0].can_approve_bots);
        assert!(
            !book.set_can_approve_bots("d1", true),
            "a read-only phone was granted bot approval"
        );
        assert!(!book.can_approve_bots("d1"));

        assert!(book.set_can_answer("d1", true));
        assert!(
            !book.can_approve_bots("d1"),
            "answering implied bot approval"
        );
        assert!(book.set_can_approve_bots("d1", true));
        assert!(book.can_approve_bots("d1"));
        assert!(book.views()[0].can_approve_bots);
        assert!(book.set_can_answer("d1", true));
        assert!(
            book.can_approve_bots("d1"),
            "asking for answers again took the grant"
        );

        assert!(book.set_can_answer("d1", false));
        assert!(!book.can_approve_bots("d1"));
        assert!(!book.views()[0].can_approve_bots);
        assert!(book.set_can_answer("d1", true));
        assert!(
            !book.can_approve_bots("d1"),
            "bot approval came back with answers"
        );

        assert!(book.set_can_approve_bots("d1", true));
        assert!(book.set_can_approve_bots("d1", false));
        assert!(!book.can_approve_bots("d1"));
        assert!(book.can_answer("d1"), "taking bot approval took answers");
        assert!(!book.set_can_approve_bots("missing", true));
        assert!(!book.can_approve_bots("missing"));
    }

    #[test]
    fn one_press_never_turns_answers_and_bot_approval_on_together() {
        let mut book = Book::default();
        book.pair("Phone", "fixture-token", "d1".into(), 10);
        // A row drawn before the phone was made read-only still asks for both.
        book.set_grants("d1", true, Some(true));
        assert!(book.can_answer("d1"));
        assert!(
            !book.can_approve_bots("d1"),
            "the press that turned answers on granted bot approval"
        );
        book.set_grants("d1", true, Some(true));
        assert!(book.can_approve_bots("d1"));
        book.set_grants("d1", true, None);
        assert!(
            book.can_approve_bots("d1"),
            "a press about answers took the grant"
        );
        book.set_grants("d1", false, Some(true));
        assert!(!book.can_answer("d1"));
        assert!(!book.can_approve_bots("d1"));
        book.set_grants("d1", true, None);
        assert!(!book.can_approve_bots("d1"));
        book.set_grants("missing", true, Some(true));
        assert!(!book.can_approve_bots("missing"));
    }

    #[test]
    fn an_answering_phone_from_an_older_book_approves_no_bot() {
        let legacy = r#"{
            "enabled": true,
            "devices": [
                {
                    "id": "d1",
                    "name": "Legacy phone",
                    "tokenHash": "abc",
                    "pairedMs": 10,
                    "lastSeenMs": 20,
                    "canAnswer": true
                }
            ]
        }"#;
        let book: Book = serde_json::from_str(legacy).expect("legacy json");
        assert!(book.can_answer("d1"));
        assert!(!book.can_approve_bots("d1"));
        assert!(!book.views()[0].can_approve_bots);
        // A grant kept without answers, as a hand-edited file could hold it,
        // approves nothing and does not wake with answers.
        let mut edited = book.clone();
        edited.devices[0].can_answer = false;
        edited.devices[0].can_approve_bots = true;
        assert!(!edited.can_approve_bots("d1"));
        assert!(!edited.views()[0].can_approve_bots);
        assert!(edited.set_can_answer("d1", true));
        assert!(!edited.can_approve_bots("d1"));
    }

    #[test]
    fn sending_work_is_its_own_grant_that_answers_and_bot_approval_never_give() {
        let mut book = Book::default();
        book.pair("Phone", "fixture-token", "d1".into(), 10);
        assert!(!book.can_instruct("d1"), "a new phone sends work");
        assert!(!book.views()[0].can_instruct);

        book.set_grants("d1", true, None);
        book.set_grants("d1", true, Some(true));
        assert!(book.can_approve_bots("d1"));
        assert!(
            !book.can_instruct("d1"),
            "answers or bot approval gave the grant"
        );

        assert!(book.set_can_instruct("d1", true));
        assert!(book.can_instruct("d1"));
        assert!(book.views()[0].can_instruct);
        let first = book.instruct_grant("d1").expect("granted");
        assert!(first.starts_with(&token_hash("fixture-token")));
        book.set_grants("d1", false, Some(false));
        assert!(
            book.can_instruct("d1"),
            "taking answers took the grant to send work"
        );

        assert!(book.set_can_instruct("d1", false));
        assert!(!book.can_instruct("d1"));
        assert!(!book.views()[0].can_instruct);
        assert!(book.set_can_instruct("d1", true));
        assert_ne!(
            book.instruct_grant("d1"),
            Some(first),
            "a grant given again is the grant taken back"
        );
        assert!(!book.set_can_instruct("missing", true));
        assert!(!book.can_instruct("missing"));
    }

    #[test]
    fn the_grant_to_send_work_never_reaches_the_file_and_a_file_cannot_give_it() {
        let mut book = Book::default();
        book.pair("Phone", "fixture-token", "d1".into(), 10);
        assert!(book.set_can_instruct("d1", true));
        let text = serde_json::to_string(&book).expect("json");
        assert!(!text.contains("instruct"), "the grant was written: {text}");
        let reread: Book = serde_json::from_str(&text).expect("json");
        assert!(!reread.can_instruct("d1"), "a restart kept the grant");

        let typed = r#"{
            "enabled": true,
            "devices": [
                {
                    "id": "d1",
                    "name": "Legacy phone",
                    "tokenHash": "abc",
                    "pairedMs": 10,
                    "lastSeenMs": 20,
                    "canAnswer": true,
                    "canApproveBots": true,
                    "canInstruct": true,
                    "instructGrant": "abc"
                }
            ]
        }"#;
        let typed: Book = serde_json::from_str(typed).expect("json");
        assert!(!typed.can_instruct("d1"), "a value typed into the file");
        assert!(!typed.views()[0].can_instruct);
    }

    #[test]
    fn the_grant_to_send_work_is_bound_to_the_token_it_was_given_under() {
        let mut book = Book::default();
        book.pair("a", "fixture-a", "d1".into(), 10);
        book.pair("b", "fixture-b", "d2".into(), 11);
        assert!(book.set_can_instruct("d1", true));
        assert!(
            !book.can_instruct("d2"),
            "one phone's grant reached another"
        );

        book.devices[0].token_hash = token_hash("fixture-other");
        assert!(!book.can_instruct("d1"), "a new token kept the grant");
        assert!(!book.views()[0].can_instruct);

        assert!(book.set_can_instruct("d1", true));
        book.forget_runtime_grants();
        assert!(!book.can_instruct("d1"), "turning the link off kept it");
        assert!(book.revoke("d1"));
        assert!(!book.can_instruct("d1"));
    }

    #[test]
    fn a_waiting_phone_takes_no_grant_and_once_allowed_again_only_reads() {
        let mut book = Book::default();
        book.pair("a", "fixture-a", "d1".into(), 10);
        book.pair("b", "fixture-b", "d2".into(), 11);
        assert!(book.set_can_answer("d1", true));
        assert!(book.set_can_approve_bots("d1", true));
        assert!(book.set_can_instruct("d1", true));
        let token = book.devices[0].token_hash.clone();

        book.hold_for_reapproval();
        let held = book.views();
        assert!(
            held.iter().all(|view| view.needs_reapproval
                && !view.can_answer
                && !view.can_approve_bots
                && !view.can_instruct),
            "{held:?}"
        );
        assert_eq!(
            serde_json::to_value(&held[0]).expect("json")["needsReapproval"],
            true
        );
        assert!(!book.can_answer("d1") && !book.can_approve_bots("d1") && !book.can_instruct("d1"));

        assert!(
            !book.set_can_answer("d1", true),
            "a waiting phone was given answers"
        );
        assert!(
            !book.set_can_approve_bots("d1", true),
            "a waiting phone was given bot approval"
        );
        assert!(
            !book.set_can_instruct("d1", true),
            "a waiting phone was given sending work"
        );
        book.set_grants("d1", true, Some(true));
        assert!(
            book.set_can_answer("d1", false) && book.set_can_instruct("d1", false),
            "taking back what a waiting phone does not hold failed"
        );
        assert_eq!(
            book.views(),
            held,
            "a press on a waiting phone's row changed it"
        );

        assert!(!book.reapprove("missing"));
        assert!(book.reapprove("d1"));
        assert!(
            !book.reapprove("d1"),
            "a phone allowed again was allowed twice"
        );
        let allowed = &book.views()[0];
        assert!(
            !allowed.needs_reapproval
                && !allowed.can_answer
                && !allowed.can_approve_bots
                && !allowed.can_instruct,
            "allowing again gave more than reading: {allowed:?}"
        );
        assert_eq!(
            book.devices[0].token_hash, token,
            "allowing again changed the phone's token"
        );
        assert!(
            book.views()[1].needs_reapproval,
            "allowing one phone again allowed another"
        );
        assert!(
            book.set_can_answer("d1", true),
            "a phone allowed again could not be given answers"
        );
        assert!(!book.set_can_answer("d2", true));
    }

    #[test]
    fn a_wait_is_written_only_while_it_stands_and_a_book_from_before_it_waits_for_nothing() {
        let mut book = Book::default();
        book.pair("a", "fixture-a", "d1".into(), 10);
        let before = serde_json::to_string(&book).expect("json");
        assert!(
            !before.contains("needsReapproval"),
            "a phone that waits for nothing wrote a wait: {before}"
        );
        let older: Book = serde_json::from_str(&before).expect("a book from before the wait");
        assert!(!older.devices[0].needs_reapproval);

        book.hold_for_reapproval();
        let held = serde_json::to_string(&book).expect("json");
        assert!(held.contains(r#""needsReapproval":true"#), "{held}");
        let read: Book = serde_json::from_str(&held).expect("a book with a wait");
        assert_eq!(read, book, "the wait did not read back");

        assert!(book.reapprove("d1"));
        assert_eq!(
            serde_json::to_string(&book).expect("json"),
            before,
            "a phone allowed again left its wait in the file"
        );
    }

    /// A person's change takes away at once and gives nothing until it is
    /// written: the book takes only what the change took, and the copy it
    /// answers holds the rest. Once written, a grant reaches only the phone
    /// it was given to — still in the book under the same token, and still
    /// able to take it.
    #[test]
    fn a_change_takes_away_at_once_and_gives_only_the_phone_it_was_given_to_once_written() {
        let mut book = Book::default();
        for id in ["d1", "d2", "d3", "d4", "d5"] {
            book.pair("Phone", &format!("fixture-{id}"), id.into(), 10);
        }
        assert!(book.set_can_answer("d1", true) && book.set_can_approve_bots("d1", true));
        assert!(book.set_can_answer("d4", true) && book.set_can_answer("d5", true));
        let (written, given) = book.hold_back(|changed| {
            changed.set_grants("d1", false, None);
            changed.set_grants("d2", true, None);
            changed.set_grants("d3", true, None);
            changed.set_grants("d4", true, Some(true));
            changed.set_grants("d5", true, Some(true));
        });
        assert!(
            !book.can_answer("d1") && !book.can_approve_bots("d1"),
            "what the change took away was not taken at once"
        );
        assert!(
            !book.can_answer("d2")
                && !book.can_answer("d3")
                && !book.can_approve_bots("d4")
                && !book.can_approve_bots("d5"),
            "what the change gave was given before it was written"
        );
        assert!(
            !written.can_answer("d1")
                && written.can_answer("d2")
                && written.can_answer("d3")
                && written.can_approve_bots("d4")
                && written.can_approve_bots("d5"),
            "the copy to write is not the book as the change left it"
        );

        // Meanwhile one phone is revoked, another token comes to stand under
        // one row, and one phone is made read-only.
        assert!(book.revoke("d2"));
        book.devices
            .iter_mut()
            .find(|row| row.id == "d3")
            .expect("d3")
            .token_hash = token_hash("fixture-other");
        assert!(book.set_can_answer("d4", false));
        book.give(&given);
        assert!(
            !book.devices.iter().any(|row| row.id == "d2"),
            "a phone revoked meanwhile came back"
        );
        assert!(!book.can_answer("d3"), "a grant reached another token");
        assert!(
            !book.can_approve_bots("d4"),
            "bot approval reached a phone made read-only meanwhile"
        );
        assert!(!book.can_answer("d1"), "what the change took came back");
        assert!(
            book.can_answer("d5") && book.can_approve_bots("d5"),
            "a grant written down was not given"
        );
    }
}
