//! SQLite schema, pragmas, and migrations.

use rusqlite::Connection;

use crate::error::Result;

/// Ordered migration list. Append only -- never edit a shipped entry, or
/// libraries already at that version will diverge from fresh ones.
///
/// Index + 1 is the `user_version` the migration brings the database to.
const MIGRATIONS: &[&str] = &[
    // --- v1: assets, tags, palette ---
    r#"
    CREATE TABLE assets (
        id            INTEGER PRIMARY KEY,
        hash          TEXT    NOT NULL UNIQUE,
        ext           TEXT    NOT NULL,
        mime          TEXT    NOT NULL,
        width         INTEGER NOT NULL,
        height        INTEGER NOT NULL,
        bytes         INTEGER NOT NULL,
        original_name TEXT,
        source_url    TEXT,
        imported_at   INTEGER NOT NULL
    );
    CREATE INDEX assets_imported_at ON assets(imported_at DESC);

    CREATE TABLE tags (
        id   INTEGER PRIMARY KEY,
        name TEXT NOT NULL UNIQUE COLLATE NOCASE
    );

    CREATE TABLE asset_tags (
        asset_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
        tag_id   INTEGER NOT NULL REFERENCES tags(id)   ON DELETE CASCADE,
        -- 'manual' or 'auto'; auto tags get replaced wholesale on re-index,
        -- manual ones must survive it.
        source   TEXT NOT NULL DEFAULT 'manual',
        PRIMARY KEY (asset_id, tag_id)
    );
    CREATE INDEX asset_tags_tag ON asset_tags(tag_id);

    CREATE TABLE swatches (
        asset_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
        ordinal  INTEGER NOT NULL,
        weight   REAL    NOT NULL,
        l        REAL    NOT NULL,
        a        REAL    NOT NULL,
        b        REAL    NOT NULL,
        hex      TEXT    NOT NULL,
        PRIMARY KEY (asset_id, ordinal)
    );
    -- Colour search prefilters on a lightness band before computing exact
    -- distance in Rust, so l wants an index; a and b are checked in the same
    -- pass and do not.
    CREATE INDEX swatches_l ON swatches(l);
    "#,
    // --- v2: video ---
    // Existing rows are all images, so the default backfills them correctly
    // and no data migration is needed.
    r#"
    ALTER TABLE assets ADD COLUMN kind TEXT NOT NULL DEFAULT 'image';
    ALTER TABLE assets ADD COLUMN duration_ms INTEGER;
    CREATE INDEX assets_kind ON assets(kind);
    "#,
    // --- v3: boards ---
    r#"
    CREATE TABLE boards (
        id         INTEGER PRIMARY KEY,
        -- NOCASE so "Title Cards" and "title cards" cannot both exist; users
        -- reach for a board by name and two casings read as one board.
        name       TEXT    NOT NULL UNIQUE COLLATE NOCASE,
        created_at INTEGER NOT NULL
    );

    CREATE TABLE board_items (
        board_id INTEGER NOT NULL REFERENCES boards(id) ON DELETE CASCADE,
        asset_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
        added_at INTEGER NOT NULL,
        -- Composite key makes adding the same asset twice a no-op rather than
        -- a duplicate tile.
        PRIMARY KEY (board_id, asset_id)
    );
    -- Deleting an asset must cascade cheaply from the asset side too.
    CREATE INDEX board_items_asset ON board_items(asset_id);
    "#,
    // --- v4: linked references ---
    //
    // A linked asset is one we hold a thumbnail and a URL for, but no bytes.
    // That splits two jobs `hash` used to do alone:
    //
    //   hash          storage key. Names the blob and thumbnail files, UNIQUE,
    //                 and never changes for the lifetime of the row. For a
    //                 local import it is the content digest, as before. For a
    //                 link it is the digest of the remote URL, because there
    //                 are no bytes to digest yet.
    //   content_hash  the real digest, once bytes exist. NULL while linked.
    //
    // Keeping `hash` stable is what lets a download write its blob straight to
    // the path the row already claims. The alternative -- re-keying the row to
    // the content digest on download -- means renaming the thumbnail and blob
    // underneath a live UI, and a crash mid-rename leaves a row pointing at
    // nothing.
    //
    // Backfilling content_hash = hash for existing rows is what keeps dedupe a
    // single uniform query afterwards: every local row has a content_hash, so
    // nothing has to special-case "imported before v4".
    r#"
    ALTER TABLE assets ADD COLUMN state TEXT NOT NULL DEFAULT 'local';
    ALTER TABLE assets ADD COLUMN remote_url TEXT;
    ALTER TABLE assets ADD COLUMN content_hash TEXT;
    UPDATE assets SET content_hash = hash;

    CREATE INDEX assets_state ON assets(state);
    -- Downloads look up "do I already hold these bytes?" on every completion.
    CREATE INDEX assets_content_hash ON assets(content_hash);
    -- Adding the same link twice must be caught before it costs a fetch.
    CREATE UNIQUE INDEX assets_remote_url ON assets(remote_url)
        WHERE remote_url IS NOT NULL;
    "#,
    // --- v5: notes ---
    //
    // One editable note per reference rather than a thread of timestamped
    // comments. Nobody else can read this library, so there is no conversation
    // to model -- the real content is "what I thought about this image", which
    // is a single piece of text a person revises rather than appends to.
    //
    // NULL means no note. The writer normalises whitespace-only input to NULL
    // so that "cleared the note" and "never wrote one" cannot drift into two
    // states that look identical but compare differently.
    r#"
    ALTER TABLE assets ADD COLUMN note TEXT;
    "#,
    // --- v6: dismissed references ---
    //
    // A reference deleted on purpose should not come back on the next sync.
    // Without this, "delete" means "delete until you sync again", which is not
    // what anybody means by delete.
    //
    // Keyed on the remote URL, so only references that came from somewhere have
    // a tombstone. A local file has no such identity, and hashing its contents
    // instead would mean deleting an import silently blocks re-adding the same
    // file later -- there, re-adding is a deliberate act that should just work.
    //
    // `page_url` and `title` are kept purely so the list can be shown to a
    // person who wants to undo one; nothing reads them to make a decision.
    r#"
    CREATE TABLE dismissed (
        remote_url   TEXT PRIMARY KEY,
        page_url     TEXT,
        title        TEXT,
        dismissed_at INTEGER NOT NULL
    );
    "#,
    // --- v7: source dates and X bookmark order ---
    //
    // X exposes the post's creation date and a sortable timeline position, but
    // not an honest bookmark timestamp. Keep those as separate facts rather
    // than presenting the sync time as the time somebody saved the post.
    r#"
    ALTER TABLE assets ADD COLUMN posted_at TEXT;
    ALTER TABLE assets ADD COLUMN x_bookmark_sort_index TEXT;
    CREATE INDEX assets_posted_at ON assets(posted_at DESC);
    "#,
    // --- v8: reserved ---
    //
    // Version 8 was used by an unreleased cross-device prototype. Keep the
    // migration slot so desktop libraries created during development remain
    // compatible without publishing that unfinished sync schema.
    r#"SELECT 1;"#,
    // --- v9: precise, deterministic date-added ordering ---
    //
    // Imports used whole seconds, so every item in a batch tied and the UI
    // fell back to an unrelated filename order. Microseconds remain exactly
    // representable by JavaScript while leaving room to order a large batch.
    r#"
    UPDATE assets
       SET imported_at = imported_at * 1000000
     WHERE imported_at > 0 AND imported_at < 100000000000;
    "#,
    // --- v10: recover exact X post times for existing libraries ---
    //
    // X post ids are Snowflakes containing their creation millisecond. Older
    // Burrow builds kept only YYYY-MM-DD, but the source URL still carries the
    // id, so improve existing rows locally without another network request.
    r#"
    UPDATE assets
       SET posted_at = strftime(
             '%Y-%m-%dT%H:%M:%fZ',
             (((CAST(substr(source_url, instr(source_url, '/status/') + 8) AS INTEGER) >> 22)
                + 1288834974657) / 1000.0),
             'unixepoch'
           )
     WHERE length(posted_at) = 10
       AND instr(source_url, '/status/') > 0
       AND substr(source_url, instr(source_url, '/status/') + 8) <> ''
       AND substr(source_url, instr(source_url, '/status/') + 8) NOT GLOB '*[^0-9]*';
    "#,
    // --- v11: human-readable X download paths ---
    //
    // The content-addressed blob tree remains the canonical store because it
    // deduplicates safely. This table tracks an Explorer-friendly hard link for
    // each downloaded X video, so deleting a reference can unlink both names
    // without leaving the large file behind.
    r#"
    CREATE TABLE x_download_paths (
        asset_id      INTEGER PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE,
        relative_path TEXT NOT NULL UNIQUE
    );
    "#,
    // --- v12: recover missing X post dates too ---
    //
    // Some early downloaded rows never received even the calendar-only value
    // repaired by v10. The post Snowflake still carries its millisecond time,
    // which also lets the human-readable download tree group legacy videos.
    r#"
    UPDATE assets
       SET posted_at = strftime(
             '%Y-%m-%dT%H:%M:%fZ',
             (((CAST(substr(source_url, instr(source_url, '/status/') + 8) AS INTEGER) >> 22)
                + 1288834974657) / 1000.0),
             'unixepoch'
           )
     WHERE (posted_at IS NULL OR posted_at = '')
       AND instr(source_url, '/status/') > 0
       AND substr(source_url, instr(source_url, '/status/') + 8) <> ''
       AND substr(source_url, instr(source_url, '/status/') + 8) NOT GLOB '*[^0-9]*';
    "#,
    // --- v13: streamable X video qualities ---
    //
    // Bookmark responses already contain every MP4 encode. Keeping that small
    // JSON array lets protected-account bookmarks change streaming quality too;
    // the public post endpoint is only a fallback for libraries synced by an
    // older Burrow build.
    r#"
    ALTER TABLE assets ADD COLUMN video_variants_json TEXT;
    "#,
    // --- v14: non-destructive virtual video clips ---
    //
    // A virtual clip owns no video bytes. It points at a linked source asset
    // and stores only an in/out range plus the quality chosen when it was made.
    // The row still lives in `assets`, so boards, notes, search, sorting and
    // deletion keep using the same well-tested paths as every other reference.
    r#"
    ALTER TABLE assets ADD COLUMN clip_source_asset_id INTEGER
        REFERENCES assets(id) ON DELETE CASCADE;
    ALTER TABLE assets ADD COLUMN clip_start_ms INTEGER;
    ALTER TABLE assets ADD COLUMN clip_end_ms INTEGER;
    ALTER TABLE assets ADD COLUMN clip_quality_url TEXT;
    CREATE INDEX assets_clip_source ON assets(clip_source_asset_id);
    "#,
    // --- v15: original files kept on their own drives ---
    r#"
    ALTER TABLE assets ADD COLUMN local_path TEXT;
    CREATE INDEX assets_local_path ON assets(local_path) WHERE local_path IS NOT NULL;
    "#,
    // --- v16: readable video screenshot paths and provenance ---
    r#"
    CREATE TABLE video_snapshots (
        id              INTEGER PRIMARY KEY,
        asset_id        INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
        source_asset_id INTEGER REFERENCES assets(id) ON DELETE SET NULL,
        position_ms     INTEGER NOT NULL CHECK(position_ms >= 0),
        video_name      TEXT NOT NULL,
        relative_path   TEXT NOT NULL UNIQUE COLLATE NOCASE,
        UNIQUE(asset_id, video_name, position_ms)
    );
    CREATE INDEX video_snapshots_asset ON video_snapshots(asset_id);
    CREATE INDEX video_snapshots_source ON video_snapshots(source_asset_id);
    "#,
    // --- v17: local application preferences ---
    r#"
    CREATE TABLE app_preferences (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
    "#,
    // --- v18: boards in the order they were arranged ---
    //
    // NULL is a board nobody has placed. Those follow the placed ones by name,
    // so a library looks the same until its boards are first rearranged.
    r#"
    ALTER TABLE boards ADD COLUMN position INTEGER;
    "#,
];

/// Opens a connection, applies pragmas, and migrates to the current schema.
pub fn open(path: &std::path::Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    configure(&conn)?;
    migrate(&conn)?;
    Ok(conn)
}

/// In-memory database, for tests.
#[cfg(test)]
pub fn open_in_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    configure(&conn)?;
    migrate(&conn)?;
    Ok(conn)
}

