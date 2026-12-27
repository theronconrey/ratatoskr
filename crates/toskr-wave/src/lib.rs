//! Ratatoskr's wave model.
//!
//! A wave is a participant list plus one shared document. The document holds
//! a tree of blips: a blip is a message, a reply is a child of the blip it
//! answers, and an inline reply is a child that is also anchored to a position
//! inside its parent's text. The anchor follows the text as it is edited.
//!
//! The document is a Loro CRDT. Every change is appended to the wave's change
//! log in the store, and a snapshot can be saved so that opening a wave does
//! not have to replay its whole history. A wave rebuilt from its log is equal
//! to the live one.
//!
//! The participant list is kept in the store, outside the shared document, so
//! that the server and not the document decides who may take part.

use std::fmt;

use loro::cursor::{Cursor, Side};
use loro::{
    ExportMode, LoroDoc, LoroMap, LoroText, LoroTree, LoroValue, TreeID, TreeParentId,
    VersionVector,
};
use toskr_store::{ROOT_WAVELET, Store, StoreError};

/// The document's root container holding the tree of blips.
const BLIPS: &str = "blips";
const AUTHOR: &str = "author";
const TEXT: &str = "text";
const ANCHOR: &str = "anchor";

/// Why a wave operation failed.
#[derive(Debug)]
pub enum WaveError {
    /// The store reported an error.
    Store(StoreError),
    /// The document engine reported an error.
    Document(String),
    /// The address is not a participant of this wave.
    NotParticipant(String),
    /// No blip has this id.
    UnknownBlip(String),
    /// The position is past the end of the blip's text.
    OutOfRange { position: usize, length: usize },
    /// The update builds on changes this document does not have. Nothing
    /// from it was kept. `have` is this document's version, as given by
    /// [`Document::version`]: the sender can answer with
    /// [`Document::updates_since`] that version, which will include what was
    /// missing.
    MissingDependencies { have: Vec<u8> },
}

impl fmt::Display for WaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(err) => err.fmt(f),
            Self::Document(reason) => write!(f, "document error: {reason}"),
            Self::NotParticipant(address) => {
                write!(f, "{address} is not a participant of this wave")
            }
            Self::UnknownBlip(id) => write!(f, "there is no blip with id {id}"),
            Self::OutOfRange { position, length } => write!(
                f,
                "position {position} is past the end of the text, which is {length} long"
            ),
            Self::MissingDependencies { .. } => {
                write!(
                    f,
                    "the update builds on changes this document does not have"
                )
            }
        }
    }
}

impl std::error::Error for WaveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(err) => Some(err),
            _ => None,
        }
    }
}

impl From<StoreError> for WaveError {
    fn from(err: StoreError) -> Self {
        Self::Store(err)
    }
}

fn document<E: fmt::Display>(err: E) -> WaveError {
    WaveError::Document(err.to_string())
}

/// The result of a wave operation.
pub type Result<T> = std::result::Result<T, WaveError>;

/// Identifies a blip within its wave. Stable for the life of the wave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlipId(TreeID);

impl fmt::Display for BlipId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::str::FromStr for BlipId {
    type Err = WaveError;

    fn from_str(text: &str) -> Result<Self> {
        TreeID::try_from(text)
            .map(Self)
            .map_err(|_| WaveError::UnknownBlip(text.to_owned()))
    }
}

/// A blip as it stands now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blip {
    pub id: BlipId,
    /// The blip this one replies to, or `None` for a blip that starts a thread.
    pub parent: Option<BlipId>,
    /// Address of the participant who wrote it.
    pub author: String,
    pub text: String,
    /// For an inline reply, where in the parent's text it is anchored now,
    /// counted in characters. `None` for a reply that follows its parent.
    pub anchor: Option<usize>,
}

/// A wave's shared document: the tree of blips, without any storage.
///
/// The server keeps one inside each open [`Wave`]. A client, a robot or a
/// test keeps its own replica: it starts from a snapshot, makes changes,
/// sends them with [`Document::take_update`] and applies what it receives
/// with [`Document::import`]. Replicas that have exchanged all their updates
/// hold the same content.
pub struct Document {
    doc: LoroDoc,
    /// What the other side is known to hold already.
    synced: VersionVector,
    /// Set if the engine buffered changes it could not apply. The document
    /// then holds something that is not in any log and must be rebuilt.
    tainted: bool,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    /// An empty document.
    pub fn new() -> Self {
        let doc = LoroDoc::new();
        let synced = doc.oplog_vv();
        Self {
            doc,
            synced,
            tainted: false,
        }
    }

    /// A replica starting from a snapshot made by [`Document::export_snapshot`].
    pub fn from_snapshot(bytes: &[u8]) -> Result<Self> {
        let mut document = Self::new();
        document.import(bytes)?;
        Ok(document)
    }

    /// The whole document, for a replica to start from.
    pub fn export_snapshot(&self) -> Result<Vec<u8>> {
        self.doc.commit();
        self.doc.export(ExportMode::Snapshot).map_err(document)
    }

