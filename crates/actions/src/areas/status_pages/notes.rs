//! What a team writes for its visitors, such as "We are working on it".

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::WriteTx;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{PERMISSION, StatusPage, clean_text, find, save, target};
use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, register_action};

const MOST_NOTES: usize = 200;
const LONGEST_TITLE: usize = 200;
const LONGEST_TEXT: usize = 2000;
/// Bytes of all notes together, because every visit reads the page from the database.
const MOST_BYTES: usize = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    /// Something does not work, and the team is on it.
    Problem,
    /// Planned work.
    Work,
    /// Anything else, which says nothing about the state.
    Info,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    pub kind: NoteKind,
    pub title: String,
    /// Shown as it is, never as HTML or as links.
    pub text: String,
    pub at: i64,
    /// When the problem or the work was over.
    pub over_at: Option<i64>,
}

fn describe(note: Option<&Note>) -> Value {
    json!(note)
}

fn found<'a>(page: &'a StatusPage, id: &str) -> Option<&'a Note> {
    page.notes.iter().find(|note| note.id == id)
}

/// Writes a note, or changes the one with this ID.
#[derive(Serialize, Deserialize)]
pub struct WriteStatusNote {
    pub page_id: String,
    note_id: String,
    /// A note with this ID has to be there already.
    #[serde(default)]
    change: bool,
    pub kind: NoteKind,
    pub title: String,
    pub text: String,
    pub over: bool,
    /// Only used by undo, to put back a note as it was.
    #[serde(default)]
    old: Option<Note>,
}

impl WriteStatusNote {
    pub fn new(page_id: String, kind: NoteKind, title: String, text: String) -> Self {
        let note_id = new_id("note");
        Self { page_id, note_id, change: false, kind, title, text, over: false, old: None }
    }

    pub fn change(
        page_id: String,
        note_id: String,
        kind: NoteKind,
        title: String,
        text: String,
        over: bool,
    ) -> Self {
        Self { page_id, note_id, change: true, kind, title, text, over, old: None }
    }

    /// The note as visitors see it. The times are set by `apply`, because the same plan must give
    /// the same answer later.
    fn checked(&self, page: &StatusPage) -> Result<Note> {
        let before = found(page, &self.note_id);
        if self.change && before.is_none() {
            return Err(Error::not_found("note"));
        }
        let new = match &self.old {
            Some(old) => old.clone(),
            None => {
                let title = clean_text("title", &self.title, LONGEST_TITLE)?;
                if title.is_empty() || title.contains('\n') {
                    return Err(Error::invalid("title", "Write a title of one line."));
                }
                Note {
                    id: self.note_id.clone(),
                    kind: self.kind,
                    title,
                    text: clean_text("text", &self.text, LONGEST_TEXT)?,
                    at: before.map_or(0, |note| note.at),
                    over_at: before.and_then(|note| note.over_at).filter(|_| self.over),
                }
            }
        };
        // Also for undo, or deleting and undoing in turns would fill a page without end.
        if before.is_none() && page.notes.len() >= MOST_NOTES {
            let message = format!("A page holds {MOST_NOTES} notes. Delete an old one first.");
            return Err(Error::conflict(message));
        }
        let bytes = |note: &Note| note.title.len() + note.text.len();
        let others = page.notes.iter().filter(|note| note.id != self.note_id);
        if others.map(bytes).sum::<usize>() + bytes(&new) > MOST_BYTES {
            let message = "The notes of this page are too long together. Delete an old one first.";
            return Err(Error::conflict(message));
        }
        Ok(new)
    }
}

register_action!(WriteStatusNote);

#[async_trait]
impl Action for WriteStatusNote {
    const NAME: &'static str = "status_pages.write_note";
    const PERMISSION: &'static str = PERMISSION;
    // The whole internet reads it, in the name of the team.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(target(&find(tx, &self.page_id).await?.team_id, &self.page_id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let page = find(tx, &self.page_id).await?;
        let new = self.checked(&page)?;
        let over = self.old.as_ref().map_or(self.over, |old| old.over_at.is_some());
        let after = json!({
            "kind": new.kind, "title": new.title, "text": new.text, "over": over,
        });
        let before = describe(found(&page, &self.note_id));
        Ok(Change { before, after, warnings: Vec::new() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let mut page = find(tx, &self.page_id).await?;
        let before = found(&page, &self.note_id).cloned();
        let mut new = self.checked(&page)?;
        if self.old.is_none() {
            let now = cx.clock.now_ms();
            if before.is_none() {
                new.at = now;
            }
            if self.over && new.over_at.is_none() {
                new.over_at = Some(now);
            }
        }
        page.notes.retain(|note| note.id != new.id);
        page.notes.push(new.clone());
        page.notes.sort_by(|a, b| (b.at, &b.id).cmp(&(a.at, &a.id)));
        save(tx, &self.page_id, Some(&page)).await?;
        let undo = match before {
            None => Undo::Run {
                action: DeleteStatusNote::NAME,
                args: json!({ "page_id": self.page_id, "note_id": self.note_id }),
                expects: describe(Some(&new)),
            },
            Some(old) => put_back(&self.page_id, &old, describe(Some(&new))),
        };
        Ok((Ref { id: self.note_id.clone() }, undo))
    }
}

fn put_back(page_id: &str, old: &Note, expects: Value) -> Undo {
    let args = json!({
        "page_id": page_id,
        "note_id": old.id,
        "kind": old.kind,
        "title": old.title,
        "text": old.text,
        "over": old.over_at.is_some(),
        "old": old,
    });
    Undo::Run { action: WriteStatusNote::NAME, args, expects }
}

#[derive(Serialize, Deserialize)]
pub struct DeleteStatusNote {
    pub page_id: String,
    pub note_id: String,
}

register_action!(DeleteStatusNote);

#[async_trait]
impl Action for DeleteStatusNote {
    const NAME: &'static str = "status_pages.delete_note";
    const PERMISSION: &'static str = PERMISSION;
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(target(&find(tx, &self.page_id).await?.team_id, &self.page_id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let page = find(tx, &self.page_id).await?;
        let note = found(&page, &self.note_id).ok_or_else(|| Error::not_found("note"))?;
        Ok(Change { before: describe(Some(note)), after: Value::Null, warnings: Vec::new() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let mut page = find(tx, &self.page_id).await?;
        let old = found(&page, &self.note_id).ok_or_else(|| Error::not_found("note"))?.clone();
        page.notes.retain(|note| note.id != self.note_id);
        save(tx, &self.page_id, Some(&page)).await?;
        Ok((Ref { id: self.note_id.clone() }, put_back(&self.page_id, &old, Value::Null)))
    }
}
