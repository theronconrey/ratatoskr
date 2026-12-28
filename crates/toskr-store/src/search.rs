//! Search over the text of waves.
//!
//! The index is not part of the store. It lives in a file of its own beside
//! the store's, and holds nothing that cannot be worked out again from the
//! store: the title of each wave and the text of each blip of each
//! conversation, in SQLite's full-text index. Deleting the file loses
//! nothing; the index is empty until it is rebuilt.
//!
//! The store keeps documents as bytes that only the wave model can read, so
//! it is the wave model that hands the text over, with
//! [`Store::index_items`] as changes are logged and
//! [`Store::index_wavelet`] to index a conversation whole. Titles the store
//! knows itself.
//!
//! Who may see a hit is not recorded in the index. It is asked of the
//! store's participant list each time a search runs, conversation by
//! conversation, so that someone removed from a conversation stops finding
//! its text at once, and a conversation within a wave stays its own
//! participants' alone. A participant's own data wavelet is never indexed.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::{
    CONVERSATION_PREFIX, KIND_UPDATE, Result, Store, StoreError, normalize_address, seq_from_sql,
    seq_to_sql,
};

/// The version of the index's own layout. An index of another version is
/// emptied and laid out afresh when the store is opened.
pub const SEARCH_INDEX_VERSION: u32 = 1;

/// The longest query that is searched for, in bytes. A longer one finds
/// nothing.
pub const MAX_QUERY_BYTES: usize = 200;

/// The most words of a query that are used.
const MAX_QUERY_WORDS: usize = 12;

/// The most waves one search returns.
pub const MAX_SEARCH_HITS: usize = 50;

/// Marks around the matched words in a snippet as SQLite returns it.
const MARK_START: char = '\u{2}';
const MARK_END: char = '\u{3}';

/// A wave found by a search, with where in it the best match is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub wave: String,
    /// The wave's title as it is now.
    pub title: String,
    /// The conversation and the blip in it whose text matched, or `None`
    /// if it was the wave's title that matched.
    pub place: Option<(String, String)>,
    /// The matching text with a little of what is around it, in pieces:
    /// each piece with whether it is one of the words searched for.
    pub snippet: Vec<(String, bool)>,
}

/// Where the index of the store at `store` is kept: the same path with
/// `.search` added.
pub(crate) fn index_path(store: &Path) -> PathBuf {
    let mut path = store.as_os_str().to_owned();
    path.push(".search");
    PathBuf::from(path)
}

fn unusable(path: Option<&Path>, err: &rusqlite::Error) -> StoreError {
    StoreError::SearchIndex {
        path: path.map_or_else(|| "memory".to_owned(), |path| path.display().to_string()),
        reason: err.to_string(),
    }
}

/// Makes the index at `path`, or one in memory, part of the connection as
/// the schema `search`, laying it out if it is new or of another version.
pub(crate) fn attach(conn: &Connection, path: Option<&Path>) -> Result<()> {
    let target = path.map_or_else(
        || ":memory:".to_owned(),
        |path| path.to_string_lossy().into_owned(),
    );
    let ready = || -> rusqlite::Result<()> {
        conn.execute("ATTACH DATABASE ?1 AS search", params![target])?;
        let version: u32 = conn.query_row(
            "SELECT user_version FROM search.pragma_user_version",
            [],
            |row| row.get(0),
        )?;
        if version != SEARCH_INDEX_VERSION {
            conn.execute_batch(&format!(
                "BEGIN;
                 DROP TABLE IF EXISTS search.body;
                 DROP TABLE IF EXISTS search.item;
                 DROP TABLE IF EXISTS search.indexed;
                 CREATE TABLE search.item (
                     id         INTEGER PRIMARY KEY,
                     wave_id    TEXT NOT NULL,
                     wavelet_id TEXT NOT NULL,
                     item       TEXT NOT NULL,
                     UNIQUE (wave_id, wavelet_id, item)
                 ) STRICT;
                 CREATE VIRTUAL TABLE search.body USING fts5(
                     text, tokenize = \"unicode61 remove_diacritics 2\", prefix = '2 3 4'
                 );
                 CREATE TABLE search.indexed (
                     wave_id    TEXT NOT NULL,
                     wavelet_id TEXT NOT NULL,
                     seq        INTEGER NOT NULL,
                     PRIMARY KEY (wave_id, wavelet_id)
                 ) STRICT, WITHOUT ROWID;
                 PRAGMA search.user_version = {SEARCH_INDEX_VERSION};
                 COMMIT;"
            ))?;
        }
        Ok(())
    };
    ready().map_err(|err| unusable(path, &err))
}