    /// Applies an update or a snapshot from another replica. Returns the
    /// changes that were new to this document, as an update that can be
    /// logged or passed on, or `None` if there were none.
    ///
    /// An update that builds on changes this document does not have is
    /// refused with [`WaveError::MissingDependencies`] and nothing from it is
    /// kept. It is never treated as holding nothing new.
    pub fn import(&mut self, bytes: &[u8]) -> Result<Option<Vec<u8>>> {
        self.doc.commit();
        let before = self.doc.oplog_vv();
        if lacks_dependencies(&before, bytes)? {
            return Err(WaveError::MissingDependencies {
                have: before.encode(),
            });
        }
        let status = self.doc.import(bytes).map_err(document)?;
        if status.pending.is_some() {
            // The check above should make this unreachable. If the engine
            // buffered something anyway, this document can no longer be
            // trusted to equal its log.
            self.tainted = true;
            return Err(WaveError::MissingDependencies {
                have: before.encode(),
            });
        }
        let after = self.doc.oplog_vv();
        // Whatever arrived from other replicas need not be sent back. Changes
        // made here and not yet taken keep waiting under this replica's own id.
        let own = self.doc.peer_id();
        for (peer, counter) in after.iter() {
            if *peer != own {
                self.synced.insert(*peer, *counter);
            }
        }
        if after == before {
            return Ok(None);
        }
        let applied = self
            .doc
            .export(ExportMode::updates(&before))
            .map_err(document)?;
        Ok(Some(applied))
    }

    /// This document's version, in a form to hand to
    /// [`Document::updates_since`] on another replica.
    pub fn version(&self) -> Vec<u8> {
        self.doc.commit();
        self.doc.oplog_vv().encode()
    }

    /// Every change this document holds that a replica at `version` lacks,
    /// as one update. Unlike [`Document::take_update`], this does not change
    /// what this document believes the other side holds.
    pub fn updates_since(&self, version: &[u8]) -> Result<Vec<u8>> {
        self.doc.commit();
        let version = VersionVector::decode(version).map_err(document)?;
        self.doc
            .export(ExportMode::updates(&version))
            .map_err(document)
    }

    /// The changes made here since the last call, as an update for the other
    /// side, or `None` if there are none.
    pub fn take_update(&mut self) -> Result<Option<Vec<u8>>> {
        self.doc.commit();
        let now = self.doc.oplog_vv();
        if now == self.synced {
            return Ok(None);
        }
        let bytes = self
            .doc
            .export(ExportMode::updates(&self.synced))
            .map_err(document)?;
        self.synced = now;
        Ok(Some(bytes))
    }

    /// Starts a new thread with a blip at the end of the wave.
    pub fn add_blip(&self, author: &str, text: &str) -> Result<BlipId> {
        self.new_blip(TreeParentId::Root, author, text, None)
    }

    /// Adds a reply that follows the blip it answers.
    pub fn reply(&self, to: BlipId, author: &str, text: &str) -> Result<BlipId> {
        self.require_blip(to)?;
        self.new_blip(TreeParentId::Node(to.0), author, text, None)
    }

    /// Adds a reply anchored at character `position` inside the text of the
    /// blip it answers. The anchor moves with the text as it is edited.
    pub fn reply_inline(
        &self,
        to: BlipId,
        position: usize,
        author: &str,
        text: &str,
    ) -> Result<BlipId> {
        let parent_text = self.text_of(to)?;
        let length = parent_text.len_unicode();
        if position > length {
            return Err(WaveError::OutOfRange { position, length });
        }
        let cursor = parent_text
            .get_cursor(position, Side::Left)
            .ok_or(WaveError::OutOfRange { position, length })?;
        self.new_blip(TreeParentId::Node(to.0), author, text, Some(cursor))
    }

    fn new_blip(
        &self,
        parent: TreeParentId,
        author: &str,
        text: &str,
        anchor: Option<Cursor>,
    ) -> Result<BlipId> {
        let tree = self.tree();
        let node = tree.create(parent).map_err(document)?;
        let meta = tree.get_meta(node).map_err(document)?;
        meta.insert(AUTHOR, author).map_err(document)?;
        if let Some(cursor) = anchor {
            meta.insert(ANCHOR, cursor.encode()).map_err(document)?;
        }
        let body = meta
            .insert_container(TEXT, LoroText::new())
            .map_err(document)?;
        body.insert(0, text).map_err(document)?;
        Ok(BlipId(node))
    }

    /// Edits a blip's text: removes `delete` characters at `position`, then
    /// inserts `insert` there.
    pub fn edit_blip(
        &self,
        id: BlipId,
        position: usize,
        delete: usize,
        insert: &str,
    ) -> Result<()> {
        let text = self.text_of(id)?;
        let length = text.len_unicode();
        if position.saturating_add(delete) > length {
            return Err(WaveError::OutOfRange {
                position: position.saturating_add(delete),
                length,
            });
        }
        if delete > 0 {
            text.delete(position, delete).map_err(document)?;
        }
        if !insert.is_empty() {
            text.insert(position, insert).map_err(document)?;
        }
        Ok(())
    }

    /// One blip as it stands now.
    pub fn blip(&self, id: BlipId) -> Result<Blip> {
        let meta = self.require_blip(id)?;
        let author = match meta.get(AUTHOR).map(|value| value.get_deep_value()) {
            Some(LoroValue::String(author)) => author.to_string(),
            _ => String::new(),
        };
        let anchor = match meta.get(ANCHOR).map(|value| value.get_deep_value()) {
            Some(LoroValue::Binary(bytes)) => self.resolve_anchor(&bytes),
            _ => None,
        };
        let parent = match self.tree().parent(id.0) {
            Some(TreeParentId::Node(parent)) => Some(BlipId(parent)),
            _ => None,
        };
        Ok(Blip {
            id,
            parent,
            author,
            text: self.text_of(id)?.to_string(),
            anchor,
        })
    }

    /// The blips directly under `parent`, in order: the wave's threads for
    /// `None`, or the replies to a blip.
    pub fn blips_under(&self, parent: Option<BlipId>) -> Result<Vec<Blip>> {
        let parent = match parent {
            Some(id) => {
                self.require_blip(id)?;
                TreeParentId::Node(id.0)
            }
            None => TreeParentId::Root,
        };
        self.tree()
            .children(parent)
            .unwrap_or_default()
            .into_iter()
            .map(|node| self.blip(BlipId(node)))
            .collect()
    }

