-- Version 1. The rules that must never be broken are constraints here, not only checks in the code:
--   * a parent, a selected reply, the current leaf and the end of a summary belong to the same conversation;
--   * a selected reply really is a child of the message that selects it;
--   * a parent is always older than its child (parent_id < id), so a cycle cannot be stored.
-- Ids are AUTOINCREMENT: the id of something deleted is never given out again.
CREATE TABLE conversations (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    title           TEXT    NOT NULL,
    pinned          INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL,
    version         INTEGER NOT NULL DEFAULT 1,
    current_leaf    INTEGER,
    selected_root   INTEGER,
    target          TEXT,
    imported_target TEXT,
    settings        TEXT    NOT NULL DEFAULT '{}',
    deleted_at      INTEGER,
    FOREIGN KEY (id, current_leaf)  REFERENCES messages (conversation_id, id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY (id, selected_root) REFERENCES messages (conversation_id, id) DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX conversations_list ON conversations (pinned, updated_at, id) WHERE deleted_at IS NULL;

CREATE TABLE messages (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id INTEGER NOT NULL REFERENCES conversations (id) ON DELETE CASCADE,
    parent_id       INTEGER CHECK (parent_id < id),
    selected_child  INTEGER,
    deletion_id     INTEGER,
    role            TEXT    NOT NULL CHECK (role IN ('user', 'assistant')),
    status          TEXT    NOT NULL CHECK (status IN ('generating', 'done', 'stopped', 'failed', 'interrupted', 'refused')),
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL,
    model           TEXT,
    target          TEXT,
    usage           TEXT,
    finish_reason   TEXT,
    content         TEXT    NOT NULL,
    thinking        TEXT    NOT NULL DEFAULT '',
    UNIQUE (conversation_id, id),
    UNIQUE (parent_id, id),
    FOREIGN KEY (conversation_id, parent_id) REFERENCES messages (conversation_id, id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY (id, selected_child)         REFERENCES messages (parent_id, id)       DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX messages_generating ON messages (id) WHERE status = 'generating';

CREATE TABLE message_files (
    message_id INTEGER NOT NULL REFERENCES messages (id) ON DELETE CASCADE,
    position   INTEGER NOT NULL,
    hash       TEXT    NOT NULL,
    name       TEXT    NOT NULL,
    mime       TEXT    NOT NULL,
    size       INTEGER NOT NULL,
    PRIMARY KEY (message_id, position)
) WITHOUT ROWID;
CREATE INDEX message_files_hash ON message_files (hash);

CREATE TABLE summaries (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id INTEGER NOT NULL,
    covers_to       INTEGER NOT NULL,
    deletion_id     INTEGER,
    content         TEXT    NOT NULL,
    model           TEXT,
    created_at      INTEGER NOT NULL,
    FOREIGN KEY (conversation_id, covers_to) REFERENCES messages (conversation_id, id) ON DELETE CASCADE
);
CREATE INDEX summaries_end ON summaries (conversation_id, covers_to);

-- One message and everything under it, hidden and waiting to be undone or purged. The four pointers say what the deletion
-- found and what it left, so an undo puts back only what nobody has changed since. They are not foreign keys: the message a
-- pointer names may be purged by another deletion first.
CREATE TABLE deletions (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id INTEGER NOT NULL REFERENCES conversations (id) ON DELETE CASCADE,
    top             INTEGER NOT NULL,
    created_at      INTEGER NOT NULL,
    old_leaf        INTEGER,
    new_leaf        INTEGER,
    old_selected    INTEGER,
    new_selected    INTEGER
);
CREATE INDEX deletions_conversation ON deletions (conversation_id);

-- The attachments the copy made before an upgrade still needs. Emptied when that copy is removed.
CREATE TABLE snapshot_files (hash TEXT PRIMARY KEY) WITHOUT ROWID;
