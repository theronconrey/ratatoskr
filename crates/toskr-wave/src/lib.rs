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

use std::collections::{HashMap, HashSet};
use std::fmt;

use loro::cursor::{Cursor, Side};
use loro::{
    ContainerID, ContainerTrait, ExpandType, ExportMode, ID, JsonOpContent, JsonTreeOp, LoroDoc,
    LoroMap, LoroText, LoroTree, LoroValue, StyleConfig, StyleConfigMap, TextDelta, TreeID,
    TreeParentId, VersionVector,
};
use toskr_store::{
    CONVERSATION_PREFIX, Hash, Head, ItemChange, KIND_ADD_PARTICIPANT, KIND_REMOVE_PARTICIPANT,
    KIND_SET_PARTICIPANT_ROLE, KIND_UPDATE, NewChange, ROOT_WAVELET, Role, Store, StoreError,
    USER_DATA_PREFIX, chain_start,
};

/// The document's root container holding the tree of blips.
/// The document engine whose updates this crate logs, and the version of
/// its update encoding: the binary format of Loro 1.x. A change of engine,
/// or of its encoding, is a new value here, so that every entry of every
/// log says how to read its bytes.
pub const ENGINE: &str = "loro";
pub const ENCODING: u32 = 1;

const BLIPS: &str = "blips";
const TEXT: &str = "text";
const ANCHOR: &str = "anchor";
/// The key that marks a node of the tree as a thread, and its value.
const KIND: &str = "kind";
const KIND_THREAD: &str = "thread";
/// A participant's read positions for one conversation wavelet are kept in
/// their own user-data wavelet, in a map at the document's root named this
/// followed by the conversation wavelet's id.
const READ_PREFIX: &str = "read:";
/// The formatting marks a blip's text can carry. Bold and italic are on or
/// off; a link holds its address. Every replica must set its engine up with
/// the same marks behaving the same way at their edges: text typed at the
/// end of bold or italic text takes the mark, text typed at the end of a
/// link does not.
pub const MARK_BOLD: &str = "bold";
pub const MARK_ITALIC: &str = "italic";
pub const MARK_LINK: &str = "link";

/// The key that marks a blip as deleted but kept in place, because replies
/// still hang from it.
const DELETED: &str = "deleted";

/// A wavelet's document is saved whole at every log position that is a
/// multiple of this, so that opening it replays at most this many entries.
pub const SNAPSHOT_EVERY: u64 = 64;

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
    /// No such thread in this wave.
    UnknownThread(String),
    /// The address is a participant who may read the wavelet but not change
    /// it.
    ReadOnly(String),
    /// The blip has been deleted. It is still there because replies hang
    /// from it, but it can no longer be edited or replied to.
    DeletedBlip(String),
    /// The position is past the end of the blip's text.
    OutOfRange { position: usize, length: usize },
    /// The update builds on changes this document does not have. Nothing
    /// from it was kept. `have` is this document's version, as given by
    /// [`Document::version`]: the sender can answer with
    /// [`Document::updates_since`] that version, which will include what was
    /// missing.
    MissingDependencies { have: Vec<u8> },
    /// The update holds changes made under a writer id that was not issued
    /// to the participant who sent it. Nothing from it was kept.
    UnownedWriter { writer: u64 },
    /// The update is built to make a blip appear under an id that no writer
    /// created it with, which would give it a false author. Nothing from it
    /// was kept.
    Forged(String),
    /// The wavelet's log has no such position: it ends at `head`.
    NoSuchPosition { seq: u64, head: u64 },
    /// A change was made in this handle's document that could not be
    /// logged, and the document could not be put back to what the log
    /// holds. Nothing is read from it or written through it until it can
    /// be, which is tried again at the next change or refresh.
    Unlogged,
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
            Self::UnknownThread(id) => write!(f, "there is no thread with id {id}"),
            Self::ReadOnly(address) => {
                write!(f, "{address} may read this wavelet but not change it")
            }
            Self::DeletedBlip(id) => write!(f, "blip {id} has been deleted"),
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
            Self::UnownedWriter { writer } => write!(
                f,
                "the update holds changes under writer id {writer}, which is not the sender's"
            ),
            Self::Forged(reason) => write!(f, "the update is forged: {reason}"),
            Self::NoSuchPosition { seq, head } => write!(
                f,
                "there is no position {seq} in this wavelet's history, which ends at {head}"
            ),
            Self::Unlogged => f.write_str(
                "a change could not be logged and has not yet been taken back out of the document",
            ),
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

/// Identifies a thread within its wavelet. Stable for the life of the
/// wavelet, so that state kept elsewhere, such as whether a participant has
/// a thread collapsed, can refer to it. The id has no other meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThreadId(TreeID);

impl fmt::Display for ThreadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::str::FromStr for ThreadId {
    type Err = WaveError;

    fn from_str(text: &str) -> Result<Self> {
        TreeID::try_from(text)
            .map(Self)
            .map_err(|_| WaveError::UnknownThread(text.to_owned()))
    }
}

/// A blip as it stands now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blip {
    pub id: BlipId,
    /// The thread the blip is in, or `None` for the wavelet's root thread,
    /// which its top-level blips form.
    pub thread: Option<ThreadId>,
    /// The blip its thread replies to, or `None` in the root thread.
    pub parent: Option<BlipId>,
    /// The writer id the blip was created under. This is part of the blip's
    /// id and cannot be changed afterwards by anyone.
    pub writer: u64,
    /// Address of the participant who wrote it: the one `writer` was issued
    /// to. `None` if this replica has not been told who that is.
    pub author: Option<String>,
    /// When it was created, in seconds since 1970, by the clock of the
    /// replica that created it, and never earlier than the changes it was
    /// made on top of. The same on every replica. The time is the writer's
    /// own claim: the server does not check it against its clock.
    pub created_at: i64,
    /// The blip's text. Empty for a deleted blip.
    pub text: String,
    /// The text again, cut into runs of the same formatting, in order.
    /// Their texts joined are `text`.
    pub spans: Vec<Span>,
    /// Whether the blip has been deleted and stays only as the place its
    /// remaining replies hang from.
    pub deleted: bool,
}

/// A run of a blip's text with one formatting throughout.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    /// The address the text links to, if it is a link.
    pub link: Option<String>,
}

/// A change to the formatting of a stretch of text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Format {
    Bold(bool),
    Italic(bool),
    /// Make the stretch a link to this address, or with `None` no link.
    Link(Option<String>),
}