    /// The whole document as a plain value. Two documents with equal content
    /// hold the same blips, text, threads and anchors.
    pub fn content(&self) -> LoroValue {
        self.doc.get_deep_value()
    }

    fn tree(&self) -> LoroTree {
        let tree = self.doc.get_tree(BLIPS);
        // Ordered children: blips keep the order they were added in.
        tree.enable_fractional_index(0);
        tree
    }

    fn require_blip(&self, id: BlipId) -> Result<LoroMap> {
        let tree = self.tree();
        if !tree.contains(id.0) || tree.is_node_deleted(&id.0).unwrap_or(true) {
            return Err(WaveError::UnknownBlip(id.to_string()));
        }
        tree.get_meta(id.0).map_err(document)
    }

    fn text_of(&self, id: BlipId) -> Result<LoroText> {
        let meta = self.require_blip(id)?;
        meta.get(TEXT)
            .and_then(|value| value.into_container().ok())
            .and_then(|container| container.into_text().ok())
            .ok_or_else(|| WaveError::Document(format!("blip {id} has no text")))
    }

    fn resolve_anchor(&self, encoded: &[u8]) -> Option<usize> {
        let cursor = Cursor::decode(encoded).ok()?;
        let found = self.doc.get_cursor_pos(&cursor).ok()?;
        Some(found.current.pos)
    }
}

/// Whether the update in `bytes` builds on changes that a document at version
/// `have` lacks. Read from the update's header, without applying anything.
fn lacks_dependencies(have: &VersionVector, bytes: &[u8]) -> Result<bool> {
    let meta = LoroDoc::decode_import_blob_meta(bytes, true).map_err(document)?;
    if meta.mode.is_snapshot() {
        // A snapshot carries its whole history.
        return Ok(false);
    }
    let held = |peer: &loro::PeerID| have.get(peer).copied().unwrap_or(0);
    // A writer's changes must continue from where this document has them.
    let gap = meta
        .partial_start_vv
        .iter()
        .any(|(peer, start)| held(peer) < *start);
    // Changes the update names as its predecessors, outside itself.
    let absent = meta
        .start_frontiers
        .iter()
        .any(|id| held(&id.peer) <= id.counter);
    Ok(gap || absent)
}

/// A wave: a container of wavelets, as in Wave.
///
/// Every wave has a main conversation, its `conv+root` wavelet. It can have
/// further conversation wavelets with their own participants, which is how a
/// private reply is kept from the rest of the wave, and one wavelet per
/// participant for that participant's own data, such as what they have read.
/// Each wavelet has its own document, change log and participant list, and
/// access is decided wavelet by wavelet.
pub struct Wave<'s> {
    store: &'s Store,
    id: String,
}

impl<'s> Wave<'s> {
    /// Creates a wave with `creator` as the first participant of its main
    /// conversation. The store generates its id.
    pub fn create(store: &'s Store, title: &str, creator: &str) -> Result<Self> {
        let meta = store.create_wave(title, creator)?;
        store.add_participant(&meta.id, ROOT_WAVELET, &meta.creator)?;
        Ok(Self { store, id: meta.id })
    }

    /// A handle to an existing wave.
    pub fn open(store: &'s Store, id: &str) -> Result<Self> {
        if store.wave(id)?.is_none() {
            return Err(StoreError::UnknownWave(id.to_owned()).into());
        }
        Ok(Self {
            store,
            id: id.to_owned(),
        })
    }

    /// The wave's id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The ids of the wave's wavelets, the main conversation first.
    pub fn wavelets(&self) -> Result<Vec<String>> {
        Ok(self.store.wavelets(&self.id)?)
    }

    /// Opens the wave's main conversation.
    pub fn root(&self) -> Result<Wavelet<'s>> {
        self.wavelet(ROOT_WAVELET)
    }

    /// Opens one of the wave's wavelets by id.
    pub fn wavelet(&self, id: &str) -> Result<Wavelet<'s>> {
        Wavelet::open(self.store, &self.id, id)
    }

    /// Starts a further conversation in the wave, with `creator` as its only
    /// participant so far. `creator` must already take part in the wave.
    pub fn new_conversation(&self, creator: &str) -> Result<Wavelet<'s>> {
        self.require_taking_part(creator)?;
        let id = self.store.create_conversation_wavelet(&self.id)?;
        self.store.add_participant(&self.id, &id, creator)?;
        self.wavelet(&id)
    }

    /// Opens `address`'s own wavelet in this wave, creating it on first use.
    /// `address` must take part in the wave, and is the wavelet's only
    /// participant.
    pub fn user_data(&self, address: &str) -> Result<Wavelet<'s>> {
        self.require_taking_part(address)?;
        let id = self.store.user_data_wavelet(&self.id, address)?;
        self.wavelet(&id)
    }

    fn require_taking_part(&self, address: &str) -> Result<()> {
        if self.store.takes_part(&self.id, address)? {
            Ok(())
        } else {
            Err(WaveError::NotParticipant(address.to_owned()))
        }
    }
}

/// An open wavelet: its document, bound to the store that holds its change
/// log and its participant list.
pub struct Wavelet<'s> {
    store: &'s Store,
    /// The id of the wave this wavelet belongs to.
    wave: String,
    /// The wavelet's id within its wave.
    id: String,
    document: Document,
    /// The log position of the last change this wavelet has seen.
    seq: u64,
}

