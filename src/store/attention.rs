//! Resolving a document's `attention` flag with a comment (JD-159 REQ-08).

use super::comments::{Answers, check_new};
use super::documents::live_row;
use super::{Actor, AddedComment, Changed, Error, NewComment, Store, begin_write};

/// The front matter key of the flag, on a document's main file.
const KEY: &str = "attention";

/// The flag a person answers, as the page showed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttentionShown<'a> {
    /// The document's ID.
    pub document_id: &'a str,
    /// The flag's text.
    pub text: &'a str,
}

/// What [`Store::resolve_attention`] wrote.
#[derive(Debug)]
pub struct ResolvedAttention {
    /// The comment.
    pub comment: AddedComment,
    /// The revision that removed the flag. An error when the comment was
    /// written and this then failed: the flag is still there.
    pub cleared: Result<Changed, Error>,
}

impl Store {
    /// Resolves the `attention` flag a person was shown, with their
    /// answer: a comment that names the flag (`resolved_attention`), then
    /// the document's revision that removes it, "Attention resolved in
    /// JD-n-m", under one write lock (D-16). Everything is checked before
    /// the first write. The status, and so any approval, stays as it is
    /// (D-07); other changes to the document since do not conflict (D-17).
    ///
    /// When the comment is written and the revision then fails, the flag
    /// stays lit and [`ResolvedAttention::cleared`] is the error.
    ///
    /// # Errors
    ///
    /// Returns [`Error::AttentionChanged`] when the flag's text is no
    /// longer `shown`, or it is gone, and the errors of
    /// [`Store::add_comment`] and [`Store::change_front_matter`]; nothing
    /// is then written.
    pub fn resolve_attention(
        &mut self,
        actor: &Actor,
        shown: &AttentionShown<'_>,
        content: &str,
    ) -> Result<ResolvedAttention, Error> {
        let comment = NewComment {
            document_id: shown.document_id,
            content,
            reply_to: None,
        };
        let id = check_new(actor, &comment)?;
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        let id = live_row(&self.conn, &id)?.id;
        let now = self.attention_text(&id)?;
        if now.as_deref() != Some(shown.text) {
            return Err(Error::AttentionChanged { id, now });
        }
        self.check_key_removal(actor, &id, KEY)?;
        let comment = self.add_comment_locked(actor, &comment, Answers::Attention(shown.text))?;
        let summary = format!("Attention resolved in {}", comment.comment_id);
        let cleared = self.remove_key_locked(actor, &id, KEY, &summary);
        Ok(ResolvedAttention { comment, cleared })
    }
}