fn configure(conn: &Connection) -> Result<()> {
    // WAL: readers do not block the writer, so browsing the grid stays
    // responsive while an import is running.
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // NORMAL rather than FULL: a power-loss mid-import can lose the last
    // transaction, but every blob is content-addressed and re-importable, so
    // the cost of that is a re-scan rather than corruption.
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    // Off by default in SQLite, and the ON DELETE CASCADEs above are load-bearing.
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

fn migrate(conn: &Connection) -> Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let current = usize::try_from(current).unwrap_or(0);

    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        let version = i + 1;
        conn.execute_batch(&format!(
            "BEGIN;\n{sql}\nPRAGMA user_version = {version};\nCOMMIT;"
        ))?;
    }
    Ok(())
}

pub fn schema_version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_to_latest_version() {
        let conn = open_in_memory().expect("open");
        assert_eq!(
            schema_version(&conn).unwrap(),
            MIGRATIONS.len() as i64,
            "user_version should equal the migration count"
        );
    }

    #[test]
    fn migration_is_idempotent() {
        let conn = open_in_memory().expect("open");
        // Running again must be a no-op, not a "table already exists" error.
        migrate(&conn).expect("second migrate");
        migrate(&conn).expect("third migrate");
        assert_eq!(schema_version(&conn).unwrap(), MIGRATIONS.len() as i64);
    }

    #[test]
    fn expected_tables_exist() {
        let conn = open_in_memory().expect("open");
        for table in [
            "assets",
            "tags",
            "asset_tags",
            "swatches",
            "x_download_paths",
            "video_snapshots",
            "app_preferences",
        ] {
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [table],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "missing table {table}");
        }
    }

    #[test]
    fn hash_uniqueness_is_enforced() {
        let conn = open_in_memory().expect("open");
        let insert = "INSERT INTO assets (hash, ext, mime, width, height, bytes, imported_at)
                      VALUES (?1, 'png', 'image/png', 1, 1, 1, 0)";
        conn.execute(insert, ["deadbeef"]).expect("first insert");
        // The dedupe guarantee is a DB constraint, not just application logic.
        assert!(conn.execute(insert, ["deadbeef"]).is_err());
    }

    #[test]
    fn v2_adds_video_columns_and_defaults_existing_rows_to_image() {
        let conn = open_in_memory().expect("open");
        conn.execute(
            "INSERT INTO assets (hash, ext, mime, width, height, bytes, imported_at)
             VALUES ('abc', 'png', 'image/png', 1, 1, 1, 0)",
            [],
        )
        .unwrap();

        let (kind, duration): (String, Option<i64>) = conn
            .query_row(
                "SELECT kind, duration_ms FROM assets WHERE hash='abc'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();

        assert_eq!(kind, "image", "rows predating v2 must read back as images");
        assert_eq!(duration, None);
    }

    #[test]
    fn a_v1_library_upgrades_in_place() {
        // Simulate a library created before video support: apply only the first
        // migration, then run the full migrator over it.
        let conn = Connection::open_in_memory().unwrap();
        configure(&conn).unwrap();
        conn.execute_batch(&format!(
            "BEGIN;\n{}\nPRAGMA user_version = 1;\nCOMMIT;",
            MIGRATIONS[0]
        ))
        .unwrap();
        conn.execute(
            "INSERT INTO assets (hash, ext, mime, width, height, bytes, imported_at)
             VALUES ('legacy', 'jpg', 'image/jpeg', 4, 4, 16, 0)",
            [],
        )
        .unwrap();

        migrate(&conn).expect("upgrade v1 -> latest");

        assert_eq!(schema_version(&conn).unwrap(), MIGRATIONS.len() as i64);
        let kind: String = conn
            .query_row("SELECT kind FROM assets WHERE hash='legacy'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(kind, "image", "existing row survived the upgrade");
    }

    #[test]
    fn v4_defaults_a_row_to_local_with_no_link_fields() {
        let conn = open_in_memory().expect("open");
        conn.execute(
            "INSERT INTO assets (hash, ext, mime, width, height, bytes, imported_at)
             VALUES ('abc', 'png', 'image/png', 1, 1, 1, 0)",
            [],
        )
        .unwrap();

        let (state, remote): (String, Option<String>) = conn
            .query_row(
                "SELECT state, remote_url FROM assets WHERE hash='abc'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();

        assert_eq!(state, "local", "a row with bytes on disk is not a link");
        assert_eq!(remote, None);

        // content_hash is deliberately NOT asserted here. The v4 backfill only
        // reaches rows that existed when it ran; SQLite cannot express a DEFAULT
        // that copies another column, so every new insert has to write it. That
        // obligation is enforced where it can actually break -- see
        // ingest::tests::a_local_import_records_its_content_hash.
    }

    #[test]
    fn a_v3_library_upgrades_in_place() {
        // A library from before links existed: apply the first three migrations,
        // put a real row in it, then upgrade. The backfill has to reach rows
        // that were already there, which is the case a fresh database misses.
        let conn = Connection::open_in_memory().unwrap();
        configure(&conn).unwrap();
        for (i, sql) in MIGRATIONS.iter().enumerate().take(3) {
            conn.execute_batch(&format!(
                "BEGIN;\n{sql}\nPRAGMA user_version = {};\nCOMMIT;",
                i + 1
            ))
            .unwrap();
        }
        conn.execute(
            "INSERT INTO assets (hash, ext, mime, width, height, bytes, imported_at)
             VALUES ('legacy', 'jpg', 'image/jpeg', 4, 4, 16, 0)",
            [],
        )
        .unwrap();

        migrate(&conn).expect("upgrade v3 -> latest");

        let (state, content_hash): (String, Option<String>) = conn
            .query_row(
                "SELECT state, content_hash FROM assets WHERE hash='legacy'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, "local");
        assert_eq!(
            content_hash.as_deref(),
            Some("legacy"),
            "the backfill skipped a row that predated the migration"
        );
    }

    #[test]
    fn v5_leaves_existing_rows_without_a_note() {
        let conn = open_in_memory().expect("open");
        conn.execute(
            "INSERT INTO assets (hash, ext, mime, width, height, bytes, imported_at)
             VALUES ('abc', 'png', 'image/png', 1, 1, 1, 0)",
            [],
        )
        .unwrap();

        let note: Option<String> = conn
            .query_row("SELECT note FROM assets WHERE hash='abc'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(note, None, "no note is NULL, not an empty string");
    }

    #[test]
    fn a_v4_library_upgrades_without_losing_links() {
        // The upgrade path a real 0.4.0 library takes. Notes were added after
        // links shipped, so a library holding linked references has to survive
        // it with those references intact.
        let conn = Connection::open_in_memory().unwrap();
        configure(&conn).unwrap();
        for (i, sql) in MIGRATIONS.iter().enumerate().take(4) {
            conn.execute_batch(&format!(
                "BEGIN;\n{sql}\nPRAGMA user_version = {};\nCOMMIT;",
                i + 1
            ))
            .unwrap();
        }
        conn.execute(
            "INSERT INTO assets
                (hash, ext, mime, width, height, bytes, imported_at, state, remote_url)
             VALUES ('link1','mp4','video/mp4',16,9,0,0,'linked','https://video.twimg.com/a.mp4')",
            [],
        )
        .unwrap();

        migrate(&conn).expect("upgrade v4 -> latest");

        let (state, remote, note): (String, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT state, remote_url, note FROM assets WHERE hash='link1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(state, "linked", "the reference stopped being a link");
        assert_eq!(remote.as_deref(), Some("https://video.twimg.com/a.mp4"));
        assert_eq!(note, None);
    }

    #[test]
    fn a_v5_library_upgrades_and_starts_with_nothing_dismissed() {
        // The upgrade a real 0.5.0 library takes. Tombstones must arrive empty:
        // references already in the library predate the feature and must not be
        // treated as things the user threw away.
        let conn = Connection::open_in_memory().unwrap();
        configure(&conn).unwrap();
        for (i, sql) in MIGRATIONS.iter().enumerate().take(5) {
            conn.execute_batch(&format!(
                "BEGIN;\n{sql}\nPRAGMA user_version = {};\nCOMMIT;",
                i + 1
            ))
            .unwrap();
        }
        conn.execute(
            "INSERT INTO assets
                (hash, ext, mime, width, height, bytes, imported_at, state, remote_url, note)
             VALUES ('keep','mp4','video/mp4',16,9,0,0,'linked','https://video.twimg.com/a.mp4','mine')",
            [],
        )
        .unwrap();

        migrate(&conn).expect("upgrade v5 -> latest");

        let dismissed: i64 = conn
            .query_row("SELECT count(*) FROM dismissed", [], |r| r.get(0))
            .unwrap();
        assert_eq!(dismissed, 0);
        let note: Option<String> = conn
            .query_row("SELECT note FROM assets WHERE hash='keep'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(note.as_deref(), Some("mine"), "the note did not survive");
    }

    #[test]
    fn a_url_can_only_be_dismissed_once() {
        // Deleting the same reference twice -- deleted, re-synced after an
        // undismiss, deleted again -- must not fail on the second write.
        let conn = open_in_memory().expect("open");
        let sql = "INSERT OR REPLACE INTO dismissed (remote_url, page_url, title, dismissed_at)
                   VALUES ('https://video.twimg.com/a.mp4', ?1, ?2, ?3)";
        conn.execute(
            sql,
            rusqlite::params!["https://x.com/a/status/1", "first", 10],
        )
        .unwrap();
        conn.execute(
            sql,
            rusqlite::params!["https://x.com/a/status/1", "second", 20],
        )
        .expect("re-dismissing the same URL must not fail");

        let (title, at): (String, i64) = conn
            .query_row("SELECT title, dismissed_at FROM dismissed", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(title, "second", "the later dismissal should win");
        assert_eq!(at, 20);
    }

    #[test]
    fn the_same_link_cannot_be_added_twice() {
        let conn = open_in_memory().expect("open");
        let insert = "INSERT INTO assets
            (hash, ext, mime, width, height, bytes, imported_at, state, remote_url)
            VALUES (?1, 'mp4', 'video/mp4', 1, 1, 0, 0, 'linked', ?2)";

        conn.execute(insert, ["h1", "https://video.twimg.com/a.mp4"])
            .expect("first link");
        assert!(
            conn.execute(insert, ["h2", "https://video.twimg.com/a.mp4"])
                .is_err(),
            "the same remote URL landed twice; the partial index is not enforcing"
        );

        // The index is partial, so NULL remote_url (every local import) must
        // still be insertable any number of times.
        let local = "INSERT INTO assets (hash, ext, mime, width, height, bytes, imported_at)
                     VALUES (?1, 'png', 'image/png', 1, 1, 1, 0)";
        conn.execute(local, ["l1"]).unwrap();
        conn.execute(local, ["l2"])
            .expect("NULL remote_url must not collide with another NULL");
    }

    #[test]
    fn deleting_an_asset_cascades_to_swatches() {
        let conn = open_in_memory().expect("open");
        conn.execute(
            "INSERT INTO assets (id, hash, ext, mime, width, height, bytes, imported_at)
             VALUES (1, 'abc', 'png', 'image/png', 4, 4, 16, 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO swatches (asset_id, ordinal, weight, l, a, b, hex)
             VALUES (1, 0, 1.0, 0.5, 0.0, 0.0, '#808080')",
            [],
        )
        .unwrap();

        conn.execute("DELETE FROM assets WHERE id = 1", []).unwrap();

        let remaining: i64 = conn
            .query_row("SELECT count(*) FROM swatches", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 0, "foreign_keys pragma is not taking effect");
    }

    #[test]
    fn an_existing_x_row_recovers_its_exact_post_time_from_the_snowflake() {
        let conn = Connection::open_in_memory().unwrap();
        configure(&conn).unwrap();
        for (i, sql) in MIGRATIONS.iter().enumerate().take(9) {
            conn.execute_batch(&format!(
                "BEGIN;\n{sql}\nPRAGMA user_version = {};\nCOMMIT;",
                i + 1
            ))
            .unwrap();
        }
        conn.execute(
            "INSERT INTO assets
                (hash, ext, mime, width, height, bytes, imported_at, source_url, posted_at)
             VALUES ('old-x', 'jpg', 'image/jpeg', 1, 1, 1, 1,
                     'https://x.com/Lovable/status/2085043732903301438', '2026-08-05')",
            [],
        )
        .unwrap();

        migrate(&conn).unwrap();

        let posted: String = conn
            .query_row(
                "SELECT posted_at FROM assets WHERE hash='old-x'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(posted, "2026-08-05T16:42:18.820Z");
    }
}