impl<'s> Wavelet<'s> {
    /// Opens a wavelet from its newest snapshot and the changes logged after
    /// it.
    pub fn open(store: &'s Store, wave: &str, id: &str) -> Result<Self> {
        let mut document = Document::new();
        let mut seq = 0;
        if let Some(snapshot) = store.latest_snapshot(wave, id)? {
            document.import(&snapshot.bytes)?;
            seq = snapshot.seq;
        }
        let seq = Self::import_changes(store, wave, id, &mut document, seq)?;
        Ok(Self::from_parts(store, wave, id, document, seq))
    }

    /// Rebuilds a wavelet from its whole change log, ignoring snapshots.
    pub fn replay(store: &'s Store, wave: &str, id: &str) -> Result<Self> {
        let mut document = Document::new();
        let seq = Self::import_changes(store, wave, id, &mut document, 0)?;
        Ok(Self::from_parts(store, wave, id, document, seq))
    }

    fn from_parts(store: &'s Store, wave: &str, id: &str, document: Document, seq: u64) -> Self {
        Self {
            store,
            wave: wave.to_owned(),
            id: id.to_owned(),
            document,
            seq,
        }
    }

    fn import_changes(
        store: &Store,
        wave: &str,
        id: &str,
        document: &mut Document,
        after: u64,
    ) -> Result<u64> {
        let mut seq = after;
        for change in store.changes_after(wave, id, after)? {
            document.import(&change.bytes)?;
            seq = change.seq;
        }
        Ok(seq)
    }

    /// The id of the wave this wavelet belongs to.
    pub fn wave_id(&self) -> &str {
        &self.wave
    }

    /// The wavelet's id within its wave.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The log position of the last change this wavelet has seen.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Brings in changes that other writers have logged since this wave was
    /// opened or last refreshed.
    pub fn refresh(&mut self) -> Result<()> {
        self.seq = Self::import_changes(
            self.store,
            &self.wave,
            &self.id,
            &mut self.document,
            self.seq,
        )?;
        Ok(())
    }

    /// The participants, in the order they were added.
    pub fn participants(&self) -> Result<Vec<String>> {
        Ok(self.store.participants(&self.wave, &self.id)?)
    }

    /// Adds a participant. Returns whether the address was new.
    pub fn add_participant(&self, address: &str) -> Result<bool> {
        Ok(self.store.add_participant(&self.wave, &self.id, address)?)
    }

    /// Starts a new thread with a blip at the end of the wave.
    pub fn add_blip(&mut self, author: &str, text: &str) -> Result<BlipId> {
        let author = self.require_participant(author)?;
        let id = self.document.add_blip(&author, text)?;
        self.log(&author)?;
        Ok(id)
    }

    /// Adds a reply that follows the blip it answers.
    pub fn reply(&mut self, to: BlipId, author: &str, text: &str) -> Result<BlipId> {
        let author = self.require_participant(author)?;
        let id = self.document.reply(to, &author, text)?;
        self.log(&author)?;
        Ok(id)
    }

    /// Adds a reply anchored at character `position` inside the text of the
    /// blip it answers. The anchor moves with the text as it is edited.
    pub fn reply_inline(
        &mut self,
        to: BlipId,
        position: usize,
        author: &str,
        text: &str,
    ) -> Result<BlipId> {
        let author = self.require_participant(author)?;
        let id = self.document.reply_inline(to, position, &author, text)?;
        self.log(&author)?;
        Ok(id)
    }

    /// Edits a blip's text: removes `delete` characters at `position`, then
    /// inserts `insert` there. Any participant may edit any blip.
    pub fn edit_blip(
        &mut self,
        id: BlipId,
        editor: &str,
        position: usize,
        delete: usize,
        insert: &str,
    ) -> Result<()> {
        let editor = self.require_participant(editor)?;
        self.document.edit_blip(id, position, delete, insert)?;
        self.log(&editor)
    }

    /// Applies an update made on a participant's own replica and appends it
    /// to the change log. Returns the log position and the changes that were
    /// new, for passing on to other replicas, or `None` if the update held
    /// nothing this wave did not already have.
    pub fn apply_update(&mut self, author: &str, bytes: &[u8]) -> Result<Option<(u64, Vec<u8>)>> {
        let author = self.require_participant(author)?;
        // The log records what was actually applied, not the bytes received,
        // so a replay of the log always equals this document.
        let applied = match self.document.import(bytes) {
            Ok(Some(applied)) => applied,
            Ok(None) => return Ok(None),
            Err(err) => {
                if self.document.tainted {
                    // Drop whatever the engine buffered by rebuilding the
                    // document from the log.
                    let rebuilt = Self::open(self.store, &self.wave, &self.id)?;
                    self.document = rebuilt.document;
                    self.seq = rebuilt.seq;
                }
                return Err(err);
            }
        };
        let seq = self.append(&applied, &author)?;
        Ok(Some((seq, applied)))
    }

    /// The whole document, for a replica to start from.
    pub fn export_snapshot(&self) -> Result<Vec<u8>> {
        self.document.export_snapshot()
    }

    /// One blip as it stands now.
    pub fn blip(&self, id: BlipId) -> Result<Blip> {
        self.document.blip(id)
    }

    /// The blips directly under `parent`, in order: the wave's threads for
    /// `None`, or the replies to a blip.
    pub fn blips_under(&self, parent: Option<BlipId>) -> Result<Vec<Blip>> {
        self.document.blips_under(parent)
    }

    /// Saves a snapshot of the document as it stands, so that opening the wave
    /// later starts here instead of replaying the whole log. Returns the log
    /// position the snapshot was taken at.
    pub fn snapshot(&mut self) -> Result<u64> {
        // Take in anything logged by other writers first, so the snapshot
        // really is the document at the position it claims.
        self.refresh()?;
        let bytes = self.document.export_snapshot()?;
        self.store
            .save_snapshot(&self.wave, &self.id, self.seq, &bytes)?;
        Ok(self.seq)
    }