/// A thread as it stands now: a run of blips, each continuing the one
/// before, that together reply to one blip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub id: ThreadId,
    /// The blip this thread replies to.
    pub blip: BlipId,
    /// For an inline thread, where in that blip's text it is anchored now,
    /// counted in characters. `None` for a thread that follows the blip.
    pub anchor: Option<usize>,
    /// The blips in the thread, in order.
    pub blips: Vec<BlipId>,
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
    /// then holds something that is not in any log and must be rebuilt. Also
    /// set when an update was taken in and then found to break a rule.
    tainted: bool,
    /// Who each writer id was issued to, as far as this replica knows.
    writers: HashMap<u64, String>,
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
        // Every change carries the time it was made, and changes made at
        // different times are kept apart so that each keeps its own time.
        doc.set_record_timestamp(true);
        doc.set_change_merge_interval(0);
        let mut marks = StyleConfigMap::new();
        for (mark, expand) in [
            (MARK_BOLD, ExpandType::After),
            (MARK_ITALIC, ExpandType::After),
            (MARK_LINK, ExpandType::None),
        ] {
            marks.insert(mark.into(), StyleConfig { expand });
        }
        doc.config_text_style(marks);
        let synced = doc.oplog_vv();
        Self {
            doc,
            synced,
            tainted: false,
            writers: HashMap::new(),
        }
    }

    /// The writer id this replica makes its changes under. A new document
    /// has a random one that belongs to nobody; the server refuses changes
    /// made under it.
    pub fn writer(&self) -> u64 {
        self.doc.peer_id()
    }

    /// Makes later changes under `writer`, an id the server issued to this
    /// participant for this wavelet and session. An id must never be used by
    /// two replicas at once.
    pub fn set_writer(&mut self, writer: u64) -> Result<()> {
        self.doc.commit();
        self.doc.set_peer_id(writer).map_err(document)
    }

    /// Records that `writer` was issued to `address`, so that blips made
    /// under it show their author.
    pub fn learn_writer(&mut self, writer: u64, address: &str) {
        self.writers.insert(writer, address.to_owned());
    }

    /// The writer ids that have made changes to this document.
    pub fn writers(&self) -> Vec<u64> {
        self.doc.commit();
        let mut writers: Vec<u64> = self.doc.oplog_vv().keys().copied().collect();
        writers.sort_unstable();
        writers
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

    /// Applies an update from a participant, as the server does, checking
    /// who made what. `owns` says whether a writer id was issued to the
    /// sender.
    ///
    /// On top of what [`Document::import`] checks, the update is refused
    /// with [`WaveError::UnownedWriter`] if it brings changes made under a
    /// writer id the sender does not own, and with [`WaveError::Forged`] if
    /// it moves or deletes a blip that was never created, which is how a
    /// blip could be given an id, and so an author, of the sender's choosing.
    /// Changes this document already holds may be repeated in the update,
    /// whoever made them.
    ///
    /// The checks that need the update applied first leave the document
    /// unfit for use when they fail: the caller must then discard it and
    /// rebuild it from the log, which [`Wavelet::apply_update`] does.
    pub fn import_from(
        &mut self,
        bytes: &[u8],
        owns: &mut dyn FnMut(u64) -> Result<bool>,
    ) -> Result<Option<Vec<u8>>> {
        self.doc.commit();
        let before = self.doc.oplog_vv();
        let held = |peer: &loro::PeerID| before.get(peer).copied().unwrap_or(0);
        // What the update says it holds. An honest client is refused here,
        // before anything is applied.
        let meta = LoroDoc::decode_import_blob_meta(bytes, true).map_err(document)?;
        // A participant sends what they changed, never a whole document:
        // a snapshot can stand in for history it does not carry, which
        // the checks below could then not read.
        if meta.mode.is_snapshot() {
            return Err(WaveError::Document(
                "a snapshot is not accepted as an update".to_owned(),
            ));
        }
        for (peer, end) in meta.partial_end_vv.iter() {
            if *end > held(peer) && !owns(*peer)? {
                return Err(WaveError::UnownedWriter { writer: *peer });
            }
        }
        let Some(applied) = self.import(bytes)? else {
            return Ok(None);
        };
        // What it really held.
        let after = self.doc.oplog_vv();
        let mut verdict = Ok(());
        for (peer, counter) in after.iter() {
            if *counter > held(peer) && !owns(*peer)? {
                verdict = Err(WaveError::UnownedWriter { writer: *peer });
                break;
            }
        }
        if let Err(err) = verdict.and_then(|()| self.check_blip_ids(&before, &after)) {
            self.tainted = true;
            return Err(err);
        }
        Ok(Some(applied))
    }

    /// Checks that the changes between two versions do not conjure a blip.
    ///
    /// A blip's id is the id of the operation that created it, which names
    /// the writer. The engine also accepts a move or a delete of a blip that
    /// was never created and then shows a blip under that id, so those are
    /// refused: every blip moved or deleted must have been created, in these
    /// changes or before them.
    fn check_blip_ids(&self, before: &VersionVector, after: &VersionVector) -> Result<()> {
        let changes = self
            .doc
            .export_json_updates_without_peer_compression(before, after)
            .map_err(document)?;
        let tree_ops = || {
            changes
                .changes
                .iter()
                .flat_map(|change| &change.ops)
                .filter_map(|op| match &op.content {
                    JsonOpContent::Tree(tree_op) => Some((&op.container, tree_op)),
                    _ => None,
                })
        };
        let created: HashSet<(&ContainerID, TreeID)> = tree_ops()
            .filter_map(|(container, op)| match op {
                JsonTreeOp::Create { target, .. } => Some((container, *target)),
                _ => None,
            })
            .collect();
        for (container, op) in tree_ops() {
            let target = match op {
                JsonTreeOp::Create { .. } => continue,
                JsonTreeOp::Move { target, .. } | JsonTreeOp::Delete { target } => *target,
            };
            if !created.contains(&(container, target))
                && !self.was_created(container, target, before)?
            {
                return Err(WaveError::Forged(format!(
                    "blip {target} was never created"
                )));
            }
        }
        Ok(())
    }

    /// Whether the history up to `version` holds the operation that created
    /// tree node `target` in `container`.
    fn was_created(
        &self,
        container: &ContainerID,
        target: TreeID,
        version: &VersionVector,
    ) -> Result<bool> {
        if version.get(&target.peer).copied().unwrap_or(0) <= target.counter {
            return Ok(false);
        }
        // Read the one operation with the node's id.
        let mut from = VersionVector::new();
        from.insert(target.peer, target.counter);
        let mut to = VersionVector::new();
        to.insert(target.peer, target.counter + 1);
        let found = self
            .doc
            .export_json_updates_without_peer_compression(&from, &to)
            .map_err(document)?;
        Ok(found
            .changes
            .iter()
            .flat_map(|change| &change.ops)
            .any(|op| {
                op.container == *container
                    && matches!(
                        &op.content,
                        JsonOpContent::Tree(JsonTreeOp::Create { target: made, .. })
                            if *made == target
                    )
            }))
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

    /// What a replica at `version` lacks of this document, as one update,
    /// or `None` if it lacks nothing.
    pub fn catch_up(&self, version: &[u8]) -> Result<Option<Vec<u8>>> {
        self.doc.commit();
        let theirs = VersionVector::decode(version).map_err(document)?;
        let level = self
            .doc
            .oplog_vv()
            .iter()
            .all(|(peer, counter)| theirs.get(peer).copied().unwrap_or(0) >= *counter);
        if level {
            return Ok(None);
        }
        self.doc
            .export(ExportMode::updates(&theirs))
            .map(Some)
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

    // The conversation's structure, as in Wave's conversation model: a
    // blip contains threads and a thread contains blips. The wavelet's
    // top-level blips form its root thread, which has no node of its own.
    // In the tree, the children of the root and of a thread node are blips,
    // and the children of a blip node are threads. A thread node is one
    // whose map says so under `kind`; any other node is a blip.
    //
    // The server does not check the structure of what participants submit,
    // so reading has to cope with anything: a node in a place its kind does
    // not belong is passed over, and a part that is missing or of the wrong
    // type reads as empty.

    /// Adds a blip at the end of the wavelet's root thread.
    ///
    /// A blip's author is whoever owns the writer id it is created under;
    /// see [`Document::set_writer`].
    pub fn add_blip(&self, text: &str) -> Result<BlipId> {
        self.doc.commit();
        self.new_blip(TreeParentId::Root, text)
    }

    /// Replies to a blip: starts a new thread under it, holding one blip.
    /// The thread follows the blip it answers.
    pub fn reply(&self, to: BlipId, text: &str) -> Result<BlipId> {
        if Self::marked_deleted(&self.require_blip(to)?) {
            return Err(WaveError::DeletedBlip(to.to_string()));
        }
        let thread = self.new_thread(to, None)?;
        self.new_blip(TreeParentId::Node(thread.0), text)
    }

    /// Replies to a blip in a new thread anchored at character `position`
    /// inside the blip's text. The anchor belongs to the thread and moves
    /// with the text as it is edited.
    pub fn reply_inline(&self, to: BlipId, position: usize, text: &str) -> Result<BlipId> {
        let parent_text = self.text_of(to)?;
        let length = parent_text.len_unicode();
        if position > length {
            return Err(WaveError::OutOfRange { position, length });
        }
        let cursor = parent_text
            .get_cursor(position, Side::Left)
            .ok_or(WaveError::OutOfRange { position, length })?;
        let thread = self.new_thread(to, Some(cursor))?;
        self.new_blip(TreeParentId::Node(thread.0), text)
    }

    /// Adds a blip at the end of an existing thread, continuing it. To
    /// continue the root thread, use [`Document::add_blip`].
    pub fn continue_thread(&self, thread: ThreadId, text: &str) -> Result<BlipId> {
        self.require_thread(thread)?;
        self.doc.commit();
        self.new_blip(TreeParentId::Node(thread.0), text)
    }

    fn new_thread(&self, under: BlipId, anchor: Option<Cursor>) -> Result<ThreadId> {
        // A reply starts a change of its own, with its own time.
        self.doc.commit();
        let tree = self.tree();
        let node = tree.create(TreeParentId::Node(under.0)).map_err(document)?;
        let meta = tree.get_meta(node).map_err(document)?;
        meta.insert(KIND, KIND_THREAD).map_err(document)?;
        if let Some(cursor) = anchor {
            meta.insert(ANCHOR, cursor.encode()).map_err(document)?;
        }
        Ok(ThreadId(node))
    }

    /// Adds a blip under the root or a thread. The caller has committed what
    /// came before, so that the blip, with the thread it may have been
    /// started with, is a change of its own with its own time.
    fn new_blip(&self, parent: TreeParentId, text: &str) -> Result<BlipId> {
        let tree = self.tree();
        let node = tree.create(parent).map_err(document)?;
        let meta = tree.get_meta(node).map_err(document)?;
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
        // The id of a blip is the id of the operation that created it: the
        // writer and that writer's count of operations. Nothing stored in
        // the blip says who wrote it, so nothing stored can lie about it.
        let writer = id.0.peer;
        self.doc.commit();
        let created_at = self
            .doc
            .get_change(ID::new(writer, id.0.counter))
            .map_or(0, |change| change.timestamp);
        let tree = self.tree();
        // Where the blip is: in the root thread, or in a thread under a
        // blip. Anything else is a blip out of place, and says so by having
        // neither.
        let (thread, parent) = match tree.parent(id.0) {
            Some(TreeParentId::Node(above)) if self.is_thread(above) => match tree.parent(above) {
                Some(TreeParentId::Node(blip)) if !self.is_thread(blip) => {
                    (Some(ThreadId(above)), Some(BlipId(blip)))
                }
                _ => (Some(ThreadId(above)), None),
            },
            Some(TreeParentId::Node(above)) => (None, Some(BlipId(above))),
            _ => (None, None),
        };
        let deleted = Self::marked_deleted(&meta);
        // A blip whose text is missing or is not text reads as empty, and
        // so does a deleted blip, whatever its text holds: an edit made by
        // someone who had not yet seen the deletion must not show.
        let body = match meta.get(TEXT).map(|value| value.into_container()) {
            Some(Ok(container)) if !deleted => container.into_text().ok(),
            _ => None,
        };
        let text = body.as_ref().map(LoroText::to_string).unwrap_or_default();
        let spans = body.as_ref().map(Self::spans_of).unwrap_or_default();
        Ok(Blip {
            id,
            thread,
            parent,
            writer,
            author: self.writers.get(&writer).cloned(),
            created_at,
            text,
            spans,
            deleted,
        })
    }

    /// A text's runs of formatting. A mark whose value is not of the
    /// expected kind counts as not set.
    fn spans_of(text: &LoroText) -> Vec<Span> {
        text.to_delta()
            .into_iter()
            .filter_map(|run| match run {
                TextDelta::Insert { insert, attributes } => {
                    let mark = |name: &str| attributes.as_ref().and_then(|marks| marks.get(name));
                    Some(Span {
                        text: insert,
                        bold: matches!(mark(MARK_BOLD), Some(LoroValue::Bool(true))),
                        italic: matches!(mark(MARK_ITALIC), Some(LoroValue::Bool(true))),
                        link: match mark(MARK_LINK) {
                            Some(LoroValue::String(address)) => Some(address.to_string()),
                            _ => None,
                        },
                    })
                }
                _ => None,
            })
            .collect()
    }

    /// Changes the formatting of `length` characters of a blip's text from
    /// `position`.
    pub fn format_blip(
        &self,
        id: BlipId,
        position: usize,
        length: usize,
        format: &Format,
    ) -> Result<()> {
        let text = self.text_of(id)?;
        let total = text.len_unicode();
        let end = position.saturating_add(length);
        if end > total {
            return Err(WaveError::OutOfRange {
                position: end,
                length: total,
            });
        }
        if length == 0 {
            return Ok(());
        }
        let range = position..end;
        match format {
            Format::Bold(true) => text.mark(range, MARK_BOLD, true),
            Format::Bold(false) => text.unmark(range, MARK_BOLD),
            Format::Italic(true) => text.mark(range, MARK_ITALIC, true),
            Format::Italic(false) => text.unmark(range, MARK_ITALIC),
            Format::Link(Some(address)) => text.mark(range, MARK_LINK, address.as_str()),
            Format::Link(None) => text.unmark(range, MARK_LINK),
        }
        .map_err(document)
    }

    fn marked_deleted(meta: &LoroMap) -> bool {
        matches!(
            meta.get(DELETED).map(|value| value.get_deep_value()),
            Some(LoroValue::Bool(true))
        )
    }

    /// Deletes a blip, by the rule of Wave's conversation specification.
    ///
    /// The inline threads under the blip are deleted with it, anchors and
    /// all. If other replies remain, the blip stays as an empty placeholder
    /// marked deleted, so that those replies keep their place; otherwise it
    /// is removed. A thread left with no blips is removed, and so is a
    /// deleted placeholder left with no replies.
    ///
    /// Deleting does not delete what others wrote in reply, except inline.
    /// A change someone makes to the blip before they have seen the
    /// deletion does not bring it back: a removed blip stays removed, and a
    /// placeholder reads as empty whatever is written into it. A reply
    /// started at the same moment survives only under a placeholder.
    pub fn delete_blip(&self, id: BlipId) -> Result<()> {
        let meta = self.require_blip(id)?;
        if Self::marked_deleted(&meta) {
            return Ok(());
        }
        self.doc.commit();
        let tree = self.tree();
        let mut replies_remain = false;
        for node in tree.children(TreeParentId::Node(id.0)).unwrap_or_default() {
            let inline = tree
                .get_meta(node)
                .is_ok_and(|meta| meta.get(ANCHOR).is_some());
            let empty = self.blip_nodes(TreeParentId::Node(node)).is_empty();
            if self.is_thread(node) && !inline && !empty {
                replies_remain = true;
            } else {
                // An inline thread, an empty thread, or something that is
                // not a thread at all.
                tree.delete(node).map_err(document)?;
            }
        }
        if replies_remain {
            if let Ok(text) = self.text_of(id) {
                let length = text.len_unicode();
                if length > 0 {
                    text.delete(0, length).map_err(document)?;
                }
            }
            meta.insert(DELETED, true).map_err(document)?;
            return Ok(());
        }
        // Remove the blip, then whatever that leaves empty above it: its
        // thread if no blip is left in it, then the blip that thread hung
        // from if it is a placeholder with no replies left, and so on up.
        let mut blip = id;
        loop {
            let above = tree.parent(blip.0);
            tree.delete(blip.0).map_err(document)?;
            let Some(TreeParentId::Node(thread)) = above else {
                break;
            };
            if !self.is_thread(thread) || !self.blip_nodes(TreeParentId::Node(thread)).is_empty() {
                break;
            }
            let holder = tree.parent(thread);
            tree.delete(thread).map_err(document)?;
            let Some(TreeParentId::Node(holder)) = holder else {
                break;
            };
            let placeholder = tree
                .get_meta(holder)
                .is_ok_and(|meta| Self::marked_deleted(&meta));
            let has_replies = tree
                .children(TreeParentId::Node(holder))
                .unwrap_or_default()
                .into_iter()
                .any(|node| {
                    self.is_thread(node) && !self.blip_nodes(TreeParentId::Node(node)).is_empty()
                });
            if !placeholder || has_replies {
                break;
            }
            blip = BlipId(holder);
        }
        Ok(())
    }

    /// One thread as it stands now.
    pub fn thread(&self, id: ThreadId) -> Result<Thread> {
        let (meta, blip) = self.require_thread(id)?;
        // An anchor that is missing, is not an anchor or no longer points
        // into the blip's text leaves a thread that follows its blip.
        let anchor = match meta.get(ANCHOR).map(|value| value.get_deep_value()) {
            Some(LoroValue::Binary(bytes)) => self.resolve_anchor(blip, &bytes),
            _ => None,
        };
        Ok(Thread {
            id,
            blip,
            anchor,
            blips: self.blip_nodes(TreeParentId::Node(id.0)),
        })
    }

    /// The threads that reply to a blip, in the order they were started.
    pub fn threads(&self, blip: BlipId) -> Result<Vec<Thread>> {
        self.require_blip(blip)?;
        Ok(self
            .tree()
            .children(TreeParentId::Node(blip.0))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|node| self.thread(ThreadId(node)).ok())
            .collect())
    }

    /// The blips of a thread, in order: of the wavelet's root thread for
    /// `None`.
    pub fn blips_in(&self, thread: Option<ThreadId>) -> Result<Vec<Blip>> {
        let parent = match thread {
            Some(id) => {
                self.require_thread(id)?;
                TreeParentId::Node(id.0)
            }
            None => TreeParentId::Root,
        };
        Ok(self
            .blip_nodes(parent)
            .into_iter()
            .filter_map(|id| self.blip(id).ok())
            .collect())
    }

    /// The blips directly under `parent`, in order: the wavelet's root
    /// thread for `None`, or every blip that replies to a blip, thread by
    /// thread. Use [`Document::threads`] to tell the threads apart.
    pub fn blips_under(&self, parent: Option<BlipId>) -> Result<Vec<Blip>> {
        let Some(parent) = parent else {
            return self.blips_in(None);
        };
        Ok(self
            .threads(parent)?
            .into_iter()
            .flat_map(|thread| thread.blips)
            .filter_map(|id| self.blip(id).ok())
            .collect())
    }

    /// The whole document as a plain value. Two documents with equal content
    /// hold the same blips, text, threads and anchors.
    pub fn content(&self) -> LoroValue {
        self.doc.get_deep_value()
    }

    /// Every blip of the conversation, in reading order: each blip is
    /// followed by the blips of its threads.
    pub fn all_blips(&self) -> Vec<BlipId> {
        let mut found = Vec::new();
        let mut pending = self.blip_nodes(TreeParentId::Root);
        pending.reverse();
        while let Some(blip) = pending.pop() {
            found.push(blip);
            let mut below: Vec<BlipId> = self
                .threads(blip)
                .unwrap_or_default()
                .into_iter()
                .flat_map(|thread| thread.blips)
                .collect();
            below.reverse();
            pending.extend(below);
        }
        found
    }

    /// The blips that the changes between two versions of this document
    /// modified: created, edited, moved or deleted. A reply does not modify
    /// the blip it answers.
    fn touched(&self, before: &VersionVector, after: &VersionVector) -> Result<Vec<BlipId>> {
        let changes = self
            .doc
            .export_json_updates_without_peer_compression(before, after)
            .map_err(document)?;
        let tree = self.tree();
        let mut touched: Vec<BlipId> = Vec::new();
        for op in changes.changes.iter().flat_map(|change| &change.ops) {
            let node = match &op.content {
                JsonOpContent::Tree(
                    JsonTreeOp::Create { target, .. }
                    | JsonTreeOp::Move { target, .. }
                    | JsonTreeOp::Delete { target },
                ) if op.container == tree.id() => Some(*target),
                // Anything else belongs to the node whose map it is in, or
                // whose map holds the container it is in.
                _ => self
                    .doc
                    .get_path_to_container(&op.container)
                    .and_then(|path| {
                        path.into_iter().rev().find_map(|(_, index)| match index {
                            loro::Index::Node(node) => Some(node),
                            _ => None,
                        })
                    }),
            };
            if let Some(node) = node
                && tree.contains(node)
                && !self.is_thread(node)
                && !touched.contains(&BlipId(node))
            {
                touched.push(BlipId(node));
            }
        }
        Ok(touched)
    }

    // Read positions. These live in a participant's own user-data wavelet,
    // one map per conversation wavelet. A position is a place in that
    // conversation's change log: everything logged up to it has been read.
    //
    // A position is stored as a key of the map, `all/<position>` for the
    // whole wavelet or `b/<blip>/<position>` for one blip, and the position
    // in force is the largest one present. Raising a position adds a key
    // and removes the smaller ones. Two of a participant's devices can do
    // that at once without either undoing the other: both keys arrive, and
    // the larger wins.

    fn read_map(&self, wavelet: &str) -> LoroMap {
        self.doc.get_map(format!("{READ_PREFIX}{wavelet}"))
    }

    /// The largest position stored under `prefix`, and every position there.
    fn read_positions(&self, wavelet: &str, prefix: &str) -> (u64, Vec<u64>) {
        let positions: Vec<u64> = self
            .read_map(wavelet)
            .keys()
            .filter_map(|key| key.strip_prefix(prefix)?.parse().ok())
            .collect();
        (positions.iter().copied().max().unwrap_or(0), positions)
    }

    /// Moves a read position forward to `seq`. Returns whether it moved: a
    /// position is never moved back.
    fn raise_read(&self, wavelet: &str, prefix: &str, seq: u64) -> Result<bool> {
        let (current, stored) = self.read_positions(wavelet, prefix);
        if seq <= current {
            return Ok(false);
        }
        let map = self.read_map(wavelet);
        map.insert(&format!("{prefix}{seq}"), true)
            .map_err(document)?;
        for smaller in stored {
            map.delete(&format!("{prefix}{smaller}"))
                .map_err(document)?;
        }
        Ok(true)
    }

    /// Records that everything logged in conversation `wavelet` up to
    /// position `seq` has been read. Returns whether that was news.
    pub fn mark_all_read(&self, wavelet: &str, seq: u64) -> Result<bool> {
        self.raise_read(wavelet, "all/", seq)
    }

    /// Records that `blip` of conversation `wavelet` has been read as it
    /// stood at log position `seq`. Returns whether that was news.
    pub fn mark_blip_read(&self, wavelet: &str, blip: BlipId, seq: u64) -> Result<bool> {
        self.raise_read(wavelet, &format!("b/{blip}/"), seq)
    }

    /// The position up to which `blip` of conversation `wavelet` has been
    /// read: the later of the blip's own read position and the wavelet's.
    pub fn read_position(&self, wavelet: &str, blip: BlipId) -> u64 {
        let own = self.read_positions(wavelet, &format!("b/{blip}/")).0;
        own.max(self.all_read_position(wavelet))
    }

    /// The latest position at which anything of conversation `wavelet`
    /// was marked read, one blip or all of it: how far the conversation
    /// had got when its reader was last seen reading it. 0 if never.
    pub fn latest_read_position(&self, wavelet: &str) -> u64 {
        self.read_map(wavelet)
            .keys()
            .filter_map(|key| key.rsplit('/').next()?.parse().ok())
            .max()
            .unwrap_or(0)
    }

    /// The position up to which the whole of conversation `wavelet` has
    /// been marked read.
    pub fn all_read_position(&self, wavelet: &str) -> u64 {
        self.read_positions(wavelet, "all/").0
    }

    fn tree(&self) -> LoroTree {
        let tree = self.doc.get_tree(BLIPS);
        // Ordered children: blips keep the order they were added in.
        tree.enable_fractional_index(0);
        tree
    }

    /// Whether a node of the tree is there and not deleted.
    fn is_live(&self, node: TreeID) -> bool {
        let tree = self.tree();
        tree.contains(node) && !tree.is_node_deleted(&node).unwrap_or(true)
    }

    /// Whether a node of the tree is marked as a thread.
    fn is_thread(&self, node: TreeID) -> bool {
        let Ok(meta) = self.tree().get_meta(node) else {
            return false;
        };
        matches!(
            meta.get(KIND).map(|value| value.get_deep_value()),
            Some(LoroValue::String(kind)) if kind.as_str() == KIND_THREAD
        )
    }

    /// The children of a node that are blips, in order. A thread found
    /// where a blip belongs is passed over.
    fn blip_nodes(&self, parent: TreeParentId) -> Vec<BlipId> {
        self.tree()
            .children(parent)
            .unwrap_or_default()
            .into_iter()
            .filter(|node| !self.is_thread(*node))
            .map(BlipId)
            .collect()
    }

    fn require_blip(&self, id: BlipId) -> Result<LoroMap> {
        if !self.is_live(id.0) || self.is_thread(id.0) {
            return Err(WaveError::UnknownBlip(id.to_string()));
        }
        self.tree().get_meta(id.0).map_err(document)
    }

    /// A thread's map and the blip it replies to. A thread node that is not
    /// directly under a blip is not a thread of the conversation.
    fn require_thread(&self, id: ThreadId) -> Result<(LoroMap, BlipId)> {
        let unknown = || WaveError::UnknownThread(id.to_string());
        if !self.is_live(id.0) || !self.is_thread(id.0) {
            return Err(unknown());
        }
        let tree = self.tree();
        let blip = match tree.parent(id.0) {
            Some(TreeParentId::Node(above)) if !self.is_thread(above) => BlipId(above),
            _ => return Err(unknown()),
        };
        Ok((tree.get_meta(id.0).map_err(document)?, blip))
    }

    /// A blip's text, for changing it or anchoring to it. A deleted blip
    /// has none to change.
    fn text_of(&self, id: BlipId) -> Result<LoroText> {
        let meta = self.require_blip(id)?;
        if Self::marked_deleted(&meta) {
            return Err(WaveError::DeletedBlip(id.to_string()));
        }
        meta.get(TEXT)
            .and_then(|value| value.into_container().ok())
            .and_then(|container| container.into_text().ok())
            .ok_or_else(|| WaveError::Document(format!("blip {id} has no text")))
    }

    /// Where an anchor stands now in `blip`'s text, if it is an anchor into
    /// that text.
    fn resolve_anchor(&self, blip: BlipId, encoded: &[u8]) -> Option<usize> {
        let cursor = Cursor::decode(encoded).ok()?;
        if cursor.container != self.text_of(blip).ok()?.id() {
            return None;
        }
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

/// One entry of a wavelet's history: a change to its document or to who
/// takes part, at one position of its log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    /// The position in the wavelet's log, starting at 1.
    pub seq: u64,
    /// The hash of the log's entry there, which with `seq` names this
    /// point in the wavelet's history.
    pub hash: Hash,
    /// What happened.
    pub event: HistoryEvent,
    /// Who did it, if the log says.
    pub author: Option<String>,
    /// When this server logged it, in seconds since 1970.
    pub recorded_at: i64,
}

/// What an entry of a wavelet's history did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryEvent {
    /// The document changed.
    Update,
    /// A participant was added.
    Added(String),
    /// A participant was removed.
    Removed(String),
    /// A participant's role was set.
    RoleSet(String, Role),
    /// An entry of a kind this version does not know. It changed nothing
    /// that is read here.
    Other(String),
}

/// A wavelet as it stood at one position of its log, for reading only.
///
/// It is built from the log alone, in a document of its own, so reading the
/// past touches neither the live document nor the log. Nothing here can
/// change the wavelet: there is no way to write through it.
pub struct Past<'s> {
    store: &'s Store,
    wave: String,
    id: String,
    document: Document,
    head: Head,
    roles: Vec<(String, Role)>,
}

impl<'s> Past<'s> {
    /// The id of the wave this wavelet belongs to.
    pub fn wave_id(&self) -> &str {
        &self.wave
    }

    /// The wavelet's id within its wave.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The log position this is the wavelet at, with the hash there.
    pub fn head(&self) -> Head {
        self.head
    }

    /// The participants at this position with their roles, in the order
    /// they were added.
    pub fn roles(&self) -> &[(String, Role)] {
        &self.roles
    }

    /// The participants at this position, in the order they were added.
    pub fn participants(&self) -> Vec<String> {
        self.roles
            .iter()
            .map(|(address, _)| address.clone())
            .collect()
    }

    /// The whole document at this position, for a replica to read.
    pub fn export_snapshot(&self) -> Result<Vec<u8>> {
        self.document.export_snapshot()
    }

    /// The whole document at this position as a plain value.
    pub fn content(&self) -> LoroValue {
        self.document.content()
    }

    /// The writer ids that had made changes by this position, each with the
    /// address it was issued to.
    pub fn authors(&self) -> Result<Vec<(u64, String)>> {
        let mut authors = Vec::new();
        for writer in self.document.writers() {
            if let Some(address) = self.store.writer_owner(&self.wave, &self.id, writer)? {
                authors.push((writer, address));
            }
        }
        Ok(authors)
    }

    /// One blip as it stood at this position.
    pub fn blip(&self, id: BlipId) -> Result<Blip> {
        self.with_author(self.document.blip(id)?)
    }

    /// Every blip there was at this position, in reading order.
    pub fn all_blips(&self) -> Vec<BlipId> {
        self.document.all_blips()
    }

    /// The blips of one thread at this position, or of the root thread.
    pub fn blips_in(&self, thread: Option<ThreadId>) -> Result<Vec<Blip>> {
        self.document
            .blips_in(thread)?
            .into_iter()
            .map(|blip| self.with_author(blip))
            .collect()
    }

    /// The threads under one blip at this position.
    pub fn threads(&self, blip: BlipId) -> Result<Vec<Thread>> {
        self.document.threads(blip)
    }

    fn with_author(&self, mut blip: Blip) -> Result<Blip> {
        blip.author = self.store.writer_owner(&self.wave, &self.id, blip.writer)?;
        Ok(blip)
    }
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
        store.add_participant(&meta.id, ROOT_WAVELET, &meta.creator, Some(&meta.creator))?;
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
        self.store
            .add_participant(&self.id, &id, creator, Some(creator))?;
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

    /// The blips of this wave that are unread for `address`, grouped by the
    /// conversation they are in, for the conversations `address` takes part
    /// in.
    ///
    /// A blip is unread when someone else changed it at a log position
    /// later than both the participant's read position for that blip and
    /// their read position for its whole wavelet. A participant's own
    /// changes never make a blip unread for them.
    pub fn unread(&self, address: &str) -> Result<Vec<(String, Vec<BlipId>)>> {
        self.require_taking_part(address)?;
        let address = address.trim().to_lowercase();
        // Their read positions, if they have recorded any. Looking does
        // not create their wavelet.
        let own = format!("{USER_DATA_PREFIX}{address}");
        let read = if self.store.wavelets(&self.id)?.contains(&own) {
            Some(self.wavelet(&own)?)
        } else {
            None
        };
        let mut unread = Vec::new();
        for id in self.store.wavelets(&self.id)? {
            if !id.starts_with(CONVERSATION_PREFIX)
                || !self.store.is_participant(&self.id, &id, &address)?
            {
                continue;
            }
            let conversation = self.wavelet(&id)?;
            let mut changed: HashMap<String, u64> = HashMap::new();
            for change in self.store.item_changes(&self.id, &id)? {
                if change.author != address {
                    let latest = changed.entry(change.item).or_insert(0);
                    *latest = (*latest).max(change.seq);
                }
            }
            let blips: Vec<BlipId> = conversation
                .all_blips()
                .into_iter()
                // A deleted blip kept as a placeholder has nothing to read.
                .filter(|blip| !conversation.blip(*blip).is_ok_and(|blip| blip.deleted))
                .filter(|blip| {
                    let changed = changed.get(&blip.to_string()).copied().unwrap_or(0);
                    let read = read
                        .as_ref()
                        .map_or(0, |read| read.read_position(&id, *blip));
                    changed > read
                })
                .collect();
            unread.push((id, blips));
        }
        Ok(unread)
    }

    /// How many blips of this wave are unread for `address`.
    pub fn unread_count(&self, address: &str) -> Result<u64> {
        Ok(self
            .unread(address)?
            .iter()
            .map(|(_, blips)| blips.len() as u64)
            .sum())
    }

    /// Marks one blip read for `address`, as it stands now.
    pub fn mark_blip_read(&self, address: &str, conversation: &str, blip: BlipId) -> Result<()> {
        self.require_conversation_of(address, conversation)?;
        let seq = self.store.head(&self.id, conversation)?.seq;
        self.user_data(address)?
            .mark_blip_read(address, conversation, blip, seq)?;
        Ok(())
    }

    /// Marks the whole wave read for `address`: every conversation they
    /// take part in, as it stands now.
    pub fn mark_read(&self, address: &str) -> Result<()> {
        let mut own = self.user_data(address)?;
        for id in self.store.wavelets(&self.id)? {
            if id.starts_with(CONVERSATION_PREFIX)
                && self.store.is_participant(&self.id, &id, address)?
            {
                let seq = self.store.head(&self.id, &id)?.seq;
                own.mark_all_read(address, &id, seq)?;
            }
        }
        Ok(())
    }