/// Sets, or with `None` or blank text removes, what the index holds for one
/// item. A wave's title is the item with empty wavelet and item ids.
fn put(
    tx: &Transaction<'_>,
    wave_id: &str,
    wavelet_id: &str,
    item: &str,
    text: Option<&str>,
) -> Result<()> {
    let id: Option<i64> = tx
        .query_row(
            "SELECT id FROM search.item WHERE wave_id = ?1 AND wavelet_id = ?2 AND item = ?3",
            params![wave_id, wavelet_id, item],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = id {
        tx.execute("DELETE FROM search.body WHERE rowid = ?1", params![id])?;
    }
    match (text.filter(|text| !text.trim().is_empty()), id) {
        (Some(text), Some(id)) => {
            tx.execute(
                "INSERT INTO search.body (rowid, text) VALUES (?1, ?2)",
                params![id, text],
            )?;
        }
        (Some(text), None) => {
            tx.execute(
                "INSERT INTO search.item (wave_id, wavelet_id, item) VALUES (?1, ?2, ?3)",
                params![wave_id, wavelet_id, item],
            )?;
            tx.execute(
                "INSERT INTO search.body (rowid, text) VALUES (?1, ?2)",
                params![tx.last_insert_rowid(), text],
            )?;
        }
        (None, Some(id)) => {
            tx.execute("DELETE FROM search.item WHERE id = ?1", params![id])?;
        }
        (None, None) => {}
    }
    Ok(())
}

/// Indexes a wave's title. Called by the store wherever a title is set.
pub(crate) fn index_title(conn: &Connection, wave_id: &str, title: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    put(&tx, wave_id, "", "", Some(title))?;
    tx.commit()?;
    Ok(())
}

fn set_indexed(tx: &Transaction<'_>, wave_id: &str, wavelet_id: &str, seq: u64) -> Result<()> {
    tx.execute(
        "INSERT INTO search.indexed (wave_id, wavelet_id, seq) VALUES (?1, ?2, ?3)
         ON CONFLICT (wave_id, wavelet_id) DO UPDATE SET seq = excluded.seq",
        params![wave_id, wavelet_id, seq_to_sql(seq)],
    )?;
    Ok(())
}

/// The full-text expression for what someone typed: every word must be
/// there, and the last may be the start of a longer word, since it may not
/// be finished. `None` if there is nothing to search for.
///
/// Only letters and digits are taken from the query, each word quoted, so
/// nothing typed is read as an operator of the index's query language.
fn match_expression(query: &str) -> Option<String> {
    if query.len() > MAX_QUERY_BYTES {
        return None;
    }
    let words: Vec<&str> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(MAX_QUERY_WORDS)
        .collect();
    let (last, whole) = words.split_last()?;
    let mut expression = String::new();
    for word in whole {
        expression.push_str(&format!("\"{word}\" "));
    }
    expression.push_str(&format!("\"{last}\"*"));
    Some(expression)
}

/// Splits a snippet at the marks SQLite put around the matched words.
fn pieces(marked: &str) -> Vec<(String, bool)> {
    let mut pieces = Vec::new();
    let mut piece = String::new();
    let mut matched = false;
    for c in marked.chars() {
        if c == MARK_START || c == MARK_END {
            if !piece.is_empty() {
                pieces.push((std::mem::take(&mut piece), matched));
            }
            matched = c == MARK_START;
        } else {
            piece.push(c);
        }
    }
    if !piece.is_empty() {
        pieces.push((piece, matched));
    }
    pieces
}

impl Store {
    /// Where the search index of the store at `store_path` is kept. The
    /// file can be deleted while no server has the store open; the index is
    /// then empty until it is rebuilt.
    pub fn search_index_path(store_path: impl AsRef<Path>) -> PathBuf {
        index_path(store_path.as_ref())
    }

    /// Replaces everything the index holds for one conversation wavelet
    /// with `items`, each a blip's id and its text, and records that the
    /// index has the conversation as its log stood at position `seq`.
    ///
    /// Only conversations are indexed: for any other wavelet, such as a
    /// participant's own data, this does nothing.
    pub fn index_wavelet(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        seq: u64,
        items: &[(String, String)],
    ) -> Result<()> {
        self.require_wavelet(wave_id, wavelet_id)?;
        if !wavelet_id.starts_with(CONVERSATION_PREFIX) {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM search.body WHERE rowid IN (
                 SELECT id FROM search.item WHERE wave_id = ?1 AND wavelet_id = ?2
             )",
            params![wave_id, wavelet_id],
        )?;
        tx.execute(
            "DELETE FROM search.item WHERE wave_id = ?1 AND wavelet_id = ?2",
            params![wave_id, wavelet_id],
        )?;
        for (item, text) in items {
            put(&tx, wave_id, wavelet_id, item, Some(text))?;
        }
        set_indexed(&tx, wave_id, wavelet_id, seq)?;
        tx.commit()?;
        Ok(())
    }

    /// Brings the index up to date with one logged change to a
    /// conversation wavelet: `items` are the blips the change at position
    /// `seq` touched, each with its text now, or `None` if it is gone.
    ///
    /// Returns `false`, having changed nothing, if the index does not hold
    /// the conversation as it stood just before that change, because an
    /// earlier change was never indexed or the index is new. The caller
    /// then indexes the conversation whole with [`Store::index_wavelet`].
    pub fn index_items(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        seq: u64,
        items: &[(String, Option<String>)],
    ) -> Result<bool> {
        self.require_wavelet(wave_id, wavelet_id)?;
        if !wavelet_id.starts_with(CONVERSATION_PREFIX) {
            return Ok(true);
        }
        let tx = self.conn.unchecked_transaction()?;
        let indexed: i64 = tx
            .query_row(
                "SELECT seq FROM search.indexed WHERE wave_id = ?1 AND wavelet_id = ?2",
                params![wave_id, wavelet_id],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let before: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM wavelet_change
             WHERE wave_id = ?1 AND wavelet_id = ?2 AND kind = ?3 AND seq < ?4",
            params![wave_id, wavelet_id, KIND_UPDATE, seq_to_sql(seq)],
            |row| row.get(0),
        )?;
        if indexed != before {
            return Ok(false);
        }
        for (item, text) in items {
            put(&tx, wave_id, wavelet_id, item, text.as_deref())?;
        }
        set_indexed(&tx, wave_id, wavelet_id, seq)?;
        tx.commit()?;
        Ok(true)
    }

    /// The conversation wavelets whose text in the index is not that of
    /// their newest logged change, as (wave id, wavelet id): all of them
    /// after the index was deleted or emptied.
    pub fn search_index_behind(&self) -> Result<Vec<(String, String)>> {
        let mut query = self.conn.prepare(
            "SELECT l.wave_id, l.id FROM main.wavelet l
             WHERE substr(l.id, 1, length(?1)) = ?1
               AND COALESCE((SELECT MAX(c.seq) FROM main.wavelet_change c
                             WHERE c.wave_id = l.wave_id AND c.wavelet_id = l.id
                               AND c.kind = ?2), 0)
                != COALESCE((SELECT x.seq FROM search.indexed x
                             WHERE x.wave_id = l.wave_id AND x.wavelet_id = l.id), 0)
             ORDER BY l.wave_id, l.id",
        )?;
        let rows = query.query_map(params![CONVERSATION_PREFIX, KIND_UPDATE], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<(String, String)>>>()?)
    }

    /// Indexes the title of every wave whose title the index does not
    /// hold as it is now. Returns how many were put right.
    pub fn index_titles(&self) -> Result<usize> {
        let stale: Vec<(String, String)> = {
            let mut query = self.conn.prepare(
                "SELECT w.id, w.title FROM main.wave w
                 WHERE w.title IS NOT (
                     SELECT b.text FROM search.item i JOIN search.body b ON b.rowid = i.id
                     WHERE i.wave_id = w.id AND i.wavelet_id = '' AND i.item = ''
                 ) AND NOT (trim(w.title) = '' AND NOT EXISTS (
                     SELECT 1 FROM search.item i
                     WHERE i.wave_id = w.id AND i.wavelet_id = '' AND i.item = ''
                 ))",
            )?;
            let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (wave, title) in &stale {
            index_title(&self.conn, wave, title)?;
        }
        Ok(stale.len())
    }

    /// Empties the index, as deleting its file does.
    pub fn clear_search_index(&self) -> Result<()> {
        self.conn.execute_batch(
            "BEGIN;
             DELETE FROM search.body;
             DELETE FROM search.item;
             DELETE FROM search.indexed;
             COMMIT;",
        )?;
        Ok(())
    }

    /// The waves `address` may read in which `query` is found, the best
    /// match first, at most `limit` and never more than
    /// [`MAX_SEARCH_HITS`]. Every word of the query must be in the title or
    /// in one blip, in any order and whatever its case or accents; the last
    /// word may be the start of a longer one. A wave is given once, with
    /// its best match.
    ///
    /// A blip's text is found only by a participant, now, of the
    /// conversation it is in, and a title only by a participant of one of
    /// the wave's conversations.
    pub fn search(&self, address: &str, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let address = normalize_address(address)?;
        let limit = limit.min(MAX_SEARCH_HITS);
        let Some(expression) = match_expression(query) else {
            return Ok(Vec::new());
        };
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut found = self.conn.prepare(
            "SELECT i.wave_id, i.wavelet_id, i.item, w.title,
                    snippet(body, 0, char(2), char(3), '…', 16)
             FROM search.body
             JOIN search.item i ON i.id = body.rowid
             JOIN main.wave w ON w.id = i.wave_id
             WHERE body MATCH ?1
               AND EXISTS (
                   SELECT 1 FROM main.wavelet_participant p
                   WHERE p.wave_id = i.wave_id AND p.address = ?2
                     AND CASE WHEN i.wavelet_id = ''
                              THEN substr(p.wavelet_id, 1, length(?3)) = ?3
                              ELSE p.wavelet_id = i.wavelet_id END
               )
             ORDER BY rank, i.wave_id, i.wavelet_id, i.item",
        )?;
        let mut rows = found.query(params![expression, address, CONVERSATION_PREFIX])?;
        let mut hits: Vec<SearchHit> = Vec::new();
        while let Some(row) = rows.next()? {
            let wave: String = row.get(0)?;
            if hits.iter().any(|hit| hit.wave == wave) {
                continue;
            }
            let wavelet: String = row.get(1)?;
            let item: String = row.get(2)?;
            let snippet: String = row.get(4)?;
            hits.push(SearchHit {
                wave,
                title: row.get(3)?,
                place: (!wavelet.is_empty()).then_some((wavelet, item)),
                snippet: pieces(&snippet),
            });
            if hits.len() == limit {
                break;
            }
        }
        Ok(hits)
    }

    /// The log position the index has a conversation wavelet at, or 0.
    pub fn search_indexed_at(&self, wave_id: &str, wavelet_id: &str) -> Result<u64> {
        let seq: Option<i64> = self
            .conn
            .query_row(
                "SELECT seq FROM search.indexed WHERE wave_id = ?1 AND wavelet_id = ?2",
                params![wave_id, wavelet_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(seq.map_or(0, seq_from_sql))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_words_are_quoted_and_the_last_may_be_unfinished() {
        assert_eq!(match_expression("lisbon").as_deref(), Some("\"lisbon\"*"));
        assert_eq!(
            match_expression("  Trip to  Lis").as_deref(),
            Some("\"Trip\" \"to\" \"Lis\"*")
        );
        // Nothing typed is read as the index's own syntax.
        assert_eq!(
            match_expression("a\" OR text:b* NEAR(c) -d").as_deref(),
            Some("\"a\" \"OR\" \"text\" \"b\" \"NEAR\" \"c\" \"d\"*")
        );
        assert_eq!(match_expression(""), None);
        assert_eq!(match_expression(" \"*():- "), None);
        assert_eq!(match_expression(&"x".repeat(MAX_QUERY_BYTES + 1)), None);
        let many = vec!["w"; 40].join(" ");
        assert_eq!(
            match_expression(&many).unwrap().matches('"').count(),
            2 * MAX_QUERY_WORDS
        );
    }

    #[test]
    fn snippet_pieces_say_which_words_matched() {
        assert_eq!(
            pieces("go to \u{2}Lisbon\u{3} in \u{2}May\u{3}…"),
            [
                ("go to ".to_owned(), false),
                ("Lisbon".to_owned(), true),
                (" in ".to_owned(), false),
                ("May".to_owned(), true),
                ("…".to_owned(), false),
            ]
        );
        assert_eq!(pieces(""), []);
    }
}