    /// The whole document as a plain value. Two waves with equal content hold
    /// the same blips, text, threads and anchors.
    pub fn content(&self) -> LoroValue {
        self.document.content()
    }

    fn require_participant(&self, address: &str) -> Result<String> {
        if self.store.is_participant(&self.wave, &self.id, address)? {
            Ok(address.trim().to_lowercase())
        } else {
            Err(WaveError::NotParticipant(address.to_owned()))
        }
    }

    /// Appends what has changed in the document since the last call to the
    /// wave's change log.
    fn log(&mut self, author: &str) -> Result<()> {
        if let Some(bytes) = self.document.take_update()? {
            self.append(&bytes, author)?;
        }
        Ok(())
    }

    fn append(&mut self, bytes: &[u8], author: &str) -> Result<u64> {
        let seq = self
            .store
            .append_change(&self.wave, &self.id, bytes, Some(author))?;
        // If nobody else wrote in between, this wave is now level with the
        // log. Otherwise `refresh` picks up the entries it has not seen.
        if seq == self.seq + 1 {
            self.seq = seq;
        }
        Ok(seq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADA: &str = "ada@example.org";
    const BOB: &str = "bob@example.org";

    fn store() -> Store {
        let store = Store::open_in_memory("example.org").unwrap();
        store.create_account(ADA, "Ada", "correct horse").unwrap();
        store
    }

    /// The id of the one wave these tests create.
    fn the_wave(store: &Store) -> String {
        store.waves_of(ADA).unwrap().remove(0).id
    }

    /// A new wave's main conversation, with Ada and Bob taking part.
    fn wave(store: &Store) -> Wavelet<'_> {
        let root = Wave::create(store, "Trip plan", ADA)
            .unwrap()
            .root()
            .unwrap();
        root.add_participant(BOB).unwrap();
        root
    }

    #[test]
    fn participants_start_with_the_creator_and_can_be_added() {
        let store = store();
        let wave = Wave::create(&store, "Trip plan", "Ada@Example.org")
            .unwrap()
            .root()
            .unwrap();
        assert_eq!(wave.participants().unwrap(), [ADA]);

        assert!(wave.add_participant("Bob@example.org").unwrap());
        assert!(!wave.add_participant(BOB).unwrap());
        assert_eq!(wave.participants().unwrap(), [ADA, BOB]);

        // The list is in the store, so it is there when the wave is reopened.
        assert_eq!(
            Wavelet::open(&store, &the_wave(&store), ROOT_WAVELET)
                .unwrap()
                .participants()
                .unwrap(),
            [ADA, BOB]
        );
    }

    #[test]
    fn participants_only_may_write() {
        let store = store();
        let mut wave = wave(&store);
        let blip = wave.add_blip(ADA, "Hello").unwrap();
        assert!(matches!(
            wave.add_blip("eve@example.org", "Hi"),
            Err(WaveError::NotParticipant(_))
        ));
        assert!(matches!(
            wave.edit_blip(blip, "eve@example.org", 0, 0, "x"),
            Err(WaveError::NotParticipant(_))
        ));
        assert_eq!(wave.blips_under(None).unwrap().len(), 1);
        assert_eq!(wave.blip(blip).unwrap().text, "Hello");
    }

    #[test]
    fn inline_reply_is_anchored_inside_a_blip_and_follows_edits() {
        let store = store();
        let mut wave = wave(&store);
        let blip = wave.add_blip(ADA, "Hello world").unwrap();

        let inline = wave.reply_inline(blip, 5, BOB, "which world?").unwrap();
        let after = wave.reply(blip, BOB, "Sounds good").unwrap();

        let inline_blip = wave.blip(inline).unwrap();
        assert_eq!(inline_blip.parent, Some(blip));
        assert_eq!(inline_blip.author, BOB);
        assert_eq!(inline_blip.anchor, Some(5));
        assert_eq!(wave.blip(after).unwrap().anchor, None);
        assert_eq!(wave.blip(blip).unwrap().parent, None);

        // Text typed before the anchor pushes it along; text after does not.
        wave.edit_blip(blip, ADA, 0, 0, "Oh, ").unwrap();
        wave.edit_blip(blip, ADA, 15, 0, "!").unwrap();
        assert_eq!(wave.blip(blip).unwrap().text, "Oh, Hello world!");
        assert_eq!(wave.blip(inline).unwrap().anchor, Some(9));

        let replies: Vec<BlipId> = wave
            .blips_under(Some(blip))
            .unwrap()
            .into_iter()
            .map(|reply| reply.id)
            .collect();
        assert_eq!(replies, [inline, after]);
    }

    #[test]
    fn inline_reply_past_the_end_is_refused() {
        let store = store();
        let mut wave = wave(&store);
        let blip = wave.add_blip(ADA, "Hi").unwrap();
        assert!(matches!(
            wave.reply_inline(blip, 3, BOB, "?"),
            Err(WaveError::OutOfRange {
                position: 3,
                length: 2
            })
        ));
        // The end of the text is a valid place to anchor.
        let at_end = wave.reply_inline(blip, 2, BOB, "!").unwrap();
        assert_eq!(wave.blip(at_end).unwrap().anchor, Some(2));
    }

    #[test]
    fn inline_reply_to_an_unknown_blip_is_refused() {
        let store = store();
        let mut wave = wave(&store);
        let missing: BlipId = "7@42".parse().unwrap();
        assert!(matches!(
            wave.reply(missing, ADA, "?"),
            Err(WaveError::UnknownBlip(_))
        ));
        assert!(matches!(
            wave.reply_inline(missing, 0, ADA, "?"),
            Err(WaveError::UnknownBlip(_))
        ));
    }

    /// A wave with threads, an inline reply and edits.
    fn busy_wave(store: &Store) -> Wavelet<'_> {
        let mut wave = wave(store);
        let first = wave.add_blip(ADA, "Where shall we go?").unwrap();
        wave.reply_inline(first, 5, BOB, "we = all four of us?")
            .unwrap();
        wave.reply(first, BOB, "Lisbon").unwrap();
        wave.add_blip(BOB, "And when?").unwrap();
        wave.edit_blip(first, BOB, 0, 5, "Where on earth").unwrap();
        wave
    }