    fn require_conversation_of(&self, address: &str, conversation: &str) -> Result<()> {
        if conversation.starts_with(CONVERSATION_PREFIX)
            && self.store.is_participant(&self.id, conversation, address)?
        {
            Ok(())
        } else {
            Err(WaveError::NotParticipant(address.to_owned()))
        }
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
    /// The writer id this handle makes each participant's changes under.
    writers: HashMap<String, u64>,
    /// Whether the document may hold a change the log does not: see
    /// [`WaveError::Unlogged`].
    unlogged: bool,
}

impl<'s> Wavelet<'s> {
    /// Opens a wavelet from its newest snapshot and the changes logged after
    /// it.
    pub fn open(store: &'s Store, wave: &str, id: &str) -> Result<Self> {
        let Some(snapshot) = store.latest_snapshot(wave, id)? else {
            return Self::replay(store, wave, id);
        };
        let mut document = Document::new();
        let from_snapshot = document
            .import(&snapshot.bytes)
            .and_then(|_| Self::import_changes(store, wave, id, &mut document, snapshot.seq));
        match from_snapshot {
            Ok(seq) => Ok(Self::from_parts(store, wave, id, document, seq)),
            Err(_) => {
                // A snapshot only saves time. The log is what the wavelet
                // is, so when the snapshot will not load, or what was
                // logged after it does not fit it, the log is replayed and
                // the snapshot replaced by one of what the log gives.
                let rebuilt = Self::replay(store, wave, id)?;
                let _ = rebuilt
                    .document
                    .export_snapshot()
                    .and_then(|bytes| Ok(store.save_snapshot(wave, id, rebuilt.seq, &bytes)?));
                Ok(rebuilt)
            }
        }
    }

    /// Rebuilds a wavelet from its whole change log, ignoring snapshots.
    pub fn replay(store: &'s Store, wave: &str, id: &str) -> Result<Self> {
        let mut document = Document::new();
        let seq = Self::import_changes(store, wave, id, &mut document, 0)?;
        Ok(Self::from_parts(store, wave, id, document, seq))
    }

    /// The wavelet as it stood when its log was at position `seq`: the
    /// document, and who took part. Position 0 is the wavelet before
    /// anything happened to it, and the log's last position is the wavelet
    /// as it is now.
    ///
    /// This reads the log and nothing else. It builds a separate document,
    /// so no open handle on the wavelet, and nothing in the store, is
    /// changed by it. The log is replayed from its start each time; saved
    /// snapshots are not used, because they are replaced as the wavelet
    /// grows and so are not there for earlier positions.
    pub fn at(store: &'s Store, wave: &str, id: &str, seq: u64) -> Result<Past<'s>> {
        let last = store.head(wave, id)?;
        if seq > last.seq {
            return Err(WaveError::NoSuchPosition {
                seq,
                head: last.seq,
            });
        }
        let mut document = Document::new();
        let mut head = Head {
            seq: 0,
            hash: chain_start(wave, id),
        };
        for change in store.changes_between(wave, id, 0, seq)? {
            head = Head {
                seq: change.seq,
                hash: change.hash,
            };
            if change.kind != KIND_UPDATE {
                continue;
            }
            let Some(bytes) = &change.bytes else {
                return Err(StoreError::Inconsistent(format!(
                    "the content of change {} of {wave} {id} is gone",
                    change.seq
                ))
                .into());
            };
            document.import(bytes)?;
        }
        if head.seq != seq {
            // The log has a gap where this position should be.
            return Err(StoreError::Inconsistent(format!(
                "the log of {wave} {id} has no entry at position {seq}"
            ))
            .into());
        }
        Ok(Past {
            store,
            wave: wave.to_owned(),
            id: id.to_owned(),
            document,
            head,
            roles: store.participant_roles_at(wave, id, seq)?,
        })
    }

    /// The wavelet's history: up to `limit` entries of its log after
    /// position `after`, oldest first, one for each position, saying what
    /// happened there, who did it and when. It does not carry the changes
    /// themselves, and does not read them: [`Wavelet::at`] reads the
    /// wavelet at any of these positions.
    pub fn history(
        store: &Store,
        wave: &str,
        id: &str,
        after: u64,
        limit: usize,
    ) -> Result<Vec<HistoryEntry>> {
        let mut entries = Vec::new();
        for change in store.log_entries(wave, id, after, limit)? {
            let text = || {
                change
                    .subject
                    .as_deref()
                    .and_then(|bytes| std::str::from_utf8(bytes).ok())
                    .map(str::to_owned)
            };
            let event = if change.kind == KIND_UPDATE {
                HistoryEvent::Update
            } else if change.kind == KIND_ADD_PARTICIPANT {
                text().map_or(
                    HistoryEvent::Other(change.kind.clone()),
                    HistoryEvent::Added,
                )
            } else if change.kind == KIND_REMOVE_PARTICIPANT {
                text().map_or(
                    HistoryEvent::Other(change.kind.clone()),
                    HistoryEvent::Removed,
                )
            } else if change.kind == KIND_SET_PARTICIPANT_ROLE {
                text()
                    .and_then(|text| {
                        let (role, address) = text.split_once(' ')?;
                        Some(HistoryEvent::RoleSet(
                            address.to_owned(),
                            Role::from_name(role)?,
                        ))
                    })
                    .unwrap_or(HistoryEvent::Other(change.kind.clone()))
            } else {
                HistoryEvent::Other(change.kind.clone())
            };
            entries.push(HistoryEntry {
                seq: change.seq,
                hash: change.hash,
                event,
                author: change.author,
                recorded_at: change.recorded_at,
            });
        }
        Ok(entries)
    }

    fn from_parts(store: &'s Store, wave: &str, id: &str, document: Document, seq: u64) -> Self {
        Self {
            store,
            wave: wave.to_owned(),
            id: id.to_owned(),
            document,
            seq,
            writers: HashMap::new(),
            unlogged: false,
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
            // The log also holds entries that are not changes to the
            // document, such as the adding of a participant.
            if change.kind != KIND_UPDATE {
                seq = change.seq;
                continue;
            }
            let Some(bytes) = &change.bytes else {
                // Removing content from the log is not built yet, so
                // nothing should have done it.
                return Err(StoreError::Inconsistent(format!(
                    "the content of change {} of {wave} {id} is gone",
                    change.seq
                ))
                .into());
            };
            document.import(bytes)?;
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
        self.level()?;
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

    /// The participants as they were when the wavelet's log stood at
    /// position `seq`, worked out from the log.
    pub fn participants_at(&self, seq: u64) -> Result<Vec<String>> {
        Ok(self.store.participants_at(&self.wave, &self.id, seq)?)
    }

    /// Adds a participant with full access, on behalf of `by`, who must be
    /// a participant with full access already. Returns whether the address
    /// was new. The addition is an entry in the wavelet's change log.
    pub fn add_participant(&mut self, by: &str, address: &str) -> Result<bool> {
        let by = self.require_full(by)?;
        let added = self
            .store
            .add_participant(&self.wave, &self.id, address, Some(&by))?;
        self.refresh()?;
        Ok(added)
    }

    /// Adds a participant with a role, on behalf of `by`, who must be a
    /// participant with full access. One step: the newcomer never has more
    /// than `role`. Returns whether the address was new; someone already
    /// there keeps the role they have.
    pub fn add_participant_as(&mut self, by: &str, address: &str, role: Role) -> Result<bool> {
        let by = self.require_full(by)?;
        let added =
            self.store
                .add_participant_as(&self.wave, &self.id, address, role, Some(&by))?;
        self.refresh()?;
        Ok(added)
    }

    /// Removes a participant, on behalf of `by`, who must be a participant
    /// with full access; they may remove themselves. Returns whether the
    /// address was a participant. From then on the address cannot open,
    /// read or change the wavelet. The removal is an entry in the wavelet's
    /// change log.
    pub fn remove_participant(&mut self, by: &str, address: &str) -> Result<bool> {
        let by = self.require_full(by)?;
        let removed = self
            .store
            .remove_participant(&self.wave, &self.id, address, Some(&by))?;
        self.refresh()?;
        Ok(removed)
    }

    /// Sets what a participant may do, on behalf of `by`, who must be a
    /// participant with full access. Returns whether anything changed. A
    /// read-only participant can open and read the wavelet and nothing
    /// else. The change is an entry in the wavelet's change log.
    pub fn set_role(&mut self, by: &str, address: &str, role: Role) -> Result<bool> {
        let by = self.require_full(by)?;
        let changed =
            self.store
                .set_participant_role(&self.wave, &self.id, address, role, Some(&by))?;
        self.refresh()?;
        Ok(changed)
    }

    /// The participants with their roles, in the order they were added.
    pub fn roles(&self) -> Result<Vec<(String, Role)>> {
        Ok(self.store.participant_roles(&self.wave, &self.id)?)
    }

    /// What `address` may do here, or `None` if it is not a participant.
    pub fn role(&self, address: &str) -> Result<Option<Role>> {
        Ok(self.store.participant_role(&self.wave, &self.id, address)?)
    }

    /// Issues a writer id to a participant, for a replica of this wavelet
    /// that they will change. Each session needs its own.
    pub fn issue_writer(&self, address: &str) -> Result<u64> {
        let address = self.require_participant(address)?;
        Ok(self.store.issue_writer(&self.wave, &self.id, &address)?)
    }

    /// The writer ids that have made changes to this wavelet, each with the
    /// address it was issued to. Writers nobody owns are left out.
    pub fn authors(&self) -> Result<Vec<(u64, String)>> {
        let mut authors = Vec::new();
        for writer in self.document.writers() {
            if let Some(address) = self.store.writer_owner(&self.wave, &self.id, writer)? {
                authors.push((writer, address));
            }
        }
        Ok(authors)
    }

    /// Checks that `address` may write here and switches the document to
    /// the writer id this handle uses for them, issuing one on first use.
    fn write_as(&mut self, address: &str) -> Result<String> {
        let address = self.require_full(address)?;
        let writer = match self.writers.get(&address) {
            Some(writer) => *writer,
            None => {
                let writer = self.store.issue_writer(&self.wave, &self.id, &address)?;
                self.writers.insert(address.clone(), writer);
                writer
            }
        };
        self.document.set_writer(writer)?;
        Ok(address)
    }

    /// Starts a new thread with a blip at the end of the wave.
    pub fn add_blip(&mut self, author: &str, text: &str) -> Result<BlipId> {
        let author = self.write_as(author)?;
        let id = self.document.add_blip(text)?;
        self.log(&author)?;
        Ok(id)
    }

    /// Adds a reply that follows the blip it answers.
    pub fn reply(&mut self, to: BlipId, author: &str, text: &str) -> Result<BlipId> {
        let author = self.write_as(author)?;
        let id = self.document.reply(to, text)?;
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
        let author = self.write_as(author)?;
        let id = self.document.reply_inline(to, position, text)?;
        self.log(&author)?;
        Ok(id)
    }

    /// Changes the formatting of `length` characters of a blip's text from
    /// `position`.
    pub fn format_blip(
        &mut self,
        id: BlipId,
        editor: &str,
        position: usize,
        length: usize,
        format: &Format,
    ) -> Result<()> {
        let editor = self.write_as(editor)?;
        self.document.format_blip(id, position, length, format)?;
        self.log(&editor)?;
        Ok(())
    }

    /// Deletes a blip: see [`Document::delete_blip`]. Any participant may
    /// delete any blip. The deletion is a change like any other and is
    /// appended to the change log.
    pub fn delete_blip(&mut self, id: BlipId, by: &str) -> Result<()> {
        let by = self.write_as(by)?;
        self.document.delete_blip(id)?;
        self.log(&by)?;
        Ok(())
    }

    /// Adds a blip at the end of an existing thread, continuing it.
    pub fn continue_thread(
        &mut self,
        thread: ThreadId,
        author: &str,
        text: &str,
    ) -> Result<BlipId> {
        let author = self.write_as(author)?;
        let id = self.document.continue_thread(thread, text)?;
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
        let editor = self.write_as(editor)?;
        self.document.edit_blip(id, position, delete, insert)?;
        self.log(&editor)
    }

    /// Applies an update made on a participant's own replica and appends it
    /// to the change log, exactly as received. Returns the log position and
    /// the update, for passing on to other replicas, or `None` if the update
    /// held nothing this wave did not already have, in which case nothing is
    /// logged.
    ///
    /// Every new change in the update must have been made under a writer id
    /// issued to `author` for this wavelet, and the update must not forge a
    /// blip's id: see [`Document::import_from`]. A refused update leaves
    /// nothing behind, in the document or in the log.
    pub fn apply_update(&mut self, author: &str, bytes: &[u8]) -> Result<Option<(u64, Vec<u8>)>> {
        self.level()?;
        let author = self.require_full(author)?;
        let (store, wave, id) = (self.store, self.wave.as_str(), self.id.as_str());
        let mut owns = |writer: u64| -> Result<bool> {
            Ok(store.writer_owner(wave, id, writer)?.as_deref() == Some(author.as_str()))
        };
        let before = self.document.doc.oplog_vv();
        match self.document.import_from(bytes, &mut owns) {
            Ok(Some(_)) => {}
            Ok(None) => return Ok(None),
            Err(err) => {
                if self.document.tainted {
                    // Drop whatever the engine buffered or applied by
                    // rebuilding the document from the log.
                    self.restore();
                }
                return Err(err);
            }
        }
        // The log keeps the update byte for byte as it was received, so
        // that what the sender made, and may one day sign, is what is kept
        // and passed on. An accepted update was applied whole: one that
        // could not be is refused above. It may repeat changes the log
        // already has, which do no harm when the log is replayed.
        //
        // The document has the change by now. If it cannot be logged, the
        // document must not keep it: a sender who tried again would be
        // told the wave already has it, others would build on it, and the
        // log, which is what lasts, would never hold what they built on.
        let after = self.document.doc.oplog_vv();
        let logged = self
            .document
            .touched(&before, &after)
            .and_then(|touched| self.append(bytes, &author, &touched));
        match logged {
            Ok(seq) => Ok(Some((seq, bytes.to_vec()))),
            Err(err) => {
                self.restore();
                Err(err)
            }
        }
    }

    /// Puts the document back to what the log holds, after a change was
    /// made in it that the log does not have. If that cannot be done now,
    /// the handle refuses to be read or written until it can.
    fn restore(&mut self) {
        match Self::open(self.store, &self.wave, &self.id) {
            Ok(rebuilt) => {
                self.document = rebuilt.document;
                self.seq = rebuilt.seq;
                self.unlogged = false;
            }
            Err(_) => self.unlogged = true,
        }
    }

    /// Makes sure the document holds nothing the log does not, before it
    /// is changed or brought up to date.
    fn level(&mut self) -> Result<()> {
        if self.unlogged {
            self.restore();
        }
        if self.unlogged {
            return Err(WaveError::Unlogged);
        }
        Ok(())
    }

    /// Whether the document holds only what the log does. False after a
    /// change that could not be logged and could not yet be taken back.
    pub fn is_level(&self) -> bool {
        !self.unlogged
    }

    /// The whole document, for a replica to start from.
    pub fn export_snapshot(&self) -> Result<Vec<u8>> {
        if self.unlogged {
            return Err(WaveError::Unlogged);
        }
        self.document.export_snapshot()
    }

    /// What a replica at `version` lacks of this wavelet's document, as one
    /// update, or `None` if it lacks nothing.
    pub fn catch_up(&self, version: &[u8]) -> Result<Option<Vec<u8>>> {
        if self.unlogged {
            return Err(WaveError::Unlogged);
        }
        self.document.catch_up(version)
    }

    /// The last position of the wavelet's change log and the hash of the
    /// entry there: the coordinate for this point in its history.
    pub fn head(&self) -> Result<Head> {
        Ok(self.store.head(&self.wave, &self.id)?)
    }

    /// One blip as it stands now.
    pub fn blip(&self, id: BlipId) -> Result<Blip> {
        self.with_author(self.document.blip(id)?)
    }

    /// Every blip of the conversation, in reading order.
    pub fn all_blips(&self) -> Vec<BlipId> {
        self.document.all_blips()
    }

    /// The log position at which a blip last changed, or `None` if no
    /// change to it is on record.
    pub fn last_modified(&self, blip: BlipId) -> Result<Option<u64>> {
        self.last_modified_by_others(blip, "")
    }

    /// The log position of the last change to a blip made by someone other
    /// than `address`, or `None` if nobody else has changed it.
    pub fn last_modified_by_others(&self, blip: BlipId, address: &str) -> Result<Option<u64>> {
        let blip = blip.to_string();
        let address = address.trim().to_lowercase();
        Ok(self
            .store
            .item_changes(&self.wave, &self.id)?
            .into_iter()
            .filter(|change| change.item == blip && change.author != address)
            .map(|change| change.seq)
            .max())
    }

    /// Works out, by replaying a wavelet's whole log, what the store keeps
    /// as the log grows: for each blip and each author, the position of
    /// that author's last change to it.
    pub fn modified_from_log(store: &Store, wave: &str, id: &str) -> Result<Vec<ItemChange>> {
        let mut document = Document::new();
        let mut last: HashMap<(String, String), u64> = HashMap::new();
        for change in store.changes_after(wave, id, 0)? {
            if change.kind != KIND_UPDATE {
                continue;
            }
            let Some(bytes) = &change.bytes else {
                continue;
            };
            let before = document.doc.oplog_vv();
            document.import(bytes)?;
            let author = change.author.unwrap_or_default();
            for blip in document.touched(&before, &document.doc.oplog_vv())? {
                last.insert((blip.to_string(), author.clone()), change.seq);
            }
        }
        let mut changes: Vec<ItemChange> = last
            .into_iter()
            .map(|((item, author), seq)| ItemChange { item, author, seq })
            .collect();
        changes.sort();
        Ok(changes)
    }

    /// In a participant's own wavelet: records that they have read `blip`
    /// of conversation `conversation` as it stood at log position `seq`.
    pub fn mark_blip_read(
        &mut self,
        owner: &str,
        conversation: &str,
        blip: BlipId,
        seq: u64,
    ) -> Result<bool> {
        let owner = self.write_as(owner)?;
        let moved = self.document.mark_blip_read(conversation, blip, seq)?;
        self.log(&owner)?;
        Ok(moved)
    }

    /// In a participant's own wavelet: records that they have read all of
    /// conversation `conversation` up to log position `seq`.
    pub fn mark_all_read(&mut self, owner: &str, conversation: &str, seq: u64) -> Result<bool> {
        let owner = self.write_as(owner)?;
        let moved = self.document.mark_all_read(conversation, seq)?;
        self.log(&owner)?;
        Ok(moved)
    }

    /// In a participant's own wavelet: the latest position at which they
    /// marked anything of conversation `conversation` read. 0 if never.
    pub fn latest_read_position(&self, conversation: &str) -> u64 {
        self.document.latest_read_position(conversation)
    }

    /// In a participant's own wavelet: the position up to which they have
    /// read `blip` of conversation `conversation`.
    pub fn read_position(&self, conversation: &str, blip: BlipId) -> u64 {
        self.document.read_position(conversation, blip)
    }

    /// One thread as it stands now.
    pub fn thread(&self, id: ThreadId) -> Result<Thread> {
        self.document.thread(id)
    }

    /// The threads that reply to a blip, in the order they were started.
    pub fn threads(&self, blip: BlipId) -> Result<Vec<Thread>> {
        self.document.threads(blip)
    }

    /// The blips of a thread, in order: of the root thread for `None`.
    pub fn blips_in(&self, thread: Option<ThreadId>) -> Result<Vec<Blip>> {
        self.document
            .blips_in(thread)?
            .into_iter()
            .map(|blip| self.with_author(blip))
            .collect()
    }

    /// The blips directly under `parent`, in order: the wave's threads for
    /// `None`, or the replies to a blip.
    pub fn blips_under(&self, parent: Option<BlipId>) -> Result<Vec<Blip>> {
        self.document
            .blips_under(parent)?
            .into_iter()
            .map(|blip| self.with_author(blip))
            .collect()
    }

    /// Fills in a blip's author from the store's record of who its writer
    /// id was issued to.
    fn with_author(&self, mut blip: Blip) -> Result<Blip> {
        blip.author = self.store.writer_owner(&self.wave, &self.id, blip.writer)?;
        Ok(blip)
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

    /// Checks that `address` is a participant who may change the wavelet
    /// and who takes part in it. The store is asked every time, so a
    /// removal or a change of role counts from the next thing they try.
    fn require_full(&self, address: &str) -> Result<String> {
        match self.store.participant_role(&self.wave, &self.id, address)? {
            Some(Role::Full) => Ok(address.trim().to_lowercase()),
            Some(Role::ReadOnly) => Err(WaveError::ReadOnly(address.to_owned())),
            None => Err(WaveError::NotParticipant(address.to_owned())),
        }
    }

    /// Appends what has changed in the document since the last call to the
    /// wave's change log.
    fn log(&mut self, author: &str) -> Result<()> {
        let logged = self.log_change(author);
        if logged.is_err() {
            // The change was made in the document and is not in the log.
            self.restore();
        }
        logged
    }

    fn log_change(&mut self, author: &str) -> Result<()> {
        let before = self.document.synced.clone();
        if let Some(bytes) = self.document.take_update()? {
            let touched = self.document.touched(&before, &self.document.synced)?;
            self.append(&bytes, author, &touched)?;
        }
        Ok(())
    }

    fn append(&mut self, bytes: &[u8], author: &str, touched: &[BlipId]) -> Result<u64> {
        let touches: Vec<String> = touched.iter().map(BlipId::to_string).collect();
        let seq = self.store.append_change(
            &self.wave,
            &self.id,
            &NewChange {
                kind: KIND_UPDATE,
                author: Some(author),
                origin: None,
                engine: ENGINE,
                encoding: ENCODING,
                bytes,
                touches: &touches,
            },
        )?;
        // If nobody else wrote in between, this wave is now level with the
        // log. Otherwise `refresh` picks up the entries it has not seen.
        let level = seq == self.seq + 1;
        if level {
            self.seq = seq;
        }
        // Every so often the document is saved whole, so that opening the
        // wavelet, which the server does for every list of waves and count
        // of unread messages, does not replay its whole log. Whether that
        // works changes nothing about the change, which is logged.
        if level && seq.is_multiple_of(SNAPSHOT_EVERY) {
            let _ = self.document.export_snapshot().and_then(|bytes| {
                Ok(self
                    .store
                    .save_snapshot(&self.wave, &self.id, seq, &bytes)?)
            });
        }
        // The change is logged whatever becomes of the search index, which
        // holds nothing the log does not. If indexing fails the index is
        // left behind for this conversation, which the store can tell, and
        // it is indexed whole at the next change or the next catch-up.
        let _ = self.index_change(seq, level, touched);
        Ok(seq)
    }

    /// Brings the search index up to date with the change just logged at
    /// position `seq`, which touched the blips `touched`.
    fn index_change(&mut self, seq: u64, level: bool, touched: &[BlipId]) -> Result<()> {
        if !self.id.starts_with(CONVERSATION_PREFIX) {
            // Only conversations are searched: never a participant's own
            // data.
            return Ok(());
        }
        // A change that names no blip, such as one to a thread alone, may
        // still have removed or restored blips, so it too is indexed whole.
        if level && !touched.is_empty() {
            let items: Vec<(String, Option<String>)> = touched
                .iter()
                .map(|id| (id.to_string(), self.searchable(*id)))
                .collect();
            // A blip that is gone may have taken others with it, so then,
            // and when the index does not hold the conversation as it
            // stood before this change, the whole of it is indexed.
            let nothing_gone = items.iter().all(|(_, text)| text.is_some());
            if nothing_gone && self.store.index_items(&self.wave, &self.id, seq, &items)? {
                return Ok(());
            }
        }
        self.index_for_search()
    }

    /// The text of a blip that search should find, or `None` for a blip
    /// that is deleted or not there.
    fn searchable(&self, id: BlipId) -> Option<String> {
        self.document
            .blip(id)
            .ok()
            .filter(|blip| !blip.deleted)
            .map(|blip| blip.text)
    }

    /// Indexes the whole conversation for search, as its log stands now,
    /// replacing what the index held for it. Does nothing for a wavelet
    /// that is not a conversation.
    pub fn index_for_search(&mut self) -> Result<()> {
        if !self.id.starts_with(CONVERSATION_PREFIX) {
            return Ok(());
        }
        self.refresh()?;
        let items: Vec<(String, String)> = self
            .document
            .all_blips()
            .into_iter()
            .filter_map(|id| Some((id.to_string(), self.searchable(id)?)))
            .collect();
        // The position recorded is that of the newest change to the
        // document that this handle has seen.
        let seq = self.store.last_update(&self.wave, &self.id, self.seq)?;
        self.store
            .index_wavelet(&self.wave, &self.id, seq, &items)?;
        Ok(())
    }
}

/// Indexes for search every conversation whose text in the index is not
/// that of its newest change, and every title that is not as it is now.
/// Returns how many conversations were indexed. After the index has been
/// deleted or emptied that is all of them: the index holds nothing that
/// this cannot put back from the store.
///
/// A conversation that cannot be read does not stop the others being
/// indexed: they all are, and then the first such failure is returned.
pub fn catch_up_search_index(store: &Store) -> Result<usize> {
    store.prune_search_index()?;
    store.index_titles()?;
    let behind = store.search_index_behind()?;
    let mut failed = None;
    let mut indexed = 0;
    for (wave, wavelet) in &behind {
        let done = Wavelet::open(store, wave, wavelet).and_then(|mut it| it.index_for_search());
        match done {
            Ok(()) => indexed += 1,
            Err(err) => failed = failed.or(Some(err)),
        }
    }
    match failed {
        None => Ok(indexed),
        Some(err) => Err(err),
    }
}

/// Empties the search index and builds it again from the store. Returns
/// how many conversations were indexed.
pub fn rebuild_search_index(store: &Store) -> Result<usize> {
    store.clear_search_index()?;
    catch_up_search_index(store)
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

    /// A participant's own replica of a wavelet, as a client would hold it:
    /// started from a snapshot, writing under an id issued to them.
    fn replica(wavelet: &Wavelet<'_>, address: &str) -> Document {
        let mut document = Document::from_snapshot(&wavelet.export_snapshot().unwrap()).unwrap();
        document
            .set_writer(wavelet.issue_writer(address).unwrap())
            .unwrap();
        document
    }

    /// Where the thread a blip is in is anchored in the text of the blip
    /// it replies to, if it is an inline thread.
    fn anchor_of(wavelet: &Wavelet<'_>, blip: BlipId) -> Option<usize> {
        let thread = wavelet.blip(blip).unwrap().thread?;
        wavelet.thread(thread).unwrap().anchor
    }

    /// A new wave's main conversation, with Ada and Bob taking part.
    fn wave(store: &Store) -> Wavelet<'_> {
        let mut root = Wave::create(store, "Trip plan", ADA)
            .unwrap()
            .root()
            .unwrap();
        root.add_participant(ADA, BOB).unwrap();
        root
    }

    #[test]
    fn participants_start_with_the_creator_and_can_be_added() {
        let store = store();
        let mut wave = Wave::create(&store, "Trip plan", "Ada@Example.org")
            .unwrap()
            .root()
            .unwrap();
        assert_eq!(wave.participants().unwrap(), [ADA]);

        assert!(wave.add_participant(ADA, "Bob@example.org").unwrap());
        assert!(!wave.add_participant(ADA, BOB).unwrap());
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
        assert_eq!(inline_blip.author.as_deref(), Some(BOB));
        assert_eq!(anchor_of(&wave, inline), Some(5));
        assert_eq!(anchor_of(&wave, after), None);
        assert_eq!(wave.blip(blip).unwrap().parent, None);

        // Text typed before the anchor pushes it along; text after does not.
        wave.edit_blip(blip, ADA, 0, 0, "Oh, ").unwrap();
        wave.edit_blip(blip, ADA, 15, 0, "!").unwrap();
        assert_eq!(wave.blip(blip).unwrap().text, "Oh, Hello world!");
        assert_eq!(anchor_of(&wave, inline), Some(9));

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
        assert_eq!(anchor_of(&wave, at_end), Some(2));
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
            7
        );

        let replayed = Wavelet::replay(&store, &the_wave(&store), ROOT_WAVELET).unwrap();
        assert_eq!(replayed.content(), live.content());
        assert_eq!(replayed.seq(), 7);

        let threads = replayed.blips_under(None).unwrap();
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0].text, "Where on earth shall we go?");
        assert_eq!(threads[1].text, "And when?");
        let replies = replayed.blips_under(Some(threads[0].id)).unwrap();
        assert_eq!(anchor_of(&replayed, replies[0].id), Some(14));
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
        assert_eq!(ada.seq(), 6);
    }

