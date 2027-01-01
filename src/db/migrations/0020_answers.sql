-- 0.7.10 (JD-179 D-09, D-13): questions in documents and the answers to
-- them. `questions`, `answer_sets` and `documents.last_answers_seq` are
-- index data: written with the text or the comment they come from, and
-- rebuilt by `reindex`. No document had a question before 0.7.10, so the
-- upgrade needs no rebuild. `unsent_answers` is not in the vault: `reindex`
-- keeps it, and only a backup brings it back.

-- How many times answers to a document's questions were sent or revoked:
-- the position an agent has read them up to.
ALTER TABLE documents ADD COLUMN last_answers_seq INTEGER NOT NULL DEFAULT 0;

-- One row per question a live file asks, in order. `file_id` is NULL for
-- the main file. `choices` is a JSON array, NULL for a question without
-- them. `text` is the question's own Markdown.
CREATE TABLE questions (
    id          INTEGER PRIMARY KEY,
    document_id TEXT NOT NULL REFERENCES documents (id),
    file_id     INTEGER REFERENCES document_files (id),
    question_id TEXT NOT NULL,
    kind        TEXT NOT NULL,
    choices     TEXT,
    suggestion  TEXT,
    required    INTEGER NOT NULL CHECK (required IN (0, 1)),
    text        TEXT NOT NULL
) STRICT;

CREATE INDEX questions_document ON questions (document_id);
CREATE INDEX questions_file ON questions (file_id) WHERE file_id IS NOT NULL;

-- One row per comment that holds a person's answers. `file` is the path of
-- the file answered at `revision` of the document, NULL for the main file.
-- `answers` is the comment's `answers` key as JSON: each question as it was
-- asked, and what was said to it; NULL while the comment is removed.
-- `sent_seq` and `revoked_seq` are positions of `last_answers_seq`.
CREATE TABLE answer_sets (
    comment_id        INTEGER PRIMARY KEY REFERENCES comments (id),
    file              TEXT,
    revision          INTEGER NOT NULL,
    feedback          INTEGER NOT NULL CHECK (feedback IN (0, 1)),
    role              TEXT NOT NULL,
    answers           TEXT,
    sent_seq          INTEGER NOT NULL,
    accepted_at       TEXT,
    accepted_by       TEXT,
    accepted_by_key   TEXT,
    returned_at       TEXT,
    returned_by       TEXT,
    returned_by_key   TEXT,
    returned_question TEXT,
    revoked_at        TEXT,
    revoked_by        TEXT,
    revoked_seq       INTEGER
) STRICT;

-- What a signed-in user has answered and not sent, private to them: what
-- differs from their last set for the file, comment `base` of the document
-- (0 before the first). `file` is the file's path at `revision`, '' for the
-- main file. `given_at` is in milliseconds, by the server's clock. `given`
-- is the answer with the question as it was then, as JSON; NULL while they
-- wrote only a comment.
CREATE TABLE unsent_answers (
    user_id     TEXT NOT NULL REFERENCES users (id),
    document_id TEXT NOT NULL,
    file        TEXT NOT NULL,
    question_id TEXT NOT NULL,
    revision    INTEGER NOT NULL,
    base        INTEGER NOT NULL,
    given_at    INTEGER NOT NULL,
    comment     TEXT NOT NULL,
    given       TEXT,
    PRIMARY KEY (user_id, document_id, file, question_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX unsent_answers_document ON unsent_answers (document_id);