    #[test]
    fn change_log_replay_reproduces_the_document() {
        let store = store();
        let live = busy_wave(&store);
        assert_eq!(
            store
                .changes_after(&the_wave(&store), ROOT_WAVELET, 0)
                .unwrap()
                .len(),
            5
        );

        let replayed = Wavelet::replay(&store, &the_wave(&store), ROOT_WAVELET).unwrap();
        assert_eq!(replayed.content(), live.content());
        assert_eq!(replayed.seq(), 5);

        let threads = replayed.blips_under(None).unwrap();
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0].text, "Where on earth shall we go?");
        assert_eq!(threads[1].text, "And when?");
        let replies = replayed.blips_under(Some(threads[0].id)).unwrap();
        assert_eq!(replies[0].anchor, Some(14));
        assert_eq!(replies[1].text, "Lisbon");
    }

    #[test]
    fn change_log_replay_merges_two_writers() {
        let store = store();
        let mut ada = wave(&store);
        let blip = ada.add_blip(ADA, "Plan").unwrap();

        // Bob opens the wave, then both write without seeing each other.
        let mut bob = Wavelet::open(&store, &the_wave(&store), ROOT_WAVELET).unwrap();
        ada.edit_blip(blip, ADA, 4, 0, " A").unwrap();
        bob.edit_blip(blip, BOB, 0, 0, "Our ").unwrap();
        bob.reply(blip, BOB, "Agreed").unwrap();

        let replayed = Wavelet::replay(&store, &the_wave(&store), ROOT_WAVELET).unwrap();
        assert_eq!(replayed.blip(blip).unwrap().text, "Our Plan A");
        assert_eq!(replayed.blips_under(Some(blip)).unwrap().len(), 1);

        // Each writer reaches the same document once it has caught up.
        ada.refresh().unwrap();
        bob.refresh().unwrap();
        assert_eq!(ada.content(), replayed.content());
        assert_eq!(bob.content(), replayed.content());
        assert_eq!(ada.seq(), 4);
    }

    #[test]
    fn snapshot_plus_later_changes_equals_a_full_replay() {
        let store = store();
        let mut live = busy_wave(&store);
        assert_eq!(live.snapshot().unwrap(), 5);

        let second = live.blips_under(None).unwrap()[1].id;
        live.reply(second, ADA, "In May").unwrap();
        live.edit_blip(second, ADA, 9, 0, " Soon?").unwrap();

        // Opening starts from the snapshot and reads only the two later changes.
        assert_eq!(
            store
                .latest_snapshot(&the_wave(&store), ROOT_WAVELET)
                .unwrap()
                .unwrap()
                .seq,
            5
        );
        assert_eq!(
            store
                .changes_after(&the_wave(&store), ROOT_WAVELET, 5)
                .unwrap()
                .len(),
            2
        );

        let opened = Wavelet::open(&store, &the_wave(&store), ROOT_WAVELET).unwrap();
        let replayed = Wavelet::replay(&store, &the_wave(&store), ROOT_WAVELET).unwrap();
        assert_eq!(opened.content(), replayed.content());
        assert_eq!(opened.content(), live.content());
        assert_eq!(opened.seq(), 7);
        assert_eq!(opened.blip(second).unwrap().text, "And when? Soon?");
    }

    #[test]
    fn snapshot_of_a_stale_writer_includes_what_others_logged() {
        let store = store();
        let mut ada = wave(&store);
        let blip = ada.add_blip(ADA, "Plan").unwrap();
        let mut bob = Wavelet::open(&store, &the_wave(&store), ROOT_WAVELET).unwrap();
        ada.edit_blip(blip, ADA, 4, 0, " A").unwrap();

        // Bob has not seen Ada's edit, but his snapshot must not lose it.
        assert_eq!(bob.snapshot().unwrap(), 2);
        let opened = Wavelet::open(&store, &the_wave(&store), ROOT_WAVELET).unwrap();
        assert_eq!(opened.blip(blip).unwrap().text, "Plan A");
        assert_eq!(
            opened.content(),
            Wavelet::replay(&store, &the_wave(&store), ROOT_WAVELET)
                .unwrap()
                .content()
        );
    }

    #[test]
    fn snapshot_free_wave_opens_empty() {
        let store = store();
        wave(&store);
        let opened = Wavelet::open(&store, &the_wave(&store), ROOT_WAVELET).unwrap();
        assert!(opened.blips_under(None).unwrap().is_empty());
        assert_eq!(opened.seq(), 0);
        assert!(matches!(
            Wavelet::open(&store, "example.org/w+none", ROOT_WAVELET),
            Err(WaveError::Store(StoreError::UnknownWave(_)))
        ));
    }

    #[test]
    fn replicas_exchange_updates_without_echo() {
        let mut ada = Document::new();
        let blip = ada.add_blip(ADA, "Plan").unwrap();
        let mut bob = Document::from_snapshot(&ada.export_snapshot().unwrap()).unwrap();
        // Ada has sent nothing yet, so her first update carries the blip.
        // Bob started from her snapshot and owes nothing.
        assert!(ada.take_update().unwrap().is_some());
        assert!(ada.take_update().unwrap().is_none());
        assert!(bob.take_update().unwrap().is_none());

        // Both write without seeing each other, then exchange updates.
        ada.edit_blip(blip, 4, 0, " A").unwrap();
        bob.edit_blip(blip, 0, 0, "Our ").unwrap();
        let from_ada = ada.take_update().unwrap().unwrap();
        // Bob takes Ada's update in while his own change is still waiting.
        assert!(bob.import(&from_ada).unwrap().is_some());
        let from_bob = bob.take_update().unwrap().unwrap();
        assert!(ada.import(&from_bob).unwrap().is_some());

        assert_eq!(ada.blip(blip).unwrap().text, "Our Plan A");
        assert_eq!(ada.content(), bob.content());
        // Importing the same update again changes nothing, and nothing is
        // sent back.
        assert!(ada.import(&from_bob).unwrap().is_none());
        assert!(ada.take_update().unwrap().is_none());
        assert!(bob.take_update().unwrap().is_none());
    }

    #[test]
    fn change_log_replay_includes_updates_from_replicas() {
        let store = store();
        let mut wave = wave(&store);
        let blip = wave.add_blip(ADA, "Plan").unwrap();

        let mut bob = Document::from_snapshot(&wave.export_snapshot().unwrap()).unwrap();
        bob.edit_blip(blip, 4, 0, " B").unwrap();
        bob.reply(blip, BOB, "Agreed").unwrap();
        let update = bob.take_update().unwrap().unwrap();

        let (seq, applied) = wave.apply_update(BOB, &update).unwrap().unwrap();
        assert_eq!(seq, 2);
        assert!(!applied.is_empty());
        // The same update again holds nothing new and is not logged twice.
        assert!(wave.apply_update(BOB, &update).unwrap().is_none());
        assert_eq!(
            store
                .changes_after(&the_wave(&store), ROOT_WAVELET, 0)
                .unwrap()
                .len(),
            2
        );

        assert_eq!(wave.blip(blip).unwrap().text, "Plan B");
        assert_eq!(wave.content(), bob.content());
        assert_eq!(
            Wavelet::replay(&store, &the_wave(&store), ROOT_WAVELET)
                .unwrap()
                .content(),
            wave.content()
        );

        // Only participants may submit, and rubbish is refused without a trace.
        assert!(matches!(
            wave.apply_update("eve@example.org", &update),
            Err(WaveError::NotParticipant(_))
        ));
        assert!(matches!(
            wave.apply_update(BOB, b"not an update"),
            Err(WaveError::Document(_))
        ));
        assert_eq!(
            store
                .changes_after(&the_wave(&store), ROOT_WAVELET, 0)
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn missing_dependencies_are_not_swallowed() {
        let store = store();
        let mut wave = wave(&store);
        let blip = wave.add_blip(ADA, "Plan").unwrap();

        // Bob makes two changes on his replica. The second builds on the first.
        let mut bob = Document::from_snapshot(&wave.export_snapshot().unwrap()).unwrap();
        bob.edit_blip(blip, 4, 0, " B").unwrap();
        let first = bob.take_update().unwrap().unwrap();
        bob.reply(blip, BOB, "Agreed").unwrap();
        let second = bob.take_update().unwrap().unwrap();

        // Only the second arrives. It must be refused, not reported as
        // holding nothing new.
        let before = wave.content();
        let have = match wave.apply_update(BOB, &second) {
            Err(WaveError::MissingDependencies { have }) => have,
            Ok(_) => panic!("an update with missing dependencies was accepted as nothing new"),
            Err(other) => panic!("expected MissingDependencies, got {other}"),
        };
        assert_eq!(have, wave.document.version());
        assert_eq!(wave.content(), before);
        assert_eq!(
            store
                .changes_after(&the_wave(&store), ROOT_WAVELET, 0)
                .unwrap()
                .len(),
            1
        );

        // Nothing from the refused update was kept: when the first arrives
        // on its own, the reply from the second does not appear with it.
        assert!(wave.apply_update(BOB, &first).unwrap().is_some());
        assert_eq!(wave.blip(blip).unwrap().text, "Plan B");
        assert!(
            wave.blips_under(Some(blip)).unwrap().is_empty(),
            "operations from a refused update were held and applied later"
        );
        assert_eq!(
            Wavelet::replay(&store, &the_wave(&store), ROOT_WAVELET)
                .unwrap()
                .content(),
            wave.content()
        );

        // Told what the wave had, Bob sends everything since then, and the
        // refused change arrives with what it builds on.
        let resent = bob.updates_since(&have).unwrap();
        assert!(wave.apply_update(BOB, &resent).unwrap().is_some());
        assert_eq!(wave.blips_under(Some(blip)).unwrap().len(), 1);
        assert_eq!(wave.content(), bob.content());
        assert_eq!(
            Wavelet::replay(&store, &the_wave(&store), ROOT_WAVELET)
                .unwrap()
                .content(),
            wave.content()
        );
    }

    #[test]
    fn missing_dependencies_do_not_arise_in_ordinary_use() {
        // Snapshots, updates in order, repeats and concurrent work from two
        // replicas all import without being mistaken for a gap.
        let mut ada = Document::new();
        let blip = ada.add_blip(ADA, "Plan").unwrap();
        let mut bob = Document::from_snapshot(&ada.export_snapshot().unwrap()).unwrap();
        ada.take_update().unwrap();

        ada.edit_blip(blip, 4, 0, " A").unwrap();
        let one = ada.take_update().unwrap().unwrap();
        ada.edit_blip(blip, 6, 0, "!").unwrap();
        let two = ada.take_update().unwrap().unwrap();
        bob.edit_blip(blip, 0, 0, "Our ").unwrap();

        assert!(bob.import(&one).unwrap().is_some());
        assert!(bob.import(&one).unwrap().is_none());
        assert!(bob.import(&two).unwrap().is_some());
        let from_bob = bob.take_update().unwrap().unwrap();
        assert!(ada.import(&from_bob).unwrap().is_some());
        assert_eq!(ada.content(), bob.content());

        // Out of order, the later one is refused and the document is unchanged.
        let mut late =
            Document::from_snapshot(&Document::new().export_snapshot().unwrap()).unwrap();
        assert!(matches!(
            late.import(&two),
            Err(WaveError::MissingDependencies { .. })
        ));
        assert!(late.blips_under(None).unwrap().is_empty());
        assert!(
            late.import(&ada.updates_since(&late.version()).unwrap())
                .unwrap()
                .is_some()
        );
        assert_eq!(late.content(), ada.content());
    }

    #[test]
    fn wavelet_documents_are_separate_and_each_replays_from_its_own_log() {
        let store = store();
        let wave = Wave::create(&store, "Trip plan", ADA).unwrap();
        assert_eq!(wave.wavelets().unwrap(), [ROOT_WAVELET]);
        let mut root = wave.root().unwrap();
        root.add_participant(BOB).unwrap();
        let blip = root.add_blip(ADA, "Where shall we go?").unwrap();
        root.reply(blip, BOB, "Lisbon").unwrap();

        // A further conversation that only Ada is part of.
        let mut private = wave.new_conversation(ADA).unwrap();
        assert!(private.id().starts_with("conv+"));
        assert_ne!(private.id(), ROOT_WAVELET);
        assert_eq!(private.wave_id(), wave.id());
        assert_eq!(private.participants().unwrap(), [ADA]);
        let secret = private.add_blip(ADA, "A surprise for Bob").unwrap();

        // Bob is in the main conversation but cannot write to this one.
        assert!(matches!(
            private.add_blip(BOB, "What surprise?"),
            Err(WaveError::NotParticipant(_))
        ));
        assert!(matches!(
            private.edit_blip(secret, BOB, 0, 0, "x"),
            Err(WaveError::NotParticipant(_))
        ));

        // Each wavelet has its own document: neither holds the other's blips.
        assert_eq!(root.blips_under(None).unwrap().len(), 1);
        assert_eq!(private.blips_under(None).unwrap().len(), 1);
        assert_eq!(
            private.blips_under(None).unwrap()[0].text,
            "A surprise for Bob"
        );
        assert_ne!(root.content(), private.content());

        // Each has its own log, counted from one.
        assert_eq!(root.seq(), 2);
        assert_eq!(private.seq(), 1);
        assert_eq!(
            store
                .changes_after(wave.id(), ROOT_WAVELET, 0)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            store
                .changes_after(wave.id(), private.id(), 0)
                .unwrap()
                .len(),
            1
        );

        // A snapshot of one does not touch the other.
        private.snapshot().unwrap();
        assert_eq!(
            store.latest_snapshot(wave.id(), ROOT_WAVELET).unwrap(),
            None
        );

        // Rebuilt from its own log, each wavelet equals the live one.
        let reopened = Wave::open(&store, wave.id()).unwrap();
        assert_eq!(reopened.wavelets().unwrap().len(), 2);
        for live in [&root, &private] {
            let replayed = Wavelet::replay(&store, wave.id(), live.id()).unwrap();
            assert_eq!(replayed.content(), live.content());
            assert_eq!(
                reopened.wavelet(live.id()).unwrap().content(),
                live.content()
            );
        }
    }

    #[test]
    fn wavelet_documents_for_a_participants_own_data_belong_to_them_alone() {
        let store = store();
        let wave = Wave::create(&store, "Trip plan", ADA).unwrap();
        wave.root().unwrap().add_participant(BOB).unwrap();

        let mut adas = wave.user_data("Ada@Example.org").unwrap();
        assert_eq!(adas.id(), "user+ada@example.org");
        assert_eq!(adas.participants().unwrap(), [ADA]);
        adas.add_blip(ADA, "note to self").unwrap();
        assert!(matches!(
            adas.add_blip(BOB, "peeking"),
            Err(WaveError::NotParticipant(_))
        ));

        // Bob's is a different wavelet with nothing of Ada's in it.
        let bobs = wave.user_data(BOB).unwrap();
        assert_eq!(bobs.id(), "user+bob@example.org");
        assert!(bobs.blips_under(None).unwrap().is_empty());

        // Asking again opens the same wavelet with its content.
        let again = wave.user_data(ADA).unwrap();
        assert_eq!(again.content(), adas.content());
        assert_eq!(wave.wavelets().unwrap().len(), 3);

        // Someone who takes no part in the wave gets no wavelet in it, and
        // cannot start a conversation in it.
        assert!(matches!(
            wave.user_data("eve@example.org"),
            Err(WaveError::NotParticipant(_))
        ));
        assert!(matches!(
            wave.new_conversation("eve@example.org"),
            Err(WaveError::NotParticipant(_))
        ));
        assert_eq!(wave.wavelets().unwrap().len(), 3);
        assert!(matches!(
            Wave::open(&store, "example.org/w+none"),
            Err(WaveError::Store(StoreError::UnknownWave(_)))
        ));
    }
}