    #[test]
    fn snapshot_plus_later_changes_equals_a_full_replay() {
        let store = store();
        let mut live = busy_wave(&store);
        assert_eq!(live.snapshot().unwrap(), 7);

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
            7
        );
        assert_eq!(
            store
                .changes_after(&the_wave(&store), ROOT_WAVELET, 5)
                .unwrap()
                .len(),
            4
        );

        let opened = Wavelet::open(&store, &the_wave(&store), ROOT_WAVELET).unwrap();
        let replayed = Wavelet::replay(&store, &the_wave(&store), ROOT_WAVELET).unwrap();
        assert_eq!(opened.content(), replayed.content());
        assert_eq!(opened.content(), live.content());
        assert_eq!(opened.seq(), 9);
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
        assert_eq!(bob.snapshot().unwrap(), 4);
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
        assert_eq!(opened.seq(), 2);
        assert!(matches!(
            Wavelet::open(&store, "example.org/w+none", ROOT_WAVELET),
            Err(WaveError::Store(StoreError::UnknownWave(_)))
        ));
    }

    #[test]
    fn replicas_exchange_updates_without_echo() {
        let mut ada = Document::new();
        let blip = ada.add_blip("Plan").unwrap();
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

    /// Holds a store's file so that nothing can be written to it, as another
    /// process in the middle of a long write would, until dropped.
    fn locked(path: &std::path::Path) -> rusqlite::Connection {
        let other = rusqlite::Connection::open(path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        other
    }

    #[test]
    fn a_change_that_cannot_be_logged_is_not_kept() {
        // A store in a file, which something else can hold locked.
        let path =
            std::env::temp_dir().join(format!("toskr-wave-unlogged-{}.sqlite", std::process::id()));
        let cleanup = || {
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(Store::search_index_path(&path));
        };
        cleanup();
        let store = Store::open(&path, "example.org").unwrap();
        store.create_account(ADA, "Ada", "correct horse").unwrap();
        store.create_account(BOB, "Bob", "correct horse").unwrap();
        // The handle a server keeps for as long as the wave is open.
        let mut live = Wave::create(&store, "Plans", ADA).unwrap().root().unwrap();
        live.add_participant(ADA, BOB).unwrap();
        let wave_id = live.wave_id().to_owned();
        let first = live.add_blip(ADA, "Before").unwrap();
        let head = live.head().unwrap().seq;

        let mut ada = replica(&live, ADA);
        ada.add_blip("Written while the store was busy").unwrap();
        let update = ada.take_update().unwrap().unwrap();

        // The store cannot be written to: the update is refused, and the
        // wave is as it was, in the log and in the live document.
        let lock = locked(&path);
        assert!(matches!(
            live.apply_update(ADA, &update),
            Err(WaveError::Store(_))
        ));
        drop(lock);
        assert!(live.is_level());
        assert_eq!(live.head().unwrap().seq, head);
        assert_eq!(live.all_blips(), [first]);

        // So when the sender tries again it is taken, not answered "the
        // wave already has that".
        let (seq, _) = live.apply_update(ADA, &update).unwrap().unwrap();
        assert_eq!(seq, head + 1);
        assert_eq!(live.all_blips().len(), 2);

        // Others build on it, and the wave still opens from the store.
        let mut bob = replica(&live, BOB);
        let written = bob.all_blips()[1];
        bob.reply(written, "A reply to it").unwrap();
        live.apply_update(BOB, &bob.take_update().unwrap().unwrap())
            .unwrap()
            .unwrap();
        let reopened = Wavelet::open(&store, &wave_id, ROOT_WAVELET).unwrap();
        assert_eq!(reopened.all_blips().len(), 3);
        assert_eq!(reopened.content(), live.content());

        // The same holds for a change the server makes itself.
        let lock = locked(&path);
        assert!(matches!(
            live.add_blip(ADA, "Not kept"),
            Err(WaveError::Store(_))
        ));
        drop(lock);
        assert!(live.is_level());
        assert_eq!(live.all_blips().len(), 3);
        live.add_blip(ADA, "Kept").unwrap();
        let reopened = Wavelet::open(&store, &wave_id, ROOT_WAVELET).unwrap();
        assert_eq!(reopened.content(), live.content());
        drop(reopened);
        drop(live);
        drop(store);
        cleanup();
    }

    #[test]
    fn change_log_replay_includes_updates_from_replicas() {
        let store = store();
        let mut wave = wave(&store);
        let blip = wave.add_blip(ADA, "Plan").unwrap();

        let mut bob = replica(&wave, BOB);
        bob.edit_blip(blip, 4, 0, " B").unwrap();
        bob.reply(blip, "Agreed").unwrap();
        let update = bob.take_update().unwrap().unwrap();

        let (seq, applied) = wave.apply_update(BOB, &update).unwrap().unwrap();
        assert_eq!(seq, 4);
        assert!(!applied.is_empty());
        // The same update again holds nothing new and is not logged twice.
        assert!(wave.apply_update(BOB, &update).unwrap().is_none());
        assert_eq!(
            store
                .changes_after(&the_wave(&store), ROOT_WAVELET, 0)
                .unwrap()
                .len(),
            4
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
            4
        );
    }

    #[test]
    fn missing_dependencies_are_not_swallowed() {
        let store = store();
        let mut wave = wave(&store);
        let blip = wave.add_blip(ADA, "Plan").unwrap();

        // Bob makes two changes on his replica. The second builds on the first.
        let mut bob = replica(&wave, BOB);
        bob.edit_blip(blip, 4, 0, " B").unwrap();
        let first = bob.take_update().unwrap().unwrap();
        bob.reply(blip, "Agreed").unwrap();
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
            3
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
        let blip = ada.add_blip("Plan").unwrap();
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
        root.add_participant(ADA, BOB).unwrap();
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
        assert_eq!(root.seq(), 4);
        assert_eq!(private.seq(), 2);
        assert_eq!(
            store
                .changes_after(wave.id(), ROOT_WAVELET, 0)
                .unwrap()
                .len(),
            4
        );
        assert_eq!(
            store
                .changes_after(wave.id(), private.id(), 0)
                .unwrap()
                .len(),
            2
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
        wave.root().unwrap().add_participant(ADA, BOB).unwrap();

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

    #[test]
    fn authorship_is_the_owner_of_the_writer_that_created_the_blip() {
        let store = store();
        let mut wave = wave(&store);
        let blip = wave.add_blip(ADA, "Plan").unwrap();

        let mut bob = replica(&wave, BOB);
        let bob_writer = bob.writer();
        let reply = bob.reply(blip, "Agreed").unwrap();
        // Bob edits Ada's blip. That does not make it his.
        bob.edit_blip(blip, 4, 0, " B").unwrap();
        let update = bob.take_update().unwrap().unwrap();
        wave.apply_update(BOB, &update).unwrap().unwrap();

        let by_ada = wave.blip(blip).unwrap();
        let by_bob = wave.blip(reply).unwrap();
        assert_eq!(by_ada.text, "Plan B");
        assert_eq!(by_ada.author.as_deref(), Some(ADA));
        assert_eq!(by_bob.author.as_deref(), Some(BOB));
        assert_eq!(by_bob.writer, bob_writer);
        assert_ne!(by_ada.writer, bob_writer);
        assert_eq!(
            store
                .writer_owner(wave.wave_id(), ROOT_WAVELET, by_ada.writer)
                .unwrap()
                .as_deref(),
            Some(ADA)
        );
        let mut authors = wave.authors().unwrap();
        authors.sort();
        let mut expected = vec![
            (by_ada.writer, ADA.to_owned()),
            (bob_writer, BOB.to_owned()),
        ];
        expected.sort();
        assert_eq!(authors, expected);

        // The same answer after rebuilding from the log.
        let replayed = Wavelet::replay(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        assert_eq!(replayed.blip(reply).unwrap(), by_bob);
        assert_eq!(replayed.blip(blip).unwrap(), by_ada);

        // A replica without a store knows the writer, and the author once
        // it has been told whose writer that is.
        assert_eq!(bob.blip(blip).unwrap().writer, by_ada.writer);
        assert_eq!(bob.blip(blip).unwrap().author, None);
        bob.learn_writer(by_ada.writer, ADA);
        assert_eq!(bob.blip(blip).unwrap().author.as_deref(), Some(ADA));
    }

    #[test]
    fn authorship_ignores_a_forged_or_overwritten_author_field() {
        let store = store();
        let mut wave = wave(&store);
        let blip = wave.add_blip(ADA, "Plan").unwrap();

        let mut bob = replica(&wave, BOB);
        let forged = bob.add_blip("Ada said this, honest").unwrap();
        // Bob writes an author field into his own blip, naming Ada, and one
        // into Ada's blip, naming himself.
        let tree = bob.tree();
        tree.get_meta(forged.0)
            .unwrap()
            .insert("author", ADA)
            .unwrap();
        tree.get_meta(blip.0)
            .unwrap()
            .insert("author", BOB)
            .unwrap();
        let update = bob.take_update().unwrap().unwrap();
        wave.apply_update(BOB, &update).unwrap().unwrap();

        assert_eq!(wave.blip(forged).unwrap().author.as_deref(), Some(BOB));
        assert_eq!(wave.blip(blip).unwrap().author.as_deref(), Some(ADA));
        let replayed = Wavelet::replay(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        assert_eq!(replayed.blip(forged).unwrap().author.as_deref(), Some(BOB));
        assert_eq!(replayed.blip(blip).unwrap().author.as_deref(), Some(ADA));
    }

    #[test]
    fn authorship_cannot_be_taken_by_writing_under_someone_elses_id() {
        let store = store();
        let mut wave = wave(&store);
        let blip = wave.add_blip(ADA, "Plan").unwrap();
        let ada_writer = wave.blip(blip).unwrap().writer;
        let before = wave.content();

        // Bob writes under an id nobody was issued, under one issued to Ada
        // for this wavelet, and under one issued to himself for another.
        let unissued = Document::from_snapshot(&wave.export_snapshot().unwrap()).unwrap();
        let mut as_ada = Document::from_snapshot(&wave.export_snapshot().unwrap()).unwrap();
        as_ada.set_writer(wave.issue_writer(ADA).unwrap()).unwrap();
        let other = Wave::open(&store, wave.wave_id())
            .unwrap()
            .new_conversation(BOB)
            .unwrap();
        let mut elsewhere = Document::from_snapshot(&wave.export_snapshot().unwrap()).unwrap();
        elsewhere
            .set_writer(other.issue_writer(BOB).unwrap())
            .unwrap();
        for mut document in [unissued, as_ada, elsewhere] {
            let writer = document.writer();
            assert_ne!(writer, ada_writer);
            document.reply(blip, "Agreed").unwrap();
            let update = document.take_update().unwrap().unwrap();
            match wave.apply_update(BOB, &update) {
                Err(WaveError::UnownedWriter { writer: refused }) => assert_eq!(refused, writer),
                other => panic!("expected the writer to be refused, got {other:?}"),
            }
        }
        assert_eq!(wave.content(), before);
        assert_eq!(wave.seq(), 3);
        assert_eq!(
            store
                .changes_after(wave.wave_id(), ROOT_WAVELET, 0)
                .unwrap()
                .len(),
            3
        );

        // An update may repeat changes the wavelet already holds, whoever
        // made them: Bob sends the whole document back with his reply.
        let bob = replica(&wave, BOB);
        bob.reply(blip, "Agreed").unwrap();
        let everything = bob.updates_since(&Document::new().version()).unwrap();
        assert!(wave.apply_update(BOB, &everything).unwrap().is_some());
        assert_eq!(wave.blips_under(Some(blip)).unwrap().len(), 1);
    }

    /// An update, made to be sent by the owner of `writer`, that moves a
    /// blip nobody created. The blip's id is `counter` under `victim`.
    fn conjured_blip(wavelet: &Wavelet<'_>, writer: u64, victim: u64, counter: i32) -> Vec<u8> {
        // An honest blip made under `writer`, as JSON.
        let honest = LoroDoc::new();
        honest.set_peer_id(writer).unwrap();
        let tree = honest.get_tree(BLIPS);
        tree.enable_fractional_index(0);
        let node = tree.create(TreeParentId::Root).unwrap();
        let body = tree
            .get_meta(node)
            .unwrap()
            .insert_container(TEXT, LoroText::new())
            .unwrap();
        body.insert(0, "Ada said this, honest").unwrap();
        honest.commit();
        let json = honest
            .export_json_updates_without_peer_compression(&VersionVector::new(), &honest.oplog_vv())
            .unwrap();
        let json = serde_json::to_string(&json).unwrap();
        // Turn the creation into a move of a blip with the victim's id.
        let create = format!(r#""type":"create","target":"0@{writer}""#);
        let conjure = format!(r#""type":"move","target":"{counter}@{victim}""#);
        assert!(json.contains(&create), "{json}");
        let json = json.replace(&create, &conjure).replace(
            &format!("cid:0@{writer}:Map"),
            &format!("cid:{counter}@{victim}:Map"),
        );

        let forger = LoroDoc::new();
        forger.import(&wavelet.export_snapshot().unwrap()).unwrap();
        let before = forger.oplog_vv();
        forger.import_json_updates(json.as_str()).unwrap();
        forger.export(ExportMode::updates(&before)).unwrap()
    }

    #[test]
    fn a_long_wavelet_is_opened_from_a_snapshot_not_its_whole_log() {
        let store = store();
        let mut live = wave(&store);
        let wave_id = live.wave_id().to_owned();
        let blip = live.add_blip(ADA, "").unwrap();
        assert!(
            store
                .latest_snapshot(&wave_id, ROOT_WAVELET)
                .unwrap()
                .is_none()
        );
        // Changes made here and changes from a replica, past two snapshots.
        let mut bob = replica(&live, BOB);
        let mut typed = 0;
        while live.head().unwrap().seq < 2 * SNAPSHOT_EVERY + 5 {
            if typed % 2 == 0 {
                live.edit_blip(blip, ADA, typed, 0, "a").unwrap();
            } else {
                bob.import(&live.catch_up(&bob.version()).unwrap().unwrap())
                    .unwrap();
                bob.edit_blip(blip, typed, 0, "b").unwrap();
                live.apply_update(BOB, &bob.take_update().unwrap().unwrap())
                    .unwrap();
            }
            typed += 1;
        }
        // One snapshot is kept, the newest, at the last multiple passed.
        let snapshot = store
            .latest_snapshot(&wave_id, ROOT_WAVELET)
            .unwrap()
            .unwrap();
        assert_eq!(snapshot.seq, 2 * SNAPSHOT_EVERY);
        // Opened from it and the few entries after, the wavelet is what the
        // live one is and what replaying the whole log gives.
        let opened = Wavelet::open(&store, &wave_id, ROOT_WAVELET).unwrap();
        assert_eq!(opened.seq(), live.seq());
        assert_eq!(opened.content(), live.content());
        let replayed = Wavelet::at(&store, &wave_id, ROOT_WAVELET, live.seq()).unwrap();
        assert_eq!(
            replayed.blip(blip).unwrap().text,
            opened.blip(blip).unwrap().text
        );
        // And goes on taking changes.
        let mut opened = opened;
        opened.edit_blip(blip, ADA, 0, 0, "Start: ").unwrap();
        let again = Wavelet::open(&store, &wave_id, ROOT_WAVELET).unwrap();
        assert_eq!(again.content(), opened.content());
    }

    #[test]
    fn a_snapshot_that_will_not_load_does_not_close_a_wave_whose_log_is_whole() {
        let store = store();
        let mut live = wave(&store);
        let wave_id = live.wave_id().to_owned();
        let blip = live.add_blip(ADA, "Kept in the log").unwrap();
        let seq = live.snapshot().unwrap();
        live.edit_blip(blip, ADA, 0, 0, "Still: ").unwrap();
        // The snapshot is damaged: one bit, then all of it.
        let good = store
            .latest_snapshot(&wave_id, ROOT_WAVELET)
            .unwrap()
            .unwrap();
        let mut flipped = good.bytes.clone();
        let middle = flipped.len() / 2;
        flipped[middle] ^= 1;
        for damaged in [flipped, b"not a snapshot".to_vec()] {
            store
                .save_snapshot(&wave_id, ROOT_WAVELET, seq, &damaged)
                .unwrap();
            let opened = Wavelet::open(&store, &wave_id, ROOT_WAVELET).unwrap();
            assert_eq!(opened.content(), live.content());
            assert_eq!(opened.seq(), live.seq());
            // And the snapshot has been replaced by one that loads.
            let replaced = store
                .latest_snapshot(&wave_id, ROOT_WAVELET)
                .unwrap()
                .unwrap();
            assert_eq!(replaced.seq, live.seq());
            assert_ne!(replaced.bytes, damaged);
            let again = Wavelet::open(&store, &wave_id, ROOT_WAVELET).unwrap();
            assert_eq!(again.content(), live.content());
        }
        // A snapshot of some other document, which loads but which the log
        // after it does not fit, is passed over the same way.
        let other = Wave::create(&store, "Other", ADA).unwrap().root().unwrap();
        let foreign = other.export_snapshot().unwrap();
        live.edit_blip(blip, ADA, 0, 0, "And ").unwrap();
        store
            .save_snapshot(&wave_id, ROOT_WAVELET, live.seq() - 1, &foreign)
            .unwrap();
        let opened = Wavelet::open(&store, &wave_id, ROOT_WAVELET).unwrap();
        assert_eq!(opened.content(), live.content());
    }

    #[test]
    fn a_snapshot_is_not_taken_as_an_update() {
        let store = store();
        let mut wave = wave(&store);
        wave.add_blip(ADA, "Plan").unwrap();
        let before = wave.content();
        let head = wave.head().unwrap().seq;
        let mut bob = replica(&wave, BOB);
        bob.add_blip("Bob's own").unwrap();
        let frontiers = bob.doc.oplog_frontiers();
        for mode in [
            ExportMode::Snapshot,
            ExportMode::shallow_snapshot(&frontiers),
            ExportMode::state_only(Some(&frontiers)),
        ] {
            let snapshot = bob.doc.export(mode).unwrap();
            assert!(matches!(
                wave.apply_update(BOB, &snapshot),
                Err(WaveError::Document(_))
            ));
        }
        assert_eq!(wave.content(), before);
        assert_eq!(wave.head().unwrap().seq, head);
        // The same change as an update is taken.
        let update = bob.take_update().unwrap().unwrap();
        assert!(wave.apply_update(BOB, &update).unwrap().is_some());
    }

    #[test]
    fn authorship_cannot_be_forged_by_moving_a_blip_that_was_never_created() {
        let store = store();
        let mut wave = wave(&store);
        let blip = wave.add_blip(ADA, "Plan").unwrap();
        let ada_writer = wave.blip(blip).unwrap().writer;
        let bob_writer = wave.issue_writer(BOB).unwrap();
        let before = wave.content();

        // Two ids to steal: one Ada's writer has not reached yet, and one it
        // has used for something that is not the creation of a blip.
        for counter in [40, 1] {
            let update = conjured_blip(&wave, bob_writer, ada_writer, counter);

            // Without the check, the forgery works: a replica that takes
            // the update in shows a second blip under Ada's writer id.
            let mut gullible = Document::from_snapshot(&wave.export_snapshot().unwrap()).unwrap();
            gullible.import(&update).unwrap().unwrap();
            let shown = gullible.blips_under(None).unwrap();
            assert_eq!(shown.len(), 2, "counter {counter}");
            assert!(shown.iter().all(|blip| blip.writer == ada_writer));

            match wave.apply_update(BOB, &update) {
                Err(WaveError::Forged(_)) => {}
                other => panic!("expected the forgery to be refused, got {other:?}"),
            }
            // Nothing of it is left, in the document or the log.
            assert_eq!(wave.content(), before, "counter {counter}");
            assert_eq!(wave.blips_under(None).unwrap().len(), 1);
            assert_eq!(wave.seq(), 3);
            let replayed = Wavelet::replay(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
            assert_eq!(replayed.content(), before);
        }

        // The wavelet still works afterwards, for Bob too.
        let mut bob = replica(&wave, BOB);
        let reply = bob.reply(blip, "Agreed").unwrap();
        let update = bob.take_update().unwrap().unwrap();
        wave.apply_update(BOB, &update).unwrap().unwrap();
        assert_eq!(wave.blip(reply).unwrap().author.as_deref(), Some(BOB));
        wave.add_blip(ADA, "Second thread").unwrap();
        assert_eq!(wave.blips_under(None).unwrap().len(), 2);
    }

    fn now() -> i64 {
        let elapsed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        i64::try_from(elapsed.as_secs()).unwrap()
    }

    #[test]
    fn change_timestamps_are_recorded_and_agree_on_every_replica() {
        let store = store();
        let mut wave = wave(&store);
        let started = now();
        let blip = wave.add_blip(ADA, "Plan").unwrap();
        let made = wave.blip(blip).unwrap().created_at;
        // The engine rounds to the nearest second.
        assert!((started..=now() + 1).contains(&made), "{made}");

        // Bob's replica makes two blips at times of his clock's choosing,
        // long apart, and sends them in one update. A change is never
        // dated before the changes it builds on, so these are after Ada's.
        let (early, late_time) = (made + 1_000, made + 10_000);
        let mut bob = replica(&wave, BOB);
        let first = bob.reply(blip, "Agreed").unwrap();
        bob.doc.set_next_commit_timestamp(early);
        bob.doc.commit();
        let second = bob.add_blip("Second thread").unwrap();
        bob.doc.set_next_commit_timestamp(late_time);
        let update = bob.take_update().unwrap().unwrap();
        let (_, applied) = wave.apply_update(BOB, &update).unwrap().unwrap();

        let mut ada = Document::from_snapshot(&bob.export_snapshot().unwrap()).unwrap();
        // A replica that starts later, from the server's snapshot.
        let late = Document::from_snapshot(&wave.export_snapshot().unwrap()).unwrap();
        ada.import(&applied).unwrap();
        let replayed = Wavelet::replay(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        let times = |blip: BlipId| {
            [
                bob.blip(blip).unwrap().created_at,
                ada.blip(blip).unwrap().created_at,
                late.blip(blip).unwrap().created_at,
                wave.blip(blip).unwrap().created_at,
                replayed.blip(blip).unwrap().created_at,
            ]
        };
        assert_eq!(times(first), [early; 5]);
        assert_eq!(times(second), [late_time; 5]);
        assert_eq!(times(blip), [made; 5]);
    }

    #[test]
    fn log_keeps_received_bytes_and_replay_equals_the_live_document() {
        let store = store();
        let mut wave = wave(&store);
        let blip = wave.add_blip(ADA, "Plan").unwrap();

        // Bob sends a plain update, then one that repeats everything the
        // wavelet already has along with something new.
        let mut bob = replica(&wave, BOB);
        bob.reply(blip, "Agreed").unwrap();
        let first = bob.take_update().unwrap().unwrap();
        let (seq, passed_on) = wave.apply_update(BOB, &first).unwrap().unwrap();
        assert_eq!(seq, 4);
        assert_eq!(passed_on, first);

        bob.edit_blip(blip, 4, 0, " B").unwrap();
        let second = bob.updates_since(&Document::new().version()).unwrap();
        assert!(second.len() > first.len());
        let (seq, passed_on) = wave.apply_update(BOB, &second).unwrap().unwrap();
        assert_eq!(seq, 5);
        assert_eq!(passed_on, second);

        // The log holds exactly the bytes that were sent, and says who sent
        // them, from where, and how to read them.
        let log = store
            .changes_after(wave.wave_id(), ROOT_WAVELET, 0)
            .unwrap();
        // (The log starts with the adding of Ada and of Bob.)
        assert_eq!(log.len(), 5);
        assert_eq!(log[3].bytes.as_deref(), Some(first.as_slice()));
        assert_eq!(log[4].bytes.as_deref(), Some(second.as_slice()));
        for (change, author) in log[2..].iter().zip([ADA, BOB, BOB]) {
            assert_eq!(change.kind, KIND_UPDATE);
            assert_eq!(change.author.as_deref(), Some(author));
            assert_eq!(change.origin, store.domain());
            assert_eq!(
                (change.engine.as_str(), change.encoding),
                (ENGINE, ENCODING)
            );
        }
        let verified = store.verify_log(wave.wave_id(), ROOT_WAVELET).unwrap();
        assert_eq!(verified.head.seq, 5);
        assert_eq!(verified.head.hash, log[4].hash);

        // An update that brings nothing new is not logged.
        assert!(wave.apply_update(BOB, &second).unwrap().is_none());
        assert_eq!(
            store.head(wave.wave_id(), ROOT_WAVELET).unwrap(),
            verified.head
        );

        // Replaying the log gives the live document, and so does a replica
        // fed the logged bytes in order.
        let replayed = Wavelet::replay(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        assert_eq!(replayed.content(), wave.content());
        assert_eq!(replayed.blip(blip).unwrap().text, "Plan B");
        let mut fed = Document::new();
        for change in log.iter().filter(|change| change.kind == KIND_UPDATE) {
            fed.import(change.bytes.as_deref().unwrap()).unwrap();
        }
        assert_eq!(fed.content(), wave.content());
        assert_eq!(fed.content(), bob.content());
    }

    #[test]
    fn membership_history_is_rebuilt_from_the_log_at_any_position() {
        const ZED: &str = "zed@elsewhere.example";
        let store = store();
        // Position 1: creating the wave adds Ada, by herself.
        let wave_handle = Wave::create(&store, "Trip plan", ADA).unwrap();
        let mut wave = wave_handle.root().unwrap();
        assert_eq!(wave.seq(), 1);
        let blip = wave.add_blip(ADA, "Plan").unwrap(); // 2
        assert!(wave.add_participant(ADA, BOB).unwrap()); // 3
        // The wavelet keeps level with the log across a membership entry.
        assert_eq!(wave.seq(), 3);
        let mut bob = replica(&wave, BOB);
        bob.reply(blip, "Agreed").unwrap();
        let update = bob.take_update().unwrap().unwrap();
        assert_eq!(wave.apply_update(BOB, &update).unwrap().unwrap().0, 4);
        assert!(wave.add_participant(BOB, ZED).unwrap()); // 5
        assert!(!wave.add_participant(ADA, ZED).unwrap());
        wave.edit_blip(blip, ADA, 4, 0, " B").unwrap(); // 6
        assert_eq!(wave.seq(), 6);

        // Who was there at each position, from the log alone.
        let all = [ADA, BOB, ZED];
        for (seq, expected) in [
            (0, &all[..0]),
            (1, &all[..1]),
            (2, &all[..1]),
            (3, &all[..2]),
            (4, &all[..2]),
            (5, &all[..]),
            (6, &all[..]),
        ] {
            assert_eq!(wave.participants_at(seq).unwrap(), expected, "at {seq}");
        }
        // The log says who added whom.
        let added: Vec<(u64, String, String)> = store
            .changes_after(wave.wave_id(), ROOT_WAVELET, 0)
            .unwrap()
            .into_iter()
            .filter(|change| change.kind == toskr_store::KIND_ADD_PARTICIPANT)
            .map(|change| {
                (
                    change.seq,
                    change.author.unwrap(),
                    String::from_utf8(change.bytes.unwrap()).unwrap(),
                )
            })
            .collect();
        assert_eq!(
            added,
            [
                (1, ADA.to_owned(), ADA.to_owned()),
                (3, ADA.to_owned(), BOB.to_owned()),
                (5, BOB.to_owned(), ZED.to_owned()),
            ]
        );
        store.verify_log(wave.wave_id(), ROOT_WAVELET).unwrap();

        // Only a participant can add one, and nothing is logged otherwise.
        assert!(matches!(
            wave.add_participant("eve@example.org", "eve@example.org"),
            Err(WaveError::NotParticipant(_))
        ));
        assert_eq!(store.head(wave.wave_id(), ROOT_WAVELET).unwrap().seq, 6);

        // A replay of the log gives the current list and the same document,
        // and so does rebuilding the kept list from the log.
        let replayed = Wavelet::replay(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        assert_eq!(replayed.seq(), 6);
        assert_eq!(replayed.participants().unwrap(), all);
        assert_eq!(
            replayed.participants().unwrap(),
            wave.participants_at(6).unwrap()
        );
        assert_eq!(replayed.content(), wave.content());
        assert!(
            store
                .rebuild_participants(wave.wave_id(), ROOT_WAVELET)
                .unwrap()
        );

        // A handle opened earlier catches up over both kinds of entry.
        let mut early = Wavelet::open(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        wave.add_participant(ADA, "eve@example.org").unwrap(); // 7
        wave.add_blip(ADA, "Second thread").unwrap(); // 8
        early.refresh().unwrap();
        assert_eq!(early.seq(), 8);
        assert_eq!(early.content(), wave.content());
        assert_eq!(early.participants().unwrap().len(), 4);

        // A further conversation has its own history.
        let private = wave_handle.new_conversation(BOB).unwrap();
        assert_eq!(private.participants_at(0).unwrap(), [""; 0]);
        assert_eq!(private.participants_at(1).unwrap(), [BOB]);
        assert_eq!(private.participants().unwrap(), [BOB]);
    }

    /// A blip's threads as lists of blip ids.
    fn shape(wavelet: &Wavelet<'_>, blip: BlipId) -> Vec<Vec<BlipId>> {
        wavelet
            .threads(blip)
            .unwrap()
            .into_iter()
            .map(|thread| thread.blips)
            .collect()
    }

    #[test]
    fn thread_entity_one_thread_of_two_differs_from_two_threads_of_one() {
        let store = store();
        let mut wave = wave(&store);
        let one = wave.add_blip(ADA, "One thread, two replies").unwrap();
        let two = wave.add_blip(ADA, "Two threads, one reply each").unwrap();

        // Under the first blip: a reply, and a blip continuing that reply.
        let first = wave.reply(one, BOB, "b").unwrap();
        let thread = wave.blip(first).unwrap().thread.unwrap();
        let second = wave.continue_thread(thread, ADA, "c").unwrap();
        // Under the second: two separate replies.
        let left = wave.reply(two, BOB, "b").unwrap();
        let right = wave.reply(two, ADA, "c").unwrap();

        assert_eq!(shape(&wave, one), [vec![first, second]]);
        assert_eq!(shape(&wave, two), [vec![left], vec![right]]);
        // Counting replies alone cannot tell them apart; the threads can.
        assert_eq!(wave.blips_under(Some(one)).unwrap().len(), 2);
        assert_eq!(wave.blips_under(Some(two)).unwrap().len(), 2);
        assert_eq!(wave.threads(one).unwrap().len(), 1);
        assert_eq!(wave.threads(two).unwrap().len(), 2);

        // Each blip knows its thread and the blip that thread replies to.
        let in_thread = |blip| {
            let blip = wave.blip(blip).unwrap();
            (blip.thread, blip.parent)
        };
        assert_eq!(in_thread(first), (Some(thread), Some(one)));
        assert_eq!(in_thread(second), (Some(thread), Some(one)));
        let (left_thread, right_thread) = (in_thread(left).0, in_thread(right).0);
        assert_ne!(left_thread, right_thread);
        assert_eq!(in_thread(right), (right_thread, Some(two)));
        // The top-level blips form the root thread, which has no id.
        assert_eq!(in_thread(one), (None, None));
        let root: Vec<BlipId> = wave
            .blips_in(None)
            .unwrap()
            .into_iter()
            .map(|blip| blip.id)
            .collect();
        assert_eq!(root, [one, two]);

        // A thread has a stable id that can be written down and read back.
        let described = wave.thread(thread).unwrap();
        assert_eq!((described.id, described.blip), (thread, one));
        assert_eq!(described.blips, [first, second]);
        assert_eq!(thread.to_string().parse::<ThreadId>().unwrap(), thread);
        assert!(matches!(
            "nonsense".parse::<ThreadId>(),
            Err(WaveError::UnknownThread(_))
        ));

        // Both shapes, and the thread ids, survive a replay of the log and
        // reach a replica.
        let replayed = Wavelet::replay(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        assert_eq!(shape(&replayed, one), [vec![first, second]]);
        assert_eq!(shape(&replayed, two), [vec![left], vec![right]]);
        assert_eq!(replayed.threads(one).unwrap(), wave.threads(one).unwrap());
        assert_eq!(replayed.threads(two).unwrap(), wave.threads(two).unwrap());
        assert_eq!(replayed.content(), wave.content());
        let bob = replica(&wave, BOB);
        assert_eq!(bob.threads(one).unwrap(), wave.threads(one).unwrap());
        assert_eq!(bob.threads(two).unwrap(), wave.threads(two).unwrap());
    }

    #[test]
    fn continue_thread_or_start_a_new_one_and_order_is_kept() {
        let store = store();
        let mut wave = wave(&store);
        let top = wave.add_blip(ADA, "Plan").unwrap();

        // A reply starts a thread; three more blips continue it, in order.
        let a = wave.reply(top, BOB, "a").unwrap();
        let thread = wave.blip(a).unwrap().thread.unwrap();
        let b = wave.continue_thread(thread, ADA, "b").unwrap();
        // A new thread started in between does not disturb the first.
        let other = wave.reply(top, ADA, "another reply").unwrap();
        let c = wave.continue_thread(thread, BOB, "c").unwrap();
        let d = wave.continue_thread(thread, ADA, "d").unwrap();
        assert_eq!(shape(&wave, top), [vec![a, b, c, d], vec![other]]);
        let texts: Vec<String> = wave
            .blips_in(Some(thread))
            .unwrap()
            .into_iter()
            .map(|blip| blip.text)
            .collect();
        assert_eq!(texts, ["a", "b", "c", "d"]);
        assert_eq!(wave.blip(c).unwrap().author.as_deref(), Some(BOB));

        // Threads nest: a blip inside a thread can be replied to, and that
        // reply's thread continued.
        let deep = wave.reply(b, BOB, "about b").unwrap();
        let deep_thread = wave.blip(deep).unwrap().thread.unwrap();
        let deeper = wave
            .continue_thread(deep_thread, ADA, "more about b")
            .unwrap();
        assert_eq!(shape(&wave, b), [vec![deep, deeper]]);
        assert_eq!(wave.blip(deeper).unwrap().parent, Some(b));
        assert_eq!(shape(&wave, top), [vec![a, b, c, d], vec![other]]);

        // The root thread is continued by adding a blip.
        let next = wave.add_blip(BOB, "And then?").unwrap();
        let root: Vec<BlipId> = wave
            .blips_in(None)
            .unwrap()
            .into_iter()
            .map(|blip| blip.id)
            .collect();
        assert_eq!(root, [top, next]);

        // Only a thread can be continued, and only by a participant.
        let before = wave.content();
        let not_a_thread = ThreadId(a.0);
        for missing in [not_a_thread, "5@77".parse::<ThreadId>().unwrap()] {
            assert!(matches!(
                wave.continue_thread(missing, ADA, "x"),
                Err(WaveError::UnknownThread(_))
            ));
            assert!(matches!(
                wave.thread(missing),
                Err(WaveError::UnknownThread(_))
            ));
        }
        assert!(matches!(
            wave.continue_thread(thread, "eve@example.org", "x"),
            Err(WaveError::NotParticipant(_))
        ));
        assert_eq!(wave.content(), before);

        // Two replicas continue the same thread at once. Both blips are
        // kept, after what was there, in the same order everywhere.
        let mut ada = replica(&wave, ADA);
        let mut bob = replica(&wave, BOB);
        let from_ada = ada.continue_thread(thread, "e from Ada").unwrap();
        let from_bob = bob.continue_thread(thread, "e from Bob").unwrap();
        let ada_update = ada.take_update().unwrap().unwrap();
        let bob_update = bob.take_update().unwrap().unwrap();
        wave.apply_update(BOB, &bob_update).unwrap().unwrap();
        wave.apply_update(ADA, &ada_update).unwrap().unwrap();
        ada.import(&bob_update).unwrap();
        bob.import(&ada_update).unwrap();
        let order = wave.thread(thread).unwrap().blips;
        assert_eq!(order.len(), 6);
        assert_eq!(order[..4], [a, b, c, d]);
        assert!(order[4..].contains(&from_ada) && order[4..].contains(&from_bob));
        assert_eq!(ada.thread(thread).unwrap().blips, order);
        assert_eq!(bob.thread(thread).unwrap().blips, order);
        assert_eq!(wave.blip(from_bob).unwrap().author.as_deref(), Some(BOB));
        let replayed = Wavelet::replay(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        assert_eq!(replayed.thread(thread).unwrap().blips, order);
        assert_eq!(shape(&replayed, b), [vec![deep, deeper]]);
    }

    #[test]
    fn inline_thread_anchor_belongs_to_the_thread_and_follows_edits() {
        let store = store();
        let mut wave = wave(&store);
        let blip = wave.add_blip(ADA, "Hello world").unwrap();

        let inline = wave.reply_inline(blip, 5, BOB, "which world?").unwrap();
        let thread = wave.blip(inline).unwrap().thread.unwrap();
        // A second blip continues the inline thread. It has no anchor of
        // its own: the thread has one, and both blips sit at it.
        let more = wave.continue_thread(thread, ADA, "this one").unwrap();
        let after = wave.reply(blip, BOB, "Sounds good").unwrap();
        let after_thread = wave.blip(after).unwrap().thread.unwrap();

        let anchors = |wavelet: &Wavelet<'_>| -> Vec<(ThreadId, Option<usize>, Vec<BlipId>)> {
            wavelet
                .threads(blip)
                .unwrap()
                .into_iter()
                .map(|thread| (thread.id, thread.anchor, thread.blips))
                .collect()
        };
        assert_eq!(
            anchors(&wave),
            [
                (thread, Some(5), vec![inline, more]),
                (after_thread, None, vec![after]),
            ]
        );

        // Text typed before the anchor pushes it along; text after does
        // not; text removed before it pulls it back.
        wave.edit_blip(blip, ADA, 0, 0, "Oh, ").unwrap();
        wave.edit_blip(blip, ADA, 15, 0, "!").unwrap();
        assert_eq!(wave.blip(blip).unwrap().text, "Oh, Hello world!");
        assert_eq!(wave.thread(thread).unwrap().anchor, Some(9));
        wave.edit_blip(blip, BOB, 0, 2, "").unwrap();
        assert_eq!(wave.blip(blip).unwrap().text, ", Hello world!");
        assert_eq!(wave.thread(thread).unwrap().anchor, Some(7));
        // Editing the replies themselves, or continuing the thread, leaves
        // the anchor where it is.
        wave.edit_blip(inline, BOB, 0, 0, "Tell me, ").unwrap();
        wave.continue_thread(thread, BOB, "the round one?").unwrap();
        assert_eq!(wave.thread(thread).unwrap().anchor, Some(7));
        assert_eq!(wave.thread(after_thread).unwrap().anchor, None);

        // A replica that edits the blip moves the anchor for everyone, and
        // the anchor is the same after a replay.
        let mut bob = replica(&wave, BOB);
        assert_eq!(bob.thread(thread).unwrap().anchor, Some(7));
        bob.edit_blip(blip, 0, 0, "Well").unwrap();
        let update = bob.take_update().unwrap().unwrap();
        wave.apply_update(BOB, &update).unwrap().unwrap();
        assert_eq!(wave.thread(thread).unwrap().anchor, Some(11));
        assert_eq!(bob.thread(thread).unwrap().anchor, Some(11));
        let replayed = Wavelet::replay(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        assert_eq!(anchors(&replayed), anchors(&wave));
        assert_eq!(anchors(&wave)[0].1, Some(11));
        assert_eq!(anchors(&wave)[0].2.len(), 3);
    }

    /// Reads everything reachable in a wavelet and returns the text of
    /// every blip found, in reading order. Panics if any read fails.
    fn read_all(wavelet: &Wavelet<'_>) -> Vec<String> {
        fn walk(wavelet: &Wavelet<'_>, blips: Vec<Blip>, found: &mut Vec<String>) {
            for blip in blips {
                found.push(blip.text.clone());
                assert_eq!(wavelet.blip(blip.id).unwrap(), blip);
                wavelet.blips_under(Some(blip.id)).unwrap();
                for thread in wavelet.threads(blip.id).unwrap() {
                    assert_eq!(thread.blip, blip.id);
                    assert_eq!(wavelet.thread(thread.id).unwrap(), thread);
                    walk(wavelet, wavelet.blips_in(Some(thread.id)).unwrap(), found);
                }
            }
        }
        let mut found = Vec::new();
        walk(wavelet, wavelet.blips_in(None).unwrap(), &mut found);
        wavelet.content();
        found
    }

    #[test]
    fn malformed_structure_is_skipped_or_shown_empty_and_the_rest_still_reads() {
        let store = store();
        let mut wave = wave(&store);
        let good = wave.add_blip(ADA, "Hello world").unwrap();
        let reply = wave.reply(good, BOB, "A proper reply").unwrap();
        let other = wave.add_blip(ADA, "Another blip").unwrap();

        // Bob's replica writes straight into the tree, as a client that
        // ignores the conversation's rules could. The server takes it: it
        // does not check structure.
        let mut bob = replica(&wave, BOB);
        let tree = bob.tree();
        let node = |parent: TreeParentId| tree.create(parent).unwrap();
        let mark_thread = |node: TreeID| {
            tree.get_meta(node)
                .unwrap()
                .insert(KIND, KIND_THREAD)
                .unwrap();
        };
        let with_text = |node: TreeID, text: &str| {
            let body = tree
                .get_meta(node)
                .unwrap()
                .insert_container(TEXT, LoroText::new())
                .unwrap();
            body.insert(0, text).unwrap();
        };
        // A thread at the top level, with a blip in it.
        let stray_thread = node(TreeParentId::Root);
        mark_thread(stray_thread);
        let in_stray = node(TreeParentId::Node(stray_thread));
        with_text(in_stray, "in a thread that hangs from nothing");
        // A blip directly under a blip, with no thread between.
        let under_blip = node(TreeParentId::Node(good.0));
        with_text(under_blip, "a blip where a thread belongs");
        // A thread directly inside a thread.
        let proper_thread = bob.blip(reply).unwrap().thread.unwrap();
        let nested_thread = node(TreeParentId::Node(proper_thread.0));
        mark_thread(nested_thread);
        with_text(node(TreeParentId::Node(nested_thread)), "too deep");
        // Blips with no text, with text that is not text, and with a kind
        // nobody knows.
        let no_text = node(TreeParentId::Root);
        let wrong_text = node(TreeParentId::Root);
        tree.get_meta(wrong_text).unwrap().insert(TEXT, 42).unwrap();
        let odd_kind = node(TreeParentId::Root);
        tree.get_meta(odd_kind)
            .unwrap()
            .insert(KIND, "banana")
            .unwrap();
        let numeric_kind = node(TreeParentId::Root);
        tree.get_meta(numeric_kind)
            .unwrap()
            .insert(KIND, 7)
            .unwrap();
        with_text(numeric_kind, "kind is a number");
        // Threads under the good blip: one with nothing in it, and three
        // whose anchors are not anchors into that blip's text.
        let empty_thread = node(TreeParentId::Node(good.0));
        mark_thread(empty_thread);
        let mut odd_anchors = Vec::new();
        let elsewhere = bob
            .text_of(other)
            .unwrap()
            .get_cursor(3, Side::Left)
            .unwrap()
            .encode();
        for anchor in [
            LoroValue::from("not an anchor"),
            LoroValue::from(vec![0xff_u8, 0x00, 0x13, 0x37]),
            LoroValue::from(elsewhere),
        ] {
            let thread = node(TreeParentId::Node(good.0));
            mark_thread(thread);
            tree.get_meta(thread)
                .unwrap()
                .insert(ANCHOR, anchor)
                .unwrap();
            let blip = node(TreeParentId::Node(thread));
            with_text(blip, "anchored to nothing");
            odd_anchors.push((ThreadId(thread), BlipId(blip)));
        }
        let update = bob.take_update().unwrap().unwrap();
        wave.apply_update(BOB, &update).unwrap().unwrap();

        for wavelet in [
            &wave,
            &Wavelet::replay(&store, wave.wave_id(), ROOT_WAVELET).unwrap(),
        ] {
            // Everything reachable reads without an error.
            let texts = read_all(wavelet);

            // The root thread: the two proper blips, and the four that
            // lack parts, shown with what they have. The stray thread is
            // passed over.
            let root = wavelet.blips_in(None).unwrap();
            let listed: Vec<(BlipId, &str)> = root
                .iter()
                .map(|blip| (blip.id, blip.text.as_str()))
                .collect();
            assert_eq!(
                listed,
                [
                    (good, "Hello world"),
                    (other, "Another blip"),
                    (BlipId(no_text), ""),
                    (BlipId(wrong_text), ""),
                    (BlipId(odd_kind), ""),
                    (BlipId(numeric_kind), "kind is a number"),
                ]
            );
            assert!(!texts.iter().any(|text| text.contains("hangs from nothing")));
            assert!(matches!(
                wavelet.thread(ThreadId(stray_thread)),
                Err(WaveError::UnknownThread(_))
            ));

            // Under the good blip: its proper thread, the empty thread
            // shown empty, and the three with bad anchors shown as threads
            // that follow the blip. The blip put where a thread belongs is
            // passed over.
            let threads = wavelet.threads(good).unwrap();
            let seen: Vec<(ThreadId, Option<usize>, Vec<BlipId>)> = threads
                .into_iter()
                .map(|thread| (thread.id, thread.anchor, thread.blips))
                .collect();
            let mut expected = vec![
                (proper_thread, None, vec![reply]),
                (ThreadId(empty_thread), None, vec![]),
            ];
            expected.extend(
                odd_anchors
                    .iter()
                    .map(|(thread, blip)| (*thread, None, vec![*blip])),
            );
            assert_eq!(seen, expected);
            assert!(
                !texts
                    .iter()
                    .any(|text| text.contains("where a thread belongs"))
            );
            // The thread inside a thread is passed over; the thread around
            // it still reads.
            assert_eq!(wavelet.thread(proper_thread).unwrap().blips, [reply]);
            assert!(!texts.iter().any(|text| text == "too deep"));

            // What is passed over can still be asked for by id, and says
            // that it is out of place rather than failing.
            let misplaced = wavelet.blip(BlipId(under_blip)).unwrap();
            assert_eq!((misplaced.thread, misplaced.parent), (None, Some(good)));
            assert_eq!(wavelet.blip(BlipId(in_stray)).unwrap().parent, None);
            assert!(matches!(
                wavelet.blip(BlipId(stray_thread)),
                Err(WaveError::UnknownBlip(_))
            ));
        }

        // The wavelet is still usable: the good parts can be replied to,
        // continued and edited, and a blip without text can be replied to.
        wave.continue_thread(proper_thread, ADA, "carrying on")
            .unwrap();
        wave.edit_blip(good, ADA, 0, 0, "Oh, ").unwrap();
        wave.reply(BlipId(no_text), ADA, "what was this?").unwrap();
        wave.continue_thread(ThreadId(empty_thread), ADA, "first in here")
            .unwrap();
        assert!(wave.edit_blip(BlipId(no_text), ADA, 0, 0, "x").is_err());
        assert!(read_all(&wave).contains(&"first in here".to_owned()));
        assert_eq!(wave.blip(good).unwrap().text, "Oh, Hello world");
    }

    #[test]
    fn blip_last_modified_position_is_tracked_and_the_same_after_replay() {
        let store = store();
        // Positions 1 and 2 add Ada and Bob.
        let mut wave = wave(&store);
        let a = wave.add_blip(ADA, "Plan").unwrap(); // 3
        let b = wave.add_blip(ADA, "Other").unwrap(); // 4
        assert_eq!(wave.last_modified(a).unwrap(), Some(3));
        assert_eq!(wave.last_modified(b).unwrap(), Some(4));

        // Bob edits the first blip from his replica.
        let mut bob = replica(&wave, BOB);
        bob.edit_blip(a, 4, 0, " B").unwrap();
        let update = bob.take_update().unwrap().unwrap();
        assert_eq!(wave.apply_update(BOB, &update).unwrap().unwrap().0, 5);
        assert_eq!(wave.last_modified(a).unwrap(), Some(5));
        assert_eq!(wave.last_modified(b).unwrap(), Some(4));

        // A reply is a change to the new blip, not to the one it answers.
        let reply = wave.reply(a, BOB, "Agreed").unwrap(); // 6
        assert_eq!(wave.last_modified(reply).unwrap(), Some(6));
        assert_eq!(wave.last_modified(a).unwrap(), Some(5));
        // Nor is an inline reply, though its anchor points into the text.
        let inline = wave.reply_inline(b, 2, BOB, "which?").unwrap(); // 7
        assert_eq!(wave.last_modified(inline).unwrap(), Some(7));
        assert_eq!(wave.last_modified(b).unwrap(), Some(4));
        // Adding a participant moves the log on and changes no blip.
        wave.add_participant(ADA, "zed@elsewhere.example").unwrap(); // 8
        assert_eq!(wave.seq(), 8);

        // One update that changes two blips counts for both.
        bob.import(&wave.export_snapshot().unwrap()).unwrap();
        bob.edit_blip(a, 0, 0, "The ").unwrap();
        bob.edit_blip(b, 0, 0, "An").unwrap();
        let update = bob.take_update().unwrap().unwrap();
        assert_eq!(wave.apply_update(BOB, &update).unwrap().unwrap().0, 9);
        assert_eq!(wave.last_modified(a).unwrap(), Some(9));
        assert_eq!(wave.last_modified(b).unwrap(), Some(9));
        assert_eq!(wave.last_modified(reply).unwrap(), Some(6));
        // Continuing a thread changes only the new blip.
        let thread = wave.blip(reply).unwrap().thread.unwrap();
        let more = wave.continue_thread(thread, ADA, "Good").unwrap(); // 10
        assert_eq!(wave.last_modified(more).unwrap(), Some(10));
        assert_eq!(wave.last_modified(reply).unwrap(), Some(6));

        // Who changed it last is known too: for each participant, the last
        // change that was someone else's.
        assert_eq!(wave.last_modified_by_others(a, ADA).unwrap(), Some(9));
        assert_eq!(wave.last_modified_by_others(a, BOB).unwrap(), Some(3));
        assert_eq!(wave.last_modified_by_others(reply, BOB).unwrap(), None);
        assert_eq!(
            wave.last_modified_by_others(more, " Ada@Example.org ")
                .unwrap(),
            None
        );
        // A blip that does not exist has no changes on record.
        let nowhere: BlipId = "9@77".parse().unwrap();
        assert_eq!(wave.last_modified(nowhere).unwrap(), None);

        // The record is kept as the log grows. A replay of the whole log
        // works out the same record from nothing.
        let kept = store.item_changes(wave.wave_id(), ROOT_WAVELET).unwrap();
        let replayed = Wavelet::modified_from_log(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        assert_eq!(replayed, kept);
        assert_eq!(kept.len(), 7, "{kept:?}");
        // So a lost record can be put back.
        store
            .replace_item_changes(wave.wave_id(), ROOT_WAVELET, &[])
            .unwrap();
        assert_eq!(wave.last_modified(a).unwrap(), None);
        store
            .replace_item_changes(wave.wave_id(), ROOT_WAVELET, &replayed)
            .unwrap();
        let again = Wavelet::replay(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        for (blip, at) in [(a, 9), (b, 9), (reply, 6), (inline, 7), (more, 10)] {
            assert_eq!(again.last_modified(blip).unwrap(), Some(at));
        }
    }

    /// The ids of the blips of the main conversation that are unread.
    fn unread_in_root(wave: &Wave<'_>, address: &str) -> Vec<BlipId> {
        wave.unread(address)
            .unwrap()
            .into_iter()
            .find(|(wavelet, _)| wavelet == ROOT_WAVELET)
            .unwrap()
            .1
    }

    #[test]
    fn read_state_follows_the_unread_rule() {
        let store = store();
        let wave = Wave::create(&store, "Trip plan", ADA).unwrap();
        let mut root = wave.root().unwrap();
        root.add_participant(ADA, BOB).unwrap();
        let a = root.add_blip(ADA, "Plan").unwrap(); // 3
        let b = root.add_blip(BOB, "Counter-plan").unwrap(); // 4

        // A blip someone else wrote is unread; your own is not. Asking
        // does not create anyone's own wavelet.
        assert_eq!(unread_in_root(&wave, ADA), [b]);
        assert_eq!(unread_in_root(&wave, BOB), [a]);
        assert_eq!(wave.unread_count(ADA).unwrap(), 1);
        assert_eq!(wave.wavelets().unwrap(), [ROOT_WAVELET]);

        // Marking one blip read.
        wave.mark_blip_read(ADA, ROOT_WAVELET, b).unwrap();
        assert_eq!(unread_in_root(&wave, ADA), []);
        // It is kept in Ada's own wavelet; the conversation is untouched,
        // and Bob's view is his own.
        let own = format!("user+{ADA}");
        assert_eq!(wave.wavelets().unwrap(), [ROOT_WAVELET, own.as_str()]);
        assert_eq!(store.head(wave.id(), ROOT_WAVELET).unwrap().seq, 4);
        assert_eq!(unread_in_root(&wave, BOB), [a]);

        // A changed blip is unread again.
        root.edit_blip(b, BOB, 0, 0, "A ").unwrap(); // 5
        assert_eq!(unread_in_root(&wave, ADA), [b]);
        // A participant's own change does not make a blip unread for them,
        // and does not hide someone else's change either.
        root.edit_blip(b, ADA, 0, 0, "Hm. ").unwrap(); // 6
        assert_eq!(unread_in_root(&wave, ADA), [b]);
        assert_eq!(unread_in_root(&wave, BOB), [a, b]);
        wave.mark_blip_read(ADA, ROOT_WAVELET, b).unwrap();
        assert_eq!(unread_in_root(&wave, ADA), []);
        root.edit_blip(a, ADA, 0, 0, "The ").unwrap(); // 7
        root.edit_blip(b, ADA, 0, 0, "So. ").unwrap(); // 8
        assert_eq!(unread_in_root(&wave, ADA), []);

        // Marking the whole wave read.
        assert_eq!(wave.unread_count(BOB).unwrap(), 2);
        wave.mark_read(BOB).unwrap();
        assert_eq!(wave.unread_count(BOB).unwrap(), 0);
        // What comes after is unread, replies included, wherever they are.
        let c = root.add_blip(ADA, "Third").unwrap(); // 9
        let reply = root.reply(b, ADA, "Reply").unwrap(); // 10
        assert_eq!(unread_in_root(&wave, BOB), [b, reply, c][1..]);
        // One of them read, the other still unread.
        wave.mark_blip_read(BOB, ROOT_WAVELET, reply).unwrap();
        assert_eq!(unread_in_root(&wave, BOB), [c]);
        // Reading the whole wavelet covers a blip never read on its own.
        wave.mark_read(BOB).unwrap();
        assert_eq!(unread_in_root(&wave, BOB), []);
        let bobs = wave.user_data(BOB).unwrap();
        assert_eq!(bobs.read_position(ROOT_WAVELET, c), 10);
        assert_eq!(bobs.read_position(ROOT_WAVELET, reply), 10);

        // A further conversation counts only for those in it.
        let mut private = wave.new_conversation(BOB).unwrap();
        private.add_participant(BOB, ADA).unwrap();
        let secret = private.add_blip(BOB, "Between us").unwrap();
        let mut bobs_alone = wave.new_conversation(BOB).unwrap();
        bobs_alone.add_blip(BOB, "Note").unwrap();
        let unread = wave.unread(ADA).unwrap();
        assert_eq!(
            unread,
            [
                (ROOT_WAVELET.to_owned(), vec![]),
                (private.id().to_owned(), vec![secret]),
            ]
        );
        assert_eq!(wave.unread_count(ADA).unwrap(), 1);
        assert_eq!(wave.unread_count(BOB).unwrap(), 0);
        wave.mark_read(ADA).unwrap();
        assert_eq!(wave.unread_count(ADA).unwrap(), 0);

        // Only someone in a conversation has read state for it.
        assert!(matches!(
            wave.unread("eve@example.org"),
            Err(WaveError::NotParticipant(_))
        ));
        assert!(matches!(
            wave.mark_blip_read(ADA, bobs_alone.id(), secret),
            Err(WaveError::NotParticipant(_))
        ));
        assert!(matches!(
            wave.mark_blip_read(ADA, &own, b),
            Err(WaveError::NotParticipant(_))
        ));
    }

    #[test]
    fn read_position_only_moves_forward_across_two_devices() {
        let store = store();
        let wave = Wave::create(&store, "Trip plan", ADA).unwrap();
        let mut root = wave.root().unwrap();
        let a = root.add_blip(ADA, "Plan").unwrap();
        let b = root.add_blip(ADA, "Other").unwrap();
        let mut own = wave.user_data(ADA).unwrap();
        let positions = |document: &Document| {
            (
                document.read_position(ROOT_WAVELET, a),
                document.read_position(ROOT_WAVELET, b),
                document.all_read_position(ROOT_WAVELET),
            )
        };

        // Two of Ada's devices, and a third that will fall behind.
        let mut phone = replica(&own, ADA);
        let mut laptop = replica(&own, ADA);
        let mut stale = replica(&own, ADA);

        // Both write read positions at once, each higher on one thing.
        assert!(phone.mark_blip_read(ROOT_WAVELET, a, 10).unwrap());
        assert!(phone.mark_all_read(ROOT_WAVELET, 4).unwrap());
        assert!(laptop.mark_blip_read(ROOT_WAVELET, a, 7).unwrap());
        assert!(laptop.mark_all_read(ROOT_WAVELET, 9).unwrap());
        let from_phone = phone.take_update().unwrap().unwrap();
        let from_laptop = laptop.take_update().unwrap().unwrap();
        // The server and the devices take them in different orders.
        own.apply_update(ADA, &from_laptop).unwrap().unwrap();
        own.apply_update(ADA, &from_phone).unwrap().unwrap();
        phone.import(&from_laptop).unwrap();
        laptop.import(&from_phone).unwrap();
        // Neither lowered the other: the blip stands at 10, the wavelet at
        // 9, and the second blip is covered by the wavelet's position.
        for document in [&phone, &laptop, &own.document] {
            assert_eq!(positions(document), (10, 9, 9));
        }

        // A position cannot be moved back, on a device or through the log.
        assert!(!laptop.mark_blip_read(ROOT_WAVELET, a, 8).unwrap());
        assert!(!laptop.mark_blip_read(ROOT_WAVELET, a, 10).unwrap());
        assert!(!laptop.mark_all_read(ROOT_WAVELET, 0).unwrap());
        assert!(laptop.take_update().unwrap().is_none());
        assert!(!own.mark_all_read(ADA, ROOT_WAVELET, 5).unwrap());
        assert_eq!(positions(&own.document), (10, 9, 9));

        // The device that fell behind writes lower positions, believing
        // them news. They change nothing once they meet the others.
        assert!(stale.mark_blip_read(ROOT_WAVELET, a, 3).unwrap());
        assert!(stale.mark_all_read(ROOT_WAVELET, 2).unwrap());
        let from_stale = stale.take_update().unwrap().unwrap();
        own.apply_update(ADA, &from_stale).unwrap().unwrap();
        phone.import(&from_stale).unwrap();
        assert_eq!(positions(&own.document), (10, 9, 9));
        assert_eq!(positions(&phone), (10, 9, 9));

        // One device raises a position, clearing the old one away, while
        // another that has not seen it writes a value in between.
        stale.import(&own.export_snapshot().unwrap()).unwrap();
        assert!(phone.mark_blip_read(ROOT_WAVELET, a, 20).unwrap());
        assert!(stale.mark_blip_read(ROOT_WAVELET, a, 15).unwrap());
        assert!(stale.mark_blip_read(ROOT_WAVELET, b, 12).unwrap());
        let from_phone = phone.take_update().unwrap().unwrap();
        let from_stale = stale.take_update().unwrap().unwrap();
        own.apply_update(ADA, &from_phone).unwrap().unwrap();
        own.apply_update(ADA, &from_stale).unwrap().unwrap();
        stale.import(&from_phone).unwrap();
        phone.import(&from_stale).unwrap();
        for document in [&phone, &stale, &own.document] {
            assert_eq!(positions(document), (20, 12, 9));
        }

        // Old positions are cleared as new ones are written: a device that
        // raises one keeps a single entry for it.
        for seq in 21..40 {
            assert!(phone.mark_blip_read(ROOT_WAVELET, a, seq).unwrap());
        }
        assert_eq!(
            phone.read_positions(ROOT_WAVELET, &format!("b/{a}/")).1,
            [39]
        );

        // Read positions of one conversation are not another's.
        assert_eq!(phone.read_position("conv+other", a), 0);
        assert_eq!(phone.all_read_position("conv+other"), 0);

        // The log of Ada's own wavelet replays to the same positions.
        let replayed = Wavelet::replay(&store, wave.id(), own.id()).unwrap();
        assert_eq!(positions(&replayed.document), (20, 12, 9));
        assert_eq!(replayed.read_position(ROOT_WAVELET, a), 20);
    }

    /// The ids of the blips in the root thread.
    fn root_ids(wavelet: &Wavelet<'_>) -> Vec<BlipId> {
        wavelet
            .blips_in(None)
            .unwrap()
            .into_iter()
            .map(|blip| blip.id)
            .collect()
    }

    #[test]
    fn delete_blip_follows_the_recorded_rule_and_is_in_the_log() {
        let store = store();
        let wave_handle = Wave::create(&store, "Trip plan", ADA).unwrap();
        let mut wave = wave_handle.root().unwrap();
        wave.add_participant(ADA, BOB).unwrap();
        let first = wave.add_blip(ADA, "Hello world").unwrap();
        let lone = wave.add_blip(ADA, "Nobody answers this").unwrap();
        let last = wave.add_blip(BOB, "The end").unwrap();

        // Under the first blip: an inline thread of two blips, one of them
        // with a reply of its own, and an ordinary thread of two replies.
        let inline = wave.reply_inline(first, 5, BOB, "which world?").unwrap();
        let inline_thread = wave.blip(inline).unwrap().thread.unwrap();
        let inline_more = wave
            .continue_thread(inline_thread, ADA, "this one")
            .unwrap();
        let under_inline = wave
            .reply(inline, ADA, "a reply to the inline reply")
            .unwrap();
        let reply = wave.reply(first, BOB, "Sounds good").unwrap();
        let reply_thread = wave.blip(reply).unwrap().thread.unwrap();
        let reply_more = wave
            .continue_thread(reply_thread, ADA, "Doesn't it")
            .unwrap();

        // A blip nobody replied to is simply removed.
        let before = store.head(wave.wave_id(), ROOT_WAVELET).unwrap().seq;
        wave.delete_blip(lone, BOB).unwrap();
        assert_eq!(root_ids(&wave), [first, last]);
        assert!(matches!(wave.blip(lone), Err(WaveError::UnknownBlip(_))));
        // The deletion is one entry in the log, by whoever deleted, and it
        // counts as a change to the blip.
        let log = store
            .changes_after(wave.wave_id(), ROOT_WAVELET, before)
            .unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(
            (log[0].kind.as_str(), log[0].author.as_deref()),
            (KIND_UPDATE, Some(BOB))
        );
        assert_eq!(wave.last_modified(lone).unwrap(), Some(before + 1));

        // Deleting the first blip: its inline thread goes, with everything
        // under it and its anchor. Its other replies stay, so the blip
        // stays in place as an empty placeholder marked deleted.
        wave.delete_blip(first, ADA).unwrap();
        assert_eq!(root_ids(&wave), [first, last]);
        let placeholder = wave.blip(first).unwrap();
        assert!(placeholder.deleted);
        assert_eq!(placeholder.text, "");
        assert_eq!(placeholder.author.as_deref(), Some(ADA));
        let threads = wave.threads(first).unwrap();
        assert_eq!(threads.len(), 1);
        assert_eq!(
            (
                threads[0].id,
                threads[0].anchor,
                threads[0].blips.as_slice()
            ),
            (reply_thread, None, [reply, reply_more].as_slice())
        );
        for gone in [inline, inline_more, under_inline] {
            assert!(matches!(wave.blip(gone), Err(WaveError::UnknownBlip(_))));
        }
        assert!(matches!(
            wave.thread(inline_thread),
            Err(WaveError::UnknownThread(_))
        ));
        // Other people's replies were not deleted.
        let kept = wave.blip(reply).unwrap();
        assert_eq!(
            (kept.text.as_str(), kept.author.as_deref(), kept.deleted),
            ("Sounds good", Some(BOB), false)
        );
        assert_eq!(wave.all_blips(), [first, reply, reply_more, last]);

        // A deleted blip cannot be edited or replied to, and deleting it
        // again changes nothing. Its remaining thread can still be
        // continued.
        let head = store.head(wave.wave_id(), ROOT_WAVELET).unwrap();
        assert!(matches!(
            wave.edit_blip(first, ADA, 0, 0, "x"),
            Err(WaveError::DeletedBlip(_))
        ));
        assert!(matches!(
            wave.reply(first, BOB, "x"),
            Err(WaveError::DeletedBlip(_))
        ));
        assert!(matches!(
            wave.reply_inline(first, 0, BOB, "x"),
            Err(WaveError::DeletedBlip(_))
        ));
        wave.delete_blip(first, BOB).unwrap();
        // Nor can someone outside the wave delete, or anyone delete what
        // is not a blip.
        assert!(matches!(
            wave.delete_blip(last, "eve@example.org"),
            Err(WaveError::NotParticipant(_))
        ));
        assert!(matches!(
            wave.delete_blip(BlipId(reply_thread.0), ADA),
            Err(WaveError::UnknownBlip(_))
        ));
        assert!(matches!(
            wave.delete_blip(lone, ADA),
            Err(WaveError::UnknownBlip(_))
        ));
        assert_eq!(store.head(wave.wave_id(), ROOT_WAVELET).unwrap(), head);
        let extra = wave.continue_thread(reply_thread, BOB, "Quite").unwrap();

        // A placeholder has nothing to read, so it is not unread, and a
        // removed blip is not counted either.
        let unread = &wave_handle.unread(BOB).unwrap()[0].1;
        assert_eq!(*unread, [reply_more]);

        // Deleting one blip of a thread leaves the thread with the others.
        wave.delete_blip(reply_more, ADA).unwrap();
        assert_eq!(wave.thread(reply_thread).unwrap().blips, [reply, extra]);
        assert!(wave.blip(first).unwrap().deleted);
        // Deleting the last blips of the thread removes the thread, and
        // with it the placeholder, which has no replies left to hold.
        wave.delete_blip(extra, BOB).unwrap();
        assert_eq!(root_ids(&wave), [first, last]);
        wave.delete_blip(reply, BOB).unwrap();
        assert!(matches!(
            wave.thread(reply_thread),
            Err(WaveError::UnknownThread(_))
        ));
        assert!(matches!(wave.blip(first), Err(WaveError::UnknownBlip(_))));
        assert_eq!(root_ids(&wave), [last]);
        assert_eq!(wave.all_blips(), [last]);

        // The log replays to the same conversation, and replaying it part
        // of the way shows what was there before each deletion.
        let replayed = Wavelet::replay(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        assert_eq!(replayed.content(), wave.content());
        assert_eq!(root_ids(&replayed), [last]);
        let mut history = Document::new();
        let mut seen_lone = false;
        for change in store
            .changes_after(wave.wave_id(), ROOT_WAVELET, 0)
            .unwrap()
        {
            if change.kind != KIND_UPDATE {
                continue;
            }
            history.import(change.bytes.as_deref().unwrap()).unwrap();
            let there = history.blip(lone).is_ok();
            // Present up to the entry before its deletion, gone from then.
            assert_eq!(
                there,
                change.seq >= 4 && change.seq <= before,
                "at {}",
                change.seq
            );
            seen_lone |= there;
            if change.seq == before {
                assert_eq!(history.blip(inline).unwrap().text, "which world?");
                assert_eq!(history.thread(inline_thread).unwrap().anchor, Some(5));
            }
        }
        assert!(seen_lone);
        assert_eq!(history.content(), wave.content());
    }

    #[test]
    fn delete_blip_concurrent_edit_does_not_restore_the_blip() {
        let store = store();
        let mut wave = wave(&store);
        let removed = wave.add_blip(ADA, "To be removed").unwrap();
        let kept = wave.add_blip(ADA, "To be a placeholder").unwrap();
        let reply = wave.reply(kept, BOB, "A reply that stays").unwrap();
        let third = wave.add_blip(ADA, "Third").unwrap();

        // Bob's replica has not seen the deletions that follow. On it he
        // edits both blips, replies to both, and replies inline to one.
        let mut bob = replica(&wave, BOB);
        bob.edit_blip(removed, 0, 0, "Do not remove: ").unwrap();
        bob.edit_blip(kept, 0, 0, "Still here: ").unwrap();
        let late_reply = bob.reply(removed, "a reply made too late").unwrap();
        let late_inline = bob.reply_inline(kept, 3, "an inline reply").unwrap();
        let late_other = bob.reply(kept, "another reply").unwrap();
        let from_bob = bob.take_update().unwrap().unwrap();

        // Meanwhile Ada deletes both. One is removed; the other has a
        // reply, so it becomes a placeholder.
        let mut ada = replica(&wave, ADA);
        ada.delete_blip(removed).unwrap();
        ada.delete_blip(kept).unwrap();
        let from_ada = ada.take_update().unwrap().unwrap();

        // The server takes the deletions first and the edits after; a
        // replica that starts from before both takes them the other way
        // round.
        wave.apply_update(ADA, &from_ada).unwrap().unwrap();
        wave.apply_update(BOB, &from_bob).unwrap().unwrap();
        ada.import(&from_bob).unwrap();
        bob.import(&from_ada).unwrap();
        let mut edits_first = Document::from_snapshot(&third_snapshot(&store, &wave)).unwrap();
        edits_first.import(&from_bob).unwrap();
        edits_first.import(&from_ada).unwrap();

        let replayed = Wavelet::replay(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        for document in [&wave.document, &ada, &bob, &edits_first, &replayed.document] {
            // The removed blip did not come back with Bob's edit, and the
            // reply he made to it went with it.
            assert!(matches!(
                document.blip(removed),
                Err(WaveError::UnknownBlip(_))
            ));
            assert!(matches!(
                document.blip(late_reply),
                Err(WaveError::UnknownBlip(_))
            ));
            // The placeholder is still deleted and still empty: the text
            // Bob typed into it does not show.
            let placeholder = document.blip(kept).unwrap();
            assert!(placeholder.deleted);
            assert_eq!(placeholder.text, "");
            // The replies made to it at the same moment survive, since
            // the blip is still there to hold them. The inline one has no
            // text left to be anchored in.
            let threads = document.threads(kept).unwrap();
            let blips: Vec<Vec<BlipId>> =
                threads.iter().map(|thread| thread.blips.clone()).collect();
            assert_eq!(blips, [vec![reply], vec![late_inline], vec![late_other]]);
            assert!(threads.iter().all(|thread| thread.anchor.is_none()));
            assert_eq!(document.blip(late_other).unwrap().text, "another reply");
            // The rest of the wavelet reads as before.
            assert_eq!(document.blip(third).unwrap().text, "Third");
            let root: Vec<BlipId> = document
                .blips_in(None)
                .unwrap()
                .into_iter()
                .map(|blip| blip.id)
                .collect();
            assert_eq!(root, [kept, third]);
        }
        assert_eq!(ada.content(), bob.content());
        assert_eq!(ada.content(), wave.content());
        assert_eq!(edits_first.content(), wave.content());

        // Two participants deleting the same blip at once agree, and a
        // blip deleted on one replica while another continues its thread
        // stays deleted.
        let mut ada = replica(&wave, ADA);
        let mut bob = replica(&wave, BOB);
        ada.delete_blip(third).unwrap();
        bob.delete_blip(third).unwrap();
        bob.delete_blip(late_other).unwrap();
        let other_thread = ada.blip(late_other).unwrap().thread.unwrap();
        let continued = ada.continue_thread(other_thread, "carrying on").unwrap();
        let from_ada = ada.take_update().unwrap().unwrap();
        let from_bob = bob.take_update().unwrap().unwrap();
        wave.apply_update(BOB, &from_bob).unwrap().unwrap();
        wave.apply_update(ADA, &from_ada).unwrap().unwrap();
        ada.import(&from_bob).unwrap();
        bob.import(&from_ada).unwrap();
        for document in [&wave.document, &ada, &bob] {
            assert!(document.blip(third).is_err());
            assert!(document.blip(late_other).is_err());
            // Bob removed the thread when he emptied it, so what Ada added
            // to it at the same moment went with it.
            assert!(document.blip(continued).is_err());
            assert!(document.blip(kept).unwrap().deleted);
        }
        assert_eq!(ada.content(), bob.content());
        assert_eq!(bob.content(), wave.content());
    }

    /// The wavelet's document as it stood at log position 6, after the
    /// four blips of the test above and before its two updates.
    fn third_snapshot(store: &Store, wavelet: &Wavelet<'_>) -> Vec<u8> {
        let mut document = Document::new();
        for change in store
            .changes_after(wavelet.wave_id(), ROOT_WAVELET, 0)
            .unwrap()
        {
            if change.kind == KIND_UPDATE && change.seq <= 6 {
                document.import(change.bytes.as_deref().unwrap()).unwrap();
            }
        }
        document.export_snapshot().unwrap()
    }

    #[test]
    fn access_follows_participation_and_role() {
        const EVE: &str = "eve@example.org";
        let store = store();
        let mut wave = wave(&store);
        let blip = wave.add_blip(ADA, "Plan").unwrap();
        let head = |store: &Store, wavelet: &Wavelet<'_>| {
            store.head(wavelet.wave_id(), ROOT_WAVELET).unwrap().seq
        };

        // Someone who is not a participant can do nothing, and cannot add
        // themselves.
        let before = head(&store, &wave);
        assert!(matches!(
            wave.add_participant(EVE, EVE),
            Err(WaveError::NotParticipant(_))
        ));
        assert!(matches!(
            wave.issue_writer(EVE),
            Err(WaveError::NotParticipant(_))
        ));
        assert_eq!(wave.role(EVE).unwrap(), None);

        // A read-only participant can be given a replica to read with, and
        // nothing they do changes the wavelet or who is in it.
        wave.add_participant(ADA, EVE).unwrap();
        assert!(wave.set_role(BOB, EVE, Role::ReadOnly).unwrap());
        assert_eq!(wave.role(EVE).unwrap(), Some(Role::ReadOnly));
        let after_adding = head(&store, &wave);
        assert_eq!(after_adding, before + 2);
        let mut eve = replica(&wave, EVE);
        assert_eq!(eve.blip(blip).unwrap().text, "Plan");
        eve.edit_blip(blip, 0, 0, "Eve's ").unwrap();
        let update = eve.take_update().unwrap().unwrap();
        for refused in [
            wave.apply_update(EVE, &update).map(|_| ()),
            wave.add_blip(EVE, "x").map(|_| ()),
            wave.edit_blip(blip, EVE, 0, 0, "x"),
            wave.delete_blip(blip, EVE),
            wave.add_participant(EVE, "zed@elsewhere.example")
                .map(|_| ()),
            wave.remove_participant(EVE, BOB).map(|_| ()),
            wave.set_role(EVE, EVE, Role::Full).map(|_| ()),
        ] {
            assert!(
                matches!(refused, Err(WaveError::ReadOnly(_))),
                "{refused:?}"
            );
        }
        assert_eq!(head(&store, &wave), after_adding);
        assert_eq!(wave.blip(blip).unwrap().text, "Plan");

        // Given full access, the same update is accepted.
        assert!(wave.set_role(ADA, EVE, Role::Full).unwrap());
        assert!(!wave.set_role(ADA, EVE, Role::Full).unwrap());
        wave.apply_update(EVE, &update).unwrap().unwrap();
        assert_eq!(wave.blip(blip).unwrap().text, "Eve's Plan");

        // A removed participant loses everything at once, on a handle that
        // was open before the removal too.
        let mut bob = replica(&wave, BOB);
        bob.edit_blip(blip, 0, 0, "Bob's ").unwrap();
        let from_bob = bob.take_update().unwrap().unwrap();
        let mut other_handle = Wavelet::open(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        assert!(wave.remove_participant(EVE, BOB).unwrap());
        assert!(!wave.remove_participant(EVE, BOB).unwrap());
        let removed_at = head(&store, &wave);
        for refused in [
            wave.apply_update(BOB, &from_bob).map(|_| ()),
            other_handle.apply_update(BOB, &from_bob).map(|_| ()),
            other_handle.add_blip(BOB, "x").map(|_| ()),
            wave.issue_writer(BOB).map(|_| ()),
            wave.add_participant(BOB, BOB).map(|_| ()),
        ] {
            assert!(
                matches!(refused, Err(WaveError::NotParticipant(_))),
                "{refused:?}"
            );
        }
        assert_eq!(head(&store, &wave), removed_at);
        assert_eq!(wave.blip(blip).unwrap().text, "Eve's Plan");
        assert_eq!(wave.participants().unwrap(), [ADA, EVE]);
        let roles = wave.roles().unwrap();
        assert_eq!(
            roles,
            [(ADA.to_owned(), Role::Full), (EVE.to_owned(), Role::Full)]
        );
        // A participant may leave, and the log shows who was there when.
        assert!(wave.remove_participant(EVE, EVE).unwrap());
        assert_eq!(wave.participants().unwrap(), [ADA]);
        assert_eq!(wave.participants_at(after_adding).unwrap(), [ADA, BOB, EVE]);
        assert_eq!(wave.participants_at(removed_at).unwrap(), [ADA, EVE]);
        assert_eq!(wave.seq(), head(&store, &wave));
        let replayed = Wavelet::replay(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        assert_eq!(replayed.content(), wave.content());
    }

    /// A blip's runs as text with its marks spelled out.
    fn runs(blip: &Blip) -> Vec<(String, bool, bool, Option<String>)> {
        blip.spans
            .iter()
            .map(|span| (span.text.clone(), span.bold, span.italic, span.link.clone()))
            .collect()
    }

    #[test]
    fn rich_text_marks_are_kept_merged_and_replayed() {
        let store = store();
        let mut wave = wave(&store);
        let blip = wave.add_blip(ADA, "Hello brave world").unwrap();
        let run = |text: &str, bold, italic, link: Option<&str>| {
            (text.to_owned(), bold, italic, link.map(str::to_owned))
        };
        assert_eq!(
            runs(&wave.blip(blip).unwrap()),
            [run("Hello brave world", false, false, None)]
        );

        wave.format_blip(blip, ADA, 6, 5, &Format::Bold(true))
            .unwrap();
        wave.format_blip(blip, BOB, 0, 11, &Format::Italic(true))
            .unwrap();
        let link = Format::Link(Some("https://example.org/".to_owned()));
        wave.format_blip(blip, BOB, 12, 5, &link).unwrap();
        let formatted = [
            run("Hello ", false, true, None),
            run("brave", true, true, None),
            run(" ", false, false, None),
            run("world", false, false, Some("https://example.org/")),
        ];
        let read = wave.blip(blip).unwrap();
        assert_eq!(runs(&read), formatted);
        // The plain text is unchanged, and is the runs joined.
        assert_eq!(read.text, "Hello brave world");
        let joined: String = read.spans.iter().map(|span| span.text.as_str()).collect();
        assert_eq!(joined, read.text);
        // Formatting is a change to the blip like any other.
        assert_eq!(wave.last_modified(blip).unwrap(), Some(wave.seq()));

        // Text typed at the end of bold text is bold; at the end of a link
        // it is not part of the link.
        wave.edit_blip(blip, ADA, 11, 0, "st").unwrap();
        wave.edit_blip(blip, ADA, 19, 0, "!").unwrap();
        let read = wave.blip(blip).unwrap();
        assert_eq!(read.text, "Hello bravest world!");
        assert_eq!(runs(&read)[1], run("bravest", true, true, None));
        assert_eq!(runs(&read)[4], run("!", false, false, None));

        // A replica formats while the server's copy is edited, and both
        // end up the same. Marks can be taken off again.
        let mut bob = replica(&wave, BOB);
        bob.format_blip(blip, 0, 5, &Format::Bold(true)).unwrap();
        bob.format_blip(blip, 14, 5, &Format::Link(None)).unwrap();
        bob.format_blip(blip, 6, 7, &Format::Italic(false)).unwrap();
        // (Ada types inside the stretch Bob is formatting. Text typed at
        // the very edge of a mark at the same moment the mark is made
        // lands inside or outside it by the writers' ids, which is the
        // same on every replica but not from one run of this test to the
        // next.)
        wave.edit_blip(blip, ADA, 2, 0, "y").unwrap();
        let update = bob.take_update().unwrap().unwrap();
        wave.apply_update(BOB, &update).unwrap().unwrap();
        bob.import(&wave.export_snapshot().unwrap()).unwrap();
        let merged = [
            run("Heyllo", true, true, None),
            run(" ", false, true, None),
            run("bravest", true, false, None),
            run(" world!", false, false, None),
        ];
        assert_eq!(runs(&wave.blip(blip).unwrap()), merged);
        assert_eq!(runs(&bob.blip(blip).unwrap()), merged);
        let replayed = Wavelet::replay(&store, wave.wave_id(), ROOT_WAVELET).unwrap();
        assert_eq!(runs(&replayed.blip(blip).unwrap()), merged);

        // Out of range, and on a deleted blip, formatting is refused. A
        // deleted blip has no runs.
        assert!(matches!(
            wave.format_blip(blip, ADA, 20, 9, &Format::Bold(true)),
            Err(WaveError::OutOfRange { .. })
        ));
        wave.reply(blip, BOB, "A reply").unwrap();
        wave.delete_blip(blip, ADA).unwrap();
        assert!(matches!(
            wave.format_blip(blip, ADA, 0, 1, &Format::Bold(true)),
            Err(WaveError::DeletedBlip(_))
        ));
        assert_eq!(wave.blip(blip).unwrap().spans, []);
    }

    /// What a wavelet looked like at one moment, as its live handle saw it.
    struct Seen {
        head: Head,
        content: LoroValue,
        roles: Vec<(String, Role)>,
        texts: Vec<(BlipId, String, Option<String>, bool)>,
    }

    fn see(store: &Store, wavelet: &Wavelet<'_>) -> Seen {
        Seen {
            head: store.head(wavelet.wave_id(), wavelet.id()).unwrap(),
            content: wavelet.content(),
            roles: wavelet.roles().unwrap(),
            texts: wavelet
                .all_blips()
                .into_iter()
                .map(|id| {
                    let blip = wavelet.blip(id).unwrap();
                    (id, blip.text, blip.author, blip.deleted)
                })
                .collect(),
        }
    }

    #[test]
    fn history_checkout_reads_any_earlier_version_and_leaves_the_live_document_alone() {
        const EVE: &str = "eve@example.org";
        let store = store();
        let wave_id = Wave::create(&store, "Trip plan", ADA)
            .unwrap()
            .id()
            .to_owned();
        let mut wave = Wavelet::open(&store, &wave_id, ROOT_WAVELET).unwrap();

        // Every kind of change the log can hold, with what the wavelet
        // looked like after each one.
        let mut seen = vec![see(&store, &wave)];
        macro_rules! step {
            ($change:expr) => {{
                let made = $change;
                seen.push(see(&store, &wave));
                made
            }};
        }
        step!(wave.add_participant(ADA, BOB).unwrap());
        let first = step!(wave.add_blip(ADA, "Where shall we go?").unwrap());
        step!(wave.edit_blip(first, BOB, 0, 5, "Where on earth").unwrap());
        let reply = step!(wave.reply(first, BOB, "Lisbon").unwrap());
        step!(wave.reply_inline(first, 5, ADA, "all four of us?").unwrap());
        step!(
            wave.format_blip(first, ADA, 0, 5, &Format::Bold(true))
                .unwrap()
        );
        // A snapshot is saved part of the way through: positions before it
        // must still be readable afterwards.
        let snapshot_at = wave.snapshot().unwrap();
        step!(wave.add_participant(BOB, EVE).unwrap());
        step!(wave.set_role(ADA, EVE, Role::ReadOnly).unwrap());
        let mut bob = replica(&wave, BOB);
        bob.edit_blip(reply, 6, 0, ", in May").unwrap();
        let update = bob.take_update().unwrap().unwrap();
        step!(wave.apply_update(BOB, &update).unwrap().unwrap());
        step!(wave.delete_blip(reply, ADA).unwrap());
        step!(wave.remove_participant(ADA, EVE).unwrap());
        let second = step!(wave.add_blip(ADA, "And when?").unwrap());
        wave.snapshot().unwrap();

        let last = store.head(&wave_id, ROOT_WAVELET).unwrap();
        assert!(snapshot_at > 3 && snapshot_at < last.seq);
        // Each change above was one entry, so every position of the log is
        // one of the moments recorded.
        assert_eq!(
            seen.iter().map(|seen| seen.head.seq).collect::<Vec<_>>(),
            (1..=last.seq).collect::<Vec<_>>()
        );

        // What the store and the live handle hold before the past is read.
        let log_before = store.changes_after(&wave_id, ROOT_WAVELET, 0).unwrap();
        let snapshot_before = store.latest_snapshot(&wave_id, ROOT_WAVELET).unwrap();
        let participants_before = store.participant_roles(&wave_id, ROOT_WAVELET).unwrap();
        let live_before = see(&store, &wave);
        let version_before = wave.document.version();

        // Every earlier position reads as the wavelet did at the time: the
        // same document, the same text and authors, the same participants
        // and roles, under the position's own hash.
        for then in &seen {
            let past = Wavelet::at(&store, &wave_id, ROOT_WAVELET, then.head.seq).unwrap();
            assert_eq!(past.head(), then.head);
            // (An empty document lists its empty tree of blips only once
            // something has looked at it, so before the first blip the
            // comparison is of the blips, below.)
            if !then.texts.is_empty() {
                assert_eq!(past.content(), then.content, "position {}", then.head.seq);
            }
            assert_eq!(past.roles(), then.roles, "position {}", then.head.seq);
            let texts: Vec<_> = past
                .all_blips()
                .into_iter()
                .map(|id| {
                    let blip = past.blip(id).unwrap();
                    (id, blip.text, blip.author, blip.deleted)
                })
                .collect();
            assert_eq!(texts, then.texts, "position {}", then.head.seq);
            // A replica started from what is served for that position
            // reads the same.
            let replica = Document::from_snapshot(&past.export_snapshot().unwrap()).unwrap();
            if then.texts.is_empty() {
                assert!(replica.all_blips().is_empty());
            } else {
                assert_eq!(replica.content(), then.content);
            }
        }
        // The positions really do differ: this is not the live document
        // served again and again.
        let texts_at = |seq: u64| -> Vec<String> {
            let past = Wavelet::at(&store, &wave_id, ROOT_WAVELET, seq).unwrap();
            past.blips_in(None)
                .unwrap()
                .into_iter()
                .map(|blip| blip.text)
                .collect()
        };
        assert_eq!(texts_at(2), Vec::<String>::new());
        assert_eq!(texts_at(3), ["Where shall we go?"]);
        assert_eq!(texts_at(4), ["Where on earth shall we go?"]);
        assert_eq!(
            texts_at(last.seq),
            ["Where on earth shall we go?", "And when?"]
        );
        let reply_at = |seq: u64| {
            let past = Wavelet::at(&store, &wave_id, ROOT_WAVELET, seq).unwrap();
            past.blip(reply).map(|blip| (blip.text, blip.deleted)).ok()
        };
        assert_eq!(reply_at(4), None);
        assert_eq!(reply_at(5), Some(("Lisbon".to_owned(), false)));
        let deleted_at = seen
            .iter()
            .find(|seen| !seen.texts.iter().any(|(id, ..)| *id == reply) && seen.head.seq > 5)
            .unwrap()
            .head
            .seq;
        assert_eq!(
            reply_at(deleted_at - 1),
            Some(("Lisbon, in May".to_owned(), false))
        );
        assert_eq!(reply_at(deleted_at), None);

        // The start of history is an empty wavelet with nobody in it, under
        // the hash the chain starts from.
        let start = Wavelet::at(&store, &wave_id, ROOT_WAVELET, 0).unwrap();
        assert_eq!(start.head().seq, 0);
        assert_eq!(start.head().hash, chain_start(&wave_id, ROOT_WAVELET));
        assert!(start.all_blips().is_empty());
        assert!(start.roles().is_empty());

        // There is nothing past the end.
        assert!(matches!(
            Wavelet::at(&store, &wave_id, ROOT_WAVELET, last.seq + 1),
            Err(WaveError::NoSuchPosition { seq, head }) if seq == last.seq + 1 && head == last.seq
        ));
        assert!(matches!(
            Wavelet::at(&store, &wave_id, ROOT_WAVELET, u64::MAX),
            Err(WaveError::NoSuchPosition { .. })
        ));
        assert!(Wavelet::at(&store, &wave_id, "conv+nothing", 0).is_err());

        // The list of history has one entry for each position, saying what
        // happened there and who did it.
        let history = Wavelet::history(&store, &wave_id, ROOT_WAVELET, 0, usize::MAX).unwrap();
        assert_eq!(history.len() as u64, last.seq);
        // It can be read in parts, from any position, and is the same.
        assert_eq!(
            Wavelet::history(&store, &wave_id, ROOT_WAVELET, 0, 4).unwrap(),
            history[..4]
        );
        assert_eq!(
            Wavelet::history(&store, &wave_id, ROOT_WAVELET, 4, 3).unwrap(),
            history[4..7]
        );
        assert_eq!(
            Wavelet::history(&store, &wave_id, ROOT_WAVELET, last.seq - 1, 50).unwrap(),
            history[history.len() - 1..]
        );
        assert!(
            Wavelet::history(&store, &wave_id, ROOT_WAVELET, last.seq, 50)
                .unwrap()
                .is_empty()
        );
        assert!(
            Wavelet::history(&store, &wave_id, ROOT_WAVELET, u64::MAX, 50)
                .unwrap()
                .is_empty()
        );
        for (entry, then) in history.iter().zip(&seen) {
            assert_eq!((entry.seq, entry.hash), (then.head.seq, then.head.hash));
        }
        let events: Vec<_> = history
            .iter()
            .map(|entry| (entry.event.clone(), entry.author.as_deref()))
            .collect();
        assert_eq!(events[0], (HistoryEvent::Added(ADA.to_owned()), Some(ADA)));
        assert_eq!(events[1], (HistoryEvent::Added(BOB.to_owned()), Some(ADA)));
        assert_eq!(events[2], (HistoryEvent::Update, Some(ADA)));
        assert_eq!(events[3], (HistoryEvent::Update, Some(BOB)));
        assert!(events.contains(&(HistoryEvent::Added(EVE.to_owned()), Some(BOB))));
        assert!(events.contains(&(
            HistoryEvent::RoleSet(EVE.to_owned(), Role::ReadOnly),
            Some(ADA)
        )));
        assert!(events.contains(&(HistoryEvent::Removed(EVE.to_owned()), Some(ADA))));

        // Reading the past changed nothing: not the log, the saved
        // snapshot or the participant list in the store, and not the
        // document of the handle that was open all along.
        assert_eq!(
            store.changes_after(&wave_id, ROOT_WAVELET, 0).unwrap(),
            log_before
        );
        assert_eq!(
            store.latest_snapshot(&wave_id, ROOT_WAVELET).unwrap(),
            snapshot_before
        );
        assert_eq!(
            store.participant_roles(&wave_id, ROOT_WAVELET).unwrap(),
            participants_before
        );
        assert_eq!(store.verify_log(&wave_id, ROOT_WAVELET).unwrap().head, last);
        let live_after = see(&store, &wave);
        assert_eq!(live_after.head, live_before.head);
        assert_eq!(live_after.content, live_before.content);
        assert_eq!(live_after.texts, live_before.texts);
        assert_eq!(wave.document.version(), version_before);

        // The live wavelet carries on from where it was, and what was the
        // present is now one more readable position of the past.
        wave.edit_blip(second, BOB, 9, 0, " Soon.").unwrap();
        assert_eq!(wave.blip(second).unwrap().text, "And when? Soon.");
        assert_eq!(
            store.head(&wave_id, ROOT_WAVELET).unwrap().seq,
            last.seq + 1
        );
        let past = Wavelet::at(&store, &wave_id, ROOT_WAVELET, last.seq).unwrap();
        assert_eq!(past.content(), live_before.content);
        assert_eq!(past.blip(second).unwrap().text, "And when?");
        let now = Wavelet::at(&store, &wave_id, ROOT_WAVELET, last.seq + 1).unwrap();
        assert_eq!(now.content(), wave.content());
    }
}
